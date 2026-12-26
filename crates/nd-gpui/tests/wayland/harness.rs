//! Runs a test as an application on the compositor beside it.

use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use nd_gpui::gpui::{App, AsyncApp, QuitMode};

use crate::compositor::{Compositor, Shell};

/// Runs `test` in a process of its own, as an application has one connection, named by the
/// environment, and one main thread.
pub fn alone(name: &str, test: impl FnOnce(Compositor)) {
    const CHILD: &str = "ND_WAYLAND_TEST_SOCKET";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new(std::env::current_exe().expect("this test"))
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .expect("the test's process");
        let text = [output.stdout, output.stderr].concat();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&text));
        return;
    }
    let (compositor, socket) = Compositor::start(Shell { subsurfaces: cfg!(feature = "fast"), ..Shell::default() });
    let socket = std::os::fd::IntoRawFd::into_raw_fd(socket);
    // SAFETY: the process runs this one test, and nothing reads the environment beside it.
    unsafe {
        std::env::set_var("WAYLAND_SOCKET", socket.to_string());
        std::env::set_var("WAYLAND_DISPLAY", "the-socket-counts");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
        std::env::remove_var("DISPLAY");
    }
    test(compositor);
}

pub fn app(name: &str, test: impl AsyncFnOnce(Compositor, &mut AsyncApp) + 'static) {
    alone(name, |compositor| run(compositor, test));
}

pub fn run(compositor: Compositor, test: impl AsyncFnOnce(Compositor, &mut AsyncApp) + 'static) {
    let finished = Rc::new(Cell::new(false));
    let done = finished.clone();
    nd_gpui::gpui_platform::application().run(move |cx: &mut App| {
        cx.set_quit_mode(QuitMode::Explicit);
        cx.spawn(async move |cx| {
            test(compositor, cx).await;
            done.set(true);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(finished.get(), "the application quit before the test was done");
}

pub async fn sleep(cx: &AsyncApp, time: Duration) {
    cx.background_executor().timer(time).await;
}

pub async fn until(cx: &AsyncApp, what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "never happened: {what}");
        sleep(cx, Duration::from_millis(5)).await;
    }
}
