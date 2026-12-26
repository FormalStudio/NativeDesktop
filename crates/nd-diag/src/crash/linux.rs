use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crash_handler::{CrashContext, CrashEventResult, CrashHandler};
use minidump_writer::CrashContextExt;
use minidump_writer::minidump_writer::MinidumpWriterConfig;

pub use super::unix::Line;
use super::unix::{is_orphan_of, look_for_exit};

/// By the signal, since one that another process sent carries `SI_USER` as a simulated one does.
/// crash-handler catches no `SIGUSR1`.
pub fn is_real_crash(cx: &CrashContext) -> bool {
    cx.siginfo.ssi_signo != libc::SIGUSR1 as u32
}

pub fn simulate(handler: &CrashHandler) -> bool {
    matches!(handler.simulate_signal(libc::SIGUSR1 as u32), CrashEventResult::Handled(true))
}

/// The context holds no pointers the writer follows, so its bytes go over the line.
pub struct Sender;

impl Sender {
    pub fn new(_app: u32) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn send(&self, line: &mut impl Write, cx: &CrashContext) -> io::Result<()> {
        line.write_all(cx.as_bytes())
    }
}

pub struct Receiver;

impl Receiver {
    pub fn new(_app: u32) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn receive(&mut self, mut line: &Line) -> io::Result<CrashContext> {
        let mut bytes = [0; size_of::<CrashContext>()];
        line.read_exact(&mut bytes)?;
        CrashContext::from_bytes(&bytes).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }
}

pub fn write_minidump(cx: CrashContext, file: &mut File) -> Result<(), String> {
    let mut writer = MinidumpWriterConfig::new(cx.pid, cx.tid);
    writer.set_crash_context(CrashContextExt { inner: cx });
    writer.write(file).map(drop).map_err(|e| e.to_string())
}

/// Returns once the process `app`, this one's parent, is gone. A sandbox or an old kernel may
/// have no `pidfd_open`.
pub fn wait_for_exit(app: u32) -> io::Result<()> {
    if watch(app).is_err() {
        look_for_exit(app);
    }
    Ok(())
}

fn watch(app: u32) -> io::Result<()> {
    // SAFETY: takes no pointer.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, app as libc::pid_t, 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(error) };
    }
    // SAFETY: the descriptor was just made and belongs to nobody else.
    let process = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
    // The app may have ended before the call above, and its number be another process's by now.
    if is_orphan_of(app) {
        return Ok(());
    }
    let mut poll = libc::pollfd { fd: process.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    loop {
        // SAFETY: one pollfd on this stack.
        if unsafe { libc::poll(&mut poll, 1, -1) } > 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
