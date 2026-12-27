//! The crash helper, as `nd-diag-probe` runs it: it dumps a crash, ends with its app and sleeps
//! in between.
#![cfg(not(target_arch = "wasm32"))]

use std::fs;
#[cfg(unix)]
use std::io::Read;
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
#[cfg(unix)]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

struct Probe {
    app: Child,
    says: BufReader<ChildStdout>,
    data: tempfile::TempDir,
}

impl Probe {
    /// An app whose helper is up.
    fn start() -> Self {
        Self::start_after("")
    }

    /// An app whose `main` does `first` before it gets to its diagnostics, and so does its helper.
    fn start_after(first: &str) -> Self {
        let data = tempfile::tempdir().expect("tempdir");
        let mut app = Command::new(env!("CARGO_BIN_EXE_nd-diag-probe"))
            .arg(data.path())
            .env_remove("ND_DIAG_CRASH_HANDLER")
            .env("ND_PROBE_FIRST", first)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the probe");
        let says = BufReader::new(app.stdout.take().expect("its output"));
        let mut probe = Self { app, says, data };
        assert_eq!(probe.line(), "starting");
        assert_eq!(probe.line(), "ready");
        probe
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.says.read_line(&mut line).expect("a line");
        line.trim_end().to_owned()
    }

    fn tell(&mut self, what: &str) {
        writeln!(self.app.stdin.as_mut().expect("its input"), "{what}").expect("the probe listens");
    }

    fn bundles(&self, kind: &str) -> Vec<PathBuf> {
        let entries = fs::read_dir(self.data.path().join("diagnostics")).expect("diagnostics");
        entries.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(kind)).collect()
    }

    fn wait_for_log(&self, text: &str) {
        let start = Instant::now();
        let logged = || {
            let logs = fs::read_dir(self.data.path().join("logs")).into_iter().flatten().flatten();
            logs.filter_map(|log| fs::read_to_string(log.path()).ok()).any(|log| log.contains(text))
        };
        while !logged() {
            assert!(start.elapsed() < Duration::from_secs(20), "nothing in the log");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The helper's process id, found by its arguments: the data dir is this test's alone.
    #[cfg(unix)]
    fn helper(&self) -> Option<u32> {
        let out = Command::new("ps").args(["-A", "-ww", "-o", "pid=,args="]).output().expect("ps");
        let dir = self.data.path().to_str().expect("utf-8");
        let all = String::from_utf8_lossy(&out.stdout);
        let line = all.lines().find(|l| l.contains("--nd-crash-handler") && l.contains(dir))?;
        line.split_whitespace().next()?.parse().ok()
    }

    #[cfg(unix)]
    fn assert_helper_ends(&self) {
        self.assert_helper_ends_within(Duration::from_secs(5));
    }

    #[cfg(unix)]
    fn assert_helper_ends_within(&self, limit: Duration) {
        let start = Instant::now();
        while let Some(helper) = self.helper() {
            assert!(start.elapsed() < limit, "helper {helper} outlives its app");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Kills the app while a copy of it lives, which holds the app's end of the line open.
    #[cfg(unix)]
    fn assert_helper_ends_with_a_forked_app(&mut self, limit: Duration) {
        assert!(self.helper().is_some());
        self.tell("fork");
        let copy: libc::pid_t = self.line().parse().expect("the copy's id");
        self.app.kill().expect("SIGKILL");
        self.app.wait().expect("its end");
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.assert_helper_ends_within(limit)));
        // SAFETY: takes no pointer. The copy only pauses, so the number is still its own.
        unsafe { libc::kill(copy, libc::SIGKILL) };
        ended.unwrap_or_else(|e| std::panic::resume_unwind(e));
    }

    /// One crash bundle, with a dump.
    fn assert_crash(&self) {
        let crashes = self.bundles("-crash");
        assert_eq!(crashes.len(), 1, "{crashes:?}");
        let crash = fs::read(crashes[0].join("crash.json")).expect("crash.json");
        let crash: serde_json::Value = serde_json::from_slice(&crash).expect("json");
        assert_eq!(crash["minidump"], true, "{crash}");
        let dump = fs::read(crashes[0].join("minidump.dmp")).expect("minidump.dmp");
        assert!(dump.starts_with(b"MDMP"), "{} bytes", dump.len());
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.app.kill();
        let _ = self.app.wait();
    }
}

mod gate_m1 {
    use super::*;

    /// The probe has filed a report with a dump by then, which the helper has to outlast.
    #[test]
    fn a_crash_leaves_a_minidump_and_no_helper() {
        let mut probe = Probe::start();
        assert!(probe.bundles("-crash").is_empty());
        probe.tell("crash");
        assert_eq!(probe.app.wait().expect("its end").code(), Some(70));
        probe.assert_crash();
        #[cfg(unix)]
        probe.assert_helper_ends();
    }

    #[cfg(unix)]
    #[test]
    fn the_helper_ends_with_a_killed_app() {
        let mut probe = Probe::start();
        assert!(probe.helper().is_some());
        probe.app.kill().expect("SIGKILL");
        probe.app.wait().expect("its end");
        probe.assert_helper_ends();
    }

    /// The line does not tell of the app's end then.
    #[cfg(unix)]
    #[test]
    fn the_helper_ends_with_a_killed_app_that_forked() {
        Probe::start().assert_helper_ends_with_a_forked_app(Duration::from_secs(4));
    }

    /// Without `pidfd_open` the helper looks for its app every five seconds.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_helper_ends_with_a_forked_app_without_pidfd() {
        Probe::start_after("no-pidfd").assert_helper_ends_with_a_forked_app(Duration::from_secs(15));
    }

    /// Another process's signal ends the app as well, and says so with a bundle.
    #[cfg(unix)]
    #[test]
    fn a_signal_from_outside_is_a_crash() {
        // On macOS crash-handler sees faults as exceptions, which a sent SIGSEGV is not.
        let signals = if cfg!(target_os = "macos") { &[libc::SIGABRT][..] } else { &[libc::SIGABRT, libc::SIGSEGV] };
        for &signal in signals {
            let mut probe = Probe::start();
            let mut reports = probe.bundles("-report").into_iter().map(|b| b.join("minidump.dmp"));
            let report = reports.rfind(|dump| dump.exists()).expect("a report with a dump");
            let before = fs::read(&report).expect("its dump");
            // `wait` closes the app's input, which ends its `main`. Any thread may take the signal,
            // so that end could come before the dump's.
            let input = probe.app.stdin.take();
            // SAFETY: takes no pointer. The app is this test's child and has not been waited for.
            unsafe { libc::kill(probe.app.id() as libc::pid_t, signal) };
            let end = probe.app.wait().expect("its end");
            drop(input);
            assert_eq!(end.code(), Some(70), "{end} after signal {signal}");
            probe.assert_crash();
            assert!(before == fs::read(&report).expect("its dump"), "the report's dump was replaced");
        }
    }

    /// The app's `main` runs in the helper up to its diagnostics, whatever it does with the
    /// standard descriptors.
    fn crash_after(first: &str) {
        let data = tempfile::tempdir().expect("tempdir");
        let mut app = Command::new(env!("CARGO_BIN_EXE_nd-diag-probe"))
            .arg(data.path())
            .arg("crash")
            .env_remove("ND_DIAG_CRASH_HANDLER")
            .env("ND_PROBE_FIRST", first)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the probe");
        let _ = writeln!(app.stdin.as_mut().expect("its input"), "a line");
        let says = BufReader::new(app.stdout.take().expect("its output"));
        let mut probe = Probe { app, says, data };
        assert_eq!(probe.app.wait().expect("its end").code(), Some(70));
        probe.assert_crash();
    }

    #[cfg(unix)]
    #[test]
    fn an_app_that_redirects_its_output_first_keeps_its_helper() {
        crash_after("redirect");
    }

    #[cfg(unix)]
    #[test]
    fn an_app_that_closes_its_input_and_output_first_keeps_its_helper() {
        crash_after("close");
    }

    #[test]
    fn an_app_that_reads_its_input_first_keeps_its_helper() {
        crash_after("read");
    }

    #[test]
    fn a_helper_that_is_never_ready_is_given_up_with_a_log_line() {
        let probe = Probe::start_after("hang");
        probe.wait_for_log("crash helper unavailable: not ready after 10 s");
        #[cfg(unix)]
        probe.assert_helper_ends();
    }

    #[cfg(unix)]
    #[test]
    fn a_report_without_the_helper_does_not_end_an_app_with_the_default_sigpipe() {
        let mut probe = Probe::start();
        probe.tell("default sigpipe");
        assert_eq!(probe.line(), "done");
        let helper = probe.helper().expect("a helper");
        // SAFETY: takes no pointer. The app does not wait for its helper, so the number is its own.
        unsafe { libc::kill(helper as libc::pid_t, libc::SIGKILL) };
        probe.assert_helper_ends();
        probe.tell("report");
        assert_eq!(probe.line(), "false", "a report without a dump");
        assert!(probe.app.try_wait().expect("its state").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_of_a_forked_copy_is_not_the_apps() {
        let mut probe = Probe::start();
        probe.tell("fork and crash");
        assert_eq!(probe.line(), "true", "a signal ended the copy");
        assert!(probe.bundles("-crash").is_empty());
        probe.tell("crash");
        assert_eq!(probe.app.wait().expect("its end").code(), Some(70));
        probe.assert_crash();
    }

    /// Whoever the probe connects to where its descriptors were. Socket paths are short on macOS,
    /// whose temporary directory is not.
    #[cfg(unix)]
    struct Strangers {
        dir: tempfile::TempDir,
        over: Arc<AtomicBool>,
        connections: std::thread::JoinHandle<Vec<UnixStream>>,
    }

    #[cfg(unix)]
    impl Strangers {
        fn listen() -> Self {
            let dir = tempfile::tempdir_in("/tmp").expect("tempdir");
            let listener = UnixListener::bind(dir.path().join("s")).expect("a listener");
            let over = Arc::new(AtomicBool::new(false));
            let last = over.clone();
            let connections = std::thread::spawn(move || {
                let mut all = Vec::new();
                while let Ok((connection, _)) = listener.accept() {
                    all.push(connection);
                    if last.load(Ordering::Acquire) {
                        listener.set_nonblocking(true).expect("no more waiting");
                    }
                }
                all
            });
            Self { dir, over, connections }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("s")
        }

        fn command(&self) -> String {
            format!("reuse {}", self.path().display())
        }

        /// After the end of every process that connected.
        fn assert_heard_nothing(self) {
            self.over.store(true, Ordering::Release);
            drop(UnixStream::connect(self.path()).expect("the listener"));
            let connections = self.connections.join().expect("the connections");
            assert!(connections.len() > 40, "{}", connections.len());
            for mut connection in connections {
                connection.set_nonblocking(false).expect("a wait");
                // macOS refuses a limit on a connection whose other end is gone, which needs none.
                let _ = connection.set_read_timeout(Some(Duration::from_secs(5)));
                let mut said = Vec::new();
                connection.read_to_end(&mut said).expect("its end");
                assert_eq!(said, b"");
            }
        }
    }

    #[cfg(unix)]
    impl Probe {
        /// The app ends by the signal of its own crash, with no bundle.
        fn assert_crash_is_the_systems(&mut self, limit: Duration) {
            self.tell("crash");
            self.assert_ends_by(&[libc::SIGSEGV, libc::SIGBUS], limit);
        }

        fn assert_ends_by(&mut self, signals: &[libc::c_int], limit: Duration) {
            let start = Instant::now();
            let end = loop {
                if let Some(end) = self.app.try_wait().expect("its state") {
                    break end;
                }
                assert!(start.elapsed() < limit, "the app hangs in its crash");
                std::thread::sleep(Duration::from_millis(20));
            };
            assert!(end.signal().is_some_and(|signal| signals.contains(&signal)), "{end}");
            assert!(self.bundles("-crash").is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_of_an_app_that_closed_the_line_ends_it_by_its_signal() {
        let mut probe = Probe::start();
        probe.tell("close above");
        assert_eq!(probe.line(), "done");
        probe.assert_helper_ends();
        probe.assert_crash_is_the_systems(Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_from_outside_ends_an_app_that_closed_the_line() {
        let mut probe = Probe::start();
        probe.tell("close above");
        assert_eq!(probe.line(), "done");
        // SAFETY: takes no pointer. The app is this test's child and has not been waited for.
        unsafe { libc::kill(probe.app.id() as libc::pid_t, libc::SIGABRT) };
        probe.assert_ends_by(&[libc::SIGABRT], Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_leaves_a_descriptor_alone_that_took_the_lines_number() {
        let strangers = Strangers::listen();
        let mut probe = Probe::start();
        probe.tell(&strangers.command());
        assert_eq!(probe.line(), "done");
        probe.assert_crash_is_the_systems(Duration::from_secs(5));
        strangers.assert_heard_nothing();
    }

    /// The helper runs that `main` too and has no line then.
    #[cfg(unix)]
    #[test]
    fn an_app_that_reuses_descriptors_before_its_diagnostics_runs_without_a_helper() {
        let strangers = Strangers::listen();
        let mut probe = Probe::start_after(&strangers.command());
        probe.wait_for_log("crash helper unavailable: it ended before it was ready");
        probe.assert_helper_ends();
        probe.app.kill().expect("SIGKILL");
        probe.app.wait().expect("its end");
        strangers.assert_heard_nothing();
    }

    /// Its line's number is a socket with another inode, which `main` could have opened there.
    #[cfg(unix)]
    #[test]
    fn a_helper_leaves_a_descriptor_alone_that_is_not_its_line() {
        let data = tempfile::tempdir().expect("tempdir");
        let (mut ours, theirs) = UnixStream::pair().expect("sockets");
        let mut helper = Command::new(env!("CARGO_BIN_EXE_nd-diag-probe"))
            .args(["--nd-crash-handler", &std::process::id().to_string(), "0:1"])
            .arg(data.path())
            .stdin(OwnedFd::from(theirs))
            .stdout(Stdio::null())
            .spawn()
            .expect("the helper");
        let mut said = Vec::new();
        ours.set_read_timeout(Some(Duration::from_secs(5))).expect("a limit");
        let heard = ours.read_to_end(&mut said);
        let _ = helper.kill();
        helper.wait().expect("its end");
        heard.expect("the helper ends");
        assert_eq!(said, b"");
    }

    /// Runs `during` while the helper is stopped, which then goes on.
    #[cfg(unix)]
    fn with_a_silent_helper(probe: &mut Probe, during: impl FnOnce(&mut Probe)) {
        let helper = probe.helper().expect("a helper") as libc::pid_t;
        // SAFETY: takes no pointer. The app does not wait for its helper, so the number is its own.
        unsafe { libc::kill(helper, libc::SIGSTOP) };
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| during(probe)));
        // SAFETY: as above.
        unsafe { libc::kill(helper, libc::SIGCONT) };
        ended.unwrap_or_else(|e| std::panic::resume_unwind(e));
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_gives_a_silent_helper_up() {
        with_a_silent_helper(&mut Probe::start(), |probe| {
            probe.assert_crash_is_the_systems(Duration::from_secs(25));
        });
    }

    /// Its answer comes after all, which must not count for the next report.
    #[cfg(unix)]
    #[test]
    fn a_report_gives_a_silent_helper_up_for_good() {
        let mut probe = Probe::start();
        with_a_silent_helper(&mut probe, |probe| {
            probe.tell("report");
            assert_eq!(probe.line(), "false", "a report without a dump");
        });
        probe.assert_helper_ends();
        probe.tell("report");
        assert_eq!(probe.line(), "false", "a report without a dump");
    }

    /// The helper's child that writes a dump of the app, which stands still.
    #[cfg(target_os = "linux")]
    struct MidDump {
        helper: libc::pid_t,
        writer: libc::pid_t,
    }

    #[cfg(target_os = "linux")]
    impl MidDump {
        /// Stops the writer of a report's dump before the dump is done, before or after it began
        /// the file.
        fn stop(probe: &mut Probe, has_begun: bool) -> Self {
            probe.tell("threads");
            assert_eq!(probe.line(), "done");
            let helper = probe.helper().expect("a helper") as libc::pid_t;
            let children = format!("/proc/{helper}/task/{helper}/children");
            let others = fs::read_to_string(&children).expect("the helper's children");
            let is_other = |child: &str| others.split_whitespace().any(|other| other == child);
            for _ in 0..100 {
                let before = probe.bundles("-report");
                let is_begun = |probe: &Probe| {
                    let reports = probe.bundles("-report").into_iter().filter(|b| !before.contains(b));
                    reports.map(|b| b.join("minidump.part")).any(|d| fs::metadata(d).is_ok_and(|d| d.len() > 0))
                };
                probe.tell("report");
                let start = Instant::now();
                let writer = loop {
                    let children = fs::read_to_string(&children).expect("the helper's children");
                    if let Some(writer) = children.split_whitespace().find(|child| !is_other(child)) {
                        break Some(writer.parse::<libc::pid_t>().expect("a number"));
                    }
                    // It came and went while this test was not running.
                    if start.elapsed() > Duration::from_secs(1) {
                        break None;
                    }
                };
                let Some(writer) = writer else {
                    probe.line();
                    continue;
                };
                let state = || fs::read_to_string(format!("/proc/{writer}/stat")).unwrap_or_default();
                let is_there = |probe: &Probe| if has_begun { is_begun(probe) } else { probe.stands_still() };
                while !is_there(probe) && !state().is_empty() {}
                // SAFETY: takes no pointer. The number was the writer's a moment ago.
                unsafe { libc::kill(writer, libc::SIGSTOP) };
                std::thread::sleep(Duration::from_millis(20));
                if state().contains(") T ") && probe.stands_still() && is_begun(probe) == has_begun {
                    return Self { helper, writer };
                }
                // Also when it has yet to act on the signal, which would stop it later.
                if !state().is_empty() {
                    // SAFETY: takes no pointer. The helper waits for its writer before it answers.
                    unsafe { libc::kill(writer, libc::SIGCONT) };
                }
                probe.line();
            }
            panic!("every dump was done too soon");
        }
    }

    #[cfg(target_os = "linux")]
    impl Probe {
        /// Stopped or traced.
        fn stands_still(&self) -> bool {
            let stat = fs::read_to_string(format!("/proc/{}/stat", self.app.id())).expect("the app");
            stat.contains(") T ") || stat.contains(") t ")
        }

        fn assert_goes_on(&self) {
            let start = Instant::now();
            while self.stands_still() {
                assert!(start.elapsed() < Duration::from_secs(10), "the app stands still");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_killed_writer_lets_the_app_go_on() {
        let mut probe = Probe::start();
        let dump = MidDump::stop(&mut probe, false);
        // SAFETY: takes no pointer. The writer is stopped.
        unsafe { libc::kill(dump.writer, libc::SIGKILL) };
        probe.assert_goes_on();
        assert_eq!(probe.line(), "false", "a report without a dump");
        probe.tell("report");
        assert_eq!(probe.line(), "true", "the helper is there for the next");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stuck_writer_is_given_up() {
        let mut probe = Probe::start();
        MidDump::stop(&mut probe, false);
        assert_eq!(probe.line(), "false", "a report without a dump");
        probe.tell("report");
        assert_eq!(probe.line(), "true", "the helper is there for the next");
    }

    /// Longer than the app waits for a helper that does nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_slow_dump_is_waited_for() {
        let mut probe = Probe::start();
        let dump = MidDump::stop(&mut probe, false);
        std::thread::sleep(Duration::from_secs(12));
        // SAFETY: takes no pointer. The helper has not waited for the writer, which is stopped.
        unsafe { libc::kill(dump.writer, libc::SIGCONT) };
        assert_eq!(probe.line(), "true");
        probe.tell("report");
        assert_eq!(probe.line(), "true", "the line is there for the next");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dump_outlives_its_helper() {
        let mut probe = Probe::start();
        let dump = MidDump::stop(&mut probe, false);
        // SAFETY: takes no pointer. The writer is stopped.
        unsafe {
            libc::kill(dump.helper, libc::SIGKILL);
            libc::kill(dump.writer, libc::SIGCONT);
        }
        probe.assert_goes_on();
        assert_eq!(probe.line(), "true");
    }

    /// Nobody is left to resume the app then but the kernel.
    #[cfg(target_os = "linux")]
    fn kill_the_helper_and_its_writer(first: &str, has_begun: bool) {
        let mut probe = Probe::start_after(first);
        let dump = MidDump::stop(&mut probe, has_begun);
        // SAFETY: takes no pointer. The writer is stopped.
        unsafe {
            libc::kill(dump.helper, libc::SIGKILL);
            libc::kill(dump.writer, libc::SIGKILL);
        }
        probe.assert_goes_on();
        probe.line();
        probe.tell("report");
        assert_eq!(probe.line(), "false", "a report without a dump");
        let mut reports = probe.bundles("-report");
        reports.retain(|bundle| bundle.join("minidump.part").exists());
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(!reports[0].join("minidump.dmp").exists(), "a piece passes for a dump");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_app_goes_on_when_the_helper_and_its_writer_are_killed() {
        kill_the_helper_and_its_writer("", true);
    }

    /// The writer has sent its `SIGSTOP` and has yet to trace the last thread.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stopped_app_goes_on_when_the_helper_and_its_writer_are_killed() {
        kill_the_helper_and_its_writer("", false);
    }

    /// The helper runs that `main` too, and its child outlives it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_from_before_the_diagnostics_does_not_keep_the_line() {
        kill_the_helper_and_its_writer("child", false);
    }

    /// Between two requests the end of the line is no reason to resume an app that somebody stopped.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_end_of_a_helper_at_rest_leaves_a_stopped_app_alone() {
        let probe = Probe::start();
        let helper = probe.helper().expect("a helper");
        // SAFETY: takes no pointer. The app is this test's child, and does not wait for its helper.
        unsafe {
            libc::kill(probe.app.id() as libc::pid_t, libc::SIGSTOP);
            libc::kill(helper as libc::pid_t, libc::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(probe.stands_still());
    }

    /// Also when the app's `main` wants nothing of the signal that ends it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stuck_writer_ends_without_its_helper() {
        let mut probe = Probe::start_after("no-alarm");
        let before = probe.bundles("-report");
        let dump = MidDump::stop(&mut probe, false);
        // SAFETY: takes no pointer. The writer is stopped, and only this test lets it go on, which
        // is when it takes the signal of its limit.
        unsafe {
            libc::kill(dump.helper, libc::SIGKILL);
            std::thread::sleep(Duration::from_secs(63));
            libc::kill(dump.writer, libc::SIGCONT);
        }
        probe.assert_goes_on();
        probe.line();
        let mut reports = probe.bundles("-report");
        reports.retain(|bundle| !before.contains(bundle));
        reports.sort();
        assert!(!reports.last().expect("the report").join("minidump.dmp").exists(), "the writer went on");
    }

    /// An app that ran out of processes and threads crashes for that very reason.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_helper_that_cannot_fork_writes_the_dump() {
        crash_after("no-fork");
    }

    /// The limit of that dump would end the helper, and not a child of it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_helper_that_wrote_a_dump_itself_is_there_after_its_limit() {
        let mut probe = Probe::start_after("no-fork");
        probe.tell("report");
        assert_eq!(probe.line(), "true");
        std::thread::sleep(Duration::from_secs(63));
        probe.tell("report");
        assert_eq!(probe.line(), "true", "the helper is there for the next");
    }

    #[cfg(unix)]
    #[test]
    fn a_stack_overflow_leaves_a_minidump() {
        for what in ["overflow", "overflow a thread"] {
            let mut probe = Probe::start();
            probe.tell(what);
            assert_eq!(probe.app.wait().expect("its end").code(), Some(70), "{what}");
            probe.assert_crash();
        }
    }

    /// An app whose threads a stand-in for its helper has suspended.
    #[cfg(windows)]
    struct HeldApp {
        probe: Probe,
        holder: Child,
        reports: usize,
    }

    #[cfg(windows)]
    impl HeldApp {
        fn start() -> Self {
            let mut probe = Probe::start();
            let mut holder = Command::new(env!("CARGO_BIN_EXE_nd-diag-probe"))
                .env("ND_PROBE_FIRST", format!("hold {}", probe.app.id()))
                .stdout(Stdio::piped())
                .spawn()
                .expect("the stand-in");
            let mut said = String::new();
            BufReader::new(holder.stdout.take().expect("its output")).read_line(&mut said).expect("a line");
            assert_eq!(said.trim_end(), "held");
            let reports = probe.bundles("-report").len();
            probe.tell("report");
            let held = Self { probe, holder, reports };
            std::thread::sleep(Duration::from_secs(2));
            assert!(!held.runs(), "nothing holds the app");
            held
        }

        fn runs(&self) -> bool {
            self.probe.bundles("-report").len() > self.reports
        }

        fn assert_goes_on(&mut self, limit: Duration) {
            let start = Instant::now();
            while !self.runs() {
                assert!(start.elapsed() < limit, "the app stands still");
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(self.probe.line(), "true");
        }
    }

    #[cfg(windows)]
    impl Drop for HeldApp {
        fn drop(&mut self) {
            let _ = self.holder.kill();
            let _ = self.holder.wait();
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_guard_of_a_killed_helper_lets_the_app_go_on() {
        let mut held = HeldApp::start();
        held.holder.kill().expect("its end");
        held.assert_goes_on(Duration::from_secs(20));
    }

    #[cfg(windows)]
    #[test]
    fn the_guard_of_a_stuck_helper_ends_it_at_the_limit() {
        let mut held = HeldApp::start();
        std::thread::sleep(Duration::from_secs(40));
        assert!(!held.runs(), "the guard gave the helper up before its limit");
        held.assert_goes_on(Duration::from_secs(45));
        assert!(held.holder.try_wait().expect("its state").is_some(), "the helper is still there");
    }

    /// The system's report has the thread only when the kernel's own signal ends the app.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_stack_overflow_without_the_helper_ends_the_app_by_its_signal() {
        let mut probe = Probe::start();
        let helper = probe.helper().expect("a helper");
        // SAFETY: takes no pointer. The app does not wait for its helper, so the number is its own.
        unsafe { libc::kill(helper as libc::pid_t, libc::SIGKILL) };
        probe.assert_helper_ends();
        probe.tell("overflow");
        probe.assert_ends_by(&[libc::SIGSEGV], Duration::from_secs(10));
    }

    /// The wakeup budget of a helper at rest is none at all: it runs for as long as its app does.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_helper_never_wakes_at_rest() {
        const REST: Duration = Duration::from_secs(20);
        /// How often each of the process's threads left the processor.
        fn switches(pid: u32) -> Vec<(PathBuf, u64)> {
            let tasks = fs::read_dir(format!("/proc/{pid}/task")).expect("the helper runs");
            let mut threads: Vec<_> = tasks
                .map(|task| {
                    let path = task.expect("a thread").path();
                    let status = fs::read_to_string(path.join("status")).expect("its status");
                    let counts = status.lines().filter_map(|l| l.split_once("_ctxt_switches:"));
                    (path, counts.map(|(_, n)| n.trim().parse::<u64>().expect("a count")).sum())
                })
                .collect();
            threads.sort();
            threads
        }
        let probe = Probe::start();
        let helper = probe.helper().expect("a helper");
        std::thread::sleep(Duration::from_secs(1));
        let before = switches(helper);
        std::thread::sleep(REST);
        let after = switches(helper);
        let sum = |threads: &[(PathBuf, u64)]| threads.iter().map(|t| t.1).sum::<u64>();
        println!("nd-budget: crash_helper rest_s={} wakeups={}", REST.as_secs(), sum(&after) - sum(&before));
        assert_eq!(before, after, "the helper woke up within {REST:?}");
    }
}
