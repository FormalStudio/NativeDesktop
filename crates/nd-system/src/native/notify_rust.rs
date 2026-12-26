//! Notifications through `notify-rust`: toasts on Windows. Each one shown keeps a thread waiting for
//! its action or close. A click on the body is the action `default`.

use crate::backend::{Emitter, Reply};
use crate::{AppIdentity, Error, Notification, NotificationId, SystemEvent};

pub fn show(app: &AppIdentity, events: Emitter, id: NotificationId, n: Notification, reply: Reply<()>) {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut native = notify_rust::Notification::new();
        native.appname(&app.display_name).summary(&n.title).app_id(&app.id);
        if let Some(subtitle) = &n.subtitle {
            native.subtitle(subtitle);
        }
        if let Some(body) = &n.body {
            native.body(body);
        }
        for a in &n.actions {
            native.action(&a.id, &a.title);
        }
        let handle = match native.show() {
            Ok(handle) => handle,
            Err(e) => return reply.err(Error::platform(e)),
        };
        reply.ok(());
        handle.wait_for_action(|action| {
            let action = match action {
                "__closed" => return,
                "default" => None,
                other => Some(other.to_owned()),
            };
            events.emit(SystemEvent::NotificationClicked { id, action, data: None });
        });
    });
}
