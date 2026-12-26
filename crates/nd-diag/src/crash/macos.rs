use std::ffi::CString;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use crash_handler::{CrashContext, CrashHandler};
use minidump_writer::crash_context::ipc;
use minidump_writer::minidump_writer::MinidumpWriter;

pub use super::unix::Line;
use super::unix::{is_orphan_of, look_for_exit};

/// How long either side waits for the other's part of a context, which follows its request at
/// once.
const HANDOVER: Duration = Duration::from_secs(5);

/// `EXC_SOFTWARE` of `mach/exception_types.h`, which crash-handler gives a `SIGABRT`.
const EXC_SOFTWARE: u32 = 5;

/// crash-handler gives every exception, and a `SIGABRT` of any origin, what caused it.
pub fn is_real_crash(cx: &CrashContext) -> bool {
    cx.exception.is_some()
}

pub fn simulate(handler: &CrashHandler) -> bool {
    handler.simulate_exception(None)
}

/// Ends the app after a `SIGABRT` nobody dumped. crash-handler's handler for it only returns, which
/// `abort()` copes with, but an app that was sent the signal would go on.
pub fn end_if_aborted(cx: &CrashContext) {
    if cx.exception.as_ref().is_some_and(|e| e.kind == EXC_SOFTWARE && e.subcode == Some(libc::SIGABRT as u64)) {
        // SAFETY: takes no pointer. The thread that got the signal blocks it, and this one does not.
        unsafe {
            libc::signal(libc::SIGABRT, libc::SIG_DFL);
            libc::kill(libc::getpid(), libc::SIGABRT);
        }
    }
}

fn port_name(app: u32) -> CString {
    CString::new(format!("nd-crash-{app}")).expect("no nul in a number")
}

/// Task and thread ports mean something in another process only when the kernel carries them, so
/// the context goes to a mach port of the helper's. It is sent right after its request, so the
/// helper looks at the port when a request came and at no other time.
pub struct Sender(ipc::Client);

impl Sender {
    pub fn new(app: u32) -> io::Result<Self> {
        ipc::Client::create(&port_name(app)).map(Self).map_err(io::Error::other)
    }

    pub fn send(&self, _line: &mut impl Write, cx: &CrashContext) -> io::Result<()> {
        // The answer comes over the line, also for a context that did not arrive, so neither the
        // port's own acknowledgement nor a failure here ends the request.
        let _ = self.0.send_crash_context(cx, Some(HANDOVER), None);
        Ok(())
    }
}

pub struct Receiver {
    port: ipc::Server,
    app: u32,
}

impl Receiver {
    pub fn new(app: u32) -> io::Result<Self> {
        let port = ipc::Server::create(&port_name(app)).map_err(io::Error::other)?;
        Ok(Self { port, app })
    }

    pub fn receive(&mut self, _line: &Line) -> io::Result<CrashContext> {
        let received = self.port.try_recv_crash_context(Some(HANDOVER)).map_err(io::Error::other)?;
        let received = received.ok_or(io::ErrorKind::TimedOut)?;
        // Any process of the session can look the port up.
        if received.pid != self.app {
            return Err(io::Error::other("a crash context from another process"));
        }
        Ok(received.crash_context)
    }
}

pub fn write_minidump(cx: CrashContext, file: &mut File) -> Result<(), String> {
    MinidumpWriter::with_crash_context(cx).dump(file).map(drop).map_err(|e| e.to_string())
}

/// Returns once the process `app`, this one's parent, is gone.
pub fn wait_for_exit(app: u32) -> io::Result<()> {
    if watch(app).is_err() {
        look_for_exit(app);
    }
    Ok(())
}

fn watch(app: u32) -> io::Result<()> {
    // SAFETY: takes no argument.
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor was just made and belongs to nobody else.
    let queue = unsafe { OwnedFd::from_raw_fd(fd) };
    let exit = libc::kevent {
        ident: app as libc::uintptr_t,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: one event to register from this stack and none to receive.
    if unsafe { libc::kevent(queue.as_raw_fd(), &exit, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(error) };
    }
    // The app may have ended before the call above, and its number be another process's by now.
    if is_orphan_of(app) {
        return Ok(());
    }
    let mut event = exit;
    loop {
        // SAFETY: room for one event on this stack, and no timeout.
        let n = unsafe { libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, std::ptr::null()) };
        if n > 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
