//! Overlay scrollbars and the cues at a scroll view's edges.

use nd_gpui::gpui::{
    self, AnyElement, Axis, Bounds, Div, Hsla, IntoElement, ParentElement, Pixels, Styled, Window, div, px,
};
use nd_theme::Theme;
use nd_theme::color::with_alpha;

use crate::pixel::Grid;
use crate::ring::outline;

/// Width of the bar at rest and under the pointer.
pub const THIN: f32 = 3.;
pub const THICK: f32 = 8.;
/// The room it takes the pointer in, at rest and expanded.
pub const REACH: f32 = 11.;
pub const REACH_WIDE: f32 = 24.;
/// Space before and after the track.
pub const END: f32 = 9.;
pub const MIN_THUMB: f32 = 40.;

/// Where a bar's thumb is along its axis.
#[derive(Clone, Copy, Debug)]
pub struct Bar {
    pub axis: Axis,
    /// Length of the view it scrolls.
    pub view: f32,
    pub thumb: f32,
    pub length: f32,
    /// How far it has widened under the pointer, 0 to 1.
    pub wide: f32,
    /// The pointer is on the thumb, or holds it.
    pub over: bool,
    pub held: bool,
}

/// The track, which shows as the bar widens, and the thumb on it: a share of the text colour inside
/// a thin outline (`Theme::scrollbar_outline`) that keeps it apart from what scrolls under it.
pub fn bar(ink: Hsla, edge: Hsla, grid: Grid, bar: Bar) -> [Div; 2] {
    let Bar { axis, view, thumb, length, wide, over, held } = bar;
    let width = grid.snap(px(THIN + (THICK - THIN) * wide));
    let inset = grid.round(px(4. + 4. * wide));
    let strip = |start: f32, length: f32| {
        let (start, length) = (grid.round(px(start)), grid.round(px(length)));
        let strip = div().absolute().rounded(width / 2.);
        match axis {
            Axis::Vertical => strip.top(start).right(inset).w(width).h(length),
            Axis::Horizontal => strip.left(start).bottom(inset).h(width).w(length),
        }
    };
    let share = match (held, over) {
        (true, _) => 0.6,
        (_, true) => 0.2 + 0.2 * wide,
        _ => 0.2,
    };
    let line = with_alpha(edge, edge.a * (0.35 + 0.25 * wide));
    [
        strip(END, view - END * 2.).bg(ink.opacity(0.1 * wide)),
        strip(thumb, length).bg(ink.opacity(share)).child(outline(grid, line, width / 2., px(0.), px(1.))),
    ]
}

/// The raised header bar's shadow, at the top once content has scrolled under it, and the shade at
/// the bottom while more waits below.
pub fn edge_colors(theme: &Theme) -> (Hsla, Hsla) {
    let share = |c: Hsla, share: f32| with_alpha(c, c.a * share);
    (share(theme.shade_header, 0.5), share(theme.shade, 0.75))
}

/// Which of the two edges show for a view scrolled `offset` of `max`.
fn shown(offset: f32, max: f32) -> (bool, bool) {
    (max > 0. && offset > 0.5, max > 0. && offset < max - 0.5)
}

fn fade(color: Hsla, down: bool) -> gpui::Background {
    gpui::linear_gradient(
        if down { 180. } else { 0. },
        gpui::linear_color_stop(color, 0.),
        gpui::linear_color_stop(with_alpha(color, 0.), 1.),
    )
}

/// A line with 4 px of fading shade inside it, at the edges of a view that continues past them.
pub fn edges(theme: &Theme, offset: f32, max: f32) -> Vec<AnyElement> {
    let (raised, shade) = edge_colors(theme);
    let (top, bottom) = shown(offset, max);
    let strip = || div().absolute().left_0().right_0().flex().flex_col();
    let line = |color: Hsla| div().h(px(1.)).w_full().bg(color);
    let soft = |color: Hsla, down: bool| div().h(px(4.)).w_full().bg(fade(color, down));
    let top = top.then(|| strip().top_0().child(line(raised)).child(soft(raised, true)));
    let bottom = bottom.then(|| strip().bottom_0().child(soft(shade, false)).child(line(shade)));
    top.into_iter().chain(bottom).map(IntoElement::into_any_element).collect()
}

/// [`edges`] painted straight into `view`, for an element that scrolls itself and is not rebuilt as
/// it does.
pub fn paint_edges(window: &mut Window, view: Bounds<Pixels>, (raised, shade): (Hsla, Hsla), offset: f32, max: f32) {
    let band = |y: Pixels, h: f32| Bounds::new(gpui::point(view.origin.x, y), gpui::size(view.size.width, px(h)));
    let (top, bottom) = shown(offset, max);
    if top {
        let y = view.top();
        window.paint_quad(gpui::fill(band(y, 1.), raised));
        window.paint_quad(gpui::fill(band(y + px(1.), 4.), fade(raised, true)));
    }
    if bottom {
        let y = view.bottom();
        window.paint_quad(gpui::fill(band(y - px(1.), 1.), shade));
        window.paint_quad(gpui::fill(band(y - px(5.), 4.), fade(shade, false)));
    }
}

/// How far a page in a popover fades out at an edge it continues past.
pub const PAGE_FADE: Pixels = px(16.);

/// The fade over the top or bottom edge of a popover's page, in its surface's colour and corners.
/// `height` is the popover's, and `hidden` how far the page goes on past that edge: over the last of
/// it the fade goes too.
pub fn page_fade(surface: Hsla, radius: Pixels, height: Pixels, hidden: Pixels, top: bool) -> Option<Div> {
    let share = (hidden / PAGE_FADE).clamp(0., 1.);
    let shade = gpui::linear_gradient(
        if top { 180. } else { 0. },
        gpui::linear_color_stop(surface, 0.),
        gpui::linear_color_stop(with_alpha(surface, 0.), (PAGE_FADE / height).min(1.)),
    );
    // As high as the popover: a lower box cannot have its corners, a radius is at most half a height.
    let over = || div().absolute().top_0().left_0().right_0().h(height).rounded(radius).bg(shade).opacity(share);
    (share > 0.).then(over)
}
