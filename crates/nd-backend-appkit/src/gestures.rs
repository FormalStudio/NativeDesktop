//! Gestures on AppKit (ARCHITECTURE.md 6.1). The OS recognizes trackpad gestures itself:
//! `magnifyWithEvent:`, `rotateWithEvent:`, `smartMagnifyWithEvent:` and `pressureChangeWithEvent:`
//! arrive on the view under the pointer and walk up the responder chain to the first view that
//! listens, and page swipes run through `trackSwipeEventWithOptions:`, which follows the user's
//! "Swipe between pages" setting and its spring. Only pointer gestures (tap, double tap, long
//! press, drag) go through `nd-gesture`'s arena, fed from the press's mouse events. Everything
//! reaches the app through the event queue, never from inside the callback.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use block2::RcBlock;
use nd_core::{NodeId, Point, Rect};
use nd_gesture::{
    ForceClickEvent, GestureEvent, GesturePhase, GestureRouter, GestureSet, Haptic, HitEntry, KeyModifiers,
    MiddleClickEvent, NavigateEvent, Output, PinchEvent, PointerInput, PointerPhase, RotateEvent, ScrollZoomEvent,
    SmartMagnifyEvent, SwipeDirection, SwipeEnd, SwipePageEvent, TapEvent, WHEEL_LINE,
};
use nd_ui::events::{Emit, emit_gesture};
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_app_kit::{
    NSEvent, NSEventModifierFlags, NSEventPhase, NSEventSwipeTrackingOptions, NSHapticFeedbackManager,
    NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime, NSHapticFeedbackPerformer, NSTableView, NSTextField,
    NSTextView, NSView, NSWindow,
};
use objc2_foundation::NSProcessInfo;

use crate::events::Wake;
use crate::views::{NdLayerView, NdRootView};

/// What a layer view listens for and where its events go.
#[derive(Clone)]
pub(crate) struct GestureHost {
    pub set: GestureSet,
    pub emit: Emit,
    pub wake: Wake,
}

impl GestureHost {
    fn deliver(&self, event: GestureEvent) {
        emit_gesture(&self.emit, event);
        self.wake.wake();
    }
}

/// The one pointer press in flight: the arena and the hosts of the nodes under it.
#[derive(Default)]
struct Press {
    router: GestureRouter,
    hosts: HashMap<NodeId, GestureHost>,
    timer: bool,
}

thread_local! {
    static PRESS: RefCell<Press> = RefCell::new(Press::default());
}

fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// `event`'s location in nd window coordinates: the root node's view, top-left origin.
pub(crate) fn window_point(view: &NSView, event: &NSEvent) -> Point {
    let Some(target) = root_content(view) else {
        let p = view.convertPoint_fromView(event.locationInWindow(), None);
        return Point { x: p.x as f32, y: p.y as f32 };
    };
    let p = target.convertPoint_fromView(event.locationInWindow(), None);
    Point { x: p.x as f32, y: p.y as f32 }
}

/// The root node's view in `view`'s window. A scaffold moves the root under its split view,
/// beside the panes, so it is neither the content view nor an ancestor of a pane's views.
fn root_content(view: &NSView) -> Option<Retained<NSView>> {
    let mut queue = std::collections::VecDeque::from([view.window()?.contentView()?]);
    while let Some(v) = queue.pop_front() {
        if let Some(root) = v.downcast_ref::<NdRootView>() {
            return Some(Retained::into_super(root.content().retain()));
        }
        queue.extend(v.subviews().iter());
    }
    None
}

fn window_rect(view: &NSView) -> Rect {
    let r = match root_content(view) {
        Some(root) => view.convertRect_toView(view.bounds(), Some(&root)),
        None => view.bounds(),
    };
    Rect::new(r.origin.x as f32, r.origin.y as f32, r.size.width as f32, r.size.height as f32)
}

fn phase(phase: NSEventPhase) -> GesturePhase {
    if phase.contains(NSEventPhase::Began) {
        GesturePhase::Began
    } else if phase.contains(NSEventPhase::Ended) {
        GesturePhase::Ended
    } else if phase.contains(NSEventPhase::Cancelled) {
        GesturePhase::Cancelled
    } else {
        GesturePhase::Changed
    }
}

pub(crate) fn key_modifiers(event: &NSEvent) -> KeyModifiers {
    modifiers_of(event.modifierFlags())
}

/// The keys held now. AppKit's dragging callbacks carry no event.
pub(crate) fn held_modifiers() -> KeyModifiers {
    modifiers_of(NSEvent::modifierFlags_class())
}

fn modifiers_of(flags: NSEventModifierFlags) -> KeyModifiers {
    KeyModifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        control: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        platform: flags.contains(NSEventModifierFlags::Command),
    }
}

/// What a press of `buttonNumber` 2, 3 or 4 means to `host`, when it listens for it.
fn other_button(host: &GestureHost, view: &NSView, event: &NSEvent) -> Option<GestureEvent> {
    match event.buttonNumber() {
        2 if host.set.middle_click => Some(GestureEvent::MiddleClick(MiddleClickEvent {
            position: window_point(view, event),
            modifiers: key_modifiers(event),
        })),
        3 if host.set.navigate => Some(GestureEvent::Navigate(NavigateEvent { direction: SwipeDirection::Back })),
        4 if host.set.navigate => Some(GestureEvent::Navigate(NavigateEvent { direction: SwipeDirection::Forward })),
        _ => None,
    }
}

/// `otherMouseDown:`: kept by a view that takes the button's release. False passes it up the
/// responder chain.
pub(crate) fn other_mouse_down(view: &NSView, host: Option<&GestureHost>, event: &NSEvent) -> bool {
    host.is_some_and(|h| other_button(h, view, event).is_some())
}

/// `otherMouseUp:`: the middle button's click, the back and forward buttons' navigation.
pub(crate) fn other_mouse_up(view: &NSView, host: Option<&GestureHost>, event: &NSEvent) -> bool {
    let Some((host, gesture)) = host.and_then(|h| Some((h, other_button(h, view, event)?))) else { return false };
    host.deliver(gesture);
    true
}

/// `swipeWithEvent:`, the three-finger swipe: a positive `deltaX` goes back, as Safari reads it.
pub(crate) fn swipe(host: Option<&GestureHost>, event: &NSEvent) -> bool {
    let Some(host) = host.filter(|h| h.set.navigate) else { return false };
    let direction = match event.deltaX() {
        d if d > 0. => SwipeDirection::Back,
        d if d < 0. => SwipeDirection::Forward,
        _ => return false,
    };
    host.deliver(GestureEvent::Navigate(NavigateEvent { direction }));
    true
}

/// `magnifyWithEvent:`. False passes the event up the responder chain.
pub(crate) fn magnify(view: &NSView, host: Option<&GestureHost>, event: &NSEvent) -> bool {
    let Some(host) = host.filter(|h| h.set.pinch) else { return false };
    host.deliver(GestureEvent::Pinch(PinchEvent {
        position: window_point(view, event),
        scale: 1. + event.magnification() as f32,
        phase: phase(event.phase()),
    }));
    true
}

pub(crate) fn rotate(view: &NSView, host: Option<&GestureHost>, event: &NSEvent) -> bool {
    let Some(host) = host.filter(|h| h.set.rotate) else { return false };
    host.deliver(GestureEvent::Rotate(RotateEvent {
        position: window_point(view, event),
        degrees: event.rotation(),
        phase: phase(event.phase()),
    }));
    true
}

pub(crate) fn smart_magnify(view: &NSView, host: Option<&GestureHost>, event: &NSEvent) -> bool {
    let Some(host) = host.filter(|h| h.set.smart_magnify) else { return false };
    host.deliver(GestureEvent::SmartMagnify(SmartMagnifyEvent { position: window_point(view, event) }));
    true
}

/// `pressureChangeWithEvent:`: the step into stage 2 is a force click.
pub(crate) fn pressure(view: &NSView, host: Option<&GestureHost>, event: &NSEvent, last_stage: &mut isize) -> bool {
    let Some(host) = host.filter(|h| h.set.force_click) else { return false };
    let stage = event.stage();
    if stage == 2 && *last_stage < 2 {
        host.deliver(GestureEvent::ForceClick(ForceClickEvent { position: window_point(view, event) }));
    }
    *last_stage = stage;
    true
}

/// `scrollWheel:` on a view with `.on_swipe_page`: a horizontal two-finger swipe starts AppKit's
/// swipe tracking, which reports the gesture amount (and keeps animating after the fingers lift)
/// until the swipe completes or springs back. Anything else goes up the chain.
pub(crate) fn scroll_wheel(host: Option<&GestureHost>, event: &NSEvent, width: f32) -> bool {
    let Some(host) = host.filter(|h| h.set.swipe_page) else { return false };
    if event.phase() != NSEventPhase::Began
        || !NSEvent::isSwipeTrackingFromScrollEventsEnabled()
        || event.scrollingDeltaX().abs() <= event.scrollingDeltaY().abs()
    {
        return false;
    }
    let host = host.clone();
    let state = RefCell::new((false, SwipeDirection::Back, 0.));
    let handler =
        RcBlock::new(move |amount: f64, ns_phase: NSEventPhase, complete: Bool, _stop: std::ptr::NonNull<Bool>| {
            let (began, direction, travel) = {
                let mut s = state.borrow_mut();
                // After the release AppKit animates the amount; the travel keeps where it was.
                if !ns_phase.is_empty() {
                    s.2 = amount as f32 * width;
                }
                if amount != 0. {
                    s.1 = if amount > 0. { SwipeDirection::Back } else { SwipeDirection::Forward };
                }
                let began = !std::mem::replace(&mut s.0, true);
                (began, s.1, s.2)
            };
            let progress = amount.abs().min(1.) as f32;
            // `NSEventPhaseCancelled` stands for a short release as well as a gesture taken away.
            // The animation back still follows it, so the swipe ends once that completes.
            let (phase, end) = if complete.as_bool() {
                if progress >= 1. {
                    (GesturePhase::Ended, Some(SwipeEnd::Committed))
                } else {
                    (GesturePhase::Cancelled, Some(SwipeEnd::Cancelled))
                }
            } else if began {
                (GesturePhase::Began, None)
            } else {
                (GesturePhase::Changed, None)
            };
            host.deliver(GestureEvent::SwipePage(SwipePageEvent { direction, progress, travel, phase, end }));
        });
    event.trackSwipeEventWithOptions_dampenAmountThresholdMin_max_usingHandler(
        NSEventSwipeTrackingOptions::LockDirection | NSEventSwipeTrackingOptions::ClampGestureAmount,
        -1.,
        1.,
        &handler,
    );
    true
}

/// The press's hit path from `view` outwards: every layer view with pointer gestures.
fn hit_path(view: &NdLayerView) -> Vec<(NodeId, Rect, GestureHost)> {
    let mut path = Vec::new();
    let mut cursor: Option<Retained<NSView>> = Some(Retained::into_super(view.retain()));
    while let Some(v) = cursor {
        if let Some(layer) = v.downcast_ref::<NdLayerView>()
            && let Some(host) = layer.gesture_host()
            && host.set.has_pointer()
        {
            path.push((host.emit.node(), window_rect(&v), host));
        }
        // SAFETY: called on the main thread on a view in a live window; `superview` is a weak
        // property, and the returned view is retained before use.
        cursor = unsafe { v.superview() };
    }
    path
}

/// A primary mouse event on `view`. True when a pointer recognizer is listening, so the view
/// keeps the event; false lets AppKit carry on (window drags, native controls).
pub(crate) fn mouse(view: &NdLayerView, event: &NSEvent, pointer_phase: PointerPhase) -> bool {
    let input = PointerInput::new(pointer_phase, window_point(view, event), event.timestamp())
        .with_modifiers(key_modifiers(event));
    let outputs = PRESS.with_borrow_mut(|press| {
        if pointer_phase == PointerPhase::Down {
            let path = hit_path(view);
            if path.is_empty() {
                // A held double-tap wait expires on its timer; this press is AppKit's.
                return None;
            }
            let sets: Vec<GestureSet> = path.iter().map(|(_, _, h)| h.set).collect();
            let hit: Vec<HitEntry<'_>> = path
                .iter()
                .zip(&sets)
                .map(|((node, bounds, _), set)| HitEntry { node: *node, gestures: set, bounds: *bounds })
                .collect();
            let outputs = press.router.pointer(&input, &hit);
            press.hosts.extend(path.into_iter().map(|(node, _, host)| (node, host)));
            Some(outputs)
        } else if press_active(press) {
            Some(press.router.pointer(&input, &[]))
        } else {
            None
        }
    });
    let Some(outputs) = outputs else { return false };
    apply(outputs);
    arm_timer();
    true
}

/// A scroll with Command held over a layer view with `.on_scroll_zoom`: that view's zoom. Taken
/// at the window, since the table or scroll view under the pointer scrolls for the event before
/// any view around it is asked. The OS's momentum after the fingers lift zooms nothing.
pub(crate) fn scroll_zoom(window: &NSWindow, event: &NSEvent) -> bool {
    let modifiers = key_modifiers(event);
    if !modifiers.secondary() {
        return false;
    }
    let Some(content) = window.contentView() else { return false };
    let in_window = event.locationInWindow();
    // SAFETY: main thread, the content view of a live window; `superview` is weak and retained.
    let at = unsafe { content.superview() }.map_or(in_window, |s| s.convertPoint_fromView(in_window, None));
    let mut cursor = content.hitTest(at);
    while let Some(v) = cursor {
        if let Some(host) = v.downcast_ref::<NdLayerView>().and_then(|l| l.gesture_host()).filter(|h| h.set.scroll_zoom)
        {
            let line = if event.hasPreciseScrollingDeltas() { f64::from(WHEEL_LINE) } else { 1. };
            let steps = (event.scrollingDeltaY() / line) as f32;
            if steps != 0. && event.momentumPhase() == NSEventPhase::empty() {
                let position = window_point(&v, event);
                host.deliver(GestureEvent::ScrollZoom(ScrollZoomEvent { position, steps, modifiers }));
            }
            return true;
        }
        // SAFETY: as above.
        cursor = unsafe { v.superview() };
    }
    false
}

/// A double click on read-only selectable text is the double tap of the nearest element around
/// it that has one, not a word selection: a double click on a message opens its tapbacks. The
/// window sees the press first because after one click the field editor, not the label, is under
/// the pointer.
pub(crate) fn double_click_on_text(window: &NSWindow, event: &NSEvent) -> bool {
    if event.clickCount() != 2 {
        return false;
    }
    let Some(content) = window.contentView() else { return false };
    let in_window = event.locationInWindow();
    // SAFETY: main thread, the content view of a live window; `superview` is weak and retained.
    let at = unsafe { content.superview() }.map_or(in_window, |s| s.convertPoint_fromView(in_window, None));
    let Some(mut hit) = content.hitTest(at) else { return false };
    // A table view claims presses on its rows' contents and hands them on in its own mouseDown:
    // the text under the pointer is in the row view.
    if let Some(table) = hit.downcast_ref::<NSTableView>() {
        let point = table.convertPoint_fromView(in_window, None);
        let row = table.rowAtPoint(point);
        let Some(inner) = (row >= 0).then(|| table.rowViewAtRow_makeIfNecessary(row, false)).flatten() else {
            return false;
        };
        let Some(inner) = inner.hitTest(point) else { return false };
        hit = inner;
    }
    let on_text = hit.downcast_ref::<NSTextField>().is_some()
        || hit.downcast_ref::<NSTextView>().is_some_and(|t| t.isFieldEditor());
    if !on_text {
        return false;
    }
    let mut cursor = Some(hit);
    let mut field = None;
    let mut host = None;
    while let Some(v) = cursor {
        if field.is_none() {
            field = v.downcast_ref::<NSTextField>().map(|f| !f.isEditable() && f.isSelectable());
        } else if let Some(h) =
            v.downcast_ref::<NdLayerView>().and_then(|l| l.gesture_host()).filter(|h| h.set.double_tap)
        {
            host = Some((h, v));
            break;
        }
        // SAFETY: as above.
        cursor = unsafe { v.superview() };
    }
    let (Some(true), Some((host, view))) = (field, host) else { return false };
    host.deliver(GestureEvent::Tap(TapEvent::new(window_point(&view, event), 2)));
    true
}

fn press_active(press: &Press) -> bool {
    press.router.pointer_active()
}

fn apply(outputs: Vec<Output>) {
    let hosts = PRESS.with_borrow(|p| p.hosts.clone());
    for output in outputs {
        match output {
            Output::Event(node, event) => {
                if let Some(host) = hosts.get(&node) {
                    host.deliver(event);
                }
            }
            Output::Haptic(h) => play(h),
            Output::Scroll { .. } => {}
        }
    }
    PRESS.with_borrow_mut(|p| {
        if !p.router.pointer_active() {
            p.hosts.clear();
        }
    });
}

/// Schedules the arena's next timer (long press, double-tap wait) on the main queue.
fn arm_timer() {
    let deadline = PRESS.with_borrow_mut(|p| {
        let deadline = p.router.next_deadline()?;
        (!std::mem::replace(&mut p.timer, true)).then_some(deadline)
    });
    let Some(deadline) = deadline else { return };
    let delay = Duration::from_secs_f64((deadline - now()).max(0.) + 0.001);
    let Ok(when) = dispatch2::DispatchTime::try_from(delay) else { return };
    let _ = dispatch2::DispatchQueue::main().after(when, || {
        let outputs = PRESS.with_borrow_mut(|p| {
            p.timer = false;
            p.router.step(now())
        });
        apply(outputs);
        arm_timer();
    });
}

/// Plays `haptic` when the next frame is drawn, so the tick lands with the snap it marks.
pub(crate) fn play(haptic: Haptic) {
    let pattern = match haptic {
        Haptic::Alignment => NSHapticFeedbackPattern::Alignment,
        Haptic::LevelChange => NSHapticFeedbackPattern::LevelChange,
        Haptic::Generic => NSHapticFeedbackPattern::Generic,
    };
    NSHapticFeedbackManager::defaultPerformer()
        .performFeedbackPattern_performanceTime(pattern, NSHapticFeedbackPerformanceTime::DrawCompleted);
}
