//! Gestures on UIKit (ARCHITECTURE.md 6.1). Each gesture a node listens for is UIKit's own
//! recognizer on the node's view, so it arbitrates with scroll views, controls and the system's
//! edge gestures as any iOS view does: tap and double tap (the tap waits for the double tap to
//! fail), long press, drag (pan), pinch and rotation. Trackpad-only gestures (page swipe, force
//! click, smart magnify, scroll zoom, the mouse's middle and navigation buttons) have no touch
//! meaning and are not recognized. Everything reaches the app through the event queue, never
//! from inside the recognizer's action.

use nd_core::Point;
use nd_gesture::{
    DragEvent, GestureEvent, GesturePhase, GestureSet, Haptic, KeyModifiers, LongPressEvent, PinchEvent, RotateEvent,
    TapEvent,
};
use nd_ui::events::{Emit, emit_gesture};
use objc2::Message;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol};
use objc2_ui_kit::{
    UIGestureRecognizer, UIGestureRecognizerState, UIImpactFeedbackGenerator, UIImpactFeedbackStyle,
    UILongPressGestureRecognizer, UIPanGestureRecognizer, UIPinchGestureRecognizer, UIRotationGestureRecognizer,
    UISelectionFeedbackGenerator, UITapGestureRecognizer, UIView,
};

use crate::events::Wake;
use crate::views::NdRootView;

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

pub struct TargetIvars {
    host: GestureHost,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct NdGestureTarget;

    unsafe impl NSObjectProtocol for NdGestureTarget {}

    impl NdGestureTarget {
        #[unsafe(method(tap:))]
        fn tap(&self, recognizer: &UITapGestureRecognizer) {
            if recognizer.state() == UIGestureRecognizerState::Ended {
                let count = recognizer.numberOfTapsRequired() as u32;
                self.ivars().host.deliver(GestureEvent::Tap(TapEvent::new(position(recognizer), count)));
            }
        }

        #[unsafe(method(longPress:))]
        fn long_press(&self, recognizer: &UILongPressGestureRecognizer) {
            let Some(phase) = phase(recognizer.state()) else { return };
            let event = LongPressEvent { position: position(recognizer), phase };
            self.ivars().host.deliver(GestureEvent::LongPress(event));
        }

        #[unsafe(method(pan:))]
        fn pan(&self, recognizer: &UIPanGestureRecognizer) {
            let Some(phase) = phase(recognizer.state()) else { return };
            let root = root_content(recognizer.view().as_deref());
            let t = recognizer.translationInView(root.as_deref());
            let v = recognizer.velocityInView(root.as_deref());
            let position = position(recognizer);
            let translation = Point { x: t.x as f32, y: t.y as f32 };
            let event = DragEvent {
                phase,
                start: Point { x: position.x - translation.x, y: position.y - translation.y },
                position,
                translation,
                velocity: Point { x: v.x as f32, y: v.y as f32 },
                modifiers: KeyModifiers::default(),
            };
            self.ivars().host.deliver(GestureEvent::Drag(event));
        }

        // UIKit's scale and rotation are cumulative; nd's are each event's change, so both are
        // read and reset.
        #[unsafe(method(pinch:))]
        fn pinch(&self, recognizer: &UIPinchGestureRecognizer) {
            let Some(phase) = phase(recognizer.state()) else { return };
            let scale = recognizer.scale() as f32;
            recognizer.setScale(1.);
            let event = PinchEvent { position: position(recognizer), scale, phase };
            self.ivars().host.deliver(GestureEvent::Pinch(event));
        }

        #[unsafe(method(rotate:))]
        fn rotate(&self, recognizer: &UIRotationGestureRecognizer) {
            let Some(phase) = phase(recognizer.state()) else { return };
            // Clockwise on screen is positive to UIKit, counterclockwise to nd.
            let degrees = -(recognizer.rotation() as f32).to_degrees();
            recognizer.setRotation(0.);
            let event = RotateEvent { position: position(recognizer), degrees, phase };
            self.ivars().host.deliver(GestureEvent::Rotate(event));
        }
    }
);

fn phase(state: UIGestureRecognizerState) -> Option<GesturePhase> {
    match state {
        UIGestureRecognizerState::Began => Some(GesturePhase::Began),
        UIGestureRecognizerState::Changed => Some(GesturePhase::Changed),
        UIGestureRecognizerState::Ended => Some(GesturePhase::Ended),
        UIGestureRecognizerState::Cancelled | UIGestureRecognizerState::Failed => Some(GesturePhase::Cancelled),
        _ => None,
    }
}

/// The root node's view above `view`: nd's window coordinates.
pub(crate) fn root_content(view: Option<&UIView>) -> Option<Retained<UIView>> {
    let mut at = view?.superview();
    while let Some(v) = at {
        if let Some(root) = v.downcast_ref::<NdRootView>() {
            return Some(Retained::into_super(root.content().retain()));
        }
        at = v.superview();
    }
    None
}

fn position(recognizer: &UIGestureRecognizer) -> Point {
    let root = root_content(recognizer.view().as_deref());
    let p = recognizer.locationInView(root.as_deref());
    Point { x: p.x as f32, y: p.y as f32 }
}

/// The recognizers one view carries for its node, and their target, which UIKit holds weakly.
pub(crate) struct Recognizers {
    target: Retained<NdGestureTarget>,
    recognizers: Vec<Retained<UIGestureRecognizer>>,
}

impl Recognizers {
    pub fn attach(view: &UIView, host: GestureHost) -> Self {
        let mtm = MainThreadMarker::from(view);
        let set = host.set;
        let target = NdGestureTarget::alloc(mtm).set_ivars(TargetIvars { host });
        let target: Retained<NdGestureTarget> = unsafe { msg_send![super(target), init] };
        let mut recognizers: Vec<Retained<UIGestureRecognizer>> = Vec::new();
        let double = set.double_tap.then(|| {
            let r = unsafe {
                UITapGestureRecognizer::initWithTarget_action(
                    UITapGestureRecognizer::alloc(mtm),
                    Some(&target),
                    Some(sel!(tap:)),
                )
            };
            r.setNumberOfTapsRequired(2);
            r
        });
        if set.tap {
            let r = unsafe {
                UITapGestureRecognizer::initWithTarget_action(
                    UITapGestureRecognizer::alloc(mtm),
                    Some(&target),
                    Some(sel!(tap:)),
                )
            };
            if let Some(double) = &double {
                r.requireGestureRecognizerToFail(double);
            }
            recognizers.push(Retained::into_super(r));
        }
        if let Some(double) = double {
            recognizers.push(Retained::into_super(double));
        }
        if set.long_press {
            let r = unsafe {
                UILongPressGestureRecognizer::initWithTarget_action(
                    UILongPressGestureRecognizer::alloc(mtm),
                    Some(&target),
                    Some(sel!(longPress:)),
                )
            };
            recognizers.push(Retained::into_super(r));
        }
        if set.drag.is_some() {
            let r = unsafe {
                UIPanGestureRecognizer::initWithTarget_action(
                    UIPanGestureRecognizer::alloc(mtm),
                    Some(&target),
                    Some(sel!(pan:)),
                )
            };
            recognizers.push(Retained::into_super(r));
        }
        if set.pinch {
            let r = unsafe {
                UIPinchGestureRecognizer::initWithTarget_action(
                    UIPinchGestureRecognizer::alloc(mtm),
                    Some(&target),
                    Some(sel!(pinch:)),
                )
            };
            recognizers.push(Retained::into_super(r));
        }
        if set.rotate {
            let r = unsafe {
                UIRotationGestureRecognizer::initWithTarget_action(
                    UIRotationGestureRecognizer::alloc(mtm),
                    Some(&target),
                    Some(sel!(rotate:)),
                )
            };
            recognizers.push(Retained::into_super(r));
        }
        for r in &recognizers {
            view.addGestureRecognizer(r);
        }
        Self { target, recognizers }
    }

    /// Delivers a tap at `at` (root content coordinates) as the tap recognizer would, for
    /// automation: UIKit has no public way to post a touch. `false` when the node takes no taps.
    pub fn tap(&self, at: Point, count: u32) -> bool {
        let host = &self.target.ivars().host;
        let takes = if count >= 2 { host.set.double_tap } else { host.set.tap };
        if takes {
            host.deliver(GestureEvent::Tap(TapEvent::new(at, count)));
        }
        takes
    }

    pub fn detach(self, view: &UIView) {
        for r in &self.recognizers {
            view.removeGestureRecognizer(r);
        }
        drop(self.target);
    }
}

/// Plays `haptic` with UIKit's feedback generators: a selection tick for a level crossed, an
/// impact for a snap.
pub(crate) fn play(view: &UIView, haptic: Haptic) {
    match haptic {
        Haptic::LevelChange => UISelectionFeedbackGenerator::feedbackGeneratorForView(view).selectionChanged(),
        Haptic::Alignment => {
            let generator =
                UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(UIImpactFeedbackStyle::Rigid, view);
            generator.impactOccurred();
        }
        Haptic::Generic => {
            let generator =
                UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(UIImpactFeedbackStyle::Light, view);
            generator.impactOccurred();
        }
    }
}
