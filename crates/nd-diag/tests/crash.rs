//! The crash helper, as `nd-diag-probe` runs it: it dumps a crash, ends with its app and sleeps
//! in between.
#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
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
        let start = Instant::now();
        let logged = || {
            let logs = fs::read_dir(probe.data.path().join("logs")).into_iter().flatten().flatten();
            logs.filter_map(|log| fs::read_to_string(log.path()).ok())
                .any(|log| log.contains("crash helper unavailable: not ready after 10 s"))
        };
        while !logged() {
            assert!(start.elapsed() < Duration::from_secs(20), "nothing in the log");
            std::thread::sleep(Duration::from_millis(100));
        }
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
