//! Push buttons: their fills, and their faces by what they hold.

use nd_gpui::gpui::{
    AnyElement, FontWeight, Hsla, IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled,
    px,
};
use nd_theme::Theme;
use nd_theme::color::{legible, over, with_alpha};

use crate::icon::Glyph;
use crate::morph::morph;
use crate::pointer::Pointer;
use crate::tone;

/// Side of an icon button, and the height of a button in a toast or a banner.
pub const ICON_BUTTON: Pixels = px(34.);
/// The stroke of icons that come from no icon theme.
pub const STROKE: Pixels = px(1.75);

/// What a push button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// The text colour at 10%, 15% hovered, 30% pressed.
    Regular,
    /// `.flat`: nothing at rest, 7% hovered, 16% pressed.
    Flat,
    /// `.suggested-action`: the accent, a step darker hovered and another pressed.
    Suggested,
    /// `.destructive-action`: the destructive colour as text over 15% of itself, 20% hovered,
    /// 35% pressed.
    Destructive,
    /// A toggle that is on: 30% of the text colour, 35% hovered, 40% pressed, its content in the
    /// accent.
    Checked,
    /// A flat toggle that is on: 10% of the text colour, 13% hovered, 19% pressed.
    FlatChecked,
}

/// A button's fills at rest, hovered and pressed, and its ink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonFills {
    pub rest: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    pub ink: Hsla,
}

impl Button {
    pub const ALL: [Button; 6] =
        [Button::Regular, Button::Flat, Button::Suggested, Button::Destructive, Button::Checked, Button::FlatChecked];

    /// Its label reads at 4.5:1 on all three.
    pub fn fills(self, theme: &Theme) -> ButtonFills {
        let text = theme.text.primary;
        let tints = |c: Hsla, [rest, hover, active]: [f32; 3], ink: Hsla| {
            let tint = |share: f32| with_alpha(c, c.a * share);
            tinted(ButtonFills { rest: tint(rest), hover: tint(hover), active: tint(active), ink }, theme.surface.base)
        };
        match self {
            Button::Regular => tints(text, [0.1, 0.15, 0.3], text),
            Button::Flat => tinted(flat(text, false), theme.surface.base),
            Button::Suggested => {
                // `accent_fill`: libadwaita's accent background, darkened only as far as white
                // labels need to read at 4.5:1 (its own #3584e4 gives 3.8:1).
                let (fill, ink) = (theme.accent_fill, theme.text.on_accent);
                let keeps = |fill: Hsla| tone::reads(ink, fill, 4.5);
                ButtonFills {
                    rest: fill,
                    hover: tone::hovered(fill, ink, keeps),
                    active: tone::pressed(fill, keeps),
                    ink,
                }
            }
            Button::Destructive => tints(theme.text.danger, [0.15, 0.2, 0.35], theme.text.danger),
            Button::Checked => tints(text, [0.3, 0.35, 0.4], theme.text.accent),
            Button::FlatChecked => {
                tinted(ButtonFills { ink: theme.text.accent, ..flat(text, true) }, theme.surface.base)
            }
        }
    }
}

/// `fills` over `ground` with a label that reads on each of them: the ink moves as far as half of
/// each step needs, and a step goes no further than the ink allows.
fn tinted(fills: ButtonFills, ground: Hsla) -> ButtonFills {
    let ButtonFills { rest, hover, active, ink } = fills;
    let part = |fill: Hsla, share: f32| with_alpha(fill, rest.a + (fill.a - rest.a) * share);
    let ink = legible(ink, &[rest, part(hover, 0.5), part(active, 0.5)].map(|fill| over(fill, ground)), 4.5);
    let step = |fill: Hsla| {
        let reads = |fill: &Hsla| tone::reads(ink, over(*fill, ground), 4.5);
        [1., 0.75].map(|share| part(fill, share)).into_iter().find(reads).unwrap_or(part(fill, 0.5))
    };
    ButtonFills { rest, hover: step(hover), active: step(active), ink }
}

/// The fills of a flat button or tab in `ink`: 7% hovered and 16% pressed, or the `$selected_color`
/// 10%, 13% and 19% while it is on.
pub fn flat(ink: Hsla, on: bool) -> ButtonFills {
    let [rest, hover, active] = if on { [0.1, 0.13, 0.19] } else { [0., 0.07, 0.16] };
    let tint = |share: f32| with_alpha(ink, ink.a * share);
    ButtonFills { rest: tint(rest), hover: tint(hover), active: tint(active), ink }
}

/// What a button holds.
pub enum Face {
    /// An icon alone, `size` large, in a square.
    Icon(Glyph, Pixels),
    /// An icon before its label.
    Leading(Glyph, SharedString),
    /// A label alone, in bold.
    Label(SharedString),
}

/// `element` as a button at least `height` high that holds `face` in `ink`. Its corners and fill are
/// the caller's. `time` is the clock of its icon ([`morph`]).
pub fn face<E: Styled + ParentElement>(element: E, face: Face, ink: Hsla, height: Pixels, time: Option<f64>) -> E {
    let element = element.flex().items_center().justify_center().text_color(ink);
    match face {
        Face::Icon(icon, size) => element.size(ICON_BUTTON).child(morph("nd-morph", icon, size, ink, STROKE, time)),
        Face::Leading(icon, label) => element
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(12.))
            .py(px(4.))
            .min_h(height)
            .child(morph("nd-morph", icon, px(16.), ink, STROKE, time))
            .child(label),
        Face::Label(label) => element.min_h(height).px(px(17.)).font_weight(FontWeight::BOLD).child(label),
    }
}

/// `element` in a button's three fills.
pub fn filled<E: StatefulInteractiveElement + Styled>(element: E, fills: ButtonFills, pointer: &Pointer) -> E {
    pointer.style(element.bg(fills.rest), move |s| s.bg(fills.hover), move |s| s.bg(fills.active))
}

/// The ring of a focused button, taking no space: just inside its edge, and round one filled with
/// the accent with a gap between, or the ring would be lost against the fill.
pub fn focus_ring(look: &crate::Look, kind: Button, radius: Pixels) -> AnyElement {
    let offset = if kind == Button::Suggested { px(1.) } else { px(-2.) };
    let color = if kind == Button::Destructive { with_alpha(look.danger, 0.7) } else { look.focus_ring };
    crate::ring::focus(look.grid, color, radius, offset, look.ring_settles).into_any_element()
}
