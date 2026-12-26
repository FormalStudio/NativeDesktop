//! A window's file dialogs open over it: the portal hears the handle that the compositor gave for
//! the window, while the window still exports it, and only the portal says what was chosen.

#![cfg(target_os = "linux")]

#[allow(dead_code)]
#[path = "../../nd-gpui/tests/wayland/compositor.rs"]
mod compositor;
#[path = "../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;
#[allow(dead_code)]
#[path = "../../nd-gpui/tests/wayland/harness.rs"]
mod harness;

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use forging_bus::{APP, ForgingBus, STRANGER, bus_answers, member, refuses, returns, signal};
use nd::Application;
use nd::prelude::*;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const PORTAL: (&str, &str) = ("org.freedesktop.portal.Desktop", ":1.50");

struct Main;

impl Render for Main {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

/// Runs `then` once the app's window has a picture: before that it has no handle to give.
fn once_drawn(compositor: compositor::Compositor, then: impl FnOnce(&mut App) + 'static) {
    nd::system::after(Duration::from_millis(20), move |cx| {
        if (1..400).any(|id| compositor.surface(id).pictures > 0) { then(cx) } else { once_drawn(compositor, then) }
    });
}

#[test]
fn a_windows_file_dialogs_open_over_it() {
    // Web views, where they are in, take these two for Chromium as the app starts, which the
    // compositor in the same process has by then.
    let _low = [std::fs::File::open("/dev/null").unwrap(), std::fs::File::open("/dev/null").unwrap()];
    harness::alone("a_windows_file_dialogs_open_over_it", |compositor| {
        let dir = tempfile::tempdir().unwrap();
        let (tx, asked) = mpsc::channel();
        let bus = ForgingBus::start(dir.path(), move |call| match member(call).as_str() {
            method @ ("OpenFile" | "SaveFile") => {
                let (parent, _, options): (String, String, HashMap<String, OwnedValue>) =
                    call.body().deserialize().unwrap();
                let token = String::try_from(options["handle_token"].try_clone().unwrap()).unwrap();
                let me = APP.trim_start_matches(':').replace('.', "_");
                let path = format!("/org/freedesktop/portal/desktop/request/{me}/{token}");
                let response = |from: &str, uri: &str| {
                    let results = HashMap::from([("uris", Value::from(vec![uri]))]);
                    signal(from, &path, "org.freedesktop.portal.Request", "Response", &(0u32, results))
                };
                let _ = tx.send((method.to_owned(), parent));
                vec![
                    response(STRANGER, "file:///tmp/forged"),
                    returns(call, PORTAL.1, &ObjectPath::try_from(path.as_str()).unwrap()),
                    response(PORTAL.1, "file:///tmp/a"),
                ]
            }
            _ => match bus_answers(call, &[PORTAL]) {
                Some(answer) => vec![answer],
                None => vec![refuses(call, PORTAL.1, "org.freedesktop.DBus.Error.UnknownMethod")],
            },
        });
        // SAFETY: the process runs this one test, and nothing reads the environment beside it.
        unsafe {
            std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address);
            std::env::set_var("ND_APP_DATA_DIR", dir.path());
        }
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(30));
            eprintln!("the dialogs did not answer");
            std::process::exit(1);
        });
        let run = Application::new(nd::manifest!()).run(move |cx| {
            let window = cx.open_window(WindowOptions::main("main"), |_, cx| cx.new(|_| Main)).id();
            once_drawn(compositor.clone(), move |cx| {
                nd::chrome::open_dialog(cx, window, nd::components::OpenDialog::file(), move |paths, cx| {
                    assert_eq!(paths, Some(vec!["/tmp/a".into()]));
                    nd::chrome::save_dialog(cx, window, nd::components::SaveDialog::new(), move |path, _| {
                        assert_eq!(path, Some("/tmp/a".into()));
                        let seen = compositor.handover();
                        assert_eq!((seen.exported.len(), seen.exports), (1, 1), "one handle, which still holds");
                        let parent = format!("wayland:window-{}", seen.exported[0]);
                        let all: Vec<_> = asked.try_iter().collect();
                        assert_eq!(all, [("OpenFile".into(), parent.clone()), ("SaveFile".into(), parent)]);
                        std::process::exit(0);
                    });
                });
            });
        });
        panic!("the app quit first: {run:?}");
    });
}
