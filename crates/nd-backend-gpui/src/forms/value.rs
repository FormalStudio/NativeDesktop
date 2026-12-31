//! Drawn numeric controls: `slider` (drag, click, arrow keys) and `stepper` (minus and plus
//! buttons, arrow keys, and the value in a field when asked). Both report the normalised value
//! the props would hold, and nothing when it would not change.

use std::cell::RefCell;
use std::rc::Rc;

use nd_adwaita::Pointer;
use nd_adwaita::range::{self, Range};
use nd_components::forms::*;
use nd_core::{NodeId, tr};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, App, CursorStyle, DispatchPhase, ElementId, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};

use super::glyph::{Glyph, glyph};
use super::text::value_field;
use super::toggle::{pointer, pressable, ring};
use super::{Sink, with_style};
use crate::render::Build;

/// A drag in progress and the last value it reported.
#[derive(Default)]
pub(crate) struct Drag {
    dragging: bool,
    reported: Option<f32>,
}

struct Track {
    node: NodeId,
    props: SliderProps,
    knob: Pixels,
}

impl Track {
    /// The normalised value under `at`, from the slider's laid-out bounds.
    fn value_at(
        &self,
        ctl_bounds: &RefCell<std::collections::HashMap<NodeId, nd_core::Rect>>,
        at: Point<Pixels>,
    ) -> Option<f32> {
        let b = *ctl_bounds.borrow().get(&self.node)?;
        let knob = self.knob.as_f32();
        let fraction = if self.props.vertical {
            let len = (b.size.height - knob).max(1.);
            1. - (at.y.as_f32() - b.origin.y - knob / 2.) / len
        } else {
            let len = (b.size.width - knob).max(1.);
            (at.x.as_f32() - b.origin.x - knob / 2.) / len
        };
        let p = &self.props;
        Some(p.normalise(p.min + fraction.clamp(0., 1.) * (p.max - p.min)))
    }
}

fn report(sink: &Sink, drag: &RefCell<Drag>, shown: f32, value: f32, cx: &mut App) {
    let mut d = drag.borrow_mut();
    if d.reported.unwrap_or(shown) == value {
        return;
    }
    d.reported = Some(value);
    drop(d);
    sink.send(SliderChanged { value }, cx);
}

/// The slider, whose hover and press its thumb shows.
const SLIDER_GROUP: &str = "nd-slider";

pub(crate) fn slider(b: &Build, id: NodeId, p: &SliderProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, drag) = b.ctl(id, p.enabled, window, cx, Drag::default);
    let (look, opacity) = if p.enabled { (ctl.look, 1.) } else { ctl.look.faint(b.backdrop()) };
    let knob = look.slider_knob;
    let span = p.max - p.min;
    let fraction = if span.abs() < f32::EPSILON { 0. } else { ((p.value - p.min) / span).clamp(0., 1.) };
    let cross = range::slider_cross(&look, p.ticks);
    let pointer = pointer(p.enabled, SLIDER_GROUP);
    let range = Range {
        vertical: p.vertical,
        at: fraction,
        ticks: p.ticks,
        // WinUI's value fill steps to AccentFillColorSecondary and Tertiary with the thumb.
        fill_answers: look.thumb_dot.is_some(),
    };
    let rail = range::slider(&look, range, &pointer, thumb(look, &pointer, ctl.ring()));

    let name = p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default();
    let mut slider = div()
        .id(ElementId::Integer(id.0))
        .group(SLIDER_GROUP)
        .role(gpui::Role::Slider)
        .aria_label(name)
        .map(|d| ctl.noted(d))
        .aria_numeric_value(p.value.into())
        .aria_min_numeric_value(p.min.into())
        .aria_max_numeric_value(p.max.into())
        .aria_orientation(if p.vertical { gpui::Orientation::Vertical } else { gpui::Orientation::Horizontal })
        .relative()
        .flex_none()
        .child(rail);
    slider = if p.vertical {
        slider.w(cross).min_h(look.slider_min_length)
    } else {
        slider.h(cross).min_w(look.slider_min_length)
    };
    if let Some(step) = p.step {
        slider = slider.aria_numeric_value_step(step.into());
    }
    if !p.enabled {
        return with_style(slider.opacity(opacity), &p.style).into_any_element();
    }

    let track = Rc::new(Track { node: id, props: p.clone(), knob });
    let shown = p.value;
    let down = {
        let (sink, drag, track, bounds) = (ctl.sink.clone(), drag.clone(), track.clone(), ctl.bounds.clone());
        move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            crate::window_handle::keep(cx);
            sink.take_focus(window, cx);
            *drag.borrow_mut() = Drag { dragging: true, reported: None };
            if let Some(v) = track.value_at(&bounds, event.position) {
                report(&sink, &drag, shown, v, cx);
            }
        }
    };
    // Window-wide while dragging, so the knob follows the pointer off the track.
    let follow = {
        let (sink, drag, track, bounds) = (ctl.sink.clone(), drag.clone(), track.clone(), ctl.bounds.clone());
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let (sink, drag2, track2, bounds2) = (sink.clone(), drag.clone(), track.clone(), bounds.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && drag2.borrow().dragging
                        && event.dragging()
                        && let Some(v) = track2.value_at(&bounds2, event.position)
                    {
                        report(&sink, &drag2, shown, v, cx);
                    }
                });
                let drag = drag.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                    if phase == DispatchPhase::Bubble {
                        drag.borrow_mut().dragging = false;
                    }
                });
            },
        )
        .absolute()
        .size_0()
    };
    let keys = {
        let (sink, props) = (ctl.sink.clone(), p.clone());
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            sink.keyboard();
            window.refresh();
            let step = props.step.filter(|s| *s > 0.).unwrap_or((props.max - props.min).abs() / 20.);
            let next = match event.keystroke.key.as_str() {
                "left" | "down" => props.value - step,
                "right" | "up" => props.value + step,
                "home" => props.min,
                "end" => props.max,
                _ => return,
            };
            let next = props.normalise(next);
            cx.stop_propagation();
            if next != props.value {
                sink.send(SliderChanged { value: next }, cx);
            }
        }
    };
    slider = pressable(slider, &ctl)
        .cursor(CursorStyle::Arrow)
        .on_mouse_down(MouseButton::Left, down)
        .on_key_down(keys)
        .child(follow);
    with_style(slider, &p.style).into_any_element()
}

pub(crate) fn stepper(b: &Build, id: NodeId, p: &StepperProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, field) = match p.field {
        Some(digits) => {
            let props = p.clone();
            let parse = move |text: &str| -> Option<Box<dyn std::any::Any>> {
                let v = text.trim().parse::<f64>().ok().filter(|v| v.is_finite())?;
                Some(Box::new(StepperChanged { value: props.normalise(v) }))
            };
            let text = number_text(p.value, Some(digits)).into();
            let (ctl, field) = value_field(b, id, text, p.enabled, parse, window, cx);
            let width = ctl.look.field_min_width / 2.;
            let field = match ctl.look.spin_inline {
                // NumberBoxMinWidth, its text clear of the two 32 px buttons inside it.
                true => field.min_w(px(120.)).pr(px(4. + 64.)),
                false => field.min_w(width).rounded_r(px(0.)),
            };
            (ctl, Some(field))
        }
        None => (b.ctl(id, p.enabled, window, cx, || ()).0, None),
    };
    let look = ctl.look;
    let name = p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default();
    let has_field = field.is_some();
    if look.spin_inline {
        return number_box(&ctl, id, p, field, name);
    }
    let button_size = if has_field { look.entry_height() } else { look.control_height };
    let button = |key: &'static str, g: Glyph, label: &'static str, next: f64, last: bool| {
        let available = p.enabled && p.normalise(next) != p.value;
        let mut b = div()
            .id(key)
            .role(gpui::Role::Button)
            .aria_label(label)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(button_size)
            .bg(look.fill)
            .child(glyph(
                g,
                look.icon_size,
                if available { look.text } else { look.secondary_text },
                look.glyph_stroke,
            ));
        b = if last { b.rounded_r(look.radius) } else { b };
        if available {
            let (sink, value) = (ctl.sink.clone(), p.normalise(next));
            b = b
                .cursor(look.cursor)
                .hover(move |s| s.bg(look.fill_hover))
                .active(move |s| s.bg(look.fill_active))
                .on_click(move |_, window, cx| {
                    sink.take_focus(window, cx);
                    sink.send(StepperChanged { value }, cx);
                });
        }
        b
    };
    let mut group = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::SpinButton)
        .aria_label(name)
        .map(|d| ctl.noted(d))
        .aria_numeric_value(p.value)
        .aria_min_numeric_value(p.min)
        .aria_max_numeric_value(p.max)
        .aria_numeric_value_step(p.step)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(1.))
        .text_color(look.text)
        .children(field)
        .child({
            let minus = button("down", Glyph::Minus, tr!("Decrement"), p.value - p.step, false);
            if has_field { minus } else { minus.rounded_l(look.radius) }
        })
        .child(button("up", Glyph::Plus, tr!("Increment"), p.value + p.step, true));
    if !has_field {
        group = div().id(ElementId::Integer(id.0)).child(ring(look, ctl.ring(), look.radius, group)).flex_none();
    }
    if !p.enabled {
        return with_style(group.opacity(look.disabled_opacity), &p.style).into_any_element();
    }
    let keys = {
        let (sink, props) = (ctl.sink.clone(), p.clone());
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            sink.keyboard();
            window.refresh();
            let next = match event.keystroke.key.as_str() {
                "up" => props.value + props.step,
                "down" => props.value - props.step,
                _ => return,
            };
            cx.stop_propagation();
            let next = props.normalise(next);
            if next != props.value {
                sink.send(StepperChanged { value: next }, cx);
            }
        }
    };
    group = if has_field { group.on_key_down(keys) } else { pressable(group, &ctl).on_key_down(keys) };
    with_style(group, &p.style).into_any_element()
}

/// The stepper as WinUI's NumberBox with inline spin buttons (NumberBox.xaml): the value field
/// with up and down RepeatButtons inside its right edge, 32 px wide with a 4 px margin, their
/// E70E and E70D chevrons at 12 px, subtle until hovered. Without a field the buttons sit in an
/// empty field's chrome, so the control still reads as one.
fn number_box(
    ctl: &super::Ctl,
    id: NodeId,
    p: &StepperProps,
    field: Option<gpui::Stateful<gpui::Div>>,
    name: SharedString,
) -> gpui::AnyElement {
    let look = ctl.look;
    let button = |key: &'static str, up: bool| {
        let next = if up { p.value + p.step } else { p.value - p.step };
        let available = p.enabled && p.normalise(next) != p.value;
        let color = if available { look.text } else { look.secondary_text };
        let mut b = div()
            .id(key)
            .role(gpui::Role::Button)
            .aria_label(if up { tr!("Increment") } else { tr!("Decrement") })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(32.))
            .h(look.control_height - px(8.))
            .rounded(look.radius)
            .child(glyph(if up { Glyph::ChevronUp } else { Glyph::ChevronDown }, px(12.), color, look.glyph_stroke));
        if available {
            let (sink, value) = (ctl.sink.clone(), p.normalise(next));
            b = b.hover(move |s| s.bg(look.subtle_hover)).active(move |s| s.bg(look.subtle_active)).on_click(
                move |_, window, cx| {
                    cx.stop_propagation();
                    sink.take_focus(window, cx);
                    sink.send(StepperChanged { value }, cx);
                },
            );
        }
        b
    };
    let buttons = div()
        .absolute()
        .top(px(4.))
        .right(px(4.))
        .flex()
        .flex_row()
        .child(button("up", true))
        .child(button("down", false));
    let has_field = field.is_some();
    let body = match field {
        Some(field) => field.into_any_element(),
        None => {
            let edge = super::toggle::elevation_edge(look, look.radius);
            div()
                .relative()
                .w(px(4. + 64. + 4.))
                .h(look.control_height)
                .rounded(look.radius)
                .bg(look.fill)
                .border_1()
                .border_color(look.border)
                .children(edge)
                .into_any_element()
        }
    };
    let mut group = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::SpinButton)
        .aria_label(name)
        .map(|d| ctl.noted(d))
        .aria_numeric_value(p.value)
        .aria_min_numeric_value(p.min)
        .aria_max_numeric_value(p.max)
        .aria_numeric_value_step(p.step)
        .relative()
        .flex_none()
        .text_color(look.text)
        .child(body)
        .child(buttons);
    if !p.enabled {
        return with_style(group.opacity(look.disabled_opacity), &p.style).into_any_element();
    }
    let keys = {
        let (sink, props) = (ctl.sink.clone(), p.clone());
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            sink.keyboard();
            window.refresh();
            let next = match event.keystroke.key.as_str() {
                "up" => props.value + props.step,
                "down" => props.value - props.step,
                _ => return,
            };
            cx.stop_propagation();
            let next = props.normalise(next);
            if next != props.value {
                sink.send(StepperChanged { value: next }, cx);
            }
        }
    };
    if !has_field {
        group = div().id(ElementId::Integer(id.0)).child(ring(look, ctl.ring(), look.radius, group)).flex_none();
        group = pressable(group, ctl);
    }
    with_style(group.on_key_down(keys), &p.style).into_any_element()
}

/// A slider's thumb in the look's style: WinUI's disc around an accent dot, else the shared crate's
/// knob.
pub(crate) fn thumb(look: super::FormLook, pointer: &Pointer, focused: bool) -> gpui::Div {
    let Some([rest, hover, pressed]) = look.thumb_dot else {
        let inset = look.thumb_inset;
        let disc = nd_adwaita::Look { slider_knob: look.slider_knob - inset * 2., ..look.base };
        let ring =
            || nd_adwaita::ring::focus(look.grid, look.focus_ring, look.slider_knob / 2., px(0.), look.ring_settles);
        return div()
            .relative()
            .size(look.slider_knob)
            .p(inset)
            .child(range::thumb(&disc, pointer, false))
            .children(focused.then(ring));
    };
    // A solid disc in an elevation border around an accent dot that grows under the pointer and
    // shrinks while pressed, in the accent's hover and pressed shades.
    let knob = look.slider_knob;
    let (lit, dim) = (look.accent_hover, look.accent_active);
    let dot = pointer.style(
        div().id("dot").size(rest).rounded_full().bg(look.accent),
        move |s| s.size(hover).bg(lit),
        move |s| s.size(pressed).bg(dim),
    );
    let face = div()
        .size(knob)
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .relative()
        .bg(look.thumb_fill)
        .border_1()
        .border_color(look.border)
        .children(super::toggle::elevation_edge(look, knob / 2.))
        .child(dot);
    div().size(knob).child(ring(look, focused, knob / 2., face))
}
