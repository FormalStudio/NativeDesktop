//! Work on files nobody vouches for, in a process of its own: pictures, a PDF, a font, an
//! archive, a song's tags. The helper is the app's own executable started with [`ARG`], as the
//! crash handler is. It is given a file as an open descriptor or as bytes and gives back plain
//! data, which the app checks. It has a limit on its memory and a deadline for each question, and
//! one that crashes, runs out of either or is no longer wanted is killed. The app hears an error
//! and nothing else.
//!
//! # The sandbox
//!
//! A helper starts with a few of the app's environment variables, in the root directory, holding
//! none of the app's descriptors. It loads the libraries its service needs, closes what it holds open, confines
//! itself, and only then reads its first question:
//!
//! | | What holds it |
//! | --- | --- |
//! | Linux | seccomp: a list of the calls that decoding takes, with no way to open a file, connect, start a program or map code; Landlock with no rights at all, where the kernel has it; no new privileges; killed with the app |
//! | macOS | a sandbox profile that reads the system's own frameworks and nothing else |
//! | Windows | an AppContainer without capabilities, or a restricted token of low integrity where that does not start ([`is_weak`]), in a job for one process |
//!
//! One that cannot confine itself does not serve.
//!
//! # Use
//!
//! A service is registered by name ([`register`]) before [`enter`]: in a helper it serves until its
//! input ends and exits, in the app it notes that this executable can be started as one.
//! `nd::Application::new` calls it in a helper and `nd::Application::run` in the app.
//!
//! An executable that never calls [`enter`] (a test, a tool) runs its services on a thread, with
//! the deadline and nothing else; a thread past its deadline is let go of and runs on until its
//! work ends. A page on the web has neither processes nor threads: the service runs where it is
//! asked, inside the browser's own sandbox.

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(not(target_arch = "wasm32"))]
mod link;
#[cfg(not(target_arch = "wasm32"))]
mod pool;
#[cfg(not(target_arch = "wasm32"))]
mod process;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod sandbox;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod sandbox;
#[cfg(unix)]
#[path = "unix.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows.rs"]
mod sys;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
pub use link::Helper;
#[cfg(not(target_arch = "wasm32"))]
pub use pool::Pool;
#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
pub use process::set_program;
#[cfg(unix)]
pub use sys::give;
#[cfg(target_arch = "wasm32")]
pub use web::{Helper, Pool};

/// The first argument of a helper: `<exe> --nd-helper <service> <memory limit in bytes>`.
pub const ARG: &str = "--nd-helper";

/// The error of a question that was not answered by its deadline.
pub const TOO_LONG: &str = "this file takes too long to read";
/// The error of a question whose helper ended before it answered.
pub const ENDED: &str = "the helper ended on this file";
/// The same of a helper that had been at the question for [`SOON`] or longer.
pub const ENDED_LATE: &str = "the helper ended on this file after a while";
/// The error of a question that was not asked, since another one's had ended the helper.
pub const GONE: &str = "the helper was gone before this file";
/// A helper lost sooner than this may have been lost to something else than the file.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SOON: Duration = Duration::from_secs(1);

/// How the error of a question starts for which no helper came up.
pub const NOT_STARTED: &str = "the helper did not start";

/// Whether `error` says that the helper was lost before the question or soon after it. That may be
/// the file's doing or not, so a new helper may do better.
pub fn is_lost(error: &str) -> bool {
    error == ENDED || error == GONE || error.starts_with(NOT_STARTED)
}

/// Whether `error` is of a file that kept a helper busy to no end, which another would cost as much.
pub fn is_slow(error: &str) -> bool {
    error == TOO_LONG || error == ENDED_LATE
}

/// Longer than any error a reader gives.
const LONGEST_ERROR: usize = 300;
#[cfg(not(target_arch = "wasm32"))]
const LARGEST_QUESTION: Bounds = Bounds { deadline: Duration::ZERO, head: 16 << 20, body: 2 << 30 };

/// A question to a service or its answer: a small serialized head and raw bytes after it. A
/// question may bring a file along, which the helper can read and nothing more.
#[derive(Debug, Default)]
pub struct Message {
    head: Vec<u8>,
    pub body: Vec<u8>,
    pub file: Option<File>,
    /// How much of `file` is meant, however long it is by now: for [`FromStart::new`].
    pub length: u64,
}

impl Message {
    pub fn new(head: &impl Serialize, body: Vec<u8>) -> Self {
        Self { head: serde_json::to_vec(head).unwrap_or_default(), body, file: None, length: 0 }
    }

    /// A question about the first `length` bytes of `file`.
    pub fn with_file(head: &impl Serialize, file: File, length: u64) -> Self {
        Self { file: Some(file), length, ..Self::new(head, Vec::new()) }
    }

    pub fn head<T: DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.head).map_err(|e| format!("the helper's message: {e}"))
    }
}

/// What an answer may take: anything past it is not read, and the helper that sent it is ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    /// How long the question may take, once there is a helper for it.
    pub deadline: Duration,
    /// The most bytes of the answer's head and body.
    pub head: u64,
    pub body: u64,
}

/// The sizes a message starts with, and what else it says of itself.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Frame {
    failed: bool,
    has_file: bool,
    head: u64,
    body: u64,
    length: u64,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
impl Frame {
    const SIZE: usize = 25;

    fn of(message: &Message, failed: bool) -> Self {
        let (head, body) = (message.head.len() as u64, message.body.len() as u64);
        Self { failed, has_file: message.file.is_some(), head, body, length: message.length }
    }

    fn bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0; Self::SIZE];
        out[0] = u8::from(self.failed) | u8::from(self.has_file) << 1;
        out[1..9].copy_from_slice(&self.head.to_le_bytes());
        out[9..17].copy_from_slice(&self.body.to_le_bytes());
        out[17..].copy_from_slice(&self.length.to_le_bytes());
        out
    }

    /// Reads what follows `first`, the byte a message starts with.
    fn read(first: u8, from: &mut impl Read, most: &Bounds) -> io::Result<Self> {
        let mut rest = [0; Self::SIZE - 1];
        from.read_exact(&mut rest)?;
        let [head, body, length] =
            [0, 8, 16].map(|at| rest[at..at + 8].iter().rev().fold(0, |sum, b| sum << 8 | u64::from(*b)));
        let frame = Self { failed: first & 1 != 0, has_file: first & 2 != 0, head, body, length };
        if frame.head > most.head || frame.body > most.body {
            return Err(io::Error::other("a message past its bounds"));
        }
        Ok(frame)
    }

    fn message(&self, from: &mut impl Read) -> io::Result<Message> {
        // Grown as it comes: the lengths are the other side's word.
        let mut take = |n: u64| -> io::Result<Vec<u8>> {
            let mut out = Vec::new();
            if from.by_ref().take(n).read_to_end(&mut out)? as u64 != n {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            Ok(out)
        };
        Ok(Message { head: take(self.head)?, body: take(self.body)?, file: None, length: self.length })
    }
}

/// Answers one question after another for as long as its helper lives, with what it keeps
/// between them.
pub type Serve = Box<dyn FnMut(Message) -> Result<Message, String> + Send>;
/// Makes the [`Serve`] of a new helper. It runs before the helper is confined, and is the last
/// that can load a library or read a file by its name.
pub type Service = fn() -> Serve;

static SERVICES: Mutex<BTreeMap<&'static str, Service>> = Mutex::new(BTreeMap::new());

fn services() -> MutexGuard<'static, BTreeMap<&'static str, Service>> {
    SERVICES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Names a service [`Helper::start`] can start. Before [`enter`].
pub fn register(name: &'static str, service: Service) {
    services().insert(name, service);
}

/// Whether this process was started as a helper.
pub fn is_helper() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos", windows)) && std::env::args_os().nth(1).is_some_and(|a| a == ARG)
}

/// Serves and exits in a process started as a helper; elsewhere notes that this executable can
/// be started as one. Before anything else in the app's process: what ran earlier has run in the
/// helper as well, which finds neither the user's directories nor the app's in its environment. A
/// thread that was started earlier runs on in the sandbox without its files, and may end the helper.
pub fn enter() {
    #[cfg(not(target_arch = "wasm32"))]
    process::enter();
}

/// Whether this is a helper that the network is open to, which only Windows has and only where it
/// starts no AppContainer. It leaves files to readers written in Rust.
pub fn is_weak() -> bool {
    #[cfg(windows)]
    return sys::is_weak();
    #[cfg(not(windows))]
    false
}

/// Opens `path` to read when it is a plain file. What it leads to is looked at once it is open,
/// so it is the same file that is read, and a named pipe does not hold the caller up.
#[cfg(not(target_arch = "wasm32"))]
pub fn open(path: impl AsRef<std::path::Path>) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK | libc::O_NOCTTY);
    let file = options.open(path)?;
    if file.metadata()?.is_file() { Ok(file) } else { Err(io::Error::other("not a plain file")) }
}

/// Reads the first `length` bytes of `file` with a position of its own. A file that was handed over has
/// one position in every process that holds it, and several may read it at once. One that is written on
/// meanwhile ends where it did when its length was looked at.
#[derive(Debug)]
pub struct FromStart<F> {
    file: F,
    length: u64,
    at: u64,
}

impl<F: Borrow<File>> FromStart<F> {
    pub fn new(file: F, length: u64) -> Self {
        Self { file, length, at: 0 }
    }
}

impl<F: Borrow<File>> Read for FromStart<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let file: &File = self.file.borrow();
        let left = usize::try_from(self.length.saturating_sub(self.at)).unwrap_or(usize::MAX);
        let most = buf.len().min(left);
        let buf = &mut buf[..most];
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(file, buf, self.at)?;
        #[cfg(windows)]
        let read = std::os::windows::fs::FileExt::seek_read(file, buf, self.at)?;
        #[cfg(not(any(unix, windows)))]
        let read = { file }.seek(SeekFrom::Start(self.at)).and_then(|_| { file }.read(buf))?;
        self.at += read as u64;
        Ok(read)
    }
}

impl<F: Borrow<File>> Seek for FromStart<F> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (from, by) = match to {
            SeekFrom::Start(to) => (to, 0),
            SeekFrom::Current(by) => (self.at, by),
            // Nobody reads from the position this leaves in the file.
            SeekFrom::End(by) => (self.file.borrow().seek(SeekFrom::End(0))?.min(self.length), by),
        };
        self.at = from.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

fn answer(serve: &mut Serve, question: Message) -> Result<Message, String> {
    catch_unwind(AssertUnwindSafe(|| serve(question))).unwrap_or_else(|_| Err("the reader failed on this file".into()))
}

/// An error as it came from a helper, for a person to read.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn said(error: &[u8]) -> String {
    let text = String::from_utf8_lossy(&error[..error.len().min(LONGEST_ERROR * 4)]);
    text.chars().filter(|c| !c.is_control()).take(LONGEST_ERROR).collect()
}
