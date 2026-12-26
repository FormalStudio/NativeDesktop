//! The X server the X11 tests run on.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Stdio};
use std::time::Duration;

/// An X server that shows nothing anywhere, gone with the value.
pub struct Server {
    xwayland: Child,
    _weston: ndshell::weston::Weston,
    pub display: String,
}

impl Server {
    pub fn start() -> Self {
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
