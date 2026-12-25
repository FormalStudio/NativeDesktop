use std::fs::File;
use std::io::{self, PipeWriter, Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use crash_handler::{CrashContext, CrashEventResult, CrashHandler, ExceptionCode};
use minidump_writer::minidump_writer::MinidumpWriter;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

/// Simulated exceptions carry crash-handler's own `User` code.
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

    pub fn send(&self, mut requests: &PipeWriter, cx: &CrashContext) -> io::Result<()> {
        requests.write_all(&(cx.exception_pointers as u64).to_le_bytes())?;
        requests.write_all(&cx.exception_code.to_le_bytes())?;
        requests.write_all(&cx.process_id.to_le_bytes())?;
        requests.write_all(&cx.thread_id.to_le_bytes())
    }
}

pub struct Receiver;

impl Receiver {
    pub fn new(_app: u32) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn receive(&mut self, requests: &mut File) -> io::Result<CrashContext> {
        let mut pointers = [0; 8];
        requests.read_exact(&mut pointers)?;
        let mut number = || {
            let mut bytes = [0; 4];
            requests.read_exact(&mut bytes).map(|()| bytes)
        };
        Ok(CrashContext {
            exception_pointers: u64::from_le_bytes(pointers) as usize as *const _,
            exception_code: i32::from_le_bytes(number()?),
            process_id: u32::from_le_bytes(number()?),
            thread_id: u32::from_le_bytes(number()?),
        })
    }
}

pub fn write_minidump(cx: CrashContext, file: &mut File) -> Result<(), String> {
    MinidumpWriter::dump_crash_context(&cx, None, file).map_err(|e| e.to_string())
}

/// Returns once the process `app` is gone. Should its number be another process's by now, the
/// end of the line has already told the helper.
pub fn wait_for_exit(app: u32) -> io::Result<()> {
    // SAFETY: takes no pointer, and the handle it makes belongs to nobody else.
    let process = unsafe { OwnedHandle::from_raw_handle(OpenProcess(PROCESS_SYNCHRONIZE, false, app)?.0) };
    let handle = windows::Win32::Foundation::HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&process));
    // SAFETY: the handle is open for as long as `process` lives.
    if unsafe { WaitForSingleObject(handle, INFINITE) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
