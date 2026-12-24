//! What floats over a window: popovers, tooltips, sheets and dialogs, and the cards in it.

use nd_gpui::gpui::{Hsla, Pixels, Styled, px};
use nd_theme::Theme;
use nd_theme::color::with_alpha;

use crate::look::Look;
use crate::pixel::Grid;
use crate::shadow;

/// Corners of a dialog and of a sheet over a window.
pub const DIALOG_RADIUS: Pixels = px(18.);

/// `popover > contents`: 15 px corners, a dark line round it and two soft shadows.
pub fn popover<E: Styled>(look: &Look, element: E) -> E {
    popover_edge(look, element.bg(look.popover))
}

/// [`popover`]'s corners, line and shadows round a fill of the caller's.
pub fn popover_edge<E: Styled>(look: &Look, element: E) -> E {
    element
        .rounded(look.popover_radius)
        .border(look.grid.hair())
        .border_color(look.popover_stroke)
        .shadow(shadow::popover(look.shadow))
}

/// A tooltip: a near black box with a light line.
#[derive(Clone, Copy, Debug)]
pub struct Tip {
    pub fill: Hsla,
    pub ink: Hsla,
    pub radius: Pixels,
}

impl Tip {
    pub fn of(theme: &Theme) -> Self {
        Self { fill: theme.widget.tip, ink: theme.widget.on_tip, radius: theme.radius.md }
    }

    pub fn apply<E: Styled>(self, element: E, grid: Grid) -> E {
        element
            .bg(self.fill)
            .text_color(self.ink)
            .border(grid.hair())
            .border_color(with_alpha(self.ink, self.ink.a * 0.1))
            .rounded(grid.snap(self.radius))
            .px(px(10.))
            .py(px(6.))
    }
}

/// `floating-sheet > sheet`: `fill` under three tight shadows, with the window's outline inside its
/// edge, which only shows in dark.
pub fn sheet<E: Styled>(card: E, theme: &Theme, fill: Hsla, radius: Pixels, grid: Grid) -> E {
    let color = theme.widget.shadow;
    let card = card.bg(fill).rounded(grid.snap(radius)).shadow(vec![
        shadow::layer(color, 0.03, 0., 28., 2.),
        shadow::layer(color, 0.1, 0., 10., 2.),
        shadow::layer(color, 0.05, 0., 0., 1.),
    ]);
    if theme.is_dark() { card.border(grid.hair()).border_color(with_alpha(theme.widget.on_tip, 0.07)) } else { card }
}
