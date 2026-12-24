//! Checkboxes, radio buttons and switches, each its indicator alone: the row, its label, the click
//! and the role are the caller's.

use nd_gpui::gpui::{
    AnyElement, Div, InteractiveElement, IntoElement, ParentElement, Stateful, Styled, div, px, transparent_black,
};

use crate::icon::{Glyph, glyph};
use crate::look::Look;
use crate::pointer::Pointer;
use crate::ring::outline;
use crate::shadow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Off,
    On,
    Mixed,
}

/// A checkbox: 15% of the text colour as a 2 px ring, filled with the accent once it is on.
pub fn check(look: &Look, mark: Mark, pointer: &Pointer) -> Stateful<Div> {
    let drawn = |icon| glyph(icon, look.check_glyph, look.on_accent, look.glyph_stroke + px(0.25));
    let inside = match (mark, look.mixed_bar) {
        (Mark::Off, _) => None,
        (Mark::On, _) => Some(drawn(Glyph::Check)),
        (Mark::Mixed, None) => Some(drawn(Glyph::Dash)),
        (Mark::Mixed, Some((long, thick))) => {
            let side = |length| look.grid.centred(length, look.check_size);
            Some(div().w(side(long)).h(side(thick)).rounded_full().bg(look.on_accent).into_any_element())
        }
    };
    indicator(look, div().id("box").rounded(look.check_radius), inside, pointer)
}

/// A radio button: the checkbox's ring as a circle, and a dot in it.
pub fn radio(look: &Look, on: bool, pointer: &Pointer) -> Stateful<Div> {
    let dot = on.then(|| div().size(look.radio_dot).rounded_full().bg(look.on_accent).into_any_element());
    indicator(look, div().id("dot").rounded_full(), dot, pointer)
}

fn indicator(look: &Look, shape: Stateful<Div>, mark: Option<AnyElement>, pointer: &Pointer) -> Stateful<Div> {
    let shape = shape.flex_none().size(look.check_size).flex().items_center().justify_center();
    let pointer = if look.states { pointer } else { &Pointer::REST };
    if let Some(mark) = mark {
        // No border of its own: over the fill's soft edge it would leave a lighter rim.
        let (hover, active) = (look.accent_hover, look.accent_active);
        return pointer.style(shape.bg(look.accent).child(mark), move |s| s.bg(hover), move |s| s.bg(active));
    }
    let (hover, active) = (look.track_hover, look.track_active);
    // Pressed, the box fills and its ring goes.
    pointer.style(
        shape.border(look.check_stroke_width).border_color(look.check_stroke),
        move |s| s.border_color(hover),
        move |s| s.bg(active).border_color(transparent_black()),
    )
}

/// A switch with its knob `at` of the way across, 0 to 1. `on` is the state it shows or is on its
/// way to.
pub fn switch(look: &Look, at: f32, on: bool, pointer: &Pointer) -> Stateful<Div> {
    let inset = look.switch_inset;
    let knob = look.switch_height - inset * 2.;
    let travel = look.switch_width - inset * 2. - knob;
    let pointer = if look.states { pointer } else { &Pointer::REST };
    let lit = if on { look.knob_on } else { look.knob_hover };
    let handle = div()
        .id("knob")
        .absolute()
        .top(inset)
        .left(inset + look.grid.round(travel * at))
        .size(knob)
        .rounded_full()
        .bg(if on { look.knob_on } else { look.knob });
    let handle = match look.knob_shadow {
        Some(color) => handle.shadow(shadow::knob(color)),
        None => handle,
    };
    let edge = look.knob_edge.map(|color| {
        let hair = look.grid.hair();
        outline(look.grid, color, knob / 2., -hair, hair)
    });
    let handle = pointer.style(handle.children(edge), move |s| s.bg(lit), |s| s);
    let (rest, hover, active) = if on {
        (look.accent, look.accent_hover, look.accent_active)
    } else {
        (look.track, look.track_hover, look.track_active)
    };
    let track = div()
        .id("track")
        .relative()
        .flex_none()
        .w(look.switch_width)
        .h(look.switch_height)
        .rounded_full()
        .bg(rest)
        .child(handle);
    pointer.style(track, move |s| s.bg(hover), move |s| s.bg(active))
}
