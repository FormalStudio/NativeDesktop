//! Native crash capture: the app re-launches itself as a helper (`<exe> --nd-crash-handler <app's
//! pid> <line> <diagnostics dir>`) and installs crash-handler's exception port, which asks the
//! helper for a dump of the whole process. A crash dumps into a new `-crash` bundle, filled from
//! the snapshot the app last wrote; a panic or a hang asks for a dump into the bundle it already
//! wrote.
//!
//! Requests go over a line of their own, whose end in the helper the arguments name: the helper
//! runs the app's own `main` up to [`crate::init`], which may do as it likes with the standard
//! input and output. A request is the length of a bundle's path (4 bytes, 0 for a crash), the
//! path, and the crash context, which `sys` carries its own way on each system. The helper says
//! one byte once it is ready and one after each request. Between requests both threads of the
//! helper wait in the kernel without a timeout: one for the next request, one for the app's end.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crash_handler::{CrashContext, CrashEventResult, CrashHandler};
use serde_json::json;

use crate::bundle::{self, Kind, Retention, Snapshot};

#[cfg(target_os = "linux")]
#[path = "crash/linux.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "crash/macos.rs"]
mod sys;
#[cfg(windows)]
#[path = "crash/windows.rs"]
mod sys;
#[cfg(unix)]
#[path = "crash/unix.rs"]
mod unix;

use sys::Line;

pub const ARG: &str = "--nd-crash-handler";
pub const SNAPSHOT: &str = ".snapshot.json";
/// How long the helper may take to be ready. What the app's `main` does first may hold it up.
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the helper may be silent after a request, which must not keep a crashed app from
/// ending. It counts while the app runs: a dump on Linux and Windows holds every thread of it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// The most one look for the answer counts for. A longer one was held up by the dump.
const LOOK: Duration = Duration::from_millis(100);
/// Exit status after a native crash was dumped. The process exits itself rather than letting
/// the OS crash reporter take over and show its dialog.
const CRASH_EXIT: i32 = 70;

/// Who asks the helper. crash-handler runs one crash event at a time, so requests never mix.
struct Asker {
    line: Line,
    contexts: sys::Sender,
}

impl Asker {
    /// Asks for a dump into `dir`, or into a new crash bundle, and waits until it is written.
    /// Neither allocates nor frees: it runs in a crashed process.
    fn request(&self, dir: Option<&Path>, cx: &CrashContext) -> io::Result<bool> {
        let dir = dir.map_or(&[][..], |dir| dir.as_os_str().as_encoded_bytes());
        let mut line = self.line.hold(ANSWER_TIMEOUT)?;
        line.write_all(&(dir.len() as u32).to_le_bytes())?;
        line.write_all(dir)?;
        self.contexts.send(&mut line, cx)?;
        let mut dumped = [0];
        line.read_exact(&mut dumped)?;
        Ok(dumped[0] != 0)
    }
}

pub(crate) struct CrashClient {
    handler: CrashHandler,
    /// The bundle a simulated crash is dumped into.
    target: Arc<Mutex<Option<PathBuf>>>,
    /// Serializes setting `target` and the dump into it.
    lock: Mutex<()>,
    _helper: Child,
}

impl CrashClient {
    /// Spawns the helper and waits until it is ready, so callers run it off the main thread.
    pub fn start(diagnostics: &Path) -> io::Result<Self> {
        let app = std::process::id();
        let (line, theirs) = Line::pair()?;
        let mut command = Command::new(std::env::current_exe()?);
        command.arg(ARG).arg(app.to_string());
        theirs.hand_over(&mut command)?;
        command.arg(diagnostics).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut helper = command.spawn()?;
        // The line ends with the helper only once this process holds no copy of its end. Windows
        // needs that copy until the helper is ready.
        #[cfg(unix)]
        drop(theirs);
        let line = match ready(line) {
            Ok(line) => line,
            Err(e) => {
                let _ = helper.kill();
                let _ = helper.wait();
                return Err(e);
            }
        };
        #[cfg(windows)]
        drop(theirs);
        let asker = Asker { line, contexts: sys::Sender::new(app)? };
        let target = Arc::new(Mutex::new(None::<PathBuf>));
        let next = target.clone();
        // SAFETY: the closure runs in a signal handler or on an exception thread, with the
        // process in an unknown state and, on macOS, every other thread suspended, so it neither
        // allocates nor frees: it makes system calls on what is already open. `target` is read
        // for simulated crashes alone, whose caller has let go of its lock.
        let handler = CrashHandler::attach(unsafe {
            crash_handler::make_crash_event(move |cx: &CrashContext| {
                // A forked copy of the app has this handler and the line too. Its crash is not the
                // app's, whose helper goes on: it ends the way it would without a handler.
                if std::process::id() != app {
                    return CrashEventResult::Handled(false);
                }
                if sys::is_real_crash(cx) {
                    if asker.request(None, cx).is_ok() {
                        libc::_exit(CRASH_EXIT);
                    }
                    // Nobody took the crash, so the system gets it.
                    #[cfg(target_os = "macos")]
                    sys::end_by_signal(cx);
                    #[cfg(not(target_os = "macos"))]
                    return CrashEventResult::Handled(false);
                }
                let dir = next.lock().unwrap_or_else(|e| e.into_inner());
                let dumped = dir.as_deref().map(|dir| asker.request(Some(dir), cx));
                CrashEventResult::Handled(matches!(dumped, Some(Ok(true))))
            })
        })
        .map_err(io::Error::other)?;
        Ok(Self { handler, target, lock: Mutex::new(()), _helper: helper })
    }

    /// Writes a minidump of the running process to `<dir>/minidump.dmp`.
    pub fn dump_into(&self, dir: &Path) -> bool {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_owned());
        let dumped = sys::simulate(&self.handler);
        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = None;
        dumped
    }
}

/// What is left of a request's limit after a look for its answer that began at `start`.
fn left_after(left: Duration, start: Instant) -> Duration {
    left.saturating_sub(start.elapsed().min(LOOK))
}

/// The line for the requests, once the helper has said over `line` that it is ready.
fn ready(line: Line) -> io::Result<Line> {
    let (tell, told) = mpsc::channel();
    std::thread::Builder::new().name("nd-crash-ready".into()).spawn(move || {
        let ended = |e| io::Error::other(format!("it ended before it was ready ({e})"));
        let _ = tell.send(line.until_ready().map_err(ended));
    })?;
    told.recv_timeout(READY_TIMEOUT).unwrap_or_else(|_| {
        Err(io::Error::new(io::ErrorKind::TimedOut, format!("not ready after {} s", READY_TIMEOUT.as_secs())))
    })
}

/// The next request's bundle, `None` for a crash. An error is the end of the line.
fn read_target(mut line: &Line) -> io::Result<Option<PathBuf>> {
    let mut len = [0; 4];
    line.read_exact(&mut len)?;
    let mut dir = vec![0; u32::from_le_bytes(len) as usize];
    line.read_exact(&mut dir)?;
    // SAFETY: the bytes are `as_encoded_bytes` of a path in the app, which is this executable.
    Ok((!dir.is_empty()).then(|| unsafe { OsString::from_encoded_bytes_unchecked(dir) }.into()))
}

/// A dump gets its name in `dir` when it is whole, from the process that `write`s it: the helper may
/// be gone by then, and a piece of a dump would pass for one.
fn write_whole(dir: &Path, write: impl FnOnce(&mut File) -> Result<(), String>) -> Result<(), String> {
    let piece = dir.join("minidump.part");
    write(&mut File::create(&piece).map_err(|e| e.to_string())?)?;
    fs::rename(piece, dir.join("minidump.dmp")).map_err(|e| e.to_string())
}

/// Writes `minidump.dmp`, or `minidump-error.txt` when that fails, and the rest of the bundle
/// after a crash.
fn dump(diagnostics: &Path, target: Option<PathBuf>, cx: io::Result<CrashContext>) -> io::Result<bool> {
    let crash = target.is_none();
    let dir = match target {
        Some(dir) => dir,
        None => bundle::create_dir(diagnostics, Kind::Crash)?,
    };
    let written = cx.map_err(|e| e.to_string()).and_then(|cx| sys::write_minidump(cx, &dir));
    if let Err(error) = &written {
        let _ = fs::write(dir.join("minidump-error.txt"), error);
    }
    if crash {
        let snapshot: Snapshot = fs::read(diagnostics.join(SNAPSHOT))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let _ = bundle::write_snapshot(&dir, &snapshot);
        let crash = json!({ "kind": "native", "minidump": written.is_ok(), "error": written.as_ref().err() });
        let _ = fs::write(dir.join("crash.json"), serde_json::to_vec_pretty(&crash).unwrap_or_default());
        let _ = bundle::enforce_retention(diagnostics, Retention::default());
    }
    Ok(written.is_ok())
}

/// The helper's side, run by the re-launched executable. Returns, or exits the process, once the
/// app is gone or has crashed.
pub fn run_helper(app: u32, line: &OsStr, diagnostics: &Path) {
    // A guard gets the number of its helper where a helper gets the directory.
    #[cfg(windows)]
    if line == sys::GUARD {
        return sys::guard(app, diagnostics.as_os_str());
    }
    let Ok(line) = Line::take(line, app) else { return };
    let Ok(mut contexts) = sys::Receiver::new(app) else { return };
    let dumping = Arc::new(Mutex::new(()));
    let busy = dumping.clone();
    // The line also ends with the app, but not while a process the app forked holds a copy of
    // it. Without this thread that end is all there is to go by.
    let _ = std::thread::Builder::new().name("nd-crash-app".into()).spawn(move || {
        if sys::wait_for_exit(app).is_ok() {
            let _busy = busy.lock();
            std::process::exit(0);
        }
    });
    let Ok(line) = line.say_ready() else { return };
    let mut answers = &line;
    while let Ok(target) = read_target(&line) {
        let _busy = dumping.lock();
        let crash = target.is_none();
        let dumped = dump(diagnostics, target, contexts.receive(&line)).unwrap_or(false);
        if answers.write_all(&[u8::from(dumped)]).is_err() || crash {
            return;
        }
    }
}
