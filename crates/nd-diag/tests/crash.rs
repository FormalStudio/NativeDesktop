//! The crash helper, as `nd-diag-probe` runs it: it dumps a crash, ends with its app and sleeps
//! in between.
#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

struct Probe {
    app: Child,
    says: BufReader<ChildStdout>,
    data: tempfile::TempDir,
}

impl Probe {
    /// An app whose helper is up.
    fn start() -> Self {
        let data = tempfile::tempdir().expect("tempdir");
        let mut app = Command::new(env!("CARGO_BIN_EXE_nd-diag-probe"))
            .arg(data.path())
            .env_remove("ND_DIAG_CRASH_HANDLER")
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
        let start = Instant::now();
        while let Some(helper) = self.helper() {
            assert!(start.elapsed() < Duration::from_secs(5), "helper {helper} outlives its app");
            std::thread::sleep(Duration::from_millis(20));
        }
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
        let crashes = probe.bundles("-crash");
        assert_eq!(crashes.len(), 1, "{crashes:?}");
        let dump = fs::read(crashes[0].join("minidump.dmp")).expect("minidump.dmp");
        assert!(dump.starts_with(b"MDMP"), "{} bytes", dump.len());
        let crash = fs::read(crashes[0].join("crash.json")).expect("crash.json");
        let crash: serde_json::Value = serde_json::from_slice(&crash).expect("json");
        assert_eq!(crash["minidump"], true, "{crash}");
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

    /// The copy holds the app's end of the line open, so the line does not tell of the app's end.
    #[cfg(unix)]
    #[test]
    fn the_helper_ends_with_a_killed_app_that_forked() {
        let mut probe = Probe::start();
        assert!(probe.helper().is_some());
        probe.tell("fork");
        let copy: libc::pid_t = probe.line().parse().expect("the copy's id");
        probe.app.kill().expect("SIGKILL");
        probe.app.wait().expect("its end");
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe.assert_helper_ends()));
        // SAFETY: takes no pointer. The copy only pauses, so the number is still its own.
        unsafe { libc::kill(copy, libc::SIGKILL) };
        ended.unwrap_or_else(|e| std::panic::resume_unwind(e));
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
