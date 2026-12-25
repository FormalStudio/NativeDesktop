//! Native crash capture: the app re-launches itself as a helper (`<exe> --nd-crash-handler <app's
//! pid> <diagnostics dir>`) and installs crash-handler's exception port, which asks the helper for
//! a dump of the whole process. A crash dumps into a new `-crash` bundle, filled from the snapshot
//! the app last wrote; a panic or a hang asks for a dump into the bundle it already wrote.
//!
//! Requests go over the helper's standard input and each is answered with one byte on its
//! standard output. A request is the length of a bundle's path (4 bytes, 0 for a crash), the path,
//! and the crash context, which `sys` carries its own way on each system. Between requests both
//! threads of the helper wait in the kernel without a timeout: one for the next request, one for
//! the app's end.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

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

pub const ARG: &str = "--nd-crash-handler";
pub const SNAPSHOT: &str = ".snapshot.json";
/// What the helper says once it waits for requests. An app that prints before it gets to
/// [`crate::init`] does so in the helper too, so this is looked for among other output.
const READY: &[u8] = b"\0nd-crash-handler ready\0";
/// Exit status after a native crash was dumped. The process exits itself rather than letting
/// the OS crash reporter take over and show its dialog.
const CRASH_EXIT: i32 = 70;

/// The app's end of the line to the helper. crash-handler runs one crash event at a time, so
/// requests never mix.
struct Line {
    requests: PipeWriter,
    answers: PipeReader,
    contexts: sys::Sender,
}

impl Line {
    /// Asks for a dump into `dir`, or into a new crash bundle, and waits until it is written.
    /// Neither allocates nor frees: it runs in a crashed process.
    fn request(&self, dir: Option<&Path>, cx: &CrashContext) -> io::Result<bool> {
        let dir = dir.map_or(&[][..], |dir| dir.as_os_str().as_encoded_bytes());
        let mut requests = &self.requests;
        requests.write_all(&(dir.len() as u32).to_le_bytes())?;
        requests.write_all(dir)?;
        self.contexts.send(requests, cx)?;
        let mut dumped = [0];
        (&self.answers).read_exact(&mut dumped)?;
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
        let (theirs, requests) = io::pipe()?;
        let (mut answers, answering) = io::pipe()?;
        let helper = Command::new(std::env::current_exe()?)
            .arg(ARG)
            .arg(app.to_string())
            .arg(diagnostics)
            .stdin(theirs)
            .stdout(answering)
            .stderr(Stdio::null())
            .spawn()?;
        wait_until_ready(&mut answers)?;
        let line = Line { requests, answers, contexts: sys::Sender::new(app)? };
        let target = Arc::new(Mutex::new(None::<PathBuf>));
        let next = target.clone();
        // SAFETY: the closure runs in a signal handler or on an exception thread, with the
        // process in an unknown state and, on macOS, every other thread suspended, so it neither
        // allocates nor frees: it makes system calls on what is already open. `target` is read
        // for simulated crashes alone, whose caller has let go of its lock.
        let handler = CrashHandler::attach(unsafe {
            crash_handler::make_crash_event(move |cx: &CrashContext| {
                if sys::is_real_crash(cx) {
                    let _ = line.request(None, cx);
                    libc::_exit(CRASH_EXIT);
                }
                let dir = next.lock().unwrap_or_else(|e| e.into_inner());
                let dumped = dir.as_deref().map(|dir| line.request(Some(dir), cx));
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
        sys::simulate(&self.handler)
    }
}

fn wait_until_ready(answers: &mut impl Read) -> io::Result<()> {
    let mut last = [0; READY.len()];
    while last != READY {
        last.rotate_left(1);
        answers.read_exact(&mut last[READY.len() - 1..])?;
    }
    Ok(())
}

/// The next request's bundle, `None` for a crash. An error is the end of the line.
fn read_target(requests: &mut File) -> io::Result<Option<PathBuf>> {
    let mut len = [0; 4];
    requests.read_exact(&mut len)?;
    let mut dir = vec![0; u32::from_le_bytes(len) as usize];
    requests.read_exact(&mut dir)?;
    // SAFETY: the bytes are `as_encoded_bytes` of a path in the app, which is this executable.
    Ok((!dir.is_empty()).then(|| unsafe { OsString::from_encoded_bytes_unchecked(dir) }.into()))
}

/// Writes `minidump.dmp`, or `minidump-error.txt` when that fails, and the rest of the bundle
/// after a crash.
fn dump(diagnostics: &Path, target: Option<PathBuf>, cx: io::Result<CrashContext>) -> io::Result<bool> {
    let crash = target.is_none();
    let dir = match target {
        Some(dir) => dir,
        None => bundle::create_dir(diagnostics, Kind::Crash)?,
    };
    let written = cx.map_err(|e| e.to_string()).and_then(|cx| {
        let mut file = File::create(dir.join("minidump.dmp")).map_err(|e| e.to_string())?;
        sys::write_minidump(cx, &mut file)
    });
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
pub fn run_helper(app: u32, diagnostics: &Path) {
    let Ok((mut requests, mut answers)) = nd_helper::take_lines() else { return };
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
    if answers.write_all(READY).is_err() {
        return;
    }
    while let Ok(target) = read_target(&mut requests) {
        let _busy = dumping.lock();
        let crash = target.is_none();
        let dumped = dump(diagnostics, target, contexts.receive(&mut requests)).unwrap_or(false);
        if answers.write_all(&[u8::from(dumped)]).is_err() || crash {
            return;
        }
    }
}
