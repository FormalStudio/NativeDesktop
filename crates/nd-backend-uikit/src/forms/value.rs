//! `slider` as `UISlider`. A step snaps the value the thumb reports; UIKit's slider is
//! horizontal only, and has no tick marks.

use std::cell::RefCell;
use std::rc::Rc;

use nd_components::{SliderChanged, SliderProps};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::events::Synced;
use nd_ui::prelude::Hsla;
use nd_ui::semantics::Probe;
use objc2::rc::Retained;
use objc2_ui_kit::{UIControlEvents, UISlider, UIView};

use super::{Ctx, FormControl, apply_common, fitting, on, props, set_accessibility_label};
use crate::look::Color;

/// `value` on `step`'s grid from `min`.
fn snap(value: f32, min: f32, step: Option<f32>) -> f32 {
    match step.filter(|s| *s > 0.) {
        Some(step) => min + ((value - min) / step).round() * step,
        None => value,
    }
}

pub(crate) struct SliderControl {
    slider: Retained<UISlider>,
    props: SliderProps,
    state: Rc<RefCell<Synced<f32>>>,
    /// The grid the handler snaps to.
    grid: Rc<RefCell<(f32, Option<f32>)>>,
}

impl SliderControl {
    pub fn new(cx: Ctx, props: &SliderProps) -> Self {
        let slider = UISlider::new(cx.mtm);
        let state: Rc<RefCell<Synced<f32>>> = Rc::default();
        let grid = Rc::new(RefCell::new((props.min, props.step)));
        let (reported, snapping) = (state.clone(), grid.clone());
        on(&slider, UIControlEvents::ValueChanged, move |slider: &UISlider| {
            let (min, step) = *snapping.borrow();
            let value = snap(slider.value(), min, step);
            if reported.borrow().value() == Some(&value) {
                return;
            }
            reported.borrow_mut().report(value);
            cx.send(SliderChanged { value });
        });
        let this = Self { slider, props: props.clone(), state, grid };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&SliderProps>, new: &SliderProps) {
        apply_common(&self.slider, old.map(|o| o.enabled), new.enabled);
        set_accessibility_label(&self.slider, new.label.as_ref());
        *self.grid.borrow_mut() = (new.min, new.step);
        let s = &self.slider;
        s.setMinimumValue(new.min);
        s.setMaximumValue(new.max);
        self.state.borrow_mut().apply(&new.value, |v| {
            s.setValue(*v);
            *v
        });
    }
}

impl FormControl for SliderControl {
    fn view(&self) -> &UIView {
        &self.slider
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&SliderProps, &SliderProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.slider, width)
    }

    fn probe(&self, probe: &mut Probe) {
        probe.enabled = Some(self.slider.isEnabled());
        probe.value = Some(self.slider.value().to_string());
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        self.slider.setMinimumTrackTintColor(accent.map(|c| Color::from(c).ui_color()).as_deref());
    }
}
