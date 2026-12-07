//! When the event loop draws. Demand posts one vsync callback (`AChoreographer`), the callback
//! marks a frame due, and the loop draws one frame per marked vsync; demand raised while a
//! callback is posted or a frame is due folds into it, so a window notified fifty times between
//! two vsyncs draws once.
//!
//! Waiting for a vsync only pays while the loop keeps up. Once the previous frame took a whole
//! interval, the vsync it would wait for has passed, and waiting for the next one delays the
//! frame and the input behind it (GPUI stamps touches when they are dispatched, and a gap over
//! 40 ms between samples kills a fling). Such demand, and the first after an idle period, is due
//! at once.
//!
//! Without a vsync source the pacer falls back to a clock: demand is due one interval after the
//! previous frame.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

/// Posts one vsync callback that ends in [`FramePacer::on_vsync`].
pub(crate) type PostVsync = Box<dyn Fn()>;

pub(crate) struct FramePacer {
    /// `None` paces by clock.
    post_vsync: Option<PostVsync>,
    /// How long a frame may take before the next stops waiting for a vsync, and the fallback
    /// clock's spacing.
    interval: Duration,
    posted: Cell<bool>,
    due: Cell<bool>,
    fallback_due_at: Cell<Option<Instant>>,
    last_frame_at: Cell<Option<Instant>>,
}

impl FramePacer {
    pub(crate) fn new(post_vsync: Option<PostVsync>, interval: Duration) -> Self {
        Self {
            post_vsync,
            interval,
            posted: Cell::new(false),
            due: Cell::new(false),
            fallback_due_at: Cell::new(None),
            last_frame_at: Cell::new(None),
        }
    }

    /// Records demand for a frame.
    pub(crate) fn schedule(&self, now: Instant) {
        if self.posted.get() || self.due.get() || self.fallback_due_at.get().is_some() {
            return;
        }
        let interval_elapsed = self.last_frame_at.get().is_none_or(|last| now.duration_since(last) >= self.interval);
        match &self.post_vsync {
            Some(_) if interval_elapsed => self.due.set(true),
            Some(post) => {
                self.posted.set(true);
                post();
            }
            None => {
                let earliest = self.last_frame_at.get().map_or(now, |last| last + self.interval);
                self.fallback_due_at.set(Some(earliest.max(now)));
            }
        }
    }

    pub(crate) fn on_vsync(&self) {
        self.posted.set(false);
        self.due.set(true);
    }

    /// Takes the due frame, if any. A frame left untaken (window inactive) stays due.
    pub(crate) fn take_frame(&self, now: Instant) -> bool {
        if self.due.replace(false) {
            self.last_frame_at.set(Some(now));
            return true;
        }
        match self.fallback_due_at.get() {
            Some(due_at) if due_at <= now => {
                self.fallback_due_at.set(None);
                self.last_frame_at.set(Some(now));
                true
            }
            _ => false,
        }
    }

    /// Forgets a posted callback, which may never fire after the app was in the background, and
    /// posts afresh. A stale callback that fires later owes one extra frame, which GPUI answers
    /// with a no-op when nothing is dirty.
    pub(crate) fn resume(&self, now: Instant) {
        self.posted.set(false);
        self.schedule(now);
    }

    /// How long the loop may block: zero with a frame due, the time to the fallback frame, or
    /// `None` when only the vsync callback can bring the next frame.
    pub(crate) fn poll_timeout(&self, now: Instant) -> Option<Duration> {
        if self.due.get() {
            return Some(Duration::ZERO);
        }
        self.fallback_due_at.get().map(|due_at| due_at.saturating_duration_since(now))
    }
}
