use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crash_handler::{CrashContext, CrashEventResult, CrashHandler, ExceptionCode};
use minidump_writer::minidump_writer::MinidumpWriter;
use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess, OpenThread, PROCESS_ACCESS_RIGHTS, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, ResumeThread, THREAD_SUSPEND_RESUME,
    TerminateProcess, WaitForSingleObject,
};

use super::{ARG, left_after, write_whole};

/// One end of the two pipes between the app and its helper.
pub struct Line {
    from: File,
    to: File,
    /// A request went without its answer, which could still come and be taken for the next one's.
    lost: AtomicBool,
}

/// Between two looks for an answer: a pipe's handle cannot be waited for with a limit.
const PAUSE: Duration = Duration::from_millis(10);

/// How long a dump may hold the app, as on Linux.
const DUMP_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a helper that hangs may take to end once it is told to.
const END_TIMEOUT: Duration = Duration::from_secs(5);

/// The buffer of a pipe. No request fills it, so none waits for a helper that does not read: a path
/// has at most 32,767 units, of up to three bytes each.
const PIPE_SIZE: u32 = 128 << 10;

/// Names no line to the relaunched app but makes it a [`Guard`].
pub const GUARD: &str = "guard";

/// The app's end for one request, which has to be over when nothing is `left`.
pub struct Held<'a> {
    line: &'a Line,
    left: Duration,
}

/// The helper's end, in the app. It has to stay open until the helper answered for the first
/// time: the helper copies it out of the app. An inheritable handle would go to every process the
/// app starts at that moment.
pub struct Theirs {
    requests: File,
    answers: File,
}

impl Line {
    pub fn pair() -> io::Result<(Self, Theirs)> {
        let (requests, to) = pipe()?;
        let (from, answers) = pipe()?;
        Ok((Self { from, to, lost: AtomicBool::new(false) }, Theirs { requests, answers }))
    }

    pub fn say_ready(self) -> io::Result<Self> {
        (&self).write_all(&[1])?;
        Ok(self)
    }

    /// Waits for the helper's [`Line::say_ready`].
    pub fn until_ready(self) -> io::Result<Self> {
        (&self).read_exact(&mut [0])?;
        Ok(self)
    }

    /// The end that [`Theirs::hand_over`] named to this process.
    pub fn take(name: &OsStr, app: u32) -> io::Result<Self> {
        let app = open(app, PROCESS_DUP_HANDLE)?;
        let copy = |value: &str| -> io::Result<File> {
            let value: usize = value.parse().map_err(io::Error::other)?;
            let mut copy = HANDLE::default();
            // SAFETY: fills a handle on this stack. The one copied is a number to this process.
            unsafe {
                let theirs = HANDLE(value as *mut c_void);
                DuplicateHandle(raw(&app), theirs, GetCurrentProcess(), &mut copy, 0, false, DUPLICATE_SAME_ACCESS)?;
                Ok(File::from_raw_handle(copy.0))
            }
        };
        let (requests, answers) = name.to_str().and_then(|n| n.split_once(':')).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self { from: copy(requests)?, to: copy(answers)?, lost: AtomicBool::new(false) })
    }

    /// This end for a request that has to be over in `limit`.
    pub fn hold(&self, limit: Duration) -> io::Result<Held<'_>> {
        if self.lost.load(Ordering::Acquire) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        Ok(Held { line: self, left: limit })
    }
}

impl Theirs {
    /// Names this end to the process `command` starts.
    pub fn hand_over(&self, command: &mut Command) -> io::Result<()> {
        let value = |handle: HANDLE| handle.0 as usize;
        command.arg(format!("{}:{}", value(raw(&self.requests)), value(raw(&self.answers))));
        Ok(())
    }
}

impl Read for &Line {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.from).read(buf)
    }
}

impl Write for &Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&self.to).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Held<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let start = Instant::now();
            let mut ready = 0;
            // SAFETY: fills a number on this stack. Fails once the helper is gone.
            unsafe { PeekNamedPipe(raw(&self.line.from), None, 0, None, Some(&mut ready), None)? };
            if ready > 0 {
                return (&self.line.from).read(buf);
            }
            if self.left.is_zero() {
                self.line.lost.store(true, Ordering::Release);
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(PAUSE);
            self.left = left_after(self.left, start);
        }
    }
}

/// Does not wait: a request is shorter than [`PIPE_SIZE`], and the pipe is empty when it starts, as
/// every earlier one was answered.
impl Write for Held<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&self.line.to).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The end to read from and the one to write to, which no process inherits.
fn pipe() -> io::Result<(File, File)> {
    let (mut from, mut to) = (HANDLE::default(), HANDLE::default());
    // SAFETY: fills two handles on this stack, which belong to nobody else.
    unsafe {
        CreatePipe(&mut from, &mut to, None, PIPE_SIZE)?;
        Ok((File::from_raw_handle(from.0), File::from_raw_handle(to.0)))
    }
}

fn raw(handle: &impl AsRawHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

fn open(process: u32, rights: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    // SAFETY: takes no pointer, and the handle it makes belongs to nobody else.
    unsafe { Ok(OwnedHandle::from_raw_handle(OpenProcess(rights, false, process)?.0)) }
}

/// Simulated exceptions carry crash-handler's own `User` code, which the system raises for nothing.
pub fn is_real_crash(cx: &CrashContext) -> bool {
    cx.exception_code != ExceptionCode::User as i32
}

pub fn simulate(handler: &CrashHandler) -> bool {
    matches!(handler.simulate_exception(None), CrashEventResult::Handled(true))
}

/// The context's numbers go over the line. `exception_pointers` stays an address in the app,
/// which `MiniDumpWriteDump` reads there.
pub struct Sender;

impl Sender {
    pub fn new(_app: u32) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn send(&self, line: &mut impl Write, cx: &CrashContext) -> io::Result<()> {
        line.write_all(&(cx.exception_pointers as u64).to_le_bytes())?;
        line.write_all(&cx.exception_code.to_le_bytes())?;
        line.write_all(&cx.process_id.to_le_bytes())?;
        line.write_all(&cx.thread_id.to_le_bytes())
    }
}

pub struct Receiver;

impl Receiver {
    pub fn new(_app: u32) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn receive(&mut self, mut line: &Line) -> io::Result<CrashContext> {
        let mut pointers = [0; 8];
        line.read_exact(&mut pointers)?;
        let mut number = || {
            let mut bytes = [0; 4];
            line.read_exact(&mut bytes).map(|()| bytes)
        };
        Ok(CrashContext {
            exception_pointers: u64::from_le_bytes(pointers) as usize as *const _,
            exception_code: i32::from_le_bytes(number()?),
            process_id: u32::from_le_bytes(number()?),
            thread_id: u32::from_le_bytes(number()?),
        })
    }
}

pub fn write_minidump(cx: CrashContext, dir: &Path) -> Result<(), String> {
    // Should it not start, nothing limits the dump, which beats no dump.
    let _guard = Guard::start(cx.process_id);
    write_whole(dir, |file| MinidumpWriter::dump_crash_context(&cx, None, file).map_err(|e| e.to_string()))
}

/// A process that gives the app its threads back when this helper is killed in a dump or hangs in
/// it. `MiniDumpWriteDump` suspends them until it returns. Windows 11 (seen on 10.0.26300) resumes
/// them when the process that called it ends, Wine does not. A thread of the helper could do
/// neither: it dies with the helper, and may not even start while the call holds the loader's lock.
struct Guard(Child);

impl Guard {
    fn start(app: u32) -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        // SAFETY: takes nothing.
        let since = started(unsafe { GetCurrentProcess() })?;
        command.args([ARG, &app.to_string(), GUARD, &format!("{}:{since}", std::process::id())]);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(Self)
    }
}

/// The dump is over, and the app runs.
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The guard's side. The helper ends it after a dump, so it only goes on to `resume` when there is
/// no such helper any more.
pub fn guard(app: u32, helper: &OsStr) {
    let Some((id, since)) = helper.to_str().and_then(|helper| helper.split_once(':')) else { return };
    let (Ok(id), Ok(since)) = (id.parse(), since.parse()) else { return };
    // The app's number stays its own for as long as this is open.
    let _app = open(app, PROCESS_SYNCHRONIZE);
    if let Ok(helper) = running(id, since) {
        // SAFETY: the handle is open for as long as `helper` lives. It ends before the app's threads go
        // on, or it could suspend another one.
        unsafe {
            if WaitForSingleObject(raw(&helper), DUMP_TIMEOUT.as_millis() as u32) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(raw(&helper), 1);
                WaitForSingleObject(raw(&helper), END_TIMEOUT.as_millis() as u32);
            }
        }
    }
    resume(app);
}

/// The process `id` that started at `since`. An error when it is gone, also when the number is another
/// process's by now. Only the same time will do: the clock may have been set back since.
fn running(id: u32, since: u64) -> io::Result<OwnedHandle> {
    let process = open(id, PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)?;
    if started(raw(&process))? == since { Ok(process) } else { Err(io::ErrorKind::NotFound.into()) }
}

/// When `process` started, by the system's clock.
fn started(process: HANDLE) -> io::Result<u64> {
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: fills four times on this stack.
    unsafe { GetProcessTimes(process, &mut start, &mut end, &mut kernel, &mut user)? };
    Ok(u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}

/// Takes one suspension back from every thread of the process `app`. One that is not suspended stays
/// as it is.
fn resume(app: u32) {
    let mut thread = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    // SAFETY: fills `thread`, whose size is set. The handles are left to the end of this process.
    unsafe {
        let Ok(threads) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return };
        let mut found = Thread32First(threads, &mut thread);
        while found.is_ok() {
            if thread.th32OwnerProcessID == app
                && let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, thread.th32ThreadID)
            {
                ResumeThread(thread);
            }
            found = Thread32Next(threads, &mut thread);
        }
    }
}

/// Returns once the process `app` is gone. Should its number be another process's by now, the
/// end of the line has already told the helper.
pub fn wait_for_exit(app: u32) -> io::Result<()> {
    let process = open(app, PROCESS_SYNCHRONIZE)?;
    // SAFETY: the handle is open for as long as `process` lives.
    if unsafe { WaitForSingleObject(raw(&process), INFINITE) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
