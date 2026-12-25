use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

/// How often a helper that the system tells nothing of its app looks for it.
const LOOK: Duration = Duration::from_secs(5);

/// A dead peer is an error to who writes, not a `SIGPIPE`, whose default action ends the process.
#[cfg(target_os = "linux")]
const SEND: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(target_os = "macos")]
const SEND: libc::c_int = 0;

/// One end of the socket between the app and its helper. Reading and writing are one system call
/// each, which a signal handler may make.
pub struct Line(UnixStream);

/// The helper's end, in the app.
pub struct Theirs(OwnedFd);

impl Line {
    pub fn pair() -> io::Result<(Self, Theirs)> {
        let (ours, theirs) = UnixStream::pair()?;
        let line = Self(above_stdio(ours.into())?.into());
        #[cfg(target_os = "macos")]
        line.refuse_sigpipe()?;
        Ok((line, Theirs(above_stdio(theirs.into())?)))
    }

    /// The end that [`Theirs::hand_over`] named to this process.
    pub fn take(name: &OsStr, _app: u32) -> io::Result<Self> {
        let fd: RawFd = name.to_str().and_then(|n| n.parse().ok()).ok_or(io::ErrorKind::InvalidInput)?;
        // SAFETY: takes no pointer, and fails where nothing is open.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: open, and the app named it to nobody else.
        let line = Self(unsafe { UnixStream::from_raw_fd(fd) });
        // What the app's `main` opened here, had it closed the line, is no socket.
        line.0.local_addr()?;
        #[cfg(target_os = "macos")]
        line.refuse_sigpipe()?;
        Ok(line)
    }

    #[cfg(target_os = "macos")]
    fn refuse_sigpipe(&self) -> io::Result<()> {
        let on: libc::c_int = 1;
        // SAFETY: reads one int from this stack.
        let set = unsafe {
            libc::setsockopt(
                self.0.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&raw const on).cast(),
                size_of_val(&on) as libc::socklen_t,
            )
        };
        if set < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

impl Theirs {
    /// Names this end to the process `command` starts, which alone inherits it.
    pub fn hand_over(&self, command: &mut Command) {
        let fd = self.0.as_raw_fd();
        command.arg(fd.to_string());
        // SAFETY: one system call, which is safe between a fork and an exec. It changes the
        // child's descriptor and leaves the app's to close on exec.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
            })
        };
    }
}

/// In an app that closed its standard descriptors a new one takes their numbers, where the app
/// prints to and a child process gets its own.
fn above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    if fd.as_raw_fd() > 2 {
        return Ok(fd);
    }
    // SAFETY: takes no pointer.
    let copy = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the copy was just made and belongs to nobody else.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

impl Read for &Line {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.0).read(buf)
    }
}

impl Write for &Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: reads `buf` alone.
        let sent = unsafe { libc::send(self.0.as_raw_fd(), buf.as_ptr().cast(), buf.len(), SEND) };
        if sent < 0 { Err(io::Error::last_os_error()) } else { Ok(sent as usize) }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether `app` is no longer the process that started this one, which is then its orphan.
pub fn is_orphan_of(app: u32) -> bool {
    // SAFETY: getppid has no preconditions.
    unsafe { libc::getppid() as u32 != app }
}

/// Waits for the app's end by looking for it.
pub fn look_for_exit(app: u32) {
    while !is_orphan_of(app) {
        std::thread::sleep(LOOK);
    }
}
