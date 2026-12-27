//! Input acts only on what was on screen when it was made (`nd_gpui::gpui::Shown`): a press or key
//! that waited while the app was busy is dropped when the screen it was meant for is gone. One
//! monitor sees every event before the window it goes to, overlay panels included.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use block2::RcBlock;
use nd_core::NodeId;
use nd_gpui::gpui::Shown;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSResponder, NSText, NSView};
use objc2_core_foundation::{CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, kCFRunLoopCommonModes};
use objc2_foundation::{MainThreadMarker, NSProcessInfo};

use crate::AppKitBackend;

/// An event that says it waited longer is on a clock of its own.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Core Animation commits what a run loop turn changed from an observer of this order.
const CORE_ANIMATION_COMMIT: isize = 2_000_000;

const RETURN: u16 = 36;
const ENTER: u16 = 76;
const SPACE: u16 = 49;
const DELETE: u16 = 51;
const FORWARD_DELETE: u16 = 117;

/// The activating key held down: when it went down, on what, and whether it was dropped then.
struct HeldKey {
    code: u16,
    made: Instant,
    on: Option<Retained<NSResponder>>,
    dropped: bool,
}

#[derive(Default)]
pub(crate) struct InputAge {
    shown: RefCell<Shown<NodeId>>,
    /// The tree's nodes, until the turn's Core Animation commit.
    committed: RefCell<Option<Vec<NodeId>>>,
    /// The button whose press was dropped, until its release.
    dropped_press: Cell<Option<isize>>,
    key: RefCell<Option<HeldKey>>,
    monitor: RefCell<Option<Retained<AnyObject>>>,
}

impl Drop for InputAge {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.get_mut().take() {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

pub(crate) fn is_return(event: &NSEvent) -> bool {
    matches!(event.keyCode(), RETURN | ENTER)
}

/// When `event` was made.
fn made(event: &NSEvent) -> Instant {
    let now = Instant::now();
    // Both count the seconds since the system started. A made event can say any time.
    let waited = NSProcessInfo::processInfo().systemUptime() - event.timestamp();
    let waited = Duration::try_from_secs_f64(waited).ok().filter(|waited| *waited < LONGEST_WAIT);
    waited.and_then(|waited| now.checked_sub(waited)).unwrap_or(now)
}

impl InputAge {
    pub(crate) fn watch(self: &Rc<Self>, backend: impl Fn() -> Option<AppKitBackend> + 'static) {
        let this = Rc::downgrade(self);
        let mask = NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown
            | NSEventMask::LeftMouseUp
            | NSEventMask::RightMouseUp
            | NSEventMask::OtherMouseUp
            | NSEventMask::KeyDown
            | NSEventMask::KeyUp;
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let admitted = this
                .upgrade()
                .zip(backend())
                .is_none_or(|(this, backend)| this.admits(unsafe { event.as_ref() }, &backend));
            if admitted { event.as_ptr() } else { std::ptr::null_mut() }
        });
        *self.monitor.borrow_mut() = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    }

    /// The tree holds `nodes` now, which are on screen once this turn's changes are committed. All
    /// of them, in a window or not: AppKit puts a toolbar's or popover's views in one later.
    pub(crate) fn committed(self: &Rc<Self>, nodes: Vec<NodeId>) {
        if self.committed.replace(Some(nodes)).is_some() {
            return;
        }
        let this: Weak<Self> = Rc::downgrade(self);
        let block = RcBlock::new(move |_: *mut CFRunLoopObserver, _: CFRunLoopActivity| {
            let Some(this) = this.upgrade() else { return };
            let nodes = this.committed.take().unwrap_or_default();
            this.shown.borrow_mut().frame(nodes, Instant::now());
        });
        let activity = CFRunLoopActivity::BeforeWaiting.0 | CFRunLoopActivity::Exit.0;
        // SAFETY: the main run loop runs the block, on the thread it was made on.
        let observer =
            unsafe { CFRunLoopObserver::with_handler(None, activity, false, CORE_ANIMATION_COMMIT + 1, Some(&block)) };
        if let Some(run_loop) = CFRunLoop::main() {
            run_loop.add_observer(observer.as_deref(), unsafe { kCFRunLoopCommonModes });
        }
    }

    /// Whether the activating key being dispatched went down before `node` was on screen.
    pub(crate) fn key_predates(&self, node: &NodeId) -> bool {
        self.key.borrow().as_ref().is_some_and(|key| self.shown.borrow().predates(node, key.made))
    }

    fn admits(&self, event: &NSEvent, backend: &AppKitBackend) -> bool {
        match event.r#type() {
            NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown => {
                let made = made(event);
                let shown = self.shown.borrow();
                let dropped = backend.pressed_nodes(event).iter().any(|node| shown.predates(node, made));
                self.dropped_press.set(dropped.then(|| event.buttonNumber()));
                !dropped
            }
            NSEventType::LeftMouseUp | NSEventType::RightMouseUp | NSEventType::OtherMouseUp => {
                let dropped = self.dropped_press.get() == Some(event.buttonNumber());
                if dropped {
                    self.dropped_press.set(None);
                }
                !dropped
            }
            NSEventType::KeyDown => self.admits_key(event, backend),
            NSEventType::KeyUp => {
                self.key.borrow_mut().take_if(|key| key.code == event.keyCode());
                true
            }
            _ => true,
        }
    }

    fn admits_key(&self, event: &NSEvent, backend: &AppKitBackend) -> bool {
        let code = event.keyCode();
        let on = MainThreadMarker::new().and_then(|mtm| event.window(mtm)).and_then(|w| w.firstResponder());
        let types = on.as_deref().is_some_and(|on| on.downcast_ref::<NSText>().is_some());
        let activates = match code {
            RETURN | ENTER => true,
            SPACE | DELETE | FORWARD_DELETE => !types,
            _ => false,
        };
        if !activates {
            return true;
        }
        let mut key = self.key.borrow_mut();
        if event.isARepeat()
            && let Some(key) = key.as_ref().filter(|key| key.code == code)
        {
            return !key.dropped && key.on == on;
        }
        let made = made(event);
        let node = on.as_deref().and_then(|on| on.downcast_ref::<NSView>()).and_then(|view| backend.node_around(view));
        let dropped = node.is_some_and(|node| self.shown.borrow().predates(&node, made));
        *key = Some(HeldKey { code, made, on, dropped });
        !dropped
    }
}
