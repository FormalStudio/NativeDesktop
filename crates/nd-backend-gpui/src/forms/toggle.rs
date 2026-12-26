//! Drawn on/off controls: `checkbox` (with its mixed state) and `switch`. A click or Space
//! reports [`Toggled`] with the state the control would move to; the shown state is the prop's.

use nd_adwaita::Pointer;
use nd_adwaita::check::{self, Mark};
use nd_components::forms::*;
use nd_core::NodeId;
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, App, ElementId, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use nd_theme::color::with_alpha;

use super::glyph::{Glyph, glyph};
use super::{Ctl, FormLook, Sink, with_style};
use crate::render::Build;

/// A transparent ring around `inner` that shows the focus colour while the ring is on. Under
/// a two-ring look (WinUI) the rings sit outside `inner` without taking layout space.
pub(crate) fn ring(look: FormLook, on: bool, radius: Pixels, inner: impl IntoElement) -> gpui::Div {
    if look.focus_inner.is_some() {
        return div().flex_none().relative().child(inner).when(on, |d| d.child(focus_visual(look, radius)));
    }
    nd_adwaita::ring::with_focus(&look, on, radius, inner)
}

/// Space between a check or radio indicator and its label: libadwaita's 4 px `border-spacing`
/// less the 3 px its focus ring pads the indicator by; elsewhere the look's gap.
pub(crate) fn check_label_gap(look: &FormLook) -> Pixels {
    if look.preset == nd_theme::Preset::Adwaita { px(1.) } else { look.gap }
}

/// WinUI's focus visual for a control of `radius` filling its parent (which must be
/// positioned): a 2 px ring in FocusStrokeColorOuter around a 2 px one in FocusStrokeColorInner,
/// touching the control (measured on a ComboBox in the WinUI Gallery).
pub(crate) fn focus_visual(look: FormLook, radius: Pixels) -> gpui::Div {
    let inner = look.focus_inner.unwrap_or(gpui::transparent_black());
    div()
        .absolute()
        .top(px(-4.))
        .left(px(-4.))
        .right(px(-4.))
        .bottom(px(-4.))
        .rounded(radius + px(4.))
        .border_2()
        .border_color(look.focus_ring)
        .child(div().size_full().rounded(radius + px(2.)).border_2().border_color(inner))
}

/// `edge` as drawn over `border`, so that together they show `edge`: WinUI's edge rows replace
/// the border, and over it only what the edge adds to the border's own ink (both the same black
/// or white) gives the same colour.
pub(crate) fn over_border(edge: gpui::Hsla, border: gpui::Hsla) -> gpui::Hsla {
    with_alpha(edge, (1. - (1. - edge.a) / (1. - border.a)).max(0.))
}

/// The elevation row of WinUI's border for a control of `radius` with a 1 px `look.border`,
/// drawn over that border; `None` for a look without one.
pub(crate) fn elevation_edge(look: FormLook, radius: Pixels) -> Option<gpui::Div> {
    let e = look.elevation?;
    let color = over_border(e.stroke, look.border);
    // Absolute insets start inside the border: -1 puts the row on the border's own.
    let row = div().absolute().top(px(-1.)).left(px(-1.)).right(px(-1.)).bottom(px(-1.)).rounded(radius);
    Some(if e.top { row.border_t_1() } else { row.border_b_1() }.border_color(color))
}

/// Toggles on click, and on Space or Return through GPUI's keyboard click.
fn toggles(element: gpui::Stateful<gpui::Div>, ctl: &Ctl, next: bool) -> gpui::Stateful<gpui::Div> {
    let sink = ctl.sink.clone();
    pressable(element, ctl).on_click(move |event, window, cx| {
        if !matches!(event, gpui::ClickEvent::Keyboard(_)) {
            sink.take_focus(window, cx);
        }
        sink.send(Toggled { checked: next }, cx);
    })
}

/// Focusable, with the focus ring turning on at the first key. GPUI focuses the control on the
/// press itself, before any click, so the press is what hides the ring.
pub(crate) fn pressable(element: gpui::Stateful<gpui::Div>, ctl: &Ctl) -> gpui::Stateful<gpui::Div> {
    let (key, press): (Sink, Sink) = (ctl.sink.clone(), ctl.sink.clone());
    element
        .track_focus(ctl.focus())
        .cursor(ctl.look.cursor)
        .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| press.pressed())
        .on_key_down(move |_: &KeyDownEvent, window: &mut Window, _: &mut App| {
            key.keyboard();
            window.refresh();
        })
}

pub(crate) fn checkbox(
    b: &Build,
    id: NodeId,
    p: &CheckboxProps,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let (ctl, _) = b.ctl(id, p.enabled, window, cx, || ());
    let (look, opacity) = if p.enabled { (ctl.look, 1.) } else { ctl.look.faint(b.backdrop()) };
    let indicator = if look.preset == nd_theme::Preset::Fluent {
        fluent_check(&look, p)
    } else {
        let mark = match (p.mixed, p.checked) {
            (true, _) => Mark::Mixed,
            (false, true) => Mark::On,
            (false, false) => Mark::Off,
        };
        let indicator = check::check(&look, mark, &pointer(p.enabled, CHECK_GROUP));
        if mark == Mark::Off { indicator } else { look.ticked(indicator) }
    };
    let toggled = if p.mixed {
        gpui::Toggled::Mixed
    } else if p.checked {
        gpui::Toggled::True
    } else {
        gpui::Toggled::False
    };
    let row = div()
        .id(ElementId::Integer(id.0))
        .group(CHECK_GROUP)
        .role(gpui::Role::CheckBox)
        .aria_label(p.label.clone())
        .map(|d| ctl.noted(d))
        .aria_toggled(toggled)
        .flex()
        .flex_row()
        .items_center()
        .min_h(look.toggle_row)
        .gap(check_label_gap(&look))
        .text_color(look.text)
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .child(ring(look, ctl.ring(), look.check_radius, indicator))
        .children((!p.label.is_empty()).then(|| words(&look, p.label.clone(), p.enabled, opacity)));
    // A mixed checkbox checks, as AppKit's cycle does from mixed.
    let next = p.mixed || !p.checked;
    let row = if p.enabled { toggles(row, &ctl, next) } else { row.opacity(opacity) };
    with_style(row, &p.style).into_any_element()
}

/// The label beside an indicator, as faint as [`FormLook::faint`] drew that. `opacity` is what the
/// row has already.
pub(crate) fn words(look: &FormLook, label: gpui::SharedString, enabled: bool, opacity: f32) -> gpui::AnyElement {
    if enabled || opacity < 1. {
        return label.into_any_element();
    }
    div().opacity(look.disabled_opacity).child(label).into_any_element()
}

/// What a control's part shows of the pointer over the control's `group`.
pub(crate) fn pointer(enabled: bool, group: &'static str) -> Pointer {
    if enabled { Pointer::over(group) } else { Pointer::REST }
}

/// WinUI's check box: a 1 px outline over ControlAltFillColor.
fn fluent_check(look: &FormLook, p: &CheckboxProps) -> gpui::Stateful<gpui::Div> {
    let on = p.checked || p.mixed;
    let mark = if p.mixed { Glyph::Dash } else { Glyph::Check };
    let [rest, hover, active] = if on { [look.accent, look.accent_hover, look.accent_active] } else { look.check_fill };
    let stroke = look.check_stroke;
    let pressed_stroke = look.check_stroke_active.unwrap_or(stroke);
    let indicator = div()
        .id("box")
        .size(look.check_size)
        .flex()
        .items_center()
        .justify_center()
        .rounded(look.check_radius)
        .border(look.check_stroke_width)
        .border_color(if on { look.accent } else { stroke })
        .bg(rest)
        .children(on.then(|| glyph(mark, look.check_glyph, look.on_accent, look.glyph_stroke + px(0.25))));
    pointer(p.enabled, CHECK_GROUP).style(
        indicator,
        move |s| s.bg(hover).border_color(if on { hover } else { stroke }),
        move |s| s.bg(active).border_color(if on { active } else { pressed_stroke }),
    )
}

/// The checkbox row, whose hover and press the box shows.
const CHECK_GROUP: &str = "nd-check";

/// The switch, whose hover and press its knob and track show.
const SWITCH_GROUP: &str = "nd-switch";

/// Where the knob was last drawn, so a prop change slides it from there.
#[derive(Default)]
pub(crate) struct Slide {
    shown: Option<bool>,
    from: f32,
    start: f64,
    at: f32,
}

pub(crate) fn switch(b: &Build, id: NodeId, p: &SwitchProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, slide) = b.ctl(id, p.enabled, window, cx, Slide::default);
    let (look, opacity) = if p.enabled { (ctl.look, 1.) } else { ctl.look.faint(b.backdrop()) };
    let target = if p.checked { 1. } else { 0. };
    let at = {
        let mut s = slide.borrow_mut();
        if s.shown != Some(p.checked) {
            // No slide on the first frame: a switch appears in its state.
            (s.from, s.start) = if s.shown.is_some() { (s.at, ctl.time) } else { (target, f64::NEG_INFINITY) };
            s.shown = Some(p.checked);
        }
        let t = ((ctl.time - s.start) / look.toggle_seconds) as f32;
        s.at = s.from + (target - s.from) * look.ease(t);
        if t < 1. {
            window.request_animation_frame();
        }
        s.at
    };
    let track = if look.preset == nd_theme::Preset::Fluent {
        fluent_switch(&look, at, p)
    } else {
        check::switch(&look, at, p.checked, &pointer(p.enabled, SWITCH_GROUP))
    };
    let name = p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default();
    let control = div()
        .id(ElementId::Integer(id.0))
        .group(SWITCH_GROUP)
        .role(gpui::Role::Switch)
        .aria_label(name)
        .map(|d| ctl.noted(d))
        .aria_toggled(if p.checked { gpui::Toggled::True } else { gpui::Toggled::False })
        .flex_none()
        .child(ring(look, ctl.ring(), look.switch_height / 2., track));
    let control = if p.enabled { toggles(control, &ctl, !p.checked) } else { control.opacity(opacity) };
    with_style(control, &p.style).into_any_element()
}

/// WinUI's toggle switch, its knob `at` of the way across: the knob grows under the pointer and
/// stretches towards the middle while pressed, and the track takes the hovered and pressed fills.
fn fluent_switch(look: &FormLook, at: f32, p: &SwitchProps) -> gpui::Stateful<gpui::Div> {
    let knob = look.switch_height - look.switch_inset * 2.;
    let travel = look.switch_width - look.switch_inset * 2. - knob;
    let (top, left) = (look.switch_inset, look.switch_inset + travel * at);
    let (grow, press) = (look.knob_hover_grow, look.knob_press);
    let half = grow / 2.;
    let stretch_left = if p.checked { left - half - press } else { left - half };
    let pointer = pointer(p.enabled, SWITCH_GROUP);
    let handle = div().id("knob").absolute().top(top).left(left).size(knob).rounded_full();
    let handle = pointer.style(
        handle.bg(if p.checked { look.knob_hover } else { look.knob_off }),
        move |s| s.size(knob + grow).top(top - half).left(left - half),
        move |s| s.w(knob + grow + press).h(knob + grow).top(top - half).left(stretch_left),
    );
    // ControlAltFillColorSecondary, Tertiary and Quarternary while off, as a checkbox.
    let [rest, hover, active] =
        if p.checked { [look.accent, look.accent_hover, look.accent_active] } else { look.check_fill };
    let track = div()
        .id("track")
        .relative()
        .w(look.switch_width)
        .h(look.switch_height)
        .rounded_full()
        .bg(rest)
        // Over the track, not a border of it: absolute insets start inside a border, which
        // pixel snapping makes uneven at fractional scales, and WinUI measures the knob's
        // inset from the outer edge.
        .when_some(look.switch_outline.filter(|_| !p.checked), |track, outline| {
            track.child(div().absolute().size_full().rounded_full().border_1().border_color(outline))
        });
    pointer.style(track, move |s| s.bg(hover), move |s| s.bg(active)).child(handle)
}
