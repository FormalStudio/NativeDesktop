//! Runs a test as an application on an X server of its own.

use std::cell::Cell;
use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use nd_gpui::gpui::{App, AsyncApp, QuitMode};

/// An X server that shows nothing anywhere, gone with the value.
struct Server {
    xwayland: Child,
    _weston: ndshell::weston::Weston,
    display: String,
}

impl Server {
    fn start() -> Self {
        let weston = ndshell::weston::Weston::start(1280, 800).expect("a headless Weston");
        // Xwayland makes the directory only where it runs as root.
        let _ = std::fs::create_dir("/tmp/.X11-unix");
        let mut xwayland = weston
            .command("Xwayland")
            .args(["-displayfd", "1", "-noreset", "-ac"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("Xwayland (the nd dev shell provides it)");
        let stdout = xwayland.stdout.take().expect("piped");
        // Holds the process before anything below can panic.
        let mut server = Self { xwayland, _weston: weston, display: String::new() };
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = tell.send(line);
        });
        let display = told.recv_timeout(Duration::from_secs(20)).expect("Xwayland names its display in time");
        assert!(!display.trim().is_empty(), "Xwayland did not start");
        server.display = format!(":{}", display.trim());
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.xwayland.kill();
        let _ = self.xwayland.wait();
    }
}

/// The application gets a process of its own, with the server's name in its environment.
pub fn app(name: &str, test: impl AsyncFnOnce(&mut AsyncApp) + 'static) {
    const CHILD: &str = "ND_X11_TEST";
    if std::env::var_os(CHILD).is_none() {
        let server = Server::start();
        let output = Command::new(std::env::current_exe().expect("this test"))
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("DISPLAY", &server.display)
            .output()
            .expect("the test's process");
        let text = [output.stdout, output.stderr].concat();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&text));
        return;
    }
    // SAFETY: the process runs this one test, and nothing reads the environment beside it.
    unsafe {
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    }
    let finished = Rc::new(Cell::new(false));
    let done = finished.clone();
    nd_gpui::gpui_platform::application().run(move |cx: &mut App| {
        cx.set_quit_mode(QuitMode::Explicit);
        cx.spawn(async move |cx| {
            test(cx).await;
            done.set(true);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(finished.get(), "the application quit before the test was done");
}
