//! `.on_use`: a press, a key or a scroll in a view or in anything in it. The view under the
//! pointer and the first responder take those themselves and pass few of them up, so one local
//! monitor hears them for every listening view.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use nd_ui::events::Emit;
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSView};
use objc2_foundation::MainThreadMarker;

use crate::events::Wake;

struct Listener {
    view: Weak<NSView>,
    emit: Emit,
    wake: Wake,
}

#[derive(Default)]
struct Uses {
    listeners: Vec<Listener>,
    /// Installed with the first listener and kept: it is never removed from inside its own
    /// handler, and an idle one costs a list walk per press.
    monitor: Option<Retained<AnyObject>>,
}

thread_local! {
    static USES: RefCell<Uses> = RefCell::default();
}

/// Reports what lands in `view` through `emit`, until the view is gone or `forget` is called.
pub(crate) fn listen(view: &NSView, emit: Emit, wake: Wake) {
    USES.with(|uses| {
        let mut uses = uses.borrow_mut();
        uses.listeners.retain(|l| l.view.load().is_some());
        uses.listeners.push(Listener { view: Weak::new(view), emit, wake });
        if uses.monitor.is_none() {
            let mask = NSEventMask::LeftMouseDown
                | NSEventMask::RightMouseDown
                | NSEventMask::OtherMouseDown
                | NSEventMask::ScrollWheel
                | NSEventMask::KeyDown;
            let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
                heard(unsafe { event.as_ref() });
                event.as_ptr()
            });
            uses.monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
        }
    });
}

pub(crate) fn forget(view: &NSView) {
    USES.with(|uses| {
        uses.borrow_mut().listeners.retain(|l| l.view.load().is_some_and(|v| !std::ptr::eq(&*v, view)));
    });
}

fn heard(event: &NSEvent) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(window) = event.window(mtm) else { return };
    let kind = event.r#type();
    let key = kind == NSEventType::KeyDown;
    // A press makes its window key, so it counts before AppKit says so. A wheel reaches a
    // window that is not key.
    if matches!(kind, NSEventType::ScrollWheel | NSEventType::KeyDown) && !window.isKeyWindow() {
        return;
    }
    // What the event lands on: the first responder for a key, else the view under the pointer,
    // so a press on something laid over a listening view is not a press in it.
    let target: Option<Retained<NSView>> = if key {
        window.firstResponder().and_then(|responder| responder.downcast::<NSView>().ok())
    } else {
        window.contentView().and_then(|content| {
            let frame = unsafe { content.superview() }.unwrap_or(content);
            frame.hitTest(event.locationInWindow())
        })
    };
    let Some(target) = target else { return };
    USES.with(|uses| {
        let Ok(uses) = uses.try_borrow() else { return };
        for listener in &uses.listeners {
            let Some(view) = listener.view.load() else { continue };
            if !view.window().is_some_and(|w| std::ptr::eq(&*w, &*window)) || view.isHiddenOrHasHiddenAncestor() {
                continue;
            }
            if target.isDescendantOf(&view) {
                listener.emit.emit(nd_ui::Used);
                listener.wake.wake();
            }
        }
    });
}
