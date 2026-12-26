use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

/// How often a helper that the system tells nothing of its app looks for it.
const LOOK: Duration = Duration::from_secs(5);

/// A dead peer is an error to who writes, not a `SIGPIPE`, whose default action ends the process.
#[cfg(target_os = "linux")]
const SEND: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(target_os = "macos")]
const SEND: libc::c_int = 0;

/// One end of the socket between the app and its helper.
pub struct Line {
    socket: UnixStream,
    identity: Identity,
}

/// What `fstat` tells of a descriptor that no other open socket shares, on macOS among the Unix
/// ones: the device, the inode and whether it is a socket at all.
type Identity = (libc::dev_t, libc::ino_t, bool);

/// The app's end for one request, in a signal handler: what it does is system calls that neither
/// block for longer than `until` nor allocate.
pub struct Held {
    fd: RawFd,
    is_copy: bool,
    until: Instant,
}

/// The helper's end, in the app.
pub struct Theirs(OwnedFd);

impl Line {
    pub fn pair() -> io::Result<(Self, Theirs)> {
        let (ours, theirs) = UnixStream::pair()?;
        let line = Self::new(above_stdio(ours.into())?.into())?;
        #[cfg(target_os = "macos")]
        line.refuse_sigpipe()?;
        Ok((line, Theirs(above_stdio(theirs.into())?)))
    }

    /// The end that [`Theirs::hand_over`] named to this process.
    pub fn take(name: &OsStr, _app: u32) -> io::Result<Self> {
        let (fd, inode) = name.to_str().and_then(|n| n.split_once(':')).ok_or(io::ErrorKind::InvalidInput)?;
        let fd: RawFd = fd.parse().map_err(io::Error::other)?;
        // The app's `main` ran before this and may have closed the line, and opened something else.
        let (_, found, is_socket) = identity(fd)?;
        if !is_socket || found.to_string() != inode {
            return Err(io::ErrorKind::NotConnected.into());
        }
        // SAFETY: takes no pointer, and fails where nothing is open.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: open, and the app named it to nobody else.
        let line = Self::new(unsafe { UnixStream::from_raw_fd(fd) })?;
        #[cfg(target_os = "macos")]
        line.refuse_sigpipe()?;
        Ok(line)
    }

    fn new(socket: UnixStream) -> io::Result<Self> {
        Ok(Self { identity: identity(socket.as_raw_fd())?, socket })
    }

    /// This end for a request that has to be over in `limit`. An error when the app closed it, also
    /// when the number is something else's by now. The copy keeps it that way until the request is
    /// over, whatever the app's other threads close.
    pub fn hold(&self, limit: Duration) -> io::Result<Held> {
        let fd = self.socket.as_raw_fd();
        // SAFETY: takes no pointer.
        let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        // An app that has no descriptor to spare can still use the one there is.
        let is_copy = copy >= 0;
        let held = Held { fd: if is_copy { copy } else { fd }, is_copy, until: Instant::now() + limit };
        if identity(held.fd)? != self.identity {
            return Err(io::ErrorKind::NotConnected.into());
        }
        Ok(held)
    }

    #[cfg(target_os = "macos")]
    fn refuse_sigpipe(&self) -> io::Result<()> {
        let on: libc::c_int = 1;
        // SAFETY: reads one int from this stack.
        let set = unsafe {
            libc::setsockopt(
                self.socket.as_raw_fd(),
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
    pub fn hand_over(&self, command: &mut Command) -> io::Result<()> {
        let fd = self.0.as_raw_fd();
        command.arg(format!("{fd}:{}", identity(fd)?.1));
        // SAFETY: one system call, which is safe between a fork and an exec. It changes the
        // child's descriptor and leaves the app's to close on exec.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
            })
        };
        Ok(())
    }
}

fn identity(fd: RawFd) -> io::Result<Identity> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fills `stat`, which is read only once that worked.
    unsafe {
        if libc::fstat(fd, stat.as_mut_ptr()) < 0 {
            return Err(io::Error::last_os_error());
        }
        let stat = stat.assume_init();
        Ok((stat.st_dev, stat.st_ino, stat.st_mode & libc::S_IFMT == libc::S_IFSOCK))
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
        (&self.socket).read(buf)
    }
}

impl Write for &Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: reads `buf` alone.
        let sent = unsafe { libc::send(self.socket.as_raw_fd(), buf.as_ptr().cast(), buf.len(), SEND) };
        if sent < 0 { Err(io::Error::last_os_error()) } else { Ok(sent as usize) }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Held {
    /// Waits until the socket is ready for `events`. When the time is up the line ends for good: an
    /// answer that came later would be taken for the next request's.
    fn wait(&self, events: libc::c_short) -> io::Result<()> {
        let mut poll = libc::pollfd { fd: self.fd, events, revents: 0 };
        loop {
            let left = self.until.saturating_duration_since(Instant::now()).as_millis();
            // SAFETY: one pollfd on this stack.
            let ready = unsafe { libc::poll(&mut poll, 1, left.min(libc::c_int::MAX as u128) as libc::c_int) };
            if ready > 0 {
                return Ok(());
            }
            if ready == 0 {
                // SAFETY: takes no pointer.
                unsafe { libc::shutdown(self.fd, libc::SHUT_RDWR) };
                return Err(io::ErrorKind::TimedOut.into());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// What `call` moved, called again for as long as the socket is not ready after all.
    fn once(&self, events: libc::c_short, call: impl Fn() -> isize) -> io::Result<usize> {
        loop {
            self.wait(events)?;
            let moved = call();
            if moved >= 0 {
                return Ok(moved as usize);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::WouldBlock {
                return Err(error);
            }
        }
    }
}

impl Read for Held {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (to, len) = (buf.as_mut_ptr(), buf.len());
        // SAFETY: fills `buf` alone.
        self.once(libc::POLLIN, || unsafe { libc::recv(self.fd, to.cast(), len, libc::MSG_DONTWAIT) })
    }
}

impl Write for Held {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let flags = SEND | libc::MSG_DONTWAIT;
        // SAFETY: reads `buf` alone.
        self.once(libc::POLLOUT, || unsafe { libc::send(self.fd, buf.as_ptr().cast(), buf.len(), flags) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.is_copy {
            // SAFETY: takes no pointer, and the copy is this one's own.
            unsafe { libc::close(self.fd) };
        }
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
