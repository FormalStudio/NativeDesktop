use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use super::{LOOK, left_after};

/// How often a helper that the system tells nothing of its app looks for it.
const LOOK_FOR_APP: Duration = Duration::from_secs(5);

/// A dead peer is an error to who writes, not a `SIGPIPE`, whose default action ends the process.
#[cfg(target_os = "linux")]
const SEND: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(target_os = "macos")]
const SEND: libc::c_int = 0;

/// From the kernel's `asm-generic/fcntl.h`: the libc crate has it for other systems alone.
#[cfg(target_os = "linux")]
const F_SETSIG: libc::c_int = 10;

/// One end of the socket between the app and its helper.
pub struct Line {
    socket: UnixStream,
    identity: Identity,
}

/// What `fstat` tells of a descriptor that no other open socket shares, on macOS among the Unix
/// ones: the device, the inode and whether it is a socket at all.
type Identity = (libc::dev_t, libc::ino_t, bool);

/// The app's end for one request, in a signal handler: what it does is system calls that neither
/// block for longer than `left` nor allocate.
pub struct Held {
    fd: RawFd,
    is_copy: bool,
    is_watched: bool,
    left: Duration,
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

    /// Tells the app that this helper is ready, and goes on over a line of its own. A process that the
    /// app's `main` started in the helper has the one before, and would keep it from ending with the
    /// helper.
    #[cfg(target_os = "linux")]
    pub fn say_ready(self) -> io::Result<Self> {
        let (line, theirs) = Self::pair()?;
        let theirs = theirs.0.as_raw_fd();
        pass(|message| {
            // SAFETY: `pass` made room for one descriptor.
            unsafe {
                let part = libc::CMSG_FIRSTHDR(message);
                (*part).cmsg_level = libc::SOL_SOCKET;
                (*part).cmsg_type = libc::SCM_RIGHTS;
                (*part).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
                libc::CMSG_DATA(part).cast::<RawFd>().write_unaligned(theirs);
                libc::sendmsg(self.socket.as_raw_fd(), message, SEND)
            }
        })?;
        Ok(line)
    }

    /// Waits for the helper's [`Line::say_ready`] and returns the line it goes on over.
    #[cfg(target_os = "linux")]
    pub fn until_ready(self) -> io::Result<Self> {
        let mut theirs = None;
        let said = pass(|message| {
            // SAFETY: `message` holds what the call filled in, a descriptor of this process now.
            unsafe {
                let said = libc::recvmsg(self.socket.as_raw_fd(), message, libc::MSG_CMSG_CLOEXEC);
                let part = libc::CMSG_FIRSTHDR(message);
                if said > 0 && !part.is_null() && (*part).cmsg_type == libc::SCM_RIGHTS {
                    theirs = Some(OwnedFd::from_raw_fd(libc::CMSG_DATA(part).cast::<RawFd>().read_unaligned()));
                }
                said
            }
        })?;
        if said == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let theirs = above_stdio(theirs.ok_or(io::ErrorKind::InvalidData)?)?;
        Self::new(theirs.into())
    }

    /// Goes on over the same line. macOS may drop a socket on its way to another process, and a dump
    /// there does not stop the app, which gives a helper up by itself.
    #[cfg(target_os = "macos")]
    pub fn say_ready(self) -> io::Result<Self> {
        (&self).write_all(&[1])?;
        Ok(self)
    }

    #[cfg(target_os = "macos")]
    pub fn until_ready(self) -> io::Result<Self> {
        (&self).read_exact(&mut [0])?;
        Ok(self)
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
        let held = Held { fd: if is_copy { copy } else { fd }, is_copy, is_watched: false, left: limit };
        if identity(held.fd)? != self.identity {
            return Err(io::ErrorKind::NotConnected.into());
        }
        // `poll` calls a socket ready that has room for less than there is to send, and macOS takes
        // no `MSG_DONTWAIT` for that. The helper's end keeps blocking.
        // SAFETY: takes no pointer.
        if unsafe { libc::fcntl(held.fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        #[cfg(target_os = "linux")]
        let held = held.watch();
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

/// Has `call` move one byte with room for a descriptor beside it, again when a signal came first.
#[cfg(target_os = "linux")]
fn pass(mut call: impl FnMut(&mut libc::msghdr) -> isize) -> io::Result<usize> {
    loop {
        let mut byte = [1u8];
        let mut bytes = libc::iovec { iov_base: byte.as_mut_ptr().cast(), iov_len: byte.len() };
        // The kernel's headers in it have the alignment of a `usize`.
        let mut beside = [0usize; 8];
        // SAFETY: takes no pointer.
        let room = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) };
        assert!(room as usize <= size_of_val(&beside));
        // SAFETY: all zeros is an empty message.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut bytes;
        message.msg_iovlen = 1;
        message.msg_control = beside.as_mut_ptr().cast();
        message.msg_controllen = room as _;
        let moved = call(&mut message);
        if moved >= 0 {
            return Ok(moved as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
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
    /// Has the kernel send this process a `SIGCONT` when the line ends, which it does with the last
    /// process that holds the other end: the helper, or the child of it that writes the dump. That
    /// child stops the app with a `SIGSTOP`, and with one more for each thread it traces. The death of
    /// a tracer lets its threads go but ends no such stop, and this process cannot run to end it.
    ///
    /// A process that is not stopped ignores the signal, which an answer sends as well.
    #[cfg(target_os = "linux")]
    fn watch(mut self) -> Self {
        // SAFETY: takes no pointer. Without the first call the signal would be `SIGIO`, which ends the
        // process.
        self.is_watched = unsafe {
            libc::fcntl(self.fd, F_SETSIG, libc::SIGCONT) >= 0
                && libc::fcntl(self.fd, libc::F_SETOWN, libc::getpid()) >= 0
                && libc::fcntl(self.fd, libc::F_SETFL, libc::O_NONBLOCK | libc::O_ASYNC) >= 0
        };
        self
    }

    /// Waits until the socket is ready for `events`. When the time is up the line ends for good: an
    /// answer that came later would be taken for the next request's.
    fn wait(&mut self, events: libc::c_short) -> io::Result<()> {
        let mut poll = libc::pollfd { fd: self.fd, events, revents: 0 };
        loop {
            let start = Instant::now();
            // SAFETY: one pollfd on this stack.
            let ready = unsafe { libc::poll(&mut poll, 1, self.left.min(LOOK).as_millis() as libc::c_int) };
            self.left = left_after(self.left, start);
            if ready > 0 {
                return Ok(());
            }
            if ready == 0 && !self.left.is_zero() {
                continue;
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
    fn once(&mut self, events: libc::c_short, call: impl Fn(RawFd) -> isize) -> io::Result<usize> {
        loop {
            self.wait(events)?;
            let moved = call(self.fd);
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
        self.once(libc::POLLIN, |fd| unsafe { libc::recv(fd, to.cast(), len, 0) })
    }
}

impl Write for Held {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: reads `buf` alone.
        self.once(libc::POLLOUT, |fd| unsafe { libc::send(fd, buf.as_ptr().cast(), buf.len(), SEND) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.is_watched {
            // SAFETY: takes no pointer. The flags are those of the line, which outlives the copy.
            unsafe { libc::fcntl(self.fd, libc::F_SETFL, libc::O_NONBLOCK) };
        }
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
        std::thread::sleep(LOOK_FOR_APP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> (Line, UnixStream) {
        let (line, theirs) = Line::pair().expect("a line");
        let theirs = UnixStream::from(theirs.0);
        theirs.set_read_timeout(Some(Duration::from_secs(5))).expect("a limit");
        (line, theirs)
    }

    #[test]
    fn a_request_stays_on_the_line_when_its_number_changes_hands() {
        let (line, mut theirs) = line();
        let (stranger, mut heard) = UnixStream::pair().expect("sockets");
        let mut held = line.hold(Duration::from_secs(5)).expect("the line");
        // SAFETY: takes no pointer, and both are open.
        assert!(unsafe { libc::dup2(stranger.as_raw_fd(), line.socket.as_raw_fd()) } >= 0);
        held.write_all(b"a").expect("room");
        let mut said = [0];
        theirs.read_exact(&mut said).expect("the request");
        assert_eq!(&said, b"a");
        drop((line, stranger));
        let mut said = Vec::new();
        heard.read_to_end(&mut said).expect("the stranger's end");
        assert_eq!(said, b"");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_process_inherits_the_line_a_ready_helper_goes_on_over() {
        let (line, theirs) = Line::pair().expect("a line");
        let helper = Line::new(theirs.0.into()).expect("the helper's end");
        let theirs = helper.say_ready().expect("ready");
        let ours = line.until_ready().expect("the new line");
        for end in [&ours, &theirs] {
            // SAFETY: takes no pointer.
            let flags = unsafe { libc::fcntl(end.socket.as_raw_fd(), libc::F_GETFD) };
            assert_eq!(flags, libc::FD_CLOEXEC);
        }
    }

    #[test]
    fn a_request_nobody_takes_ends_at_its_limit() {
        let (line, _theirs) = line();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut held = line.hold(Duration::from_millis(200)).expect("the line");
            let _ = tell.send(held.write_all(&vec![0; 8 << 20]).map_err(|e| e.kind()));
        });
        assert_eq!(told.recv_timeout(Duration::from_secs(10)), Ok(Err(io::ErrorKind::TimedOut)));
    }
}
