//! The forms family on UIKit (`nd_components::forms`): each control is UIKit's own class
//! (`UISwitch`, `UISlider`, `UIStepper`, `UISegmentedControl`, `UITextField`, `UIDatePicker`,
//! ...), behind one [`FormControl`] trait the backend holds as `Native::Control`.
//!
//! Rules every control follows:
//! - Controlled values go through a [`Synced`](nd_ui::events::Synced) slot; the backend runs
//!   `update` inside `EventQueue::programmatic`, so an event a setter fires never reaches the
//!   app (ARCHITECTURE.md 3.13).
//! - User changes report into the slot first, then emit, then wake the host.
//! - Sizes come from the control (`sizeThatFits`), colours from `UIColor` semantic colours,
//!   fonts from `UIFont.preferredFont(forTextStyle:)`.

mod choice;
mod combo;
mod date;
mod display;
mod labeled;
mod text;
mod toggle;
mod value;

use std::any::TypeId;
use std::ptr::NonNull;

use block2::RcBlock;
use nd_core::Size;
use nd_ui::backend::{Props, WidgetKind};
use nd_ui::events::Emit;
use nd_ui::prelude::{Hsla, SharedString};
use nd_ui::semantics::Probe;
use objc2_core_foundation::CGSize;
use objc2_foundation::{MainThreadMarker, NSString};
use objc2::rc::Retained;
use objc2_ui_kit::{NSObjectUIAccessibility, UIAction, UIControl, UIControlEvents, UISearchController, UIView};

use crate::events::Wake;

/// One native form control the backend holds.
pub(crate) trait FormControl {
    /// The view its parent holds.
    fn view(&self) -> &UIView;
    /// The view that becomes first responder when nd focuses the node.
    fn focus_view(&self) -> &UIView {
        self.view()
    }
    /// Applies `new` (inside `programmatic`). `false` when the control cannot show it and the
    /// backend must create a fresh one (a select switching between a menu and segments).
    fn update(&mut self, old: &Props, new: &Props) -> bool;
    /// The control's own size; `width` is the definite width offered, if any.
    fn measure(&self, width: Option<f32>) -> Size;
    /// Live state for the semantic tree (enabled, value, checked).
    fn probe(&self, _probe: &mut Probe) {}
    /// The accent a theme override sets at this control.
    fn set_accent(&self, _accent: Option<Hsla>) {}
    /// The family a theme override sets text in at this control; `None` is the system's.
    fn set_font_family(&self, _family: Option<&str>) {}
    /// The view's traits may have changed: colours the control resolved itself resolve again.
    fn appearance_changed(&self) {}
    /// nd focus just made [`Self::focus_view`] first responder.
    fn focused(&self) {}
    /// The control is (or no longer is) a `form_row`'s, whose cell shows its label.
    fn in_row(&self, _in_row: bool) {}
    /// The view a `form_row`'s cell holds as its accessory.
    fn row_view(&self) -> &UIView {
        self.view()
    }
    /// The search controller a navigation bar shows for a search field among its items.
    fn search_controller(&self) -> Option<Retained<UISearchController>> {
        None
    }
}

/// What a control needs to report user changes.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub mtm: MainThreadMarker,
    pub emit: Emit,
    pub wake: Wake,
}

impl Ctx {
    /// Emits `event` and wakes the host so the app sees it on the next turn.
    pub fn send<E: 'static>(&self, event: E) {
        self.emit.emit(event);
        self.wake.wake();
    }

    /// Reports a value the control normalised while the app set it. Updates run inside
    /// `programmatic`, which drops events, so it goes out on the next run loop turn.
    pub fn send_normalised<E: 'static>(&self, event: E) {
        let cx = self.clone();
        crate::events::defer(move || cx.send(event));
    }
}

fn is<W: 'static>(kind: WidgetKind) -> bool {
    kind.type_id == TypeId::of::<W>()
}

fn props<T: 'static>(p: &Props) -> &T {
    p.downcast_ref::<T>().unwrap_or_else(|| panic!("form control needs {} props", std::any::type_name::<T>()))
}

/// The forms control for `kind`, or `None` when `kind` is not one UIKit has here.
pub(crate) fn create(kind: WidgetKind, p: &Props, cx: Ctx) -> Option<Box<dyn FormControl>> {
    let mtm = cx.mtm;
    let control = bare(kind, p, cx)?;
    match label_reader(kind) {
        Some((label_of, fill)) if label_of(p).is_some() => {
            Some(Box::new(labeled::Labeled::new(mtm, control, p, label_of, fill)))
        }
        _ => Some(control),
    }
}

/// A control `p` shows a label beside: one built with a label or without must be built again
/// when that changes.
pub(crate) fn labeled(kind: WidgetKind, p: &Props) -> bool {
    label_reader(kind).is_some_and(|(label_of, _)| label_of(p).is_some())
}

/// How to read the `.label(..)` a kind shows beside the control, and whether the control takes
/// the width the label leaves.
type LabelReader = (fn(&Props) -> Option<SharedString>, bool);

fn label_reader(kind: WidgetKind) -> Option<LabelReader> {
    use nd_components::forms::*;
    if is::<SwitchKind>(kind) {
        Some((|p| props::<SwitchProps>(p).label.clone(), false))
    } else if is::<SliderKind>(kind) {
        Some((|p| props::<SliderProps>(p).label.clone(), true))
    } else if is::<StepperKind>(kind) {
        Some((|p| props::<StepperProps>(p).label.clone(), false))
    } else if is::<SelectKind>(kind) {
        Some((|p| props::<SelectProps>(p).label.clone(), false))
    } else if is::<DatePickerKind>(kind) {
        Some((|p| props::<DatePickerProps>(p).label.clone(), false))
    } else if is::<ColorWellKind>(kind) {
        Some((|p| props::<ColorWellProps>(p).label.clone(), false))
    } else if is::<ProgressKind>(kind) {
        Some((|p| props::<ProgressProps>(p).label.clone(), true))
    } else {
        None
    }
}

/// The control alone, without a label beside it.
fn bare(kind: WidgetKind, p: &Props, cx: Ctx) -> Option<Box<dyn FormControl>> {
    use nd_components::forms::*;
    let control: Box<dyn FormControl> = if is::<SelectKind>(kind) {
        Box::new(choice::SelectControl::new(cx, props(p)))
    } else if is::<CheckboxKind>(kind) {
        Box::new(toggle::CheckboxControl::new(cx, props(p)))
    } else if is::<SwitchKind>(kind) {
        Box::new(toggle::SwitchControl::new(cx, props(p)))
    } else if is::<StepperKind>(kind) {
        Box::new(toggle::StepperControl::new(cx, props(p)))
    } else if is::<SliderKind>(kind) {
        Box::new(value::SliderControl::new(cx, props(p)))
    } else if is::<DatePickerKind>(kind) {
        Box::new(date::DateControl::new(cx, props(p)))
    } else if is::<ColorWellKind>(kind) {
        Box::new(date::ColorWellControl::new(cx, props(p)))
    } else if is::<ProgressKind>(kind) {
        Box::new(display::ProgressControl::new(cx, props(p)))
    } else if is::<LabelKind>(kind) {
        Box::new(display::LabelControl::new(cx, props(p)))
    } else if is::<LinkKind>(kind) {
        Box::new(display::LinkControl::new(cx, props(p)))
    } else if is::<TextFieldKind>(kind) {
        Box::new(text::TextFieldControl::new(cx, props(p)))
    } else if is::<ComboBoxKind>(kind) {
        Box::new(combo::ComboBoxControl::new(cx, props(p)))
    } else if is::<TextAreaKind>(kind) {
        Box::new(text::TextAreaControl::new(cx, props(p)))
    } else {
        return None;
    };
    Some(control)
}

/// Runs `f` with the control each time it sends one of `events`. The control retains the
/// action, and with it `f`.
pub(crate) fn on<C: AsRef<UIControl> + objc2::Message + 'static>(
    control: &objc2::rc::Retained<C>,
    events: UIControlEvents,
    f: impl Fn(&C) + 'static,
) {
    let mtm = MainThreadMarker::from((**control).as_ref());
    // The control holds the action: a strong reference here would keep the control alive.
    let weak = objc2::rc::Weak::from_retained(control);
    let handler = RcBlock::new(move |_: NonNull<UIAction>| {
        if let Some(sender) = weak.load() {
            f(&sender);
        }
    });
    let action = unsafe { UIAction::actionWithHandler(RcBlock::as_ptr(&handler), mtm) };
    control.as_ref().addAction_forControlEvents(&action, events);
}

/// `enabled`, applied when it changed.
pub(crate) fn apply_common(control: &UIControl, old: Option<bool>, enabled: bool) {
    if old != Some(enabled) {
        control.setEnabled(enabled);
    }
}

/// The accessibility label a control's props name it with, when its own title does not.
pub(crate) fn set_accessibility_label(view: &UIView, label: Option<&SharedString>) {
    let label = label.map(|l| NSString::from_str(l));
    view.setAccessibilityLabel(label.as_deref(), MainThreadMarker::from(view));
}

/// The control's own size from UIKit, at `width` when one is offered.
pub(crate) fn fitting(view: &UIView, width: Option<f32>) -> Size {
    let s = view.sizeThatFits(CGSize::new(width.map_or(f64::MAX, f64::from), f64::MAX));
    Size { width: s.width.ceil() as f32, height: s.height.ceil() as f32 }
}
