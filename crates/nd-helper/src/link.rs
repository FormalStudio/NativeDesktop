use std::io::{BufReader, BufWriter};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::process::Process;
use crate::{Limits, Message, answer, process, services};

type Answer = Result<Message, String>;

const STOPPED: &str = "stopped";
const TOO_LONG: &str = "this file takes too long to read";
/// How often a waiting asker looks whether its answer is still wanted.
const LOOK: Duration = Duration::from_millis(50);

/// A service at work. Clones are the same helper, which is killed with the last of them.
#[derive(Clone)]
pub struct Helper(Arc<Shared>);

struct Shared {
    limits: Limits,
    line: Mutex<(Sender<Message>, Receiver<Answer>)>,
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

impl Helper {
    pub fn start(service: &'static str, limits: Limits) -> Result<Self, String> {
        let make = services().get(service).copied().ok_or_else(|| format!("no service {service}"))?;
        let (questions, asked) = channel::<Message>();
        let (answers, line) = channel::<Answer>();
        let hang_up = answers.clone();
        let mut at_work = None;
        let work: Box<dyn FnOnce() + Send> = match process::start(service, limits)? {
            Some((process, input, output)) => {
                let process = Arc::new(process);
                at_work = Some(process.clone());
                Box::new(move || {
                    let (mut input, mut output) = (BufWriter::new(input), BufReader::new(output));
                    for question in asked {
                        let gone = || Err("the helper ended on this file".to_owned());
                        let sent = question.write(false, &mut input);
                        drop(question);
                        let answer = match sent.and_then(|()| Message::read(&mut output)) {
                            Ok(Some((false, message))) => Ok(message),
                            Ok(Some((true, message))) => Err(String::from_utf8_lossy(&message.head).into_owned()),
                            Ok(None) | Err(_) => {
                                process.kill();
                                gone()
                            }
                        };
                        let over = process.is_killed();
                        if answers.send(answer).is_err() || over {
                            break;
                        }
                    }
                    process.reap();
                })
            }
            None => Box::new(move || {
                let mut serve = make();
                for question in asked {
                    if answers.send(answer(&mut serve, question)).is_err() {
                        break;
                    }
                }
            }),
        };
        std::thread::Builder::new().name(format!("nd-{service}")).spawn(work).map_err(|e| e.to_string())?;
        let line = Mutex::new((questions, line));
        Ok(Self(Arc::new(Shared { limits, line, hang_up, stopped: AtomicBool::new(false), process: at_work })))
    }

    fn line(&self) -> MutexGuard<'_, (Sender<Message>, Receiver<Answer>)> {
        self.0.line.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Asks and waits, one asker at a time. A helper that does not answer by its deadline is
    /// stopped.
    pub fn ask(&self, question: Message) -> Answer {
        self.ask_while(question, || true).unwrap_or_else(|| Err(STOPPED.into()))
    }

    /// [`ask`](Self::ask) for as long as `wanted` says so: `None`, with the helper stopped, once
    /// it does not.
    pub fn ask_while(&self, question: Message, wanted: impl Fn() -> bool) -> Option<Answer> {
        const GONE: &str = "the helper is gone";
        let line = self.line();
        if self.is_stopped() {
            return Some(Err(STOPPED.into()));
        }
        if line.0.send(question).is_err() {
            return Some(Err(GONE.into()));
        }
        let end = Instant::now() + self.0.limits.deadline;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match line.1.recv_timeout(left.min(LOOK)) {
                Ok(_) if self.is_stopped() => return Some(Err(STOPPED.into())),
                Ok(answer) => return Some(answer),
                Err(RecvTimeoutError::Disconnected) => return Some(Err(GONE.into())),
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
