use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use crash_handler::{CrashContext, CrashEventResult, CrashHandler};
use minidump_writer::CrashContextExt;
use minidump_writer::minidump_writer::MinidumpWriterConfig;

pub use super::unix::Line;
use super::unix::{is_orphan_of, look_for_exit};

/// How long a dump may hold the app. 200 threads took 14 seconds on a machine with a load of 66.
const DUMP_TIMEOUT: Duration = Duration::from_secs(60);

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

/// Dumps in a child, since the app stands still for as long as the dump takes: whatever becomes of
/// the child, this process lets the app go on.
pub fn write_minidump(cx: CrashContext, file: &mut File) -> Result<(), String> {
    let app = cx.pid;
    let (mut told, tell) = UnixStream::pair().map_err(|e| e.to_string())?;
    told.set_read_timeout(Some(DUMP_TIMEOUT)).map_err(|e| e.to_string())?;
    // SAFETY: the helper's other thread waits in the kernel and holds no lock the child could need.
    let writer = unsafe { libc::fork() };
    if writer < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    if writer == 0 {
        let _ = match catch_unwind(AssertUnwindSafe(|| trace_and_write(cx, file))) {
            Ok(Ok(())) => (&tell).write_all(&[1]),
            Ok(Err(error)) => (&tell).write_all(error.as_bytes()),
            Err(_) => Ok(()),
        };
        // SAFETY: ends the child, which must not go on as a second helper.
        unsafe { libc::_exit(0) };
    }
    drop(tell);
    let mut said = Vec::new();
    let heard = told.read_to_end(&mut said);
    let is_done = heard.is_ok() && !said.is_empty();
    // SAFETY: takes no pointer but a null one. The child is not waited for yet, so its number is its
    // own, and so is the app's while it is this one's parent.
    unsafe {
        if !is_done {
            libc::kill(writer, libc::SIGKILL);
        }
        libc::waitpid(writer, std::ptr::null_mut(), 0);
        if !is_done && !is_orphan_of(app as u32) {
            libc::kill(app, libc::SIGCONT);
        }
    }
    match (heard, &said[..]) {
        (Ok(_), [1]) => Ok(()),
        (Ok(_), []) => Err("the writer ended before the dump did".into()),
        (Ok(_), error) => Err(String::from_utf8_lossy(error).into()),
        (Err(e), _) => Err(format!("no dump after {} s: {e}", DUMP_TIMEOUT.as_secs())),
    }
}

fn trace_and_write(cx: CrashContext, file: &mut File) -> Result<(), String> {
    let mut writer = MinidumpWriterConfig::new(cx.pid, cx.tid);
    let mut file = Dump { file, stopped: Some(cx.pid) };
    writer.set_crash_context(CrashContextExt { inner: cx });
    writer.write(&mut file).map(drop).map_err(|e| e.to_string())
}

/// Takes the `SIGSTOP` back that minidump-writer sent the app, once it traces every thread, which is
/// before it turns to the file. The threads stand still all the same, and the kernel lets them go
/// when their tracer dies. It would not end the stop.
struct Dump<'a> {
    file: &'a mut File,
    stopped: Option<libc::pid_t>,
}

impl Dump<'_> {
    fn file(&mut self) -> &mut File {
        if let Some(app) = self.stopped.take() {
            // SAFETY: takes no pointer. The app is traced, so the number is its own.
            unsafe { libc::kill(app, libc::SIGCONT) };
        }
        self.file
    }
}

impl Write for Dump<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file().flush()
    }
}

impl Seek for Dump<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file().seek(to)
    }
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
