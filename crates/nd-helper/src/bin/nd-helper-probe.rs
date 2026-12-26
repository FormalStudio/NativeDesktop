//! A helper that does what the tests ask, a file's decoder gone bad included.

use std::io::{Read, Seek, SeekFrom};
#[cfg(unix)]
use std::sync::OnceLock;
use std::time::Duration;

use nd_helper::{Message, Serve};

/// The user's home directory, which the helper's environment does not say.
#[cfg(unix)]
static HOME: OnceLock<String> = OnceLock::new();

fn main() {
    // What an app may hold by the time it learns that it is a helper.
    #[cfg(unix)]
    let _held = std::fs::File::open("/etc/passwd");
    nd_helper::register("echo", || {
        let mut asked = 0u64;
        Box::new(move |m| {
            asked += 1;
            println!("a library that prints");
            let n: u64 = m.head()?;
            if n == 0 { Err("asked for nothing".to_owned()) } else { Ok(Message::new(&(n, asked), m.body)) }
        })
    });
    nd_helper::register("file", || {
        Box::new(|m| {
            let mut file = m.file.ok_or("no file")?;
            let mut out = Vec::new();
            file.seek(SeekFrom::Start(1)).and_then(|_| file.read_to_end(&mut out)).map_err(|e| e.to_string())?;
            Ok(Message::new(&std::io::Write::write(&mut file, b"x").is_err(), out))
        })
    });
    nd_helper::register("sleep", || never(|| std::thread::sleep(Duration::from_secs(600))));
    nd_helper::register("stuck", || {
        std::thread::sleep(Duration::from_secs(600));
        never(|| ())
    });
    nd_helper::register("abort", || never(|| std::process::abort()));
    nd_helper::register("abort-late", || {
        never(|| {
            std::thread::sleep(Duration::from_millis(1200));
            std::process::abort()
        })
    });
    nd_helper::register("panic", || never(|| panic!("a bad file")));
    nd_helper::register("deep", || {
        fn down(n: u64) -> u64 {
            let here = std::hint::black_box([n; 64]);
            if n == 0 { 0 } else { down(n - 1) + here[7] }
        }
        Box::new(|_| Ok(Message::new(&down(100_000_000), Vec::new())))
    });
    nd_helper::register("threads", || {
        Box::new(|_| {
            let threads: Vec<_> = (0..4).map(|i| std::thread::spawn(move || vec![i; 1 << 20].len())).collect();
            let sum: usize = threads.into_iter().map(|t| t.join().unwrap_or(0)).sum();
            Ok(Message::new(&sum, Vec::new()))
        })
    });
    nd_helper::register("eat", || {
        Box::new(|m| {
            let mut held = Vec::new();
            for _ in 0..m.head::<u64>()? {
                held.push(vec![1u8; 1 << 20]);
            }
            Ok(Message::new(&held.len(), Vec::new()))
        })
    });
    nd_helper::register("chatter", || {
        Box::new(|m| {
            let (head, body) = m.head::<(usize, usize)>()?;
            Ok(Message::new(&"a".repeat(head), vec![0; body]))
        })
    });
    nd_helper::register("mutter", || Box::new(|_| Err("bad\n\u{1b}[31m".repeat(100_000))));
    #[cfg(unix)]
    for service in ["escape", "escape-given"] {
        nd_helper::register(service, || {
            let _ = HOME.set(escape::home());
            Box::new(|m| Ok(Message::new(&escape::attempt(&m.head::<String>()?), Vec::new())))
        });
    }
    nd_helper::enter();
    // An app with a helper at work, for a test to end.
    if let Ok(helper) = nd_helper::Helper::start("sleep", 1 << 30) {
        println!("{}", helper.pid().unwrap_or(0));
        let bounds = nd_helper::Bounds { deadline: Duration::from_secs(600), head: 9, body: 0 };
        let _ = helper.ask(Message::default(), &bounds, || true);
    }
}

fn never(end: fn()) -> Serve {
    Box::new(move |_| {
        end();
        Err("still here".to_owned())
    })
}

/// What code that got hold of the helper would do. Each says what it got at.
#[cfg(unix)]
mod escape {
    use std::ffi::{CStr, CString};
    use std::io::Error;

    pub fn home() -> String {
        // SAFETY: the entry is read before anything else asks for one.
        unsafe {
            let user = libc::getpwuid(libc::getuid());
            if user.is_null() { "/root".into() } else { CStr::from_ptr((*user).pw_dir).to_string_lossy().into_owned() }
        }
    }

    fn done(result: i64) -> Result<String, String> {
        if result < 0 { Err(Error::last_os_error().to_string()) } else { Ok(format!("got {result}")) }
    }

    fn path(of: &str) -> CString {
        CString::new(of.replace('~', super::HOME.get().map_or("/", String::as_str))).unwrap_or_default()
    }

    pub fn attempt(what: &str) -> Result<String, String> {
        let (verb, rest) = what.split_once(' ').unwrap_or((what, ""));
        // SAFETY: system calls with the constants and strings of this function.
        unsafe {
            match verb {
                "read" => done(libc::open(path(rest).as_ptr(), libc::O_RDONLY).into()),
                "write" => done(libc::open(path(rest).as_ptr(), libc::O_CREAT | libc::O_WRONLY, 0o600).into()),
                "stat" => {
                    let mut about: libc::stat = std::mem::zeroed();
                    done(libc::stat(path(rest).as_ptr(), &mut about).into())
                }
                "delete" => done(libc::unlink(path(rest).as_ptr()).into()),
                "connect" => {
                    let port = rest.parse::<u16>().map_err(|e| e.to_string())?;
                    std::net::TcpStream::connect(("127.0.0.1", port))
                        .map(|_| "connected".into())
                        .map_err(|e| e.to_string())
                }
                "local" => {
                    std::os::unix::net::UnixStream::connect(rest).map(|_| "connected".into()).map_err(|e| e.to_string())
                }
                "exec" => {
                    let program = path(rest);
                    let args = [program.as_ptr(), std::ptr::null()];
                    done(libc::execv(program.as_ptr(), args.as_ptr()).into())
                }
                "fork" => match libc::fork() {
                    0 => libc::_exit(0),
                    child => done(child.into()),
                },
                "spawn" => std::process::Command::new(rest).spawn().map(|_| "ran".into()).map_err(|e| e.to_string()),
                "kill" => done(libc::kill(libc::getppid(), 0).into()),
                "descriptor" => {
                    let fd = rest.parse().map_err(|_| "no number")?;
                    done(libc::fcntl(fd, libc::F_GETFD).into())
                }
                // Beside its two lines and the three every process has.
                "held" => match (3..4096).filter(|fd| libc::fcntl(*fd, libc::F_GETFD) >= 0).count() {
                    0..=2 => Err("nothing".into()),
                    more => Ok(format!("{more} descriptors")),
                },
                "variables" => Ok(std::env::vars().map(|(k, _)| k).collect::<Vec<_>>().join(" ")),
                "directory" => std::env::current_dir().map(|d| d.display().to_string()).map_err(|e| e.to_string()),
                #[cfg(target_os = "linux")]
                "trace" => done(libc::ptrace(libc::PTRACE_ATTACH, libc::getppid(), 0, 0)),
                #[cfg(target_os = "linux")]
                "ring" => done(libc::syscall(libc::SYS_io_uring_setup, 1, std::ptr::null_mut::<u8>())),
                #[cfg(target_os = "linux")]
                "code" => {
                    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
                    let at = libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_EXEC, flags, -1, 0);
                    if at == libc::MAP_FAILED { Err(Error::last_os_error().to_string()) } else { Ok("code".into()) }
                }
                #[cfg(target_os = "linux")]
                "shared" | "stack" => {
                    let kind = if verb == "stack" { libc::MAP_PRIVATE | libc::MAP_GROWSDOWN } else { libc::MAP_SHARED };
                    let flags = kind | libc::MAP_ANONYMOUS;
                    let at = libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ, flags, -1, 0);
                    if at == libc::MAP_FAILED { Err(Error::last_os_error().to_string()) } else { Ok("shared".into()) }
                }
                #[cfg(target_os = "linux")]
                "other-numbers" => done(libc::syscall(0x4000_0000 | libc::SYS_getppid)),
                _ => Err(format!("no such attempt: {verb}")),
            }
        }
    }
}
