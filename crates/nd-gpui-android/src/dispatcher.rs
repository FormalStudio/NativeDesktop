//! GPUI's executors on Android. Main-thread tasks queue for the native thread and wake its
//! `ALooper`; the event loop drains them each iteration. Background tasks run on a thread pool,
//! and delayed tasks wait in a list the loop releases into the pool once they are due.
//!
//! The wake carries no callback: `android-activity` polls this looper itself and logs every
//! source it did not register as an error, while `ALOOPER_POLL_WAKE` passes silently.

use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use gpui::{PlatformDispatcher, Priority, RunnableVariant};
use parking_lot::Mutex;

type Task = Box<dyn FnOnce() + Send>;

struct Delayed {
    due: Instant,
    task: Task,
}

pub(crate) struct AndroidDispatcher {
    main_queue: Mutex<VecDeque<Task>>,
    looper: *mut ndk_sys::ALooper,
    pool: mpsc::Sender<Task>,
    delayed: Mutex<Vec<Delayed>>,
}

// SAFETY: `looper` is only compared with `ALooper_forThread` and passed to `ALooper_wake`, which
// is safe from any thread; the native thread's looper outlives the process's GPUI app.
unsafe impl Send for AndroidDispatcher {}
unsafe impl Sync for AndroidDispatcher {}

impl AndroidDispatcher {
    /// Must run on the native thread, whose looper becomes the main queue's.
    pub(crate) fn new() -> Arc<Self> {
        // SAFETY: plain query of the calling thread's looper.
        let looper = unsafe { ndk_sys::ALooper_forThread() };
        assert!(!looper.is_null(), "the Android platform must be created on android_main's thread");
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).max(2);
        let (pool, receiver) = mpsc::channel::<Task>();
        let receiver = Arc::new(Mutex::new(receiver));
        for i in 0..threads {
            let receiver = Arc::clone(&receiver);
            std::thread::Builder::new()
                .name(format!("gpui-bg-{i}"))
                .spawn(move || {
                    loop {
                        let task = receiver.lock().recv();
                        match task {
                            Ok(task) => task(),
                            Err(_) => break,
                        }
                    }
                })
                .expect("spawning a background thread");
        }
        Arc::new(Self { main_queue: Mutex::default(), looper, pool, delayed: Mutex::default() })
    }

    fn wake(&self) {
        // SAFETY: see the `Send` impl.
        unsafe { ndk_sys::ALooper_wake(self.looper) };
    }

    /// When the earliest delayed task is due; the loop sleeps no longer than that.
    pub(crate) fn next_delayed_due(&self) -> Option<Instant> {
        self.delayed.lock().first().map(|d| d.due)
    }

    /// Hands the delayed tasks that are due to the pool.
    pub(crate) fn release_due(&self, now: Instant) {
        let due: Vec<Task> = {
            let mut delayed = self.delayed.lock();
            let split = delayed.partition_point(|d| d.due <= now);
            delayed.drain(..split).map(|d| d.task).collect()
        };
        for task in due {
            let _ = self.pool.send(task);
        }
    }

    /// Runs the main-thread queue, including tasks the tasks queue. The lock is released before
    /// each task runs.
    pub(crate) fn flush_main_thread_tasks(&self) {
        loop {
            let task = self.main_queue.lock().pop_front();
            match task {
                Some(task) => task(),
                None => break,
            }
        }
    }
}

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        // SAFETY: plain query of the calling thread's looper.
        unsafe { ndk_sys::ALooper_forThread() == self.looper }
    }

    fn dispatch(&self, runnable: RunnableVariant, _priority: Priority) {
        let _ = self.pool.send(Box::new(move || {
            runnable.run();
        }));
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, _priority: Priority) {
        self.main_queue.lock().push_back(Box::new(move || {
            runnable.run();
        }));
        // Also from the main thread: a task queued during input or drawing must not wait for an
        // unrelated wakeup.
        self.wake();
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        let due = Instant::now() + duration;
        {
            let mut delayed = self.delayed.lock();
            let at = delayed.partition_point(|d| d.due <= due);
            delayed.insert(
                at,
                Delayed {
                    due,
                    task: Box::new(move || {
                        runnable.run();
                    }),
                },
            );
        }
        self.wake();
    }

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        std::thread::Builder::new().name("gpui-realtime".into()).spawn(f).expect("spawning a realtime thread");
    }
}
