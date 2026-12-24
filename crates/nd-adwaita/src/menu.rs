//! The parts of a popover menu: its rows, marks, arrows and separators, and where it goes.

use nd_gpui::gpui::{
    Div, FontWeight, Hsla, ParentElement, Pixels, Point, SharedString, Size, StatefulInteractiveElement, Styled, div,
    point, px,
};

use crate::icon::{Glyph, glyph};
use crate::look::Look;
use crate::pixel::Grid;

/// The narrowest menu.
pub const MIN_WIDTH: Pixels = px(120.);
/// The padding round a page of items.
pub const INSET: Pixels = px(6.);
/// A row's own padding.
pub const PADDING: Pixels = px(12.);
/// A check, radio or arrow, which reaches 2 px into the row's padding.
pub const REACH: Pixels = px(-2.);
pub const GAP: Pixels = px(6.);
/// Side of the box a check or a radio sits in, and the column it takes with its gap.
const MARK: Pixels = px(18.);
pub const COLUMN: Pixels = px(22.);
/// The menu's distance to the window's edges.
pub const MARGIN: Pixels = px(8.);

/// A row's share of the text colour under the highlight and while held, and a button's that is on.
pub const LIT: f32 = 0.1;
pub const HELD: f32 = 0.19;
pub const CHECKED: f32 = 0.1;
/// GTK gives the highlight the same share as a button that is on, which hides the keyboard there:
/// this is a step darker.
pub const CHECKED_LIT: f32 = 0.15;

/// What a row shows before its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The room alone, in a menu where other rows have a mark.
    Room,
    Check,
    Radio(bool),
}

/// The box a check or radio sits in.
pub fn mark(ink: Hsla, grid: Grid, mark: Mark) -> Div {
    let side = grid.snap(MARK);
    let room = div().flex_none().size(side).ml(REACH).mr(GAP).flex().items_center().justify_center();
    match mark {
        Mark::Room => room,
        Mark::Check => room.child(glyph(Glyph::Check, px(15.), ink, px(2.))),
        Mark::Radio(on) => room
            .rounded_full()
            .border_1()
            .border_color(ink.opacity(0.3))
            .children(on.then(|| div().size(grid.centred(px(8.), side)).rounded_full().bg(ink))),
    }
}

/// The arrow of a row that opens a page, or of the row that leads back from one.
pub fn arrow(ink: Hsla, back: bool) -> Div {
    let icon = if back { Glyph::ChevronLeft } else { Glyph::ChevronRight };
    div().flex_none().size(px(16.)).child(glyph(icon, px(16.), ink.opacity(0.3), px(1.5)))
}

/// `element` as a row or a button the highlight can be on: one at a time, by the pointer or the
/// keyboard, so there is no hover beside it.
pub fn item<E: StatefulInteractiveElement + Styled>(ink: Hsla, radius: Pixels, element: E, lit: bool) -> E {
    let element = element.rounded(radius).active(move |s| s.bg(ink.opacity(HELD)));
    if lit { element.bg(ink.opacity(LIT)) } else { element }
}

pub fn separator(ink: Hsla) -> Div {
    div().flex_none().h(px(1.)).my(px(6.)).bg(ink.opacity(0.15))
}

/// A section's title.
pub fn heading(ink: Hsla, label: SharedString) -> Div {
    div().px(px(32.)).py(px(4.)).truncate().font_weight(FontWeight::BOLD).text_color(ink.opacity(0.55)).child(label)
}

/// A row of a combo row's or a drop-down's list, with a check beside the `current` one. Fills are
/// the caller's.
pub fn choice<E: Styled + ParentElement>(look: &Look, element: E, title: SharedString, current: bool) -> E {
    let element = element
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(look.gap)
        .h(look.menu_row_height)
        .px(look.padding_x)
        .rounded(look.radius)
        .whitespace_nowrap()
        .child(div().flex_1().child(title));
    if current { element.child(glyph(Glyph::Check, look.icon_size, look.text, look.glyph_stroke)) } else { element }
}

/// Where a menu goes in the `room` it has: flipped above the point or button it has no room under,
/// moved along to stay inside, and cut to the room when it is larger.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub x: Pixels,
    /// The edge it hangs from, downwards or upwards.
    pub below: Pixels,
    pub above: Pixels,
}

/// The room a menu may take, in window coordinates.
pub type Room = nd_gpui::gpui::Bounds<Pixels>;

impl Spot {
    pub fn upwards(&self, height: Pixels, room: Room) -> bool {
        self.below + height > room.bottom() && self.above - room.top() > room.bottom() - self.below
    }

    pub fn place(&self, size: Size<Pixels>, upwards: bool, room: Room) -> Point<Pixels> {
        let y = if upwards { self.above - size.height } else { self.below };
        point(
            self.x.min(room.right() - size.width).max(room.left()).round(),
            y.min(room.bottom() - size.height).max(room.top()).round(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_flips_over_its_point_then_moves_along_then_shrinks_to_the_window() {
        let room = Room::new(point(px(8.), px(8.)), Size::new(px(784.), px(584.)));
        let at = |x: f32, y: f32| Spot { x: px(x), below: px(y), above: px(y) };
        let size = Size::new(px(200.), px(300.));
        let place = |spot: &Spot, size: Size<Pixels>| spot.place(size, spot.upwards(size.height, room), room);
        assert_eq!(place(&at(100., 100.), size), point(px(100.), px(100.)), "its corner on the pointer");
        assert_eq!(place(&at(100., 500.), size), point(px(100.), px(200.)), "no room under it");
        assert_eq!(place(&at(700., 100.), size), point(px(592.), px(100.)), "slid back from the side");
        assert_eq!(
            place(&at(100., 300.), Size::new(px(200.), px(400.))),
            point(px(100.), px(192.)),
            "fits neither way"
        );
        assert_eq!(place(&at(100., 300.), Size::new(px(200.), px(584.))).y, px(8.));
        let under_button = Spot { x: px(100.), below: px(540.), above: px(506.) };
        assert_eq!(place(&under_button, size).y, px(206.), "over the button, not the point");
    }
}
