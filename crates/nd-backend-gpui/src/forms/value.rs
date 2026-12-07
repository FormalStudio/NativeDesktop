//! Drawn numeric controls: `slider` (drag, click, arrow keys) and `stepper` (minus and plus
//! buttons, arrow keys, and the value in a field when asked). Both report the normalised value
//! the props would hold, and nothing when it would not change.

use std::cell::RefCell;
use std::rc::Rc;

use nd_components::forms::*;
use nd_core::NodeId;
use nd_gpui::gpui::{
    self, App, CursorStyle, DispatchPhase, ElementId, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, relative,
};

use nd_gpui::gpui::prelude::FluentBuilder as _;

use super::glyph::{Glyph, glyph};
use super::text::value_field;
use super::toggle::{pressable, ring};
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
    let look = ctl.look;
    let knob = look.slider_knob;
    // iOS 26's thumb is a capsule: its length sets the travel, its height the cross size.
    let along = look.slider_knob_length.unwrap_or(knob);
    let span = p.max - p.min;
    let fraction = if span.abs() < f32::EPSILON { 0. } else { ((p.value - p.min) / span).clamp(0., 1.) };
    let thickness = look.track_thickness;
    // Material's 2024 slider: a 4 dp wide, 44 dp tall handle splitting the track, its stops
    // dots inside the track rather than ticks beside it.
    let material = look.preset == nd_theme::Preset::Material;
    let face = if material { px(44.) } else { knob };
    let cross = face + if p.ticks > 0 && !material { look.tick_length + px(3.) } else { px(0.) };
    // The hit area grows to the touch target, the slider centred in it.
    let pad = (look.touch_target - cross).max(px(0.)) / 2.;

    // The rail spans the knob centre's travel; the track, fill, ticks and knob sit on it.
    let mut rail = div().absolute();
    rail = if p.vertical {
        rail.top(along / 2.).bottom(along / 2.).left(pad).w(face)
    } else {
        rail.left(along / 2.).right(along / 2.).top(pad).h(face)
    };
    let bar = |d: gpui::Div| {
        if p.vertical {
            d.w(thickness).left((face - thickness) / 2.)
        } else {
            d.h(thickness).top((face - thickness) / 2.)
        }
    };
    if material {
        rail = material_track(rail, p, fraction, look, bar);
    } else {
        let mut track = bar(div().absolute().rounded_full().bg(look.track));
        if p.enabled && look.trough_states {
            let hover = look.track_hover;
            track = track.group_hover(SLIDER_GROUP, move |s| s.bg(hover));
        }
        let track = if p.vertical { track.top_0().bottom_0() } else { track.left_0().right_0() };
        let filled = bar(div().absolute().rounded_full().bg(look.accent));
        let filled =
            if p.vertical { filled.bottom_0().h(relative(fraction)) } else { filled.left_0().w(relative(fraction)) };
        // WinUI's value fill steps to AccentFillColorSecondary and Tertiary with the thumb.
        let filled = if p.enabled && look.thumb_dot.is_some() {
            let (hover, pressed) = (look.accent_hover, look.accent_active);
            filled
                .id("fill")
                .group_hover(SLIDER_GROUP, move |s| s.bg(hover))
                .group_active(SLIDER_GROUP, move |s| s.bg(pressed))
                .into_any_element()
        } else {
            filled.into_any_element()
        };
        rail = rail.child(track).child(filled);
        if p.ticks > 0 {
            for i in 0..p.ticks {
                let at = if p.ticks == 1 { 0.5 } else { i as f32 / (p.ticks - 1) as f32 };
                let tick = div().absolute().bg(look.secondary_text);
                let tick = if p.vertical {
                    tick.w(look.tick_length).h(px(1.)).left(knob + px(3.)).bottom(relative(at))
                } else {
                    tick.h(look.tick_length).w(px(1.)).top(knob + px(3.)).left(relative(at))
                };
                rail = rail.child(tick);
            }
        }
        let thumb =
            thumb(look, ElementId::NamedInteger("nd-slider-knob".into(), id.0), p.enabled, SLIDER_GROUP, ctl.ring());
        let thumb = if p.vertical {
            thumb.left(px(-3.)).bottom(relative(fraction)).mb(-(along / 2.) - px(3.))
        } else {
            thumb.top(px(-3.)).left(relative(fraction)).ml(-(along / 2.) - px(3.))
        };
        rail = rail.child(thumb);
    }

    let name = p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default();
    let mut slider = div()
        .id(ElementId::Integer(id.0))
        .group(SLIDER_GROUP)
        .role(gpui::Role::Slider)
        .aria_label(name)
        .aria_numeric_value(p.value.into())
        .aria_min_numeric_value(p.min.into())
        .aria_max_numeric_value(p.max.into())
        .aria_orientation(if p.vertical { gpui::Orientation::Vertical } else { gpui::Orientation::Horizontal })
        .relative()
        .flex_none()
        .child(rail);
    slider = if p.vertical {
        slider.w(cross + pad * 2.).min_h(look.slider_min_length)
    } else {
        slider.h(cross + pad * 2.).min_w(look.slider_min_length)
    };
    if let Some(step) = p.step {
        slider = slider.aria_numeric_value_step(step.into());
    }
    if !p.enabled {
        return with_style(slider.opacity(look.disabled_opacity), &p.style).into_any_element();
    }

    let track = Rc::new(Track { node: id, props: p.clone(), knob: along });
    let shown = p.value;
    let down = {
        let (sink, drag, track, bounds) = (ctl.sink.clone(), drag.clone(), track.clone(), ctl.bounds.clone());
        move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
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
    // UIStepper: two 47x32 pt segments. Material has no stepper; its icon buttons are
    // outlined circles.
    let material = look.preset == nd_theme::Preset::Material;
    let (width, height) = if look.preset == nd_theme::Preset::Ios {
        (px(47.), px(32.))
    } else {
        (look.control_height, look.control_height)
    };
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
            .w(width)
            .h(height)
            .bg(look.fill)
            .child(glyph(
                g,
                look.icon_size,
                if available { look.text } else { look.secondary_text },
                look.glyph_stroke,
            ));
        b = match look.field_stroke {
            Some(stroke) if material => b.rounded_full().border_1().border_color(stroke),
            _ if last => b.rounded_r(look.radius),
            _ => b,
        };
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
    let name = p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default();
    let has_field = field.is_some();
    if look.spin_inline {
        return number_box(&ctl, id, p, field, name);
    }
    let mut group = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::SpinButton)
        .aria_label(name)
        .aria_numeric_value(p.value)
        .aria_min_numeric_value(p.min)
        .aria_max_numeric_value(p.max)
        .aria_numeric_value_step(p.step)
        .flex()
        .flex_row()
        .items_center()
        .gap(if material { look.gap } else { px(1.) })
        .text_color(look.text)
        .children(field)
        .child({
            let minus = button("down", Glyph::Minus, "Decrement", p.value - p.step, false);
            if has_field || material { minus } else { minus.rounded_l(look.radius) }
        })
        .child(button("up", Glyph::Plus, "Increment", p.value + p.step, true));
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
            .aria_label(if up { "Increment" } else { "Decrement" })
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

/// Material's 2024 slider on `rail`: the active track in the primary up to the handle and the
/// inactive one in secondaryContainer after it, each 6 dp clear of the 4 dp handle, rounded
/// fully at the outer ends and 2 dp at the inner ones, with 4 dp stop dots inside.
fn material_track(
    mut rail: gpui::Div,
    p: &SliderProps,
    fraction: f32,
    look: super::FormLook,
    bar: impl Fn(gpui::Div) -> gpui::Div,
) -> gpui::Div {
    let knob = look.slider_knob;
    let clear = px(6.) + knob / 2.;
    let (outer, inner) = (look.track_thickness / 2., px(2.));
    let part = |color: gpui::Hsla, start: bool| {
        let face = div().size_full().bg(color);
        match (p.vertical, start) {
            (false, true) => face.rounded_l(outer).rounded_r(inner),
            (false, false) => face.rounded_l(inner).rounded_r(outer),
            (true, true) => face.rounded_b(outer).rounded_t(inner),
            (true, false) => face.rounded_b(inner).rounded_t(outer),
        }
    };
    let (active, inactive) = (bar(div().absolute()), bar(div().absolute()));
    let (active, inactive) = if p.vertical {
        (active.bottom_0().h(relative(fraction)).pt(clear), inactive.top_0().h(relative(1. - fraction)).pb(clear))
    } else {
        (active.left_0().w(relative(fraction)).pr(clear), inactive.right_0().w(relative(1. - fraction)).pl(clear))
    };
    rail = rail.child(active.child(part(look.accent, true))).child(inactive.child(part(look.track, false)));
    let dot = px(4.);
    let across = (px(44.) - dot) / 2.;
    for i in 0..p.ticks {
        let at = if p.ticks == 1 { 0.5 } else { i as f32 / (p.ticks - 1) as f32 };
        if (at - fraction).abs() < 0.001 {
            continue;
        }
        let color = if at < fraction { look.on_accent } else { look.accent };
        let stop = div().absolute().size(dot).rounded_full().bg(color);
        // The end stops sit inside the rounded ends rather than on them.
        let inset = if i == 0 {
            px(4.)
        } else if i + 1 == p.ticks {
            -px(4.)
        } else {
            px(0.)
        };
        let stop = if p.vertical {
            stop.left(across).bottom(relative(at)).mb(-(dot / 2.) + inset)
        } else {
            stop.top(across).left(relative(at)).ml(-(dot / 2.) + inset)
        };
        rail = rail.child(stop);
    }
    let handle = div().absolute().rounded_full().bg(look.accent);
    let handle = if p.vertical {
        handle.left_0().w(px(44.)).h(knob).bottom(relative(fraction)).mb(-(knob / 2.))
    } else {
        handle.top_0().h(px(44.)).w(knob).left(relative(fraction)).ml(-(knob / 2.))
    };
    rail.child(handle)
}

/// A slider's thumb in the look's style, `knob` across inside a ring's room: WinUI's disc
/// around an accent dot, libadwaita's shaded knob, iOS 26's capsule. `group` is the element
/// whose hover and press it shows.
pub(crate) fn thumb(
    look: super::FormLook,
    id: ElementId,
    enabled: bool,
    group: &'static str,
    focused: bool,
) -> gpui::Div {
    let knob = look.slider_knob;
    let along = look.slider_knob_length.unwrap_or(knob);
    let face = match look.thumb_dot {
        // WinUI's thumb: a solid disc in an elevation border around an accent dot that grows
        // under the pointer and shrinks while pressed, in the accent's hover and pressed shades.
        Some([rest, hover, pressed]) => {
            let mut dot = div().id("dot").size(rest).rounded_full().bg(look.accent);
            if enabled {
                let (lit, dim) = (look.accent_hover, look.accent_active);
                dot = dot
                    .group_hover(group, move |s| s.size(hover).bg(lit))
                    .group_active(group, move |s| s.size(pressed).bg(dim));
            }
            div()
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
                .child(dot)
                .into_any_element()
        }
        None => {
            let mut face = div()
                .id(id)
                .w(along - px(2.))
                .h(knob - px(2.))
                .rounded_full()
                .bg(look.knob)
                .border_1()
                .border_color(look.knob_edge);
            if let Some(shadow) = look.knob_shadow {
                // libadwaita's slider: a 10% shade ring and the knob shadow; white under the pointer.
                let mut shadows = super::toggle::knob_shadow(shadow);
                shadows.push(gpui::BoxShadow {
                    color: shadow.opacity(0.5),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: false,
                });
                face = face.shadow(shadows);
            }
            if enabled && look.trough_states {
                let lit = look.knob_hover;
                face = face.group_hover(group, move |s| s.bg(lit));
            }
            face.into_any_element()
        }
    };
    div()
        .absolute()
        .w(along + px(6.))
        .h(knob + px(6.))
        .when(look.thumb_dot.is_some(), |t| t.flex().items_center().justify_center())
        .child(ring(look, focused, knob / 2., face))
}
