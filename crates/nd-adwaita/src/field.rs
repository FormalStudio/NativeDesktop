//! Text entries.

use nd_gpui::gpui::{Styled, px, transparent_black};

use crate::look::Look;

/// `element` as an entry: a tint of the text colour, and while `focused` the focus colour as a 2 px
/// ring inside its edge. The ring's room is always there, so the text does not move.
pub fn entry<E: Styled>(look: &Look, element: E, focused: bool) -> E {
    ring_room(look, element.bg(look.fill).rounded(look.radius), focused)
}

/// The room of an entry's focus ring, and the ring while `focused`.
pub fn ring_room<E: Styled>(look: &Look, element: E, focused: bool) -> E {
    element.border(look.grid.snap(px(2.))).border_color(if focused { look.focus_ring } else { transparent_black() })
}
