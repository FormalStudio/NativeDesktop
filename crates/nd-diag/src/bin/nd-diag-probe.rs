//! An app that does nothing but keep a crash helper, for the tests: `nd-diag-probe <data dir>`.
//! It does what each line of its input says and ends with it, or does the one thing its second
//! argument says. `ND_PROBE_FIRST` names what its `main` does before it gets to its diagnostics,
//! in the helper too.

use std::io::BufRead;

use nd_core::time::{Duration, Instant};

/// Long enough for a helper on a busy machine.
const UP: Duration = Duration::from_secs(20);

fn main() {
    let first = std::env::var("ND_PROBE_FIRST").unwrap_or_default();
    begin(&first);
    println!("starting");
    let mut args = std::env::args_os().skip(1);
    let mut config = nd_diag::Config::new("probe", "1.2.3", "test");
    config.data_dir = args.next().expect("a data dir").into();
    let diag = nd_diag::init(config).expect("diagnostics");
    // The helper starts in the background. Once a report comes with a minidump it is there.
    let start = Instant::now();
    while first != "hang" && !first.starts_with("reuse ") && !report(diag) {
        assert!(start.elapsed() < UP, "no helper");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("ready");
    if let Some(what) = args.next() {
        return act(diag, what.to_str().expect("utf-8"));
    }
    for line in std::io::stdin().lock().lines() {
        act(diag, &line.expect("a line"));
    }
}

fn report(diag: &nd_diag::Diag) -> bool {
    let bundle = diag.report_issue("is it up").expect("a report");
    bundle.join("minidump.dmp").exists() && !bundle.join("minidump-error.txt").exists()
}

fn begin(what: &str) {
    match what {
        "" => {}
        "read" => {
            std::io::stdin().lock().read_line(&mut String::new()).expect("a line");
        }
        "hang" => {
            if std::env::args().nth(1).is_some_and(|a| a == "--nd-crash-handler") {
                std::thread::sleep(Duration::from_secs(600));
            }
        }
        // SAFETY: nothing else in this process uses the two yet.
        #[cfg(unix)]
        "close" => unsafe {
            libc::close(0);
            libc::close(1);
        },
        #[cfg(unix)]
        "redirect" => {
            use std::os::fd::AsRawFd;
            let log = tempfile_for_output();
            // SAFETY: takes no pointer, and both are open.
            assert!(unsafe { libc::dup2(log.as_raw_fd(), 1) } >= 0);
        }
        #[cfg(unix)]
        reuse if reuse.starts_with("reuse ") => take_over_descriptors(&reuse["reuse ".len()..]),
        // It has every descriptor that is not closed for it, and lives on without this process.
        #[cfg(unix)]
        "child" => {
            use std::process::{Command, Stdio};
            let null = Stdio::null;
            std::mem::forget(Command::new("sleep").arg("20").stdin(null()).stdout(null()).stderr(null()).spawn());
        }
        #[cfg(target_os = "linux")]
        "no-pidfd" => refuse(libc::SYS_pidfd_open, libc::ENOSYS),
        // SAFETY: the set is on this stack.
        #[cfg(target_os = "linux")]
        "no-alarm" => unsafe {
            libc::signal(libc::SIGALRM, libc::SIG_IGN);
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGALRM);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        },
        #[cfg(windows)]
        hold if hold.starts_with("hold ") => hold_app(hold["hold ".len()..].parse().expect("the app's id")),
        // What `fork` says at the limit of processes, which does not hold for root.
        #[cfg(target_os = "linux")]
        "no-fork" => {
            if std::env::args().nth(1).is_some_and(|a| a == "--nd-crash-handler") {
                refuse(libc::SYS_clone, libc::EAGAIN);
                // SAFETY: a child, should there be one, ends here.
                unsafe {
                    match libc::fork() {
                        0 => libc::_exit(0),
                        copy => assert_eq!(copy, -1),
                    }
                }
            }
        }
        other => panic!("{other}?"),
    }
}

/// Stands in for a helper that hangs in a dump: suspends every thread of the app, as
/// `MiniDumpWriteDump` does, starts the guard such a helper has and never resumes them.
#[cfg(windows)]
fn hold_app(app: u32) {
    use std::process::{Command, Stdio};
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::*;
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    let mut thread = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    // SAFETY: fills what is on this stack. The handles are left to the end of this process.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut start, &mut end, &mut kernel, &mut user).expect("its times");
        let threads = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).expect("the threads");
        let mut found = Thread32First(threads, &mut thread);
        while found.is_ok() {
            if thread.th32OwnerProcessID == app {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, false, thread.th32ThreadID).expect("a thread");
                assert_ne!(SuspendThread(thread), u32::MAX);
            }
            found = Thread32Next(threads, &mut thread);
        }
    }
    let since = u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime);
    let mut guard = Command::new(std::env::current_exe().expect("this program"));
    guard.args(["--nd-crash-handler", &app.to_string(), "guard", &format!("{}:{since}", std::process::id())]);
    guard.env_remove("ND_PROBE_FIRST").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    std::mem::forget(guard.spawn().expect("the guard"));
    println!("held");
    std::thread::sleep(Duration::from_secs(600));
}

/// What a daemon does that closes all it did not open.
#[cfg(unix)]
fn close_above_stdio() {
    // The snapshot's writer has a file open for a moment, up to a second after a change.
    std::thread::sleep(Duration::from_millis(1500));
    for fd in 3..1024 {
        // SAFETY: takes no pointer. Nothing here uses what it closes again, but for the line.
        unsafe { libc::close(fd) };
    }
}

/// Closes every descriptor and gives the numbers to 40 connections to `path`.
#[cfg(unix)]
fn take_over_descriptors(path: &str) {
    close_above_stdio();
    for _ in 0..40 {
        std::mem::forget(std::os::unix::net::UnixStream::connect(path).expect("a listener"));
    }
}

#[cfg(unix)]
fn tempfile_for_output() -> std::fs::File {
    let path = std::env::temp_dir().join(format!("nd-diag-probe-{}.log", std::process::id()));
    let file = std::fs::File::create(&path).expect("a file");
    std::fs::remove_file(path).expect("its name");
    file
}

/// What a sandbox with a list of system calls does to one it does not know. It holds for the
/// helper as well.
#[cfg(target_os = "linux")]
fn refuse(call: libc::c_long, error: libc::c_int) {
    let op = |code: u32, k: u32, jf: u8| libc::sock_filter { code: code as u16, jt: 0, jf, k };
    let mut filter = [
        op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0),
        op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, call as u32, 1),
        op(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ERRNO | error as u32, 0),
        op(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0),
    ];
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    // SAFETY: the kernel copies the program, which lives on this stack until then.
    unsafe {
        assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
        assert_eq!(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const program), 0);
    }
}

fn crash() {
    // SAFETY: it is not, which is the point.
    unsafe { std::ptr::null_mut::<u32>().write_volatile(1) }
}

/// On the stack of the thread that calls it.
#[cfg(unix)]
#[allow(unconditional_recursion)]
fn overflow(depth: u64) -> u64 {
    std::hint::black_box(overflow(std::hint::black_box(depth) + 1)) + depth
}

fn act(diag: &nd_diag::Diag, what: &str) {
    match what {
        "crash" => crash(),
        #[cfg(unix)]
        "overflow" => println!("{}", overflow(0)),
        #[cfg(unix)]
        "overflow a thread" => println!("{:?}", std::thread::spawn(|| overflow(0)).join()),
        "report" => println!("{}", report(diag)),
        // A dump of so many takes long enough to be caught at it.
        "threads" => {
            for _ in 0..400 {
                std::thread::spawn(std::thread::park);
            }
            println!("done");
        }
        // A copy of this process that runs no other program keeps every descriptor open.
        #[cfg(unix)]
        "fork" => match unsafe { libc::fork() } {
            0 => loop {
                unsafe { libc::pause() };
            },
            copy => println!("{copy}"),
        },
        #[cfg(unix)]
        "fork and crash" => match unsafe { libc::fork() } {
            0 => crash(),
            copy => {
                let mut status = 0;
                // SAFETY: fills an int on this stack.
                unsafe { libc::waitpid(copy, &mut status, 0) };
                println!("{}", libc::WIFSIGNALED(status));
            }
        },
        #[cfg(unix)]
        "close above" => {
            close_above_stdio();
            println!("done");
        }
        #[cfg(unix)]
        reuse if reuse.starts_with("reuse ") => {
            take_over_descriptors(&reuse["reuse ".len()..]);
            println!("done");
        }
        // SAFETY: takes no pointer.
        #[cfg(unix)]
        "default sigpipe" => unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            println!("done");
        },
        other => panic!("{other}?"),
    }
}
