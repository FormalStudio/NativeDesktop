//! Boxed lists and the bar over a window's content.

use nd_gpui::gpui::{Div, Hsla, Pixels, Styled, div, px};
use nd_theme::Theme;

use crate::look::Look;
use crate::pixel::Grid;
use crate::shadow;

/// `.boxed-list`: a card of rows, in `theme` of the ground it lies on.
pub fn boxed(theme: &Theme) -> Div {
    let list = div().flex().flex_col().rounded(theme.radius.lg).bg(theme.surface.raised);
    list.shadow(shadow::boxed(theme.widget.shadow))
}

/// One row of a boxed list: at least the height of a control with room round it.
pub fn row(theme: &Theme) -> Div {
    let s = &theme.spacing;
    div().flex().flex_row().items_center().gap(s.md).min_h(theme.control.row).px(s.md).py(s.sm)
}

/// A line between rows or beside a pane: 1 px, whole at any scale.
pub fn hairline(grid: Grid, color: Hsla, vertical: bool) -> Div {
    let line = div().flex_none().bg(color);
    if vertical { line.w(grid.hair()).h_full() } else { line.h(grid.hair()).w_full() }
}

/// The shape behind the selected row of a sidebar or a navigation list, which moves with
/// [`crate::selection`].
pub fn selected(fill: Hsla, radius: Pixels) -> Div {
    div().rounded(radius).bg(fill)
}

/// AdwHeaderBar's row: 6 px round 34 px controls and one more under them, kept for the shade a
/// raised bar has.
pub fn header(look: &Look, height: Pixels) -> Div {
    let gap = px(6.);
    div().flex().flex_row().items_center().w_full().gap(gap).p(gap).pb(gap + px(1.)).min_h(height).text_color(look.text)
}
