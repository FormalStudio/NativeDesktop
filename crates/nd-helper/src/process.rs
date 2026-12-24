use std::ffi::OsString;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::{ARG, Limits, Message, answer, services};

/// The executable to start as a helper, once it is known to act as one.
static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Starts `program` as the helper in place of this executable: in a test, which is no app.
#[doc(hidden)]
pub fn set_program(program: impl Into<PathBuf>) {
    let _ = PROGRAM.set(program.into());
}

pub(crate) fn enter() {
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
    limit::memory(memory);
    let Ok(output) = limit::take_stdout() else { return 2 };
    let (mut input, mut output) = (BufReader::new(io::stdin()), BufWriter::new(output));
    let mut serve = make();
    while let Ok(Some((_, question))) = Message::read(&mut input) {
        limit::time();
        let written = match answer(&mut serve, question) {
            Ok(message) => message.write(false, &mut output),
            Err(why) => Message { head: why.into_bytes(), body: Vec::new() }.write(true, &mut output),
        };
        if written.is_err() {
            break;
        }
    }
    0
}

pub(crate) struct Process {
    id: u32,
    /// Gone once it was waited for, when its number may be another process's.
    child: Mutex<Option<Child>>,
    killed: AtomicBool,
    #[cfg(windows)]
    job: limit::Job,
}

/// The helper with both ends of its line, `None` where this executable cannot be one.
pub(crate) fn start(service: &str, limits: Limits) -> Result<Option<(Process, ChildStdin, ChildStdout)>, String> {
    let Some(program) = PROGRAM.get() else { return Ok(None) };
    let mut command = Command::new(program);
    command
        .args([ARG, service, &limits.memory.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    limit::prepare(&mut command);
    let mut child = command.spawn().map_err(|e| format!("no helper: {e}"))?;
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("no line to the helper".into());
    };
    // It waits for its first question, so nothing has run yet that the job would miss.
    #[cfg(windows)]
    let job = limit::Job::around(&child, limits.memory)?;
    let process = Process {
        id: child.id(),
        child: Mutex::new(Some(child)),
        killed: AtomicBool::new(false),
        #[cfg(windows)]
        job,
    };
    Ok(Some((process, input, output)))
}

impl Process {
    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    /// Ends it and what it started. It does not wait, so any thread may call it.
    pub(crate) fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        // Under the lock, so its number is not another process's by now.
        if let Some(child) = self.child().as_mut() {
            #[cfg(unix)]
            limit::kill_group(child.id());
            #[cfg(windows)]
            self.job.kill();
            let _ = child.kill();
        }
    }

    pub(crate) fn is_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    /// Kills it and waits for its exit, so that no zombie stays.
    pub(crate) fn reap(&self) {
        self.kill();
        if let Some(mut child) = self.child().take() {
            let _ = child.wait();
        }
    }

    fn child(&self) -> MutexGuard<'_, Option<Child>> {
        self.child.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(unix)]
mod limit {
    use std::fs::File;
    use std::io;
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    /// Seconds of processor time for one question, in case the app is gone and nobody keeps the
    /// deadline. Threads add up, so it is well past any deadline.
    const PROCESSOR: libc::rlim_t = 120;

    pub fn prepare(command: &mut Command) {
        // A group of its own, for a kill to reach a decoder's own children.
        command.process_group(0).arg0("nd-helper");
    }

    pub fn kill_group(id: u32) {
        // SAFETY: the leader is our child and not waited for yet, so the group is still its own.
        unsafe {
            libc::kill(-(id as libc::pid_t), libc::SIGKILL);
        }
    }

    /// Private memory: what is allocated, without the files an executable maps.
    pub fn memory(bytes: u64) {
        for (what, most) in [(libc::RLIMIT_DATA, bytes as libc::rlim_t), (libc::RLIMIT_CORE, 0)] {
            let limit = libc::rlimit { rlim_cur: most, rlim_max: most };
            // SAFETY: lowers this process's own limits.
            unsafe { libc::setrlimit(what, &limit) };
        }
        #[cfg(target_vendor = "apple")]
        std::thread::spawn(move || watch(bytes));
    }

    /// macOS takes `RLIMIT_DATA` and does not hold it, so the helper looks at itself.
    #[cfg(target_vendor = "apple")]
    fn watch(most: u64) {
        loop {
            // SAFETY: fills a struct of the version asked for on this stack, about this process.
            let used = unsafe {
                let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
                let into = std::ptr::from_mut(&mut usage).cast();
                libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, into);
                usage.ri_phys_footprint
            };
            if used > most {
                std::process::abort();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub fn time() {
        // SAFETY: both calls fill or read a struct on this stack.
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

    /// The line to the app, with whatever a library prints sent elsewhere.
    pub fn take_stdout() -> io::Result<File> {
        // SAFETY: descriptors 1 and 2 are open in a helper, and the copy is owned by the file.
        unsafe {
            let line = libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3);
            if line < 0 || libc::dup2(2, 1) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(File::from_raw_fd(line))
        }
    }
}

#[cfg(windows)]
mod limit {
    use std::io::{self, Stdout};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };

    pub fn prepare(command: &mut Command) {
        // CREATE_NO_WINDOW: a console would flash over the app.
        command.creation_flags(0x0800_0000);
    }

    /// The app's job around the helper holds the limit.
    pub fn memory(_: u64) {}

    pub fn time() {}

    pub fn take_stdout() -> io::Result<Stdout> {
        Ok(io::stdout())
    }

    pub struct Job(OwnedHandle);

    impl Job {
        pub fn around(child: &Child, memory: u64) -> Result<Self, String> {
            let failed = |e: windows::core::Error| format!("no limits for the helper: {}", e.message());
            // SAFETY: the job's handle is ours from here on, and the child's is live.
            unsafe {
                let job = CreateJobObjectW(None, None).map_err(failed)?;
                let owned = OwnedHandle::from_raw_handle(job.0);
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
                limits.ProcessMemoryLimit = memory as usize;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
                .map_err(failed)?;
                AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())).map_err(failed)?;
                Ok(Self(owned))
            }
        }

        pub fn kill(&self) {
            // SAFETY: a live job of ours.
            let _ = unsafe { TerminateJobObject(HANDLE(self.0.as_raw_handle()), 1) };
        }
    }
}
