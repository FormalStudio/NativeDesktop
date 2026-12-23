//! What a swipe-to-act list row (`RowActions::swipe_to_act`) shows beside its content while the
//! fingers pull it: the edge's first action by icon, sliding in with the row. Pulled far enough
//! the action is armed and drawn filled. Windows fills the whole gap, as WinUI's SwipeControl
//! does in its Execute mode; the other looks put the icon in a disc.

use nd_components::Icon;
use nd_core::{NodeId, WindowId};
use nd_gpui::gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, px};
use nd_theme::{Preset, Theme};
use nd_virtual::{RowActionSpec, RowActionsSpec, RowEdge};

use crate::forms::glyph::{Glyph, glyph};
use crate::gestures::Gestures;

const DISC: f32 = 32.;
const ICON: f32 = 16.;

/// The affordance of the row `node`, or `None` at rest and for rows that stay open.
pub(crate) fn affordance(
    gestures: &Gestures,
    window: WindowId,
    node: NodeId,
    spec: &RowActionsSpec,
    theme: &Theme,
) -> Option<AnyElement> {
    let at = spec.act_at?.max(1.);
    let (offset, armed) = gestures.row_pull(window, node)?;
    let (edge, action) = match offset {
        o if o > 0. => (RowEdge::Leading, spec.leading.first()?),
        o if o < 0. => (RowEdge::Trailing, spec.trailing.first()?),
        _ => return None,
    };
    let pulled = offset.abs();
    let fluent = theme.preset == Preset::Fluent;
    let look = crate::forms::FormLook::of(theme);
    let fill = match action.tint.filter(|t| t.a > 0.01) {
        Some(tint) => tint,
        None if action.destructive => theme.role_fills.danger,
        None => theme.accent_fill,
    };
    let (fill, ink) = if armed { (fill, theme.text.on_accent) } else { (look.fill, theme.text.secondary) };
    let mark = mark(action, ink);
    let gap = div().absolute().top_0().bottom_0().flex().items_center().justify_center();
    let gap = if fluent {
        gap.w(px(pulled)).overflow_hidden().bg(fill).child(mark)
    } else {
        // Centred in the gap once the row is pulled to the distance that arms it.
        let disc = div().size(px(DISC)).flex().items_center().justify_center().rounded_full().bg(fill).child(mark);
        gap.w(px(at)).opacity((pulled / at).min(1.)).child(disc)
    };
    let past = if fluent { 0. } else { pulled - at };
    Some(match edge {
        RowEdge::Leading => gap.left(px(past)).into_any_element(),
        RowEdge::Trailing => gap.right(px(past)).into_any_element(),
    })
}

fn mark(action: &RowActionSpec, ink: nd_gpui::gpui::Hsla) -> AnyElement {
    match action.icon.as_deref().and_then(Icon::from_name).filter(|icon| icon.shape().is_some()) {
        Some(icon) => glyph(Glyph::of(icon), px(ICON), ink, px(1.75)),
        None => div().text_color(ink).whitespace_nowrap().child(SharedString::clone(&action.title)).into_any_element(),
    }
}
