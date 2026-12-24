//! Drop shadows, as shares of the theme's shadow colour. GPUI takes a blur's standard deviation,
//! which is half the blur CSS states.

use nd_gpui::gpui::{BoxShadow, Hsla, point, px};
use nd_theme::color::with_alpha;

/// `0 <y>px <blur>px <spread>px` of `share` of `color`.
pub fn layer(color: Hsla, share: f32, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color: with_alpha(color, color.a * share),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur / 2.),
        spread_radius: px(spread),
        inset: false,
    }
}

/// Under a switch's or a slider's knob.
pub fn knob(color: Hsla) -> Vec<BoxShadow> {
    vec![layer(color, 0.2, 2., 4., 0.)]
}

/// Under a popover: near and far.
pub fn popover(color: Hsla) -> Vec<BoxShadow> {
    vec![layer(color, 0.09, 1., 5., 1.), layer(color, 0.05, 2., 14., 3.)]
}

/// Under a boxed list: [`card`] and a faint line round it.
pub fn boxed(color: Hsla) -> Vec<BoxShadow> {
    [vec![layer(color, 0.03, 0., 0., 1.)], card(color)].concat()
}

/// Under a toast and the active toggle of a group.
pub fn card(color: Hsla) -> Vec<BoxShadow> {
    vec![layer(color, 0.07, 1., 3., 1.), layer(color, 0.03, 2., 6., 2.)]
}
