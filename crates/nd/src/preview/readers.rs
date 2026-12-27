//! The threads that read files for the previews of an app. A call to a dead disk or server hangs
//! for as long as the system lets it and cannot be ended, so a read is given up after a time while
//! its thread stays, and there are only so many of those.

#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use nd_preview::{Cancel, FileStamp, Loaded};

use super::off_the_ui;
use super::page::Job;
use crate::prelude::*;

type Read = Arc<dyn Fn(&Job, &Cancel) -> Loaded + Send + Sync>;

#[derive(Clone)]
pub(super) struct Readers {
    pub read: Read,
    /// Threads at once, those of reads that were given up included.
    pub most: usize,
    /// How long a file waits for one of them.
    pub patience: Duration,
    /// How long a read may take: longer than any helper gets.
    pub deadline: Duration,
    /// The threads there are now.
    pub running: Arc<AtomicUsize>,
}

impl Default for Readers {
    fn default() -> Self {
        Self {
            read: Arc::new(|Job { asked, is_changing, .. }, cancel| {
                let read = if *is_changing { nd_preview::read_changing } else { nd_preview::read };
                read(&asked.data, &asked.name, &asked.mime, cancel)
            }),
            most: 8,
            patience: Duration::from_secs(2),
            deadline: Duration::from_secs(30),
            running: Arc::default(),
        }
    }
}

impl Readers {
    /// Those of the app.
    pub fn of(cx: &mut App) -> Self {
        if let Some(readers) = cx.try_global::<Self>() {
            return readers.clone();
        }
        let readers = Self::default();
        cx.set_global(readers.clone());
        readers
    }

    pub fn has_room(&self) -> bool {
        self.running.load(Ordering::SeqCst) < self.most
    }

    /// Does `job` on a thread of its own, which finds `None` when the file is as it was the last time. False
    /// where the system gives no thread.
    pub fn start(&self, job: Job, cancel: Cancel, done: impl FnOnce(Option<Loaded>, &mut App) + 'static) -> bool {
        let read = self.read.clone();
        let work = move || {
            let is_known = job.known.is_some() && job.asked.data.path().and_then(FileStamp::at) == job.known;
            (!is_known).then(|| read(&job, &cancel))
        };
        self.run(work, done)
    }

    /// Does `work` with a file on a thread of its own, one among those that are counted.
    pub fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(T, &mut App) + 'static,
    ) -> bool {
        let running = Running::one(&self.running);
        off_the_ui(
            move || {
                let _running = running;
                work()
            },
            done,
        )
    }
}

/// One thread among those that are counted, until it ends or was never there.
struct Running(Arc<AtomicUsize>);

impl Running {
    fn one(all: &Arc<AtomicUsize>) -> Self {
        all.fetch_add(1, Ordering::SeqCst);
        Self(all.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(not(target_arch = "wasm32"))]
type Work = Box<dyn FnOnce() + Send>;

/// What waits for a thread without having one: a folder of videos asks for all of its posters at once.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Queue {
    /// Threads at once.
    most: usize,
    waiting: Mutex<(usize, VecDeque<(Cancel, Work)>)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Queue {
    pub const fn new(most: usize) -> Self {
        Self { most, waiting: Mutex::new((0, VecDeque::new())) }
    }

    /// Lets go of what was cancelled and still waits, with all that it holds. Whoever cancels calls this: the
    /// threads may all be held up.
    pub fn prune(&self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let all = std::mem::take(&mut waiting.1);
        let (gone, left): (VecDeque<_>, _) = all.into_iter().partition(|(cancel, _)| cancel.is_cancelled());
        waiting.1 = left;
        drop(waiting);
        drop(gone);
    }

    /// Does `work` in its turn, on a thread that goes on with the next one. What was cancelled before that
    /// is dropped.
    pub fn push(&'static self, cancel: Cancel, work: impl FnOnce() + Send + 'static) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let (threads, queue) = &mut *waiting;
        queue.push_back((cancel, Box::new(work)));
        if *threads < self.most {
            let started = std::thread::Builder::new().name("nd-preview".into()).spawn(|| {
                while let Some(work) = self.next() {
                    // One that panics costs its own answer and no thread.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                }
            });
            *threads += usize::from(started.is_ok());
            if *threads == 0 {
                queue.clear();
            }
        }
    }

    /// What a thread does now, or `None` for it to end.
    fn next(&self) -> Option<Work> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let (threads, queue) = &mut *waiting;
        while let Some((cancel, work)) = queue.pop_front() {
            if !cancel.is_cancelled() {
                return Some(work);
            }
        }
        *threads -= 1;
        None
    }
}
