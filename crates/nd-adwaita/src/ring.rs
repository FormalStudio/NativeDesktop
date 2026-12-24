//! Focus rings and outlines. Each is one border quad on whole device pixels: a border is the space
//! between two outlines of one shape, so it is as thick on a circle's diagonal as at its top. A
//! `0 0 0 2px` shadow is not, which is how GNOME Shell draws its rings.

use std::time::Duration;

use nd_gpui::gpui::{
    Animation, AnimationExt as _, AnyElement, Div, Hsla, IntoElement, ParentElement, Pixels, Styled, div, px,
};
use nd_theme::color::with_alpha;

use crate::ease::{OUT_QUAD, bezier};
use crate::look::Look;
use crate::pixel::Grid;

/// How far outside its element an outline starts, and its width.
const WIDTH: Pixels = px(2.);
const OFFSET: Pixels = px(1.);

/// A line `width` thick round its parent, which must be positioned and is rounded at `radius`,
/// starting `offset` outside its edge (inside when negative). It takes no space.
pub fn outline(grid: Grid, color: Hsla, radius: Pixels, offset: Pixels, width: Pixels) -> Div {
    let width = grid.snap(width);
    edge(grid, div().absolute().border(width).border_color(color), radius, grid.snap(offset) + width)
}

fn edge(grid: Grid, d: Div, radius: Pixels, out: Pixels) -> Div {
    d.top(-out).left(-out).right(-out).bottom(-out).rounded(grid.snap((radius + out).max(px(0.))))
}

/// libadwaita's focus outline over an element rounded at `radius`: 2 px, `offset` outside its edge,
/// drawn over it so its layout never moves. When it `settles`, it starts 4 px further out and closes
/// onto the element over 200 ms, as GTK's outline transition does.
pub fn focus(grid: Grid, color: Hsla, radius: Pixels, offset: Pixels, settles: bool) -> AnyElement {
    let ring = outline(grid, color, radius, offset, WIDTH);
    if !settles {
        return ring.into_any_element();
    }
    let out = grid.snap(offset) + grid.snap(WIDTH);
    let settle = Animation::new(Duration::from_millis(200)).with_easing(|t| bezier(OUT_QUAD, t));
    ring.with_animation("nd-focus-outline", settle, move |d, t| {
        edge(grid, d, radius, out + grid.snap(px(4. * (1. - t)))).border_color(with_alpha(color, color.a * t))
    })
    .into_any_element()
}

/// The room [`with_focus`] keeps round what it holds.
pub fn focus_room(grid: Grid) -> Pixels {
    grid.snap(OFFSET) + grid.snap(WIDTH)
}

/// `inner`, rounded at `radius`, with room for its focus ring round it and the ring while `on`.
pub fn with_focus(look: &Look, on: bool, radius: Pixels, inner: impl IntoElement) -> Div {
    let room = focus_room(look.grid);
    let ring = on.then(|| focus(look.grid, look.focus_ring, radius + room, -look.grid.snap(WIDTH), look.ring_settles));
    div().relative().flex_none().p(room).child(inner).children(ring)
}
