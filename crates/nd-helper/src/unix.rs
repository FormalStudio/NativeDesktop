//! Starting a helper and talking to it on Linux and macOS. Questions go over a socket, which a
//! file can go along with, answers come back over a pipe.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, IoSlice, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::{Bounds, Frame, Message, sandbox};

pub(crate) type Input = UnixStream;
pub(crate) type Output = ChildStdout;

/// Seconds of processor time for one question, in case nobody keeps the deadline. Threads add
/// up, so it is well past any deadline.
const PROCESSOR: libc::rlim_t = 120;
/// The usual limit of a stack.
const STACK: libc::rlim_t = 8 << 20;
/// The variables of the app's environment that a helper is given: how the libraries beside an
/// app are found, and the language of a message.
const KEPT: [&str; 4] = ["LANG", "LC_ALL", "LC_CTYPE", "LD_LIBRARY_PATH"];

static GIVEN: Mutex<BTreeMap<&str, Vec<(&str, OsString)>>> = Mutex::new(BTreeMap::new());

/// Has the helpers of `service` that start from now on run with `variables` as well, which other
/// services' do not get.
pub fn give(service: &'static str, variables: Vec<(&'static str, OsString)>) {
    GIVEN.lock().unwrap_or_else(|e| e.into_inner()).insert(service, variables);
}

fn given(service: &str) -> Vec<(&'static str, OsString)> {
    GIVEN.lock().unwrap_or_else(|e| e.into_inner()).get(service).cloned().unwrap_or_default()
}

pub(crate) struct Child {
    id: u32,
    /// Gone once it was waited for, when its number may be another process's.
    running: Mutex<Option<std::process::Child>>,
}

pub(crate) fn spawn(
    program: &Path,
    args: [&str; 3],
    _memory: u64,
    is_confined: impl Fn(&Arc<Child>, &mut Output) -> bool,
) -> Result<(Arc<Child>, Input, Output), String> {
    let failed = |e: io::Error| format!("no helper: {e}");
    let (input, theirs) = UnixStream::pair().map_err(failed)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .arg0("nd-helper")
        .env_clear()
        .envs(KEPT.iter().filter_map(|name| Some((name, std::env::var_os(name)?))))
        .envs(given(args[1]))
        .current_dir("/")
        // A group of its own: the terminal's interrupt is for the app.
        .process_group(0)
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let app = std::process::id();
    // SAFETY: it makes system calls only, which are safe between a fork and an exec.
    unsafe { command.pre_exec(move || sandbox::before_exec(app)) };
    let mut running = command.spawn().map_err(failed)?;
    // The command holds the helper's end of the socket.
    drop(command);
    let output = running.stdout.take();
    let child = Arc::new(Child { id: running.id(), running: Mutex::new(Some(running)) });
    let mut output = output.ok_or("no line to the helper")?;
    sandbox::widen(output.as_raw_fd());
    if !is_confined(&child, &mut output) {
        child.kill();
        child.wait();
        return Err("the helper could not be confined".to_owned());
    }
    Ok((child, input, output))
}

impl Child {
    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    fn running(&self) -> MutexGuard<'_, Option<std::process::Child>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn kill(&self) {
        // Under the lock, so its number is not another process's by now.
        if let Some(child) = self.running().as_mut() {
            // SAFETY: the leader is our child and not waited for yet, so the group is its own.
            unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
            let _ = child.kill();
        }
    }

    pub(crate) fn wait(&self) {
        // Until it has ended and before its number is free, without the lock a kill needs.
        loop {
            // SAFETY: fills a struct on this stack.
            let waited = unsafe {
                let mut about: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PID, self.id as libc::id_t, &mut about, libc::WEXITED | libc::WNOWAIT)
            };
            if waited == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        if let Some(mut child) = self.running().take() {
            let _ = child.wait();
        }
    }
}

/// The control message that carries one descriptor.
#[repr(C)]
struct Carried {
    header: libc::cmsghdr,
    file: RawFd,
}

const LENGTH: u32 = size_of::<RawFd>() as u32;

pub(crate) fn send(to: &mut Input, message: &Message) -> io::Result<()> {
    let frame = Frame::of(message, false).bytes();
    // The descriptor travels with the first byte, which goes alone.
    let mut first = IoSlice::new(&frame[..1]);
    // SAFETY: zero is a valid value of both structs, and the pointers in them are to locals that
    // outlive the call.
    let sent = unsafe {
        let mut control: Carried = std::mem::zeroed();
        let mut packet: libc::msghdr = std::mem::zeroed();
        packet.msg_iov = std::ptr::from_mut(&mut first).cast();
        packet.msg_iovlen = 1;
        if let Some(file) = &message.file {
            packet.msg_control = std::ptr::from_mut(&mut control).cast();
            packet.msg_controllen = libc::CMSG_SPACE(LENGTH) as _;
            control.header.cmsg_level = libc::SOL_SOCKET;
            control.header.cmsg_type = libc::SCM_RIGHTS;
            control.header.cmsg_len = libc::CMSG_LEN(LENGTH) as _;
            libc::CMSG_DATA(&control.header).cast::<RawFd>().write_unaligned(file.as_raw_fd());
        }
        loop {
            let sent = libc::sendmsg(to.as_raw_fd(), &packet, 0);
            if sent >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break sent;
            }
        }
    };
    if sent != 1 {
        return Err(io::Error::last_os_error());
    }
    let mut to = BufWriter::new(to);
    to.write_all(&frame[1..])?;
    to.write_all(&message.head)?;
    to.write_all(&message.body)?;
    to.flush()
}

/// The next question, `None` at the end. The line is read as a file, whose calls a confined
/// helper has: a socket is read with those of the network.
pub(crate) fn receive(from: &mut File, most: &Bounds) -> io::Result<Option<Message>> {
    let mut first = 0u8;
    // SAFETY: as in `send`. A descriptor that came is ours alone.
    let file = unsafe {
        let mut control: Carried = std::mem::zeroed();
        let mut part = libc::iovec { iov_base: std::ptr::from_mut(&mut first).cast(), iov_len: 1 };
        let mut packet: libc::msghdr = std::mem::zeroed();
        packet.msg_iov = &mut part;
        packet.msg_iovlen = 1;
        packet.msg_control = std::ptr::from_mut(&mut control).cast();
        packet.msg_controllen = libc::CMSG_SPACE(LENGTH) as _;
        match libc::recvmsg(from.as_raw_fd(), &mut packet, 0) {
            0 => return Ok(None),
            1 => {}
            _ => return Err(io::Error::last_os_error()),
        }
        let came = packet.msg_controllen as usize >= libc::CMSG_LEN(LENGTH) as usize
            && control.header.cmsg_type == libc::SCM_RIGHTS;
        came.then(|| File::from_raw_fd(libc::CMSG_DATA(&control.header).cast::<RawFd>().read_unaligned()))
    };
    let frame = Frame::read(first, from, most)?;
    if frame.has_file != file.is_some() {
        return Err(io::Error::other("a message without its file"));
    }
    Ok(Some(Message { file, ..frame.message(from)? }))
}

/// The helper's ends of its lines, with whatever a library prints sent elsewhere.
pub(crate) fn take_lines() -> io::Result<(File, File)> {
    let own = |fd: RawFd| -> io::Result<RawFd> {
        // SAFETY: descriptors 0 to 2 are open in a helper.
        let line = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        // SAFETY: as above.
        if line < 0 || unsafe { libc::dup2(2, fd) } < 0 { Err(io::Error::last_os_error()) } else { Ok(line) }
    };
    let (input, output) = (own(0)?, own(1)?);
    // SAFETY: both are copies made above, owned from here on.
    unsafe { Ok((File::from_raw_fd(input), File::from_raw_fd(output))) }
}

fn limit(what: Resource, most: libc::rlim_t) {
    let limit = libc::rlimit { rlim_cur: most, rlim_max: most };
    // SAFETY: lowers this process's own limits.
    unsafe { libc::setrlimit(what, &limit) };
}

#[cfg(target_os = "linux")]
type Resource = libc::__rlimit_resource_t;
#[cfg(not(target_os = "linux"))]
type Resource = libc::c_int;

pub(crate) fn limit_memory(bytes: u64) {
    // Private memory: what is allocated, without the files an executable maps.
    limit(libc::RLIMIT_DATA, bytes as libc::rlim_t);
    limit(libc::RLIMIT_CORE, 0);
    // The first thread's stack is not among it, and an app may have been started without a limit.
    // SAFETY: fills a struct on this stack and lowers this process's own limit.
    unsafe {
        let mut stack: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_STACK, &mut stack);
        limit(libc::RLIMIT_STACK, stack.rlim_cur.min(STACK));
    }
    sandbox::watch(bytes);
}

pub(crate) fn limit_time() {
    // SAFETY: the calls fill or read a struct on this stack.
    unsafe {
        let mut used: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut used);
        let spent = (used.ru_utime.tv_sec + used.ru_stime.tv_sec) as libc::rlim_t;
        let mut limit: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_CPU, &mut limit);
        limit.rlim_cur = (spent + PROCESSOR).min(limit.rlim_max);
        libc::setrlimit(libc::RLIMIT_CPU, &limit);
    }
}

/// Keeps of the open descriptors the helper's two lines and where a library prints to: what the
/// app opened before it knew that it is a helper stays out of reach.
pub(crate) fn confine(input: &File, output: &File) -> Result<(), String> {
    let (one, other) = (input.as_raw_fd(), output.as_raw_fd());
    let (first, second) = (one.min(other), one.max(other));
    sandbox::close(3, first - 1);
    sandbox::close(first + 1, second - 1);
    sandbox::close(second + 1, RawFd::MAX);
    limit(libc::RLIMIT_FSIZE, 0);
    sandbox::confine()
}
