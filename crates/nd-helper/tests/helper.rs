//! A helper that hangs, crashes or eats memory costs its app an error and nothing more.
#![cfg(not(target_arch = "wasm32"))]

use std::time::{Duration, Instant};

use nd_helper::{Helper, Limits, Message};

const LIMITS: Limits = Limits { memory: 256 << 20, deadline: Duration::from_secs(30) };

fn start(service: &'static str, limits: Limits) -> Helper {
    nd_helper::set_program(env!("CARGO_BIN_EXE_nd-helper-probe"));
    nd_helper::register(service, || unreachable!("runs in the helper"));
    Helper::start(service, limits).expect("a helper")
}

fn ask(helper: &Helper) -> Result<Message, String> {
    helper.ask(Message::new(&(), Vec::new()))
}

#[test]
fn it_answers_and_keeps_what_it_knows_between_questions() {
    let helper = start("echo", LIMITS);
    let body: Vec<u8> = (0..3_000_000u32).map(|i| i as u8).collect();
    for n in 1..=3u32 {
        let answer = helper.ask(Message::new(&(), body.clone())).unwrap();
        assert_eq!(answer.head::<u32>().unwrap(), n);
        assert_eq!(answer.body, body, "a print does not get in between");
    }
}

#[test]
fn one_past_its_deadline_is_killed() {
    let helper = start("sleep", Limits { deadline: Duration::from_millis(300), ..LIMITS });
    let started = Instant::now();
    assert!(ask(&helper).unwrap_err().contains("too long"));
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(helper.is_stopped());
    ends(helper.pid().unwrap());
    assert!(ask(&helper).is_err());
}

#[test]
fn a_crash_and_a_panic_are_errors() {
    assert!(ask(&start("abort", LIMITS)).unwrap_err().contains("ended"));
    let helper = start("panic", LIMITS);
    assert!(ask(&helper).unwrap_err().contains("failed"));
    assert!(ask(&helper).unwrap_err().contains("failed"), "it goes on after one");
}

#[test]
fn memory_past_the_limit_ends_the_helper_alone() {
    let started = Instant::now();
    assert!(ask(&start("eat", LIMITS)).unwrap_err().contains("ended"));
    assert!(started.elapsed() < LIMITS.deadline);
}

#[test]
fn stopping_wakes_who_waits_and_dropping_kills() {
    let helper = start("sleep", LIMITS);
    let pid = helper.pid().unwrap();
    let other = helper.clone();
    let waits = std::thread::spawn(move || ask(&other));
    std::thread::sleep(Duration::from_millis(100));
    helper.stop();
    assert_eq!(waits.join().unwrap().unwrap_err(), "stopped");
    ends(pid);

    let helper = start("echo", LIMITS);
    let pid = helper.pid().unwrap();
    drop(helper);
    ends(pid);
}

#[test]
fn an_answer_nobody_wants_any_more_is_not_waited_for() {
    let helper = start("sleep", LIMITS);
    let started = Instant::now();
    let wanted = || started.elapsed() < Duration::from_millis(200);
    assert_eq!(helper.ask_while(Message::new(&(), Vec::new()), wanted), None);
    assert!(started.elapsed() < Duration::from_secs(20));
    ends(helper.pid().unwrap());
}

#[cfg(unix)]
#[test]
fn what_a_helper_started_goes_with_it() {
    let helper = start("parent", LIMITS);
    let child: u32 = ask(&helper).unwrap().head().unwrap();
    assert!(!gone(child));
    helper.stop();
    ends(child);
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
