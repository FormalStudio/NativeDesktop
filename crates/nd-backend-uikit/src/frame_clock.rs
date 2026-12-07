//! A window's display clock (ARCHITECTURE.md 5.3): a `CADisplayLink` on the main run loop at
//! the screen's rate (up to 120 Hz on ProMotion, which `CADisableMinimumFrameDurationOnPhone` in
//! the Info.plist unlocks on iPhone). Paused while idle; nothing requests frames unless
//! something animates. Every frame the host runs for the window reads its time from here
//! ([`FrameClock::next_frame_time`]), so `window.now()` is the display's target time whether
//! the link or a layout pass (a rotation) drove it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use nd_core::FrameTime;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameTick {
    /// When the previous frame was displayed, in `CACurrentMediaTime` seconds.
    pub timestamp: f64,
    /// When the frame being prepared now will be displayed. Animations sample at this time.
    pub target_timestamp: f64,
}

type Callback = Rc<dyn Fn(FrameTick)>;

struct Inner {
    link: RefCell<Option<Retained<CADisplayLink>>>,
    callback: RefCell<Option<Callback>>,
    now: Cell<f64>,
    ticks: Cell<u64>,
    /// The link's latest tick, until a frame consumes it.
    pending: Cell<Option<FrameTick>>,
    last: Cell<FrameTime>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(link) = self.link.get_mut() {
            link.invalidate();
        }
    }
}

pub struct TargetIvars {
    clock: Weak<Inner>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct NdFrameTarget;

    unsafe impl NSObjectProtocol for NdFrameTarget {}

    impl NdFrameTarget {
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            let Some(clock) = self.ivars().clock.upgrade() else { return };
            let tick = FrameTick { timestamp: link.timestamp(), target_timestamp: link.targetTimestamp() };
            clock.now.set(tick.target_timestamp);
            clock.ticks.set(clock.ticks.get() + 1);
            clock.pending.set(Some(tick));
            let callback = clock.callback.borrow().clone();
            if let Some(callback) = callback {
                callback(tick);
            }
        }
    }
);

#[derive(Clone)]
pub struct FrameClock {
    inner: Rc<Inner>,
}

impl FrameClock {
    pub(crate) fn new(mtm: MainThreadMarker) -> Self {
        let inner = Rc::new(Inner {
            link: RefCell::new(None),
            callback: RefCell::new(None),
            now: Cell::new(0.),
            ticks: Cell::new(0),
            pending: Cell::new(None),
            last: Cell::new(FrameTime::default()),
        });
        let target = NdFrameTarget::alloc(mtm).set_ivars(TargetIvars { clock: Rc::downgrade(&inner) });
        let target: Retained<NdFrameTarget> = unsafe { msg_send![super(target), init] };
        // The link retains its target until invalidated (in `Inner::drop`).
        let link = unsafe { CADisplayLink::displayLinkWithTarget_selector(&target, sel!(tick:)) };
        link.setPaused(true);
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        *inner.link.borrow_mut() = Some(link);
        Self { inner }
    }

    pub fn on_frame(&self, callback: impl Fn(FrameTick) + 'static) {
        *self.inner.callback.borrow_mut() = Some(Rc::new(callback));
    }

    /// Ticks every display refresh while on, none while off.
    pub fn set_animating(&self, on: bool) {
        let link = self.inner.link.borrow();
        let Some(link) = link.as_ref() else { return };
        if on != link.isPaused() {
            return;
        }
        if on {
            link.setPreferredFrameRateRange(CAFrameRateRange { minimum: 60., maximum: 120., preferred: 120. });
        } else {
            // The tick that found no work is not the next frame's: that one runs when something
            // changes, and reads the time then.
            self.inner.pending.set(None);
        }
        link.setPaused(!on);
    }

    /// The target timestamp of the latest frame.
    pub fn now(&self) -> f64 {
        self.inner.now.get()
    }

    /// The time of the frame about to run: the link's pending tick, or for a frame the link did
    /// not drive, now plus one display interval. Targets never go backwards.
    pub fn next_frame_time(&self) -> FrameTime {
        let last = self.inner.last.get();
        let (timestamp, target) = match self.inner.pending.take() {
            Some(tick) => (tick.timestamp, tick.target_timestamp),
            None => {
                let interval = self.inner.link.borrow().as_ref().map_or(0., |l| l.duration());
                let now = CACurrentMediaTime();
                (now, now + if interval > 0. { interval } else { 1. / 60. })
            }
        };
        let time = FrameTime { frame: last.frame + 1, timestamp, target: target.max(last.target) };
        self.inner.last.set(time);
        time
    }

    pub fn ticks(&self) -> u64 {
        self.inner.ticks.get()
    }
}
