use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crash_handler::{CrashContext, CrashEventResult, CrashHandler, ExceptionCode};
use minidump_writer::minidump_writer::MinidumpWriter;
use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::Threading::{
    GetCurrentProcess, INFINITE, OpenProcess, OpenThread, PROCESS_ACCESS_RIGHTS, PROCESS_DUP_HANDLE,
    PROCESS_SYNCHRONIZE, ResumeThread, THREAD_SUSPEND_RESUME, TerminateProcess, WaitForSingleObject,
};

use super::left_after;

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

/// The app's end for one request, which has to be over when nothing is `left`.
pub struct Held<'a> {
    line: &'a Line,
    left: Duration,
}

/// The helper's end, in the app. It has to stay open until the helper answered for the first
/// time: the helper copies it out of the app. An inheritable handle would go to every process the
/// app starts at that moment.
pub struct Theirs {
    requests: PipeReader,
    answers: PipeWriter,
}

impl Line {
    pub fn pair() -> io::Result<(Self, Theirs)> {
        let (requests, to) = io::pipe()?;
        let (from, answers) = io::pipe()?;
        Ok((Self { from: file(from), to: file(to), lost: AtomicBool::new(false) }, Theirs { requests, answers }))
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

/// Does not wait: a request is shorter than the pipe's buffer of 4 KiB, which is empty when it
/// starts, as every earlier one was answered.
impl Write for Held<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&self.line.to).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn file(end: impl Into<OwnedHandle>) -> File {
    end.into().into()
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

/// `MiniDumpWriteDump` suspends the app's threads until it returns. Should it not, the app gets them
/// back and this helper ends, which breaks the line and so ends the app's wait.
pub fn write_minidump(cx: CrashContext, file: &mut File) -> Result<(), String> {
    let app = cx.process_id;
    let (done, is_done) = channel::<()>();
    // Should it not start, the dump has no limit, which beats no dump.
    let _ = std::thread::Builder::new().name("nd-crash-limit".into()).spawn(move || {
        if is_done.recv_timeout(DUMP_TIMEOUT) == Err(RecvTimeoutError::Timeout) {
            resume(app);
            // SAFETY: ends this process, without the locks the stuck thread may hold.
            let _ = unsafe { TerminateProcess(GetCurrentProcess(), 1) };
        }
    });
    let written = MinidumpWriter::dump_crash_context(&cx, None, file).map_err(|e| e.to_string());
    drop(done);
    written
}

/// Takes one suspension back from every thread of the process `app`.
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
