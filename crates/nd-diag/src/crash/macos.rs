use std::ffi::CString;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use crash_handler::{CrashContext, CrashHandler};
use mach2::exception_types::*;
use mach2::kern_return::{KERN_INVALID_ADDRESS, KERN_SUCCESS, kern_return_t};
use mach2::mach_port::mach_port_deallocate;
use mach2::mach_types::ipc_space_t;
use mach2::message::mach_msg_type_number_t;
use mach2::port::{MACH_PORT_NULL, MACH_PORT_RIGHT_SEND_ONCE, mach_port_name_t};
use mach2::task::task_set_exception_ports;
use mach2::thread_act::thread_resume;
use mach2::thread_status::THREAD_STATE_NONE;
use mach2::traps::mach_task_self;
use minidump_writer::crash_context::ipc;
use minidump_writer::minidump_writer::MinidumpWriter;

pub use super::unix::Line;
use super::unix::{is_orphan_of, look_for_exit};
use super::write_whole;

/// How long either side waits for the other's part of a context, which follows its request at
/// once.
const HANDOVER: Duration = Duration::from_secs(5);

/// crash-handler gives every exception, and a `SIGABRT` of any origin, what caused it.
pub fn is_real_crash(cx: &CrashContext) -> bool {
    cx.exception.is_some()
}

pub fn simulate(handler: &CrashHandler) -> bool {
    handler.simulate_exception(None)
}

/// Ends the app by the signal of its crash, with every other thread suspended. Going back to
/// crash-handler would have it drop its handler: that waits for a lock and frees memory that one of
/// them may be busy with, and closes the line's number, which may be something else's by now.
pub fn end_by_signal(cx: &CrashContext) -> ! {
    let kind = cx.exception.as_ref().map_or(EXC_SOFTWARE, |e| e.kind);
    let signal = match kind {
        EXC_BAD_ACCESS if cx.exception.as_ref().is_some_and(|e| e.code == KERN_INVALID_ADDRESS as u64) => libc::SIGSEGV,
        EXC_BAD_ACCESS => libc::SIGBUS,
        EXC_BAD_INSTRUCTION => libc::SIGILL,
        EXC_ARITHMETIC => libc::SIGFPE,
        EXC_BREAKPOINT => libc::SIGTRAP,
        _ => libc::SIGABRT,
    };
    // SAFETY: system calls on what is on this stack. `raise` signals this very thread.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        // The system gives a stack overflow of the main thread this one, whatever its exception says.
        libc::signal(libc::SIGSEGV, libc::SIG_DFL);
        // A `SIGABRT` came to a handler of crash-handler's and not as an exception.
        if kind != EXC_SOFTWARE {
            give_back(cx);
            libc::sleep(1);
        }
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, signal);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
        libc::raise(signal);
        libc::_exit(128 + signal)
    }
}

/// Hands the exception to the system, whose crash report then has the thread and the address that
/// crashed. The kernel holds that thread until it is answered, and goes on to the next handler when
/// the right to answer is dropped. crash-handler keeps the right's name to itself, so all rights of
/// its kind go, in an app that ends now.
///
/// # Safety
/// The app ends right after.
unsafe fn give_back(cx: &CrashContext) {
    let mask = EXC_MASK_BAD_ACCESS
        | EXC_MASK_BAD_INSTRUCTION
        | EXC_MASK_ARITHMETIC
        | EXC_MASK_BREAKPOINT
        | EXC_MASK_CRASH
        | EXC_MASK_RESOURCE
        | EXC_MASK_GUARD;
    let (mut names, mut types) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut count, mut type_count) = (0, 0);
    // SAFETY: fills the four on this stack. The kernel maps the two arrays, of `count` numbers each.
    unsafe {
        let task = mach_task_self();
        task_set_exception_ports(task, mask, MACH_PORT_NULL, EXCEPTION_DEFAULT as _, THREAD_STATE_NONE);
        if mach_port_names(task, &mut names, &mut count, &mut types, &mut type_count) == KERN_SUCCESS {
            for i in 0..count as usize {
                if *types.add(i) & MACH_PORT_TYPE_SEND_ONCE != 0 {
                    mach_port_deallocate(task, *names.add(i));
                }
            }
        }
        thread_resume(cx.thread);
    }
}

/// Of `mach/port.h`.
const MACH_PORT_TYPE_SEND_ONCE: u32 = 1 << (16 + MACH_PORT_RIGHT_SEND_ONCE);

unsafe extern "C" {
    /// Of `mach/mach_port.h`.
    fn mach_port_names(
        task: ipc_space_t,
        names: *mut *mut mach_port_name_t,
        count: *mut mach_msg_type_number_t,
        types: *mut *mut u32,
        type_count: *mut mach_msg_type_number_t,
    ) -> kern_return_t;
}

fn port_name(app: u32) -> CString {
    CString::new(format!("nd-crash-{app}")).expect("no nul in a number")
}

/// Task and thread ports mean something in another process only when the kernel carries them, so
/// the context goes to a mach port of the helper's. It is sent right after its request, so the
/// helper looks at the port when a request came and at no other time.
pub struct Sender(ipc::Client);

impl Sender {
    pub fn new(app: u32) -> io::Result<Self> {
        ipc::Client::create(&port_name(app)).map(Self).map_err(io::Error::other)
    }

    pub fn send(&self, _line: &mut impl Write, cx: &CrashContext) -> io::Result<()> {
        // The answer comes over the line, also for a context that did not arrive, so neither the
        // port's own acknowledgement nor a failure here ends the request.
        let _ = self.0.send_crash_context(cx, Some(HANDOVER), None);
        Ok(())
    }
}

pub struct Receiver {
    port: ipc::Server,
    app: u32,
}

impl Receiver {
    pub fn new(app: u32) -> io::Result<Self> {
        let port = ipc::Server::create(&port_name(app)).map_err(io::Error::other)?;
        Ok(Self { port, app })
    }

    pub fn receive(&mut self, _line: &Line) -> io::Result<CrashContext> {
        let received = self.port.try_recv_crash_context(Some(HANDOVER)).map_err(io::Error::other)?;
        let received = received.ok_or(io::ErrorKind::TimedOut)?;
        // Any process of the session can look the port up.
        if received.pid != self.app {
            return Err(io::Error::other("a crash context from another process"));
        }
        Ok(received.crash_context)
    }
}

pub fn write_minidump(cx: CrashContext, dir: &Path) -> Result<(), String> {
    write_whole(dir, |file| MinidumpWriter::with_crash_context(cx).dump(file).map(drop).map_err(|e| e.to_string()))
}

/// Returns once the process `app`, this one's parent, is gone.
pub fn wait_for_exit(app: u32) -> io::Result<()> {
    if watch(app).is_err() {
        look_for_exit(app);
    }
    Ok(())
}

fn watch(app: u32) -> io::Result<()> {
    // SAFETY: takes no argument.
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor was just made and belongs to nobody else.
    let queue = unsafe { OwnedFd::from_raw_fd(fd) };
    let exit = libc::kevent {
        ident: app as libc::uintptr_t,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: one event to register from this stack and none to receive.
    if unsafe { libc::kevent(queue.as_raw_fd(), &exit, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(error) };
    }
    // The app may have ended before the call above, and its number be another process's by now.
    if is_orphan_of(app) {
        return Ok(());
    }
    let mut event = exit;
    loop {
        // SAFETY: room for one event on this stack, and no timeout.
        let n = unsafe { libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, std::ptr::null()) };
        if n > 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
