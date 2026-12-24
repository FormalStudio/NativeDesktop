use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::sys::{self, Child, Input, Output};
use crate::{ARG, Bounds, Frame, LARGEST_QUESTION, Message, answer, services};

/// The executable to start as a helper, once it is known to act as one.
static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// What a helper says first, once nothing in a file can do harm.
const CONFINED: u8 = 0xc0;

/// Starts `program` as the helper in place of this executable: in a test, which is no app.
#[doc(hidden)]
pub fn set_program(program: impl Into<PathBuf>) {
    let _ = PROGRAM.set(program.into());
}

pub(crate) fn enter() {
    // A phone's app is no executable that can be started again, and iOS starts none.
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return;
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == ARG) {
        let text = |a: Option<OsString>| a.and_then(|a| a.into_string().ok()).unwrap_or_default();
        let (service, memory) = (text(args.next()), text(args.next()).parse().unwrap_or(1 << 30));
        std::process::exit(serve(&service, memory));
    }
    // The link the kernel keeps follows the executable when an update replaces its file.
    let own = if cfg!(target_os = "linux") { Ok("/proc/self/exe".into()) } else { std::env::current_exe() };
    if let Ok(own) = own {
        let _ = PROGRAM.set(own);
    }
}

fn serve(service: &str, memory: u64) -> i32 {
    let Some(make) = services().get(service).copied() else { return 2 };
    sys::limit_memory(memory);
    let Ok((mut input, mut output)) = sys::take_lines() else { return 2 };
    let mut serve = make();
    if sys::confine().is_err() || output.write_all(&[CONFINED]).and_then(|()| output.flush()).is_err() {
        return 3;
    }
    while let Ok(Some(question)) = sys::receive(&mut input, &LARGEST_QUESTION) {
        sys::limit_time();
        let written = match answer(&mut serve, question) {
            Ok(message) => write(&mut output, &message, false),
            Err(why) => write(&mut output, &Message { head: why.into_bytes(), ..Message::default() }, true),
        };
        if written.is_err() {
            break;
        }
    }
    0
}

fn write(to: &mut impl Write, message: &Message, failed: bool) -> std::io::Result<()> {
    to.write_all(&Frame::of(message, failed).bytes())?;
    to.write_all(&message.head)?;
    to.write_all(&message.body)?;
    to.flush()
}

/// The next answer, `Err(None)` when the helper ended or broke its bounds.
pub(crate) fn read_answer(output: &mut Output, bounds: &Bounds) -> Result<Message, Option<String>> {
    let mut first = [0];
    output.read_exact(&mut first).map_err(|_| None)?;
    let frame = Frame::read(first[0], output, bounds).map_err(|_| None)?;
    let message = frame.message(output).map_err(|_| None)?;
    if frame.failed { Err(Some(crate::said(&message.head))) } else { Ok(message) }
}

pub(crate) struct Process {
    child: Child,
    killed: AtomicBool,
}

/// The helper with both ends of its line, confined and waiting for its first question. `None`
/// where this executable cannot be one. The thread that calls it has to live as long as the
/// helper: on Linux the helper is killed when it ends.
pub(crate) fn start(service: &str, memory: u64) -> Result<Option<(Process, Input, Output)>, String> {
    let Some(program) = PROGRAM.get() else { return Ok(None) };
    let (child, input, output) =
        sys::spawn(program, [ARG, service, &memory.to_string()], memory, |output: &mut Output| {
            let mut first = [0];
            output.read_exact(&mut first).is_ok() && first[0] == CONFINED
        })?;
    Ok(Some((Process { child, killed: AtomicBool::new(false) }, input, output)))
}

impl Process {
    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    /// Ends it. It does not wait, so any thread may call it.
    pub(crate) fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        self.child.kill();
    }

    pub(crate) fn is_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    /// Kills it and waits for its exit, so that no zombie stays.
    pub(crate) fn reap(&self) {
        self.kill();
        self.child.wait();
    }
}
