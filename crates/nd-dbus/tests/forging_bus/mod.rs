//! A session bus played by the test, on which a stranger answers every call before who was asked. A
//! real bus passes on forged answers just the same, but there they have to win a race.
//!
//! Tests of other crates include this file by its path.
#![allow(dead_code)]

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use zbus::blocking::{Connection, connection};
use zbus::message::{Flags, Message};
use zbus::zvariant::DynamicType;

pub const BUS: &str = "org.freedesktop.DBus";
/// The unique name of the stranger.
pub const STRANGER: &str = ":1.66";
/// The unique name of whoever connects.
pub const APP: &str = ":1.7";
pub const NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";

/// What the bus sends for a call, in order.
type Script = dyn Fn(&Message) -> Vec<Message> + Send + Sync;

pub struct ForgingBus {
    pub address: String,
    connections: Arc<Mutex<Vec<Connection>>>,
    script: Arc<Mutex<Arc<Script>>>,
}

impl ForgingBus {
    /// Listens on the socket `bus` in `dir`.
    pub fn start(dir: &Path, script: impl Fn(&Message) -> Vec<Message> + Send + Sync + 'static) -> Self {
        let socket = dir.join("bus");
        let listener = UnixListener::bind(&socket).unwrap();
        let connections: Arc<Mutex<Vec<Connection>>> = Arc::default();
        let script: Arc<Mutex<Arc<Script>>> = Arc::new(Mutex::new(Arc::new(script)));
        let (all, current) = (connections.clone(), script.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (all, current) = (all.clone(), current.clone());
                std::thread::spawn(move || {
                    let calls = connection::Builder::async_io_unix_stream(stream)
                        .server("0123456789abcdef0123456789abcdef")
                        .and_then(|b| b.p2p().build_message_iterator());
                    let Ok(calls) = calls else { return };
                    let conn = Connection::from(zbus::Connection::from(calls.inner()));
                    all.lock().unwrap().push(conn.clone());
                    for call in calls {
                        let Ok(call) = call else { return };
                        let script = current.lock().unwrap().clone();
                        for message in script(&call) {
                            let _ = conn.send(&message);
                        }
                    }
                });
            }
        });
        Self { address: format!("unix:path={}", socket.display()), connections, script }
    }

    /// Changes what it sends, for who connects from now on, and closes every connection.
    pub fn restart(&self, script: impl Fn(&Message) -> Vec<Message> + Send + Sync + 'static) {
        *self.script.lock().unwrap() = Arc::new(script);
        for conn in self.connections.lock().unwrap().drain(..) {
            let _ = conn.close();
        }
    }

    /// How many have connected since the start or the last restart.
    pub fn connected(&self) -> usize {
        self.connections.lock().unwrap().len()
    }
}

pub fn member(call: &Message) -> String {
    call.header().member().map(|m| m.to_string()).unwrap_or_default()
}

pub fn wants_answer(call: &Message) -> bool {
    !call.primary_header().flags().contains(Flags::NoReplyExpected)
}

pub fn returns(call: &Message, from: &str, body: &(impl Serialize + DynamicType)) -> Message {
    Message::method_return(&call.header()).unwrap().sender(from).unwrap().build(body).unwrap()
}

pub fn refuses(call: &Message, from: &str, error: &str) -> Message {
    Message::error(&call.header(), error).unwrap().sender(from).unwrap().build(&"no").unwrap()
}

pub fn signal(from: &str, path: &str, interface: &str, member: &str, body: &(impl Serialize + DynamicType)) -> Message {
    Message::signal(path, interface, member).unwrap().sender(from).unwrap().build(body).unwrap()
}

/// What a real bus answers, where `owners` have the names and nothing else can be started. `None` for a
/// call that is not to the bus.
pub fn bus_answers(call: &Message, owners: &[(&str, &str)]) -> Option<Message> {
    let header = call.header();
    if header.destination().is_none_or(|d| d.as_str() != BUS) {
        return None;
    }
    let owner = |name: &str| owners.iter().find(|(n, _)| *n == name).map(|(_, owner)| *owner);
    let name = || call.body().deserialize::<String>().unwrap_or_default();
    Some(match member(call).as_str() {
        "Hello" => returns(call, BUS, &APP),
        "GetNameOwner" => match owner(&name()) {
            Some(owner) => returns(call, BUS, &owner),
            None => refuses(call, BUS, NO_OWNER),
        },
        "NameHasOwner" => returns(call, BUS, &owner(&name()).is_some()),
        "ListActivatableNames" => returns(call, BUS, &Vec::<String>::new()),
        "StartServiceByName" => refuses(call, BUS, "org.freedesktop.DBus.Error.ServiceUnknown"),
        _ => returns(call, BUS, &()),
    })
}
