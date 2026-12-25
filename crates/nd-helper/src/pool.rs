use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::{Bounds, Helper, Message};

/// How long a helper is kept for the next question.
const KEPT: Duration = Duration::from_secs(20);
/// An answer larger than this leaves its helper with memory to give back.
const LARGE: usize = 64 << 20;

/// Helpers of one service that are kept for a while after a question, so that a folder looked
/// through file by file does not wait for a start each time. As many run as there are askers at
/// once. One that did not answer, or answered with an error, is not asked again.
pub struct Pool {
    service: &'static str,
    memory: u64,
    idle: Mutex<Idle>,
}

struct Idle {
    helpers: Vec<(Helper, Instant)>,
    swept: bool,
}

impl Pool {
    pub const fn new(service: &'static str, memory: u64) -> Self {
        Self { service, memory, idle: Mutex::new(Idle { helpers: Vec::new(), swept: false }) }
    }

    fn idle(&self) -> MutexGuard<'_, Idle> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// [`Helper::ask`] of a helper that is free, or a new one. `question` is told whether the
    /// helper is a process of its own.
    pub fn ask(
        &'static self,
        question: impl FnOnce(bool) -> Message,
        bounds: &Bounds,
        wanted: impl Fn() -> bool,
    ) -> Option<Result<Message, String>> {
        let kept = self.idle().helpers.pop().map(|(helper, _)| helper).filter(Helper::is_alive);
        let helper = match kept.map_or_else(|| Helper::start(self.service, self.memory), Ok) {
            Ok(helper) => helper,
            Err(e) => return Some(Err(e)),
        };
        let answer = helper.ask(question(helper.is_limited()), bounds, wanted)?;
        if answer.as_ref().is_ok_and(|m| m.body.len() <= LARGE) {
            self.keep(helper);
        }
        Some(answer)
    }

    fn keep(&'static self, helper: Helper) {
        let mut idle = self.idle();
        idle.helpers.push((helper, Instant::now()));
        if !idle.swept {
            let sweep = move || self.sweep();
            idle.swept = std::thread::Builder::new().name("nd-helpers".into()).spawn(sweep).is_ok();
            if !idle.swept {
                idle.helpers.clear();
            }
        }
    }

    /// Ends the helpers nobody has asked for a while, until there are none.
    fn sweep(&self) {
        loop {
            std::thread::sleep(KEPT / 4);
            let mut idle = self.idle();
            idle.helpers.retain(|(helper, since)| helper.is_alive() && since.elapsed() < KEPT);
            if idle.helpers.is_empty() {
                idle.swept = false;
                return;
            }
        }
    }
}
