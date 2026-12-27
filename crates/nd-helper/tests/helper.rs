//! A helper that hangs, crashes, eats memory or lies costs its app an error and nothing more.
#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
#[cfg(unix)]
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

use nd_helper::{Bounds, ENDED, ENDED_LATE, GONE, Helper, Message, Pool, TOO_LONG};

const MEMORY: u64 = 256 << 20;
const BOUNDS: Bounds = Bounds { deadline: Duration::from_secs(30), head: 1 << 20, body: 16 << 20 };

fn start(service: &'static str) -> Helper {
    use_probe(service);
    Helper::start(service, MEMORY).expect("a helper")
}

fn use_probe(service: &'static str) {
    nd_helper::set_program(env!("CARGO_BIN_EXE_nd-helper-probe"));
    nd_helper::register(service, || unreachable!("runs in the helper"));
}

fn asks(helper: &Helper, question: Message, bounds: &Bounds) -> Result<Message, String> {
    helper.ask(question, bounds, || true).expect("wanted")
}

fn ask(helper: &Helper) -> Result<Message, String> {
    asks(helper, Message::new(&(), Vec::new()), &BOUNDS)
}

#[test]
fn it_answers_and_keeps_what_it_knows_between_questions() {
    let helper = start("echo");
    let body: Vec<u8> = (0..3_000_000u32).map(|i| i as u8).collect();
    for n in 1..=3u64 {
        let answer = asks(&helper, Message::new(&(n + 10), body.clone()), &BOUNDS).unwrap();
        assert_eq!(answer.head::<(u64, u64)>().unwrap(), (n + 10, n));
        assert_eq!(answer.body, body, "a print does not get in between");
    }
}

#[test]
fn a_file_goes_along_open_and_can_only_be_read() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(b"abc").unwrap();
    let helper = start("file");
    for _ in 0..3 {
        let open = nd_helper::open(file.path()).unwrap();
        let answer = asks(&helper, Message::with_file(&(), open, 3), &BOUNDS).unwrap();
        assert!(answer.head::<bool>().unwrap(), "it cannot be written");
        assert_eq!(answer.body, b"bc");
    }
    assert!(ask(&helper).is_err(), "no file without one");
    assert!(nd_helper::open(file.path().parent().unwrap()).is_err());
}

#[cfg(unix)]
#[test]
fn a_named_pipe_is_no_file_and_nothing_waits_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("pipe");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    assert!(nd_helper::open(&pipe).is_err());
}

#[test]
fn one_past_its_deadline_is_killed() {
    let helper = start("sleep");
    let started = Instant::now();
    let soon = Bounds { deadline: Duration::from_millis(300), ..BOUNDS };
    assert_eq!(asks(&helper, Message::default(), &soon).unwrap_err(), TOO_LONG);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(helper.is_stopped());
    ends(helper.pid().unwrap());
    assert!(ask(&helper).is_err());
}

#[cfg(unix)]
#[test]
fn one_that_is_never_ready_is_killed() {
    use_probe("stuck");
    let running = || {
        let out = std::process::Command::new("ps").args(["-A", "-o", "stat=,args="]).output().expect("ps");
        let all = String::from_utf8_lossy(&out.stdout).into_owned();
        all.lines().filter(|l| l.contains("--nd-helper stuck") && !l.starts_with('Z')).count()
    };
    let starts = std::thread::spawn(|| Helper::start("stuck", MEMORY).err());
    let end = Instant::now() + Duration::from_secs(10);
    while running() == 0 {
        assert!(Instant::now() < end, "it starts");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(starts.join().unwrap().as_deref(), Some(nd_helper::NOT_STARTED));
    let end = Instant::now() + Duration::from_secs(10);
    while running() > 0 {
        assert!(Instant::now() < end, "it runs on");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_crash_and_a_panic_are_errors() {
    assert_eq!(ask(&start("abort")).unwrap_err(), ENDED);
    let deep = ask(&start("deep")).unwrap_err();
    assert!(deep == ENDED || deep == ENDED_LATE, "a stack that runs out: {deep}");
    let helper = start("panic");
    assert!(ask(&helper).unwrap_err().contains("failed"));
    assert!(ask(&helper).unwrap_err().contains("failed"), "it goes on after one");
}

#[test]
fn memory_past_the_limit_ends_the_helper_alone() {
    let helper = start("eat");
    let eat = |megabytes: u64| asks(&helper, Message::new(&megabytes, Vec::new()), &BOUNDS);
    assert_eq!(eat(64).unwrap().head::<usize>().unwrap(), 64);
    let error = eat(4000).unwrap_err();
    assert!(error == ENDED || error == ENDED_LATE, "{error}");
}

#[test]
fn a_helper_lost_late_is_told_from_one_lost_soon_and_who_waited_for_it_was_not_asked() {
    let helper = start("abort-late");
    let first = helper.clone();
    let first = std::thread::spawn(move || ask(&first));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(ask(&helper).unwrap_err(), GONE);
    assert_eq!(first.join().unwrap().unwrap_err(), ENDED_LATE);
}

#[test]
fn an_answer_past_its_bounds_is_not_read() {
    for (head, body, fine) in [(10, 10, true), (10, 200, false), (200, 10, false)] {
        let helper = start("chatter");
        let bounds = Bounds { head: 100, body: 100, ..BOUNDS };
        let answer = asks(&helper, Message::new(&(head, body), Vec::new()), &bounds);
        assert_eq!(answer.is_ok(), fine, "{head} {body}");
        assert_eq!(helper.is_alive(), fine);
    }
    let error = ask(&start("mutter")).unwrap_err();
    assert!(error.chars().count() <= 300 && !error.contains(['\n', '\u{1b}']), "{error}");
}

#[test]
fn stopping_wakes_who_waits_and_dropping_kills() {
    let helper = start("sleep");
    let pid = helper.pid().unwrap();
    let other = helper.clone();
    let waits = std::thread::spawn(move || ask(&other));
    std::thread::sleep(Duration::from_millis(100));
    helper.stop();
    assert_eq!(waits.join().unwrap().unwrap_err(), "stopped");
    ends(pid);

    let helper = start("echo");
    let pid = helper.pid().unwrap();
    drop(helper);
    ends(pid);
}

#[test]
fn an_answer_nobody_wants_any_more_is_not_waited_for() {
    let helper = start("sleep");
    let started = Instant::now();
    let wanted = || started.elapsed() < Duration::from_millis(200);
    assert!(helper.ask(Message::default(), &BOUNDS, wanted).is_none());
    assert!(started.elapsed() < Duration::from_secs(20));
    ends(helper.pid().unwrap());
}

#[test]
fn a_pool_asks_the_same_helper_again_until_it_fails() {
    static POOL: Pool = Pool::new("echo", MEMORY);
    use_probe("echo");
    let ask = |n: u64| {
        let question = |limited: bool| {
            assert!(limited);
            Message::new(&n, Vec::new())
        };
        POOL.ask(question, &BOUNDS, || true).unwrap().map(|m| m.head::<(u64, u64)>().unwrap().1)
    };
    // The thread that started it is gone by the second question.
    assert_eq!(std::thread::spawn(move || ask(5)).join().unwrap(), Ok(1));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(ask(5), Ok(2));
    assert!(ask(0).is_err());
    assert_eq!(ask(5), Ok(1), "another one");
}

#[cfg(unix)]
#[test]
fn a_helper_ends_with_its_app() {
    let mut app = std::process::Command::new(env!("CARGO_BIN_EXE_nd-helper-probe"))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(app.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let helper: u32 = line.trim().parse().expect("a pid");
    assert!(!gone(helper));
    app.kill().unwrap();
    app.wait().unwrap();
    ends(helper);
}

#[cfg(unix)]
#[test]
fn a_helper_cannot_reach_anything_of_the_user() {
    use std::os::fd::AsRawFd;

    let home = tempfile::Builder::new().prefix(".nd-helper-test-").tempdir_in(home()).unwrap();
    let secret = home.path().join("secret");
    std::fs::write(&secret, "secret").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let local = home.path().join("local");
    let _local = std::os::unix::net::UnixListener::bind(&local).unwrap();
    // SAFETY: no other thread of this test reads the environment.
    unsafe { std::env::set_var("ND_TEST_TOKEN", "secret") };
    let open = std::fs::File::open(&secret).unwrap();
    // One that a program would inherit. SAFETY: duplicates a descriptor that is open.
    let inherited = unsafe { libc::fcntl(open.as_raw_fd(), libc::F_DUPFD, 200) };
    assert!(inherited >= 200);

    let helper = start("escape");
    let attempt = |what: &str| {
        let answer = asks(&helper, Message::new(&what, Vec::new()), &BOUNDS);
        answer.and_then(|m| m.head::<Result<String, String>>().unwrap())
    };
    let secret = secret.display();
    let port = listener.local_addr().unwrap().port();
    let mut attempts = vec![
        format!("read {secret}"),
        "read ~".into(),
        "read ~/.profile".into(),
        "read /etc/passwd".into(),
        format!("write {}/new", home.path().display()),
        "write /tmp/nd-helper-escaped".into(),
        format!("delete {secret}"),
        format!("connect {port}"),
        format!("local {}", local.display()),
        "exec /bin/sh".into(),
        "fork".into(),
        "spawn /bin/true".into(),
        "kill".into(),
        format!("descriptor {inherited}"),
        "held".into(),
    ];
    if cfg!(target_os = "linux") {
        attempts.extend(["trace", "ring", "code", "shared", "stack", "other-numbers"].map(String::from));
        attempts.extend(["read /proc/self/environ", "read /usr/lib", "stat /etc/passwd"].map(String::from));
    }
    let answers: Vec<_> = attempts.iter().map(|what| (what, attempt(what))).collect();
    let refused = |got: &Result<String, String>| got.as_ref().is_err_and(|e| e != ENDED && !e.contains("attempt"));
    let through: Vec<_> = answers.iter().filter(|(_, got)| !refused(got)).collect();
    assert!(through.is_empty(), "{through:#?}");
    let variables = attempt("variables").unwrap();
    assert!(variables.split(' ').all(|v| v.starts_with("L") || v.starts_with("__CF")), "{variables}");
    #[cfg(target_os = "macos")]
    assert!(attempt("read /System/Library/CoreServices/SystemVersion.plist").is_ok());

    let threads = start("threads");
    assert_eq!(ask(&threads).unwrap().head::<usize>().unwrap(), 4 << 20, "its own threads run");
}

#[cfg(unix)]
#[test]
fn a_service_gets_the_variables_it_is_given_and_no_other_does() {
    let variables = |service| {
        let answer = asks(&start(service), Message::new(&"variables", Vec::new()), &BOUNDS).unwrap();
        answer.head::<Result<String, String>>().unwrap().unwrap()
    };
    nd_helper::give("escape-given", vec![("ND_TEST_GIVEN", "1".into())]);
    assert!(variables("escape-given").contains("ND_TEST_GIVEN"));
    assert!(!variables("escape").contains("ND_TEST_GIVEN"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_helper_goes_before_its_app_where_memory_runs_out() {
    let score = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).unwrap();
    let helper = start("echo");
    assert_eq!(score(helper.pid().unwrap()).trim(), "500");
    // A GitHub runner starts its jobs at 500, and a child inherits the score: there the first line
    // cannot tell a helper that set it from one that did not.
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        assert_ne!(score(std::process::id()).trim(), "500");
    }
}

#[cfg(unix)]
fn home() -> std::path::PathBuf {
    std::env::home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| "/var/tmp".into())
}

fn ends(pid: u32) {
    let end = Instant::now() + Duration::from_secs(10);
    while !gone(pid) {
        assert!(Instant::now() < end, "{pid} runs on");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether no process `pid` runs. A zombie is nobody's work any more.
fn gone(pid: u32) -> bool {
    if cfg!(windows) {
        return true;
    }
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().expect("ps");
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    state.is_empty() || state.starts_with('Z')
}
