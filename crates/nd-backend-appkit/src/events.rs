//! Native callbacks push onto `nd-ui`'s event queue (ARCHITECTURE.md 3.13 rule 1) and then wake
//! the host, which drains the queue on a later main run loop turn: outside the callback, outside
//! any transaction and outside every entity lease.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use objc2_foundation::{NSArray, NSRunLoop, NSRunLoopCommonModes};

#[derive(Default)]
struct Inner {
    callback: RefCell<Option<Rc<dyn Fn()>>>,
    scheduled: Cell<bool>,
}

/// Runs the host's callback once per main run loop turn in which something woke it.
#[derive(Clone, Default)]
pub struct Wake(Rc<Inner>);

impl Wake {
    pub fn set_callback(&self, callback: impl Fn() + 'static) {
        *self.0.callback.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn wake(&self) {
        if self.0.scheduled.replace(true) {
            return;
        }
        let inner = Rc::downgrade(&self.0);
        defer(move || {
            let Some(inner) = inner.upgrade() else { return };
            inner.scheduled.set(false);
            let callback = inner.callback.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
        });
    }
}

/// Runs `f` on a later main run loop turn, in common modes so a nested tracking loop (a
/// button press, a live resize) still runs it.
pub(crate) fn defer(f: impl FnOnce() + 'static) {
    let f = Cell::new(Some(f));
    let block = RcBlock::new(move || {
        if let Some(f) = f.take() {
            f();
        }
    });
    let modes = NSArray::from_slice(&[unsafe { NSRunLoopCommonModes }]);
    unsafe { NSRunLoop::mainRunLoop().performInModes_block(&modes, &block) };
}

thread_local! {
    static AFTER_DRAG: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

/// Runs `f` once AppKit's running row drag has ended. A list that goes during a drag from it is held
/// in `f`: the dragging session reports its end only to the view it began in.
pub(crate) fn after_drag(f: impl FnOnce() + 'static) {
    if let Some(earlier) = AFTER_DRAG.replace(Some(Box::new(f))) {
        earlier();
    }
}

/// The list's own callback reports the end, so what [`after_drag`] holds goes on a later turn.
pub(crate) fn drag_over() {
    if let Some(f) = AFTER_DRAG.take() {
        defer(f);
    }
}

/// Runs `f` once, `seconds` from now, on the main run loop in common modes. Invalidating the
/// returned timer cancels it.
pub(crate) fn after(seconds: f64, f: impl FnOnce() + 'static) -> objc2::rc::Retained<objc2_foundation::NSTimer> {
    let f = Cell::new(Some(f));
    let block = RcBlock::new(move |_timer: std::ptr::NonNull<objc2_foundation::NSTimer>| {
        if let Some(f) = f.take() {
            f();
        }
    });
    // SAFETY: the timer runs on the main run loop it is added to, the thread `f` came from.
    let timer = unsafe { objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(seconds, false, &block) };
    unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
    timer
}
