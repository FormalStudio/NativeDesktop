//! Toggle groups and view switchers: a track, and one raised shape that moves to the chosen item
//! ([`crate::selection`]).

use nd_gpui::gpui::{Div, FontWeight, Hsla, ParentElement, Pixels, Styled, div, px, transparent_black};
use nd_theme::Theme;

use crate::look::Look;
use crate::shadow;

/// Space between a group's edge and its toggles.
pub const INSET: Pixels = px(3.);

/// [`INSET`] on the window's pixels.
pub fn inset(look: &Look) -> Pixels {
    look.grid.snap(INSET)
}

/// AdwToggleGroup's track: its toggles nest inside its own 9 px corners.
pub fn track(look: &Look, element: Div) -> Div {
    element
        .flex()
        .flex_row()
        .h(look.control_height)
        .rounded(look.radius)
        .bg(look.fill)
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .text_color(look.text)
}

/// The active toggle's shape: a card standing off the track.
pub fn active(look: &Look) -> Div {
    div().rounded(look.radius - inset(look)).bg(look.raised).shadow(shadow::card(look.shadow))
}

/// One toggle's room and type.
pub fn toggle<E: Styled>(look: &Look, element: E) -> E {
    element
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .px(px(8.))
        .rounded(look.radius - inset(look))
        .whitespace_nowrap()
        .font_weight(FontWeight::BOLD)
}

/// A toggle's fills under the pointer and pressed, over the group's own.
pub fn toggle_fills(look: &Look) -> (Hsla, Hsla) {
    (look.tint(0.07), look.tint(0.16))
}

/// The line between two toggles, which only shows between two that are off.
pub fn divider(look: &Look, shown: bool) -> Div {
    let line = if shown { look.tint(0.15) } else { transparent_black() };
    div().flex_none().w(look.grid.hair()).my(inset(look)).bg(line)
}

/// AdwInlineViewSwitcher's colours: the track, and the view on it.
#[derive(Clone, Copy, Debug)]
pub struct Switcher {
    pub track: Hsla,
    pub raised: Hsla,
    pub border: Hsla,
    pub shadow: Hsla,
}

impl Switcher {
    pub fn of(theme: &Theme) -> Self {
        Self {
            track: theme.hover(theme.surface.base),
            // The chosen view stands off the track: the raised surface where that is lighter than the
            // track, its hovered shade on dark schemes.
            raised: if theme.is_dark() { theme.surface.raised_hover } else { theme.surface.raised },
            border: theme.border.subtle,
            shadow: theme.scrim,
        }
    }

    /// The chosen view's shape, a pill in a track with `padding` round it.
    pub fn active(&self, padding: Pixels) -> Div {
        div().rounded_full().bg(self.raised).border_1().border_color(self.border).shadow(vec![shadow::layer(
            self.shadow,
            0.3,
            1.,
            padding.as_f32() * 2.,
            0.,
        )])
    }

    /// The track for toggles `height` high: its corners are theirs and the padding, so they nest.
    pub fn track(&self, element: Div, height: Pixels, padding: Pixels) -> Div {
        element
            .flex()
            .flex_row()
            .items_center()
            .h(height + padding * 2.)
            .p(padding)
            .gap(padding)
            .rounded(height / 2. + padding)
            .bg(self.track)
    }
}

/// A tab bar's selected tab.
pub fn tab(fill: Hsla, radius: Pixels) -> Div {
    div().rounded(radius).bg(fill)
}

/// A pill's count or dot row, `count` marks with the `at`th filled: pages, not workspaces, which
/// are [`crate::shell::dots`].
pub fn pages(look: &Look, count: usize, at: usize) -> Div {
    let dot = look.grid.centred(px(6.), look.icon_size);
    div().flex().items_center().gap(px(6.)).children(
        (0..count).map(|i| div().size(dot).rounded_full().bg(if i == at { look.text } else { look.tint(0.3) })),
    )
}
