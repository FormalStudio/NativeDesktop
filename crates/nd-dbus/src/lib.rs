//! Calls and signals on D-Bus that count only from who they should come from.
//!
//! On the session bus anyone can send this connection a message that looks like an answer or a
//! signal, and zbus takes the first answer that names a call's number, whoever sent it. The numbers
//! count up from 1, so they are easy to guess. What nobody can forge is the sender: the bus writes
//! it. So [`ask`] takes an answer from the bus alone, [`Service::call`] from the owner of the
//! service's name, as the bus tells it, and [`listen`] hands on the messages of such owners.
//!
//! `Connection::call_method`, `zbus::Proxy` and `zbus::fdo::DBusProxy` check none of this.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::future::{Future as _, poll_fn};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use async_io::Timer;
use futures_channel::mpsc;
use futures_core::Stream;
use serde::Serialize;
use zbus::message::{Message, Type};
use zbus::zvariant::{DynamicType, OwnedValue};
use zbus::{Connection, Error, MatchRule, MessageStream, Result};

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";

/// Calls a method of the bus itself.
pub async fn ask(conn: &Connection, method: &str, body: &(impl Serialize + DynamicType)) -> Result<Message> {
    let call = Message::method_call(BUS_PATH, method)?.destination(BUS)?.interface(BUS)?.build(body)?;
    answer(conn, &call, BUS).await
}

/// The unique name of who has `name`, if anyone does.
pub async fn owner(conn: &Connection, name: &str) -> Result<Option<String>> {
    match ask(conn, "GetNameOwner", &name).await {
        Ok(answer) => Ok(Some(answer.body().deserialize()?)),
        Err(Error::MethodError(error, ..)) if error == NO_OWNER => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether someone has `name`, or the bus can start who takes it.
pub async fn is_there(conn: &Connection, name: &str) -> Result<bool> {
    if owner(conn, name).await?.is_some() {
        return Ok(true);
    }
    let names: Vec<String> = ask(conn, "ListActivatableNames", &()).await?.body().deserialize()?;
    Ok(names.iter().any(|n| n == name))
}

/// An interface of a program that others know by its name on the bus.
#[derive(Clone, Copy, Debug)]
pub struct Service {
    pub name: &'static str,
    pub path: &'static str,
    pub interface: &'static str,
}

impl Service {
    /// Calls a method, and starts the program if it does not run. The answer's sender is the unique
    /// name of who has the service's name.
    pub async fn call(
        &self,
        conn: &Connection,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> Result<Message> {
        let to = match owner(conn, self.name).await? {
            Some(owner) => owner,
            None => {
                ask(conn, "StartServiceByName", &(self.name, 0u32)).await?;
                owner(conn, self.name).await?.ok_or(Error::Failure(format!("{} has gone", self.name)))?
            }
        };
        let call = Message::method_call(self.path, method)?
            .destination(to.as_str())?
            .interface(self.interface)?
            .build(body)?;
        answer(conn, &call, &to).await
    }
}

/// Sends the call and waits for what `from` answers, or the bus when it cannot pass the call on, for
/// as long as the connection's `method_timeout`.
async fn answer(conn: &Connection, call: &Message, from: &str) -> Result<Message> {
    let mut messages = MessageStream::from(conn);
    conn.send(call).await?;
    let number = call.primary_header().serial_num();
    let mut late = conn.method_timeout().map(Timer::after);
    poll_fn(|cx| {
        loop {
            if late.as_mut().is_some_and(|late| Pin::new(late).poll(cx).is_ready()) {
                return Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into()));
            }
            let message = match Pin::new(&mut messages).poll_next(cx) {
                Poll::Ready(Some(message)) => message?,
                Poll::Ready(None) => {
                    return Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into()));
                }
                Poll::Pending => return Poll::Pending,
            };
            if message.header().reply_serial() != Some(number) {
                continue;
            }
            let sender = message.header().sender().map(|s| s.to_string()).unwrap_or_default();
            match message.message_type() {
                Type::MethodReturn if sender == from => return Poll::Ready(Ok(message)),
                Type::Error if sender == from || sender == BUS => return Poll::Ready(Err(message.into())),
                _ => {}
            }
        }
    })
    .await
}

/// What a [`Listener`] hears.
#[derive(Debug)]
pub enum Heard {
    /// A name changed hands. `None` is nobody.
    Owner { name: &'static str, old: Option<String>, new: Option<String> },
    /// A message from who had these of the names when it came, or an error from the bus, which has
    /// none.
    Message { message: Message, names: Vec<&'static str> },
}

impl Heard {
    /// The signal of `interface` and its name, if this is one from who had `name`.
    pub fn signal(&self, name: &str, interface: &str) -> Option<(&Message, String)> {
        let Self::Message { message, names } = self else { return None };
        let header = message.header();
        let is_one = message.message_type() == Type::Signal
            && names.contains(&name)
            && header.interface().is_some_and(|i| i.as_str() == interface);
        Some((message, header.member().filter(|_| is_one)?.to_string()))
    }
}

/// Who has each name, `Some(None)` for nobody, and `None` until the bus has said.
type Owners = Arc<Mutex<Vec<(&'static str, Option<Option<String>>)>>>;

/// Hears the owners of some names, and of their changes, in the order the bus sent it.
pub struct Listener {
    owners: Owners,
    heard: mpsc::UnboundedReceiver<Heard>,
    /// Stops with the connection, and with this.
    _reader: zbus::Task<()>,
}

/// Hears who has `names`, and from them the answers and the signals that `rules` have the bus pass
/// on.
pub async fn listen(conn: &Connection, names: &[&'static str], rules: &[MatchRule<'_>]) -> Result<Listener> {
    let owners: Owners = Arc::new(Mutex::new(names.iter().map(|name| (*name, None)).collect()));
    let (tx, heard) = mpsc::unbounded();
    let reader = read(MessageStream::from(conn), owners.clone(), tx);
    let reader = conn.executor().spawn(reader, "nd bus listener");
    for name in names {
        let changes = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS)?
            .interface(BUS)?
            .member("NameOwnerChanged")?
            .add_arg(*name)?
            .build();
        ask(conn, "AddMatch", &changes.to_string()).await?;
    }
    for rule in rules {
        ask(conn, "AddMatch", &rule.to_string()).await?;
    }
    for name in names {
        let now = owner(conn, name).await?;
        let mut owners = owners.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, owner) = owners.iter_mut().find(|(n, _)| n == name).expect("listed above");
        // A change that the reader has seen by now is as new or newer.
        owner.get_or_insert(now);
    }
    Ok(Listener { owners, heard, _reader: reader })
}

impl Listener {
    /// Whether someone has `name` now.
    pub fn runs(&self, name: &str) -> bool {
        let owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        owners.iter().any(|(n, owner)| *n == name && matches!(owner, Some(Some(_))))
    }

    /// `None` once the connection is closed.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Heard>> {
        Pin::new(&mut self.heard).poll_next(cx)
    }

    /// `None` once the connection is closed.
    pub async fn next(&mut self) -> Option<Heard> {
        poll_fn(|cx| self.poll_next(cx)).await
    }
}

/// Hands on what counts. It runs beside the calls: a stream that fills up holds back everything the
/// bus sends, so the answer that a call waits for would not come either.
async fn read(mut messages: MessageStream, owners: Owners, heard: mpsc::UnboundedSender<Heard>) {
    while let Some(message) = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await {
        let Ok(message) = message else { continue };
        let what = {
            let mut owners = owners.lock().unwrap_or_else(PoisonError::into_inner);
            counts(&mut owners, message)
        };
        if what.is_some_and(|what| heard.unbounded_send(what).is_err()) {
            return;
        }
    }
}

fn counts(owners: &mut [(&'static str, Option<Option<String>>)], message: Message) -> Option<Heard> {
    let sender = message.header().sender()?.to_string();
    if sender != BUS {
        let names: Vec<_> = owners
            .iter()
            .filter(|(_, owner)| owner.as_ref().is_some_and(|o| o.as_ref() == Some(&sender)))
            .map(|(name, _)| *name)
            .collect();
        return (!names.is_empty()).then_some(Heard::Message { message, names });
    }
    match message.message_type() {
        Type::Error => Some(Heard::Message { message, names: Vec::new() }),
        Type::Signal => {
            message.header().member().filter(|m| m.as_str() == "NameOwnerChanged")?;
            let (name, old, new) = message.body().deserialize::<(String, String, String)>().ok()?;
            let (name, owner) = owners.iter_mut().find(|(n, _)| *n == name)?;
            let [old, new] = [old, new].map(|who| Some(who).filter(|who| !who.is_empty()));
            *owner = Some(new.clone());
            Some(Heard::Owner { name, old, new })
        }
        _ => None,
    }
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REQUEST: &str = "org.freedesktop.portal.Request";

/// The desktop portal's `interface`.
pub const fn portal(interface: &'static str) -> Service {
    Service { name: PORTAL, path: PORTAL_PATH, interface }
}

/// The `handle_token` of one request to a portal. It is random, since who can guess it knows the path
/// the answer comes on.
pub struct RequestToken(String);

impl RequestToken {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("the system has random numbers");
        Self(format!("nd_{:032x}", u128::from_ne_bytes(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Calls a portal's method that asks the user, whose options carry `token` as their `handle_token`,
/// and waits for the answer: `None` when the user cancelled. That the portal ended the request in another
/// way is an error.
pub async fn portal_request(
    conn: &Connection,
    interface: &'static str,
    method: &str,
    token: &RequestToken,
    body: &(impl Serialize + DynamicType),
) -> Result<Option<HashMap<String, OwnedValue>>> {
    let me = conn.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let path = format!("{PORTAL_PATH}/request/{me}/{}", token.as_str());
    let responses = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(PORTAL)?
        .interface(REQUEST)?
        .member("Response")?
        .path(path.as_str())?
        .build();
    let mut listener = listen(conn, &[PORTAL], &[responses]).await?;
    let asked = portal(interface).call(conn, method, body).await?;
    let asked = asked.header().sender().map(|s| s.to_string());
    while let Some(heard) = listener.next().await {
        if matches!(&heard, Heard::Owner { old, .. } if *old == asked) {
            break;
        }
        if let Some((message, member)) = heard.signal(PORTAL, REQUEST)
            && member == "Response"
            && message.header().path().is_some_and(|p| p.as_str() == path)
        {
            let (code, results): (u32, HashMap<String, OwnedValue>) = message.body().deserialize()?;
            return match code {
                0 => Ok(Some(results)),
                1 => Ok(None),
                code => Err(Error::Failure(format!("the portal ended the request with {code}"))),
            };
        }
    }
    Err(Error::Failure("the portal left before the user answered".into()))
}
