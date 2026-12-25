//! [`Activities`] and the pace at which their updates go out.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nd_core::time::Instant;

use crate::backend::Reply;
use crate::system::Inner;
use crate::{Activity, ActivityEnd, ActivityId, ActivityReach, NotificationId, Pending, System};

/// The least time between two updates of one activity: four a second.
const INTERVAL: Duration = Duration::from_millis(250);

/// Things that go on, shown by the system from their start to their end: a download, a build, a
/// timer, a call. Presses arrive as [`crate::SystemEvent::Activity`].
pub struct Activities<'a>(pub(crate) &'a System);

impl Activities<'_> {
    /// Starts the activity, or replaces what it shows. An app can call it for every block it has
    /// copied: an unchanged activity sends nothing, and of the others four a second go out, the
    /// last one always. A call that a newer one replaced before it went out answers `Ok`.
    ///
    /// It does not fail because a system shows less of it, only where there is no place for it at
    /// all ([`crate::Error::Unsupported`]).
    pub fn set(&self, activity: Activity) -> Pending<()> {
        self.0.call(|_, reply| self.0.0.activities.set(&self.0.0, activity, reply))
    }

    /// Ends the activity. An update still waiting to go out is dropped.
    pub fn end(&self, id: ActivityId, mut end: ActivityEnd) -> Pending<()> {
        // A cancelled run shows no notification: the one of the run before keeps its data.
        if let ActivityEnd::Done(n) | ActivityEnd::Failed(n) = &mut end {
            let notification = NotificationId(id.0.clone());
            match n.data.take() {
                Some(data) => self.0.0.bus.keep_data(notification, data),
                None => self.0.0.bus.drop_data(&notification),
            }
        }
        self.0.call(|_, reply| self.0.0.activities.end(&self.0.0, id, end, reply))
    }

    /// How much of an activity the system shows now.
    pub fn reach(&self) -> Pending<ActivityReach> {
        self.0.call(|b, r| b.activity_reach(r))
    }
}

/// What is known of an activity that runs.
struct Running {
    /// What went out last.
    shown: Activity,
    /// Whether that failed, so that the same one is worth sending again.
    failed: Arc<AtomicBool>,
    at: Instant,
    /// The newest update that came too soon after it. While there is one, a thread waits to send it.
    waiting: Option<(Activity, Reply<()>)>,
}

/// Every running activity. The lock is held while the backend is called, so calls reach it in the
/// order the app made them.
#[derive(Default)]
pub(crate) struct Pace(Mutex<HashMap<ActivityId, Running>>);

impl Running {
    fn shows(&self, activity: &Activity) -> bool {
        self.shown == *activity && !self.failed.load(Ordering::Acquire)
    }

    fn send(&mut self, inner: &Inner, activity: Activity, reply: Reply<()>, now: Instant) {
        let (reply, failed) = reply.watched();
        (self.shown, self.failed, self.at) = (activity.clone(), failed, now);
        inner.backend.activity_set(activity, reply);
    }
}

impl Pace {
    fn set(&self, inner: &Arc<Inner>, activity: Activity, reply: Reply<()>) {
        let id = activity.id.clone();
        let mut all = self.0.lock().expect("activities");
        let now = Instant::now();
        let Some(running) = all.get_mut(&id) else {
            let (reply, failed) = reply.watched();
            all.insert(id, Running { shown: activity.clone(), failed, at: now, waiting: None });
            return inner.backend.activity_set(activity, reply);
        };
        if let Some(waiting) = &mut running.waiting {
            let (_, replaced) = std::mem::replace(waiting, (activity, reply));
            return replaced.ok(());
        }
        if running.shows(&activity) {
            return reply.ok(());
        }
        let due = INTERVAL.saturating_sub(now.duration_since(running.at));
        // The web has no thread to wait on, and no activities.
        if due.is_zero() || cfg!(target_arch = "wasm32") {
            return running.send(inner, activity, reply, now);
        }
        running.waiting = Some((activity, reply));
        let (inner, after) = (inner.clone(), running.at);
        std::thread::Builder::new()
            .name("nd-activity".into())
            .spawn(move || {
                std::thread::sleep(due);
                inner.activities.flush(&inner, id, after);
            })
            .expect("activity thread");
    }

    /// Sends what waits for `id` after the update that went out at `after`. An activity that ended
    /// meanwhile has nothing waiting, and one started anew under its id waits on a thread of its own.
    fn flush(&self, inner: &Inner, id: ActivityId, after: Instant) {
        let mut all = self.0.lock().expect("activities");
        let Some(running) = all.get_mut(&id).filter(|r| r.at == after) else { return };
        let Some((activity, reply)) = running.waiting.take() else { return };
        if running.shows(&activity) {
            return reply.ok(());
        }
        running.send(inner, activity, reply, Instant::now());
    }

    fn end(&self, inner: &Inner, id: ActivityId, end: ActivityEnd, reply: Reply<()>) {
        let mut all = self.0.lock().expect("activities");
        if let Some((_, replaced)) = all.remove(&id).and_then(|r| r.waiting) {
            replaced.ok(());
        }
        inner.backend.activity_end(id, end, reply);
    }
}
