//! `switch` as `UISwitch`, `stepper` as `UIStepper`, and `checkbox` as iOS draws one: iOS has
//! no checkbox control, so it is a plain `UIButton` with a checkmark circle (Reminders' and
//! Settings' selection idiom), never a switch, toggled by a tap.

use std::cell::RefCell;
use std::rc::Rc;

use nd_components::{CheckboxProps, StepperChanged, StepperProps, SwitchProps, Toggled};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::events::Synced;
use nd_ui::prelude::Hsla;
use nd_ui::semantics::Probe;
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_ui_kit::{
    UIButton, UIButtonConfiguration, UIColor, UIControlContentHorizontalAlignment, UIControlEvents, UIImage, UIStepper,
    UISwitch, UIView,
};

use super::{Ctx, FormControl, apply_common, fitting, on, props, set_accessibility_label};
use crate::look::Color;

/// Checked, unchecked or mixed, as the checkmark circle shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mark {
    #[default]
    Off,
    On,
    Mixed,
}

/// What the tap handler draws the mark with, shared with the control.
#[derive(Default)]
struct Shown {
    label: RefCell<String>,
    accent: std::cell::Cell<Option<Hsla>>,
}

pub(crate) struct CheckboxControl {
    button: Retained<UIButton>,
    props: CheckboxProps,
    state: Rc<RefCell<Synced<Mark>>>,
    shown: Rc<Shown>,
}

fn show_mark(button: &UIButton, label: &str, mark: Mark, accent: Option<Hsla>) {
    let mtm = objc2_foundation::MainThreadMarker::from(button);
    let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
    let (symbol, color) = match mark {
        Mark::On => ("checkmark.circle.fill", accent.map_or_else(UIColor::tintColor, |c| Color::from(c).ui_color())),
        Mark::Mixed => ("minus.circle.fill", accent.map_or_else(UIColor::tintColor, |c| Color::from(c).ui_color())),
        Mark::Off => ("circle", UIColor::tertiaryLabelColor()),
    };
    let image = UIImage::systemImageNamed(&NSString::from_str(symbol));
    config.setImage(image.as_deref());
    config.setImagePadding(8.);
    // The mark lines up with the leading edge of the controls around it, as a cell's image does.
    let mut insets = config.contentInsets();
    insets.leading = 0.;
    insets.trailing = 0.;
    config.setContentInsets(insets);
    let title = NSString::from_str(label);
    config.setTitle((!label.is_empty()).then_some(&*title));
    config.setBaseForegroundColor(Some(&UIColor::labelColor()));
    let tint = block2::RcBlock::new(move |_: std::ptr::NonNull<UIColor>| -> std::ptr::NonNull<UIColor> {
        std::ptr::NonNull::new(Retained::autorelease_return(color.clone())).expect("a colour")
    });
    unsafe { config.setImageColorTransformer(block2::RcBlock::as_ptr(&tint)) };
    button.setConfiguration(Some(&config));
}

impl CheckboxControl {
    pub fn new(cx: Ctx, props: &CheckboxProps) -> Self {
        let mtm = cx.mtm;
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &UIButtonConfiguration::plainButtonConfiguration(mtm),
            None,
        );
        // A stretched row keeps the mark at its leading edge, where a list cell puts it.
        button.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        let state: Rc<RefCell<Synced<Mark>>> = Rc::default();
        let reported = state.clone();
        let shown = Rc::new(Shown::default());
        let draw = shown.clone();
        on(&button, UIControlEvents::PrimaryActionTriggered, move |button: &UIButton| {
            // A tap on a mixed box checks it, as the semantics say.
            let next = if reported.borrow().value() == Some(&Mark::On) { Mark::Off } else { Mark::On };
            show_mark(button, &draw.label.borrow(), next, draw.accent.get());
            reported.borrow_mut().report(next);
            cx.send(Toggled { checked: next == Mark::On });
        });
        let this = Self { button, props: props.clone(), state, shown };
        this.apply(None, props);
        this
    }

    fn want(props: &CheckboxProps) -> Mark {
        if props.mixed {
            Mark::Mixed
        } else if props.checked {
            Mark::On
        } else {
            Mark::Off
        }
    }

    fn apply(&self, old: Option<&CheckboxProps>, new: &CheckboxProps) {
        apply_common(&self.button, old.map(|o| o.enabled), new.enabled);
        *self.shown.label.borrow_mut() = new.label.to_string();
        let (button, label, accent) = (&self.button, &new.label, self.shown.accent.get());
        let relabel = old.is_some_and(|o| o.label != new.label);
        self.state.borrow_mut().apply(&Self::want(new), |mark| {
            show_mark(button, label, *mark, accent);
            *mark
        });
        if relabel {
            let mark = self.state.borrow().value().copied().unwrap_or_default();
            show_mark(button, label, mark, accent);
        }
    }
}

impl FormControl for CheckboxControl {
    fn view(&self) -> &UIView {
        &self.button
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&CheckboxProps, &CheckboxProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.button, width)
    }

    fn probe(&self, probe: &mut Probe) {
        let mark = self.state.borrow().value().copied().unwrap_or_default();
        probe.enabled = Some(self.button.isEnabled());
        probe.checked = Some(mark == Mark::On);
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        if self.shown.accent.replace(accent) != accent {
            let mark = self.state.borrow().value().copied().unwrap_or_default();
            show_mark(&self.button, &self.props.label, mark, accent);
        }
    }
}

pub(crate) struct SwitchControl {
    switch: Retained<UISwitch>,
    props: SwitchProps,
    state: Rc<RefCell<Synced<bool>>>,
}

impl SwitchControl {
    pub fn new(cx: Ctx, props: &SwitchProps) -> Self {
        let switch = UISwitch::new(cx.mtm);
        let state: Rc<RefCell<Synced<bool>>> = Rc::default();
        let reported = state.clone();
        on(&switch, UIControlEvents::ValueChanged, move |switch: &UISwitch| {
            let on = switch.isOn();
            reported.borrow_mut().report(on);
            cx.send(Toggled { checked: on });
        });
        let this = Self { switch, props: props.clone(), state };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&SwitchProps>, new: &SwitchProps) {
        apply_common(&self.switch, old.map(|o| o.enabled), new.enabled);
        set_accessibility_label(&self.switch, new.label.as_ref());
        let switch = &self.switch;
        self.state.borrow_mut().apply(&new.checked, |on| {
            switch.setOn_animated(*on, old.is_some());
            switch.isOn()
        });
    }
}

impl FormControl for SwitchControl {
    fn view(&self) -> &UIView {
        &self.switch
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&SwitchProps, &SwitchProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.switch, width)
    }

    fn probe(&self, probe: &mut Probe) {
        probe.enabled = Some(self.switch.isEnabled());
        probe.checked = Some(self.switch.isOn());
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        self.switch.setOnTintColor(accent.map(|c| Color::from(c).ui_color()).as_deref());
    }
}

pub(crate) struct StepperControl {
    stepper: Retained<UIStepper>,
    props: StepperProps,
    state: Rc<RefCell<Synced<f64>>>,
    cx: Ctx,
}

impl StepperControl {
    pub fn new(cx: Ctx, props: &StepperProps) -> Self {
        let stepper = UIStepper::new(cx.mtm);
        let state: Rc<RefCell<Synced<f64>>> = Rc::default();
        let reported = state.clone();
        let send = cx.clone();
        on(&stepper, UIControlEvents::ValueChanged, move |stepper: &UIStepper| {
            let value = stepper.value();
            reported.borrow_mut().report(value);
            send.send(StepperChanged { value });
        });
        let this = Self { stepper, props: props.clone(), state, cx };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&StepperProps>, new: &StepperProps) {
        apply_common(&self.stepper, old.map(|o| o.enabled), new.enabled);
        set_accessibility_label(&self.stepper, new.label.as_ref());
        let s = &self.stepper;
        s.setMinimumValue(new.min);
        s.setMaximumValue(new.max);
        if new.step > 0. {
            s.setStepValue(new.step);
        }
        s.setWraps(new.wraps);
        let normalised = self.state.borrow_mut().apply(&new.value, |v| {
            s.setValue(*v);
            s.value()
        });
        // UIStepper clamps to its range; the app hears where the value landed.
        if let Some(value) = normalised.filter(|v| *v != new.value) {
            self.cx.send_normalised(StepperChanged { value });
        }
    }
}

impl FormControl for StepperControl {
    fn view(&self) -> &UIView {
        &self.stepper
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&StepperProps, &StepperProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.stepper, width)
    }

    fn probe(&self, probe: &mut Probe) {
        probe.enabled = Some(self.stepper.isEnabled());
        probe.value = Some(self.stepper.value().to_string());
    }
}
