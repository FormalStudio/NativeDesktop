//! What holds a helper on macOS: the sandbox a program puts itself in, with a profile of its own.

use std::ffi::{CStr, c_char, c_int};
use std::io;
use std::os::fd::RawFd;
use std::time::Duration;

unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

/// ImageIO finds its codecs and colour profiles when it first meets a format, so the system's own
/// files stay readable. AVIF is decoded by a service of the system that is confined itself, the one
/// that may be asked, and handed over in a surface of memory they share. The rest of the disk, the network, every other service and the start of a
/// program are refused.
const PROFILE: &CStr = c"(version 1)
(deny default)
(allow file-read* file-map-executable
    (subpath \"/System/Library\")
    (subpath \"/System/Cryptexes\")
    (subpath \"/System/Volumes/Preboot/Cryptexes\")
    (subpath \"/usr/lib\")
    (subpath \"/usr/share\"))
(allow file-read* (literal \"/\") (literal \"/dev/null\") (literal \"/dev/random\") (literal \"/dev/urandom\"))
(allow mach-lookup (xpc-service-name \"com.apple.coremedia.videodecoder\"))
(allow iokit-open-user-client (iokit-user-client-class \"IOSurfaceRootUserClient\"))
(allow sysctl-read)
(allow signal process-info* (target self))
";

/// Between the fork and the exec: system calls only.
pub(crate) fn before_exec(_: u32) -> io::Result<()> {
    // SAFETY: neither call takes a pointer.
    unsafe {
        for fd in 3..libc::getdtablesize().min(1 << 16) {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok(())
}

/// Closes the descriptors from `first` to `last`.
pub(crate) fn close(first: RawFd, last: RawFd) {
    // SAFETY: takes no pointer. What is closed is no longer used by this process.
    unsafe {
        for fd in first..=last.min(libc::getdtablesize().min(1 << 16)) {
            libc::close(fd);
        }
    }
}

pub(crate) fn widen(_: RawFd) {}

/// macOS takes `RLIMIT_DATA` and does not hold it, and tells nobody that a parent is gone, so the
/// helper looks for itself.
pub(crate) fn watch(most: u64) {
    // SAFETY: takes nothing and cannot fail.
    let app = unsafe { libc::getppid() };
    std::thread::spawn(move || {
        loop {
            // SAFETY: fills a struct of the version asked for on this stack, about this process.
            let (used, parent) = unsafe {
                let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
                let into = std::ptr::from_mut(&mut usage).cast();
                libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, into);
                (usage.ri_phys_footprint, libc::getppid())
            };
            if used > most || parent != app {
                std::process::abort();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

pub(crate) fn confine() -> Result<(), String> {
    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is a constant, and the error is freed by the library that made it.
    unsafe {
        if sandbox_init(PROFILE.as_ptr(), 0, &mut error) == 0 {
            return Ok(());
        }
        if error.is_null() {
            return Err("no sandbox".to_owned());
        }
        let why = CStr::from_ptr(error).to_string_lossy().into_owned();
        sandbox_free_error(error);
        Err(why)
    }
}
