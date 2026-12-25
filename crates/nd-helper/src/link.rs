use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::process::{Process, Starting};
use crate::{Bounds, ENDED, ENDED_LATE, GONE, Message, NOT_STARTED, SOON, TOO_LONG, answer, process, services, sys};

type Answer = Result<Message, String>;
/// Where questions go in and their answers come out.
type Line = (Sender<(Message, Bounds)>, Receiver<Answer>);

const STOPPED: &str = "stopped";
/// How often a waiting asker looks whether its answer is still wanted.
const LOOK: Duration = Duration::from_millis(50);
/// How long a helper may take to be ready for its first question. One that takes longer is killed.
const START: Duration = Duration::from_secs(15);

/// A service at work. Clones are the same helper, which is killed with the last of them.
#[derive(Clone)]
pub struct Helper(Arc<Shared>);

struct Shared {
    line: Mutex<Line>,
    /// Answers in the helper's place once it is stopped.
    hang_up: Sender<Answer>,
    stopped: AtomicBool,
    process: Option<Arc<Process>>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            process.kill();
        }
    }
}

/// Starts the helper and hands it its questions, until nobody can ask any more.
fn work(
    service: &str,
    memory: u64,
    starting: &Starting,
    started: &Sender<Result<Option<Arc<Process>>, String>>,
    asked: &Receiver<(Message, Bounds)>,
    answers: &Sender<Answer>,
) {
    let Some(make) = services().get(service).copied() else {
        let _ = started.send(Err(format!("no service {service}")));
        return;
    };
    let (process, mut input, mut output) = match process::start(service, memory, starting) {
        Ok(Some((process, input, output))) => (Arc::new(process), input, output),
        Ok(None) => {
            let _ = started.send(Ok(None));
            let mut serve = make();
            for (question, _) in asked {
                if answers.send(answer(&mut serve, question)).is_err() {
                    break;
                }
            }
            return;
        }
        Err(e) => {
            let _ = started.send(Err(format!("{NOT_STARTED}: {e}")));
            return;
        }
    };
    if started.send(Ok(Some(process.clone()))).is_ok() {
        for (question, bounds) in asked {
            let sent = sys::send(&mut input, &question);
            drop(question);
            let answer = sent.map_err(|_| None).and_then(|()| process::read_answer(&mut output, &bounds));
            let ended = matches!(answer, Err(None));
            if ended {
                process.kill();
            }
            let over = process.is_killed();
            if answers.send(answer.map_err(|why| why.unwrap_or_else(|| ENDED.to_owned()))).is_err() || over {
                break;
            }
        }
    }
    process.reap();
}

impl Helper {
    /// Starts `service` in a helper that may take `memory` bytes. It waits until the helper is
    /// ready.
    pub fn start(service: &'static str, memory: u64) -> Result<Self, String> {
        let (questions, asked) = channel();
        let (answers, line) = channel::<Answer>();
        let (tell, started) = channel();
        let hang_up = answers.clone();
        let starting = Arc::new(Starting::default());
        let up = starting.clone();
        std::thread::Builder::new()
            .name(format!("nd-{service}"))
            .spawn(move || work(service, memory, &up, &tell, &asked, &answers))
            .map_err(|e| e.to_string())?;
        let process = started.recv_timeout(START).map_err(|_| {
            starting.give_up();
            NOT_STARTED
        })??;
        let line = Mutex::new((questions, line));
        Ok(Self(Arc::new(Shared { line, hang_up, stopped: AtomicBool::new(false), process })))
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.0.line.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Asks and waits, one asker at a time, for as long as `wanted` says so: `None`, with the
    /// helper stopped, once it does not. A helper that does not answer within `bounds` is
    /// stopped too. One that ended before its turn came answers [`GONE`].
    pub fn ask(&self, question: Message, bounds: &Bounds, wanted: impl Fn() -> bool) -> Option<Answer> {
        let line = self.line();
        if !self.is_alive() {
            return Some(Err(GONE.into()));
        }
        if line.0.send((question, *bounds)).is_err() {
            return Some(Err(ENDED.into()));
        }
        let asked = Instant::now();
        let end = asked + bounds.deadline;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match line.1.recv_timeout(left.min(LOOK)) {
                Ok(_) if self.is_stopped() => return Some(Err(STOPPED.into())),
                Ok(Err(why)) if why == ENDED && asked.elapsed() >= SOON => return Some(Err(ENDED_LATE.into())),
                Ok(answer) => return Some(answer),
                Err(RecvTimeoutError::Disconnected) => return Some(Err(ENDED.into())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !wanted() {
                self.stop();
                return None;
            }
            if left.is_zero() {
                self.stop();
                return Some(Err(TOO_LONG.into()));
            }
        }
    }

    /// Whether it is a process of its own, which the memory limit holds.
    pub fn is_limited(&self) -> bool {
        self.0.process.is_some()
    }

    /// Kills the helper. Who waits for an answer hears so at once.
    pub fn stop(&self) {
        if !self.0.stopped.swap(true, Ordering::SeqCst) {
            if let Some(process) = &self.0.process {
                process.kill();
            }
            let _ = self.0.hang_up.send(Err(STOPPED.into()));
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    /// Whether it can be asked again: neither stopped nor ended by itself.
    pub fn is_alive(&self) -> bool {
        !self.is_stopped() && self.0.process.as_ref().is_none_or(|p| !p.is_killed())
    }

    /// Whether both are clones of one helper.
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The helper's process, for a test to look at.
    #[doc(hidden)]
    pub fn pid(&self) -> Option<u32> {
        self.0.process.as_ref().map(|p| p.id())
    }
}
