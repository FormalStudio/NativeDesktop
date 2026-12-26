//! Notifications through `org.freedesktop.Notifications`. Each one shown keeps a thread waiting for
//! its action or close. A click on the body is the spec's `default` action, so every notification
//! carries one.

use std::collections::HashMap;
use std::time::Duration;

use nd_dbus::{Heard, Service};
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule};

use crate::backend::{Emitter, Reply};
use crate::{AppIdentity, Error, Notification, NotificationAction, NotificationId, SystemEvent};

pub const NAME: &str = "org.freedesktop.Notifications";
const SERVER: Service = Service { name: NAME, path: "/org/freedesktop/Notifications", interface: NAME };
/// How long a server has to answer, from its start on.
const ANSWERS: Duration = Duration::from_secs(25);

pub type Hints<'a> = HashMap<&'a str, Value<'a>>;

/// `text` as itself where a notification's body is read as markup: a file's name can hold a link or
/// an image. The spec has only the body as markup, never the summary.
pub fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The spec has no subtitle; it leads the body instead.
pub fn body(n: &Notification) -> String {
    [n.subtitle.as_deref(), n.body.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("\n")
}

pub struct Text<'a> {
    pub title: &'a str,
    /// Plain text: [`notify`] escapes it for a server that reads markup.
    pub body: &'a str,
    /// Whether the server reads the body as markup.
    pub markup: bool,
    pub actions: &'a [NotificationAction],
}

/// The signals of the server, for [`nd_dbus::listen`].
pub fn signals() -> zbus::Result<MatchRule<'static>> {
    Ok(MatchRule::builder().msg_type(Type::Signal).sender(NAME)?.interface(NAME)?.path(SERVER.path)?.build())
}

pub async fn capabilities(conn: &Connection) -> zbus::Result<Vec<String>> {
    SERVER.call(conn, "GetCapabilities", &()).await?.body().deserialize()
}

/// Shows or replaces a notification and returns its id.
pub async fn notify(
    app: &AppIdentity,
    conn: &Connection,
    replaces: u32,
    text: Text<'_>,
    mut hints: Hints<'_>,
    expires: i32,
) -> zbus::Result<u32> {
    hints.insert("desktop-entry", app.id.as_str().into());
    let mut actions = vec!["default", ""];
    actions.extend(text.actions.iter().flat_map(|a| [a.id.as_str(), a.title.as_str()]));
    let body = if text.markup { escaped(text.body) } else { text.body.to_owned() };
    let body = (app.display_name.as_str(), replaces, "", text.title, body, actions, hints, expires);
    SERVER.call(conn, "Notify", &body).await?.body().deserialize()
}

pub fn show(app: &AppIdentity, events: Emitter, id: NotificationId, n: Notification, reply: Reply<()>) {
    let app = app.clone();
    std::thread::spawn(move || {
        futures_executor::block_on(async {
            let (mut listener, shown) = match send(&app, &n).await {
                Ok(shown) => shown,
                Err(e) => return reply.err(Error::platform(e)),
            };
            reply.ok(());
            while let Some(heard) = listener.next().await {
                // The server that showed it has gone.
                if matches!(heard, Heard::Owner { old: Some(_), .. }) {
                    return;
                }
                let Some((signal, member)) = heard.signal(NAME, NAME) else { continue };
                match member.as_str() {
                    "ActionInvoked" => match signal.body().deserialize::<(u32, String)>() {
                        Ok((which, action)) if which == shown => {
                            let action = (action != "default").then_some(action);
                            return events.emit(SystemEvent::NotificationClicked { id, action, data: None });
                        }
                        _ => {}
                    },
                    "NotificationClosed" => match signal.body().deserialize::<(u32, u32)>() {
                        Ok((which, _)) if which == shown => return,
                        _ => {}
                    },
                    _ => {}
                }
            }
        });
    });
}

async fn send(app: &AppIdentity, n: &Notification) -> zbus::Result<(nd_dbus::Listener, u32)> {
    let conn = zbus::connection::Builder::session()?.method_timeout(ANSWERS).build().await?;
    let listener = nd_dbus::listen(&conn, &[NAME], &[signals()?]).await?;
    let body = body(n);
    // A server that does not answer may read markup all the same.
    let markup =
        !body.is_empty() && capabilities(&conn).await.map_or(true, |c| c.iter().any(|name| name == "body-markup"));
    let mut hints = Hints::new();
    if n.silent {
        hints.insert("suppress-sound", true.into());
    }
    let text = Text { title: &n.title, body: &body, markup, actions: &n.actions };
    let shown = notify(app, &conn, 0, text, hints, -1).await?;
    Ok((listener, shown))
}
