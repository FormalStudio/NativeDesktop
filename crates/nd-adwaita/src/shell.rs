//! GNOME Shell's controls: what sits on a desktop rather than in a window. The bar, quick settings,
//! menus, notification banners, the volume display and the dash.
//!
//! What only a desktop has one of (the calendar, the overview, the lock screen, a tile's submenu)
//! is not here: it stays with the shell that has it, built from these parts.

use nd_gpui::gpui::{
    AnyElement, Div, FontWeight, Hsla, IntoElement, ParentElement, Pixels, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px, transparent_black,
};
use nd_theme::color::{legible, mix, over, with_alpha};
use nd_theme::{Ground, Theme};

use crate::icon::{Glyph, glyph};
use crate::look::Look;
use crate::pixel::Grid;
use crate::pointer::Pointer;
use crate::shadow;
use crate::tone;

/// The bar's height, and the pill in it that a button fills.
pub const BAR_HEIGHT: Pixels = px(32.);
const BAR_PILL: Pixels = px(26.);
pub const TILE_WIDTH: Pixels = px(176.);
pub const TILE_HEIGHT: Pixels = px(48.);
/// The part of a tile that opens its menu.
const TILE_ARROW: Pixels = px(36.);
/// A banner's width, and the least it is high.
pub const BANNER_WIDTH: Pixels = px(513.);
pub const BANNER_HEIGHT: Pixels = px(64.);
/// The corners of a menu, of its rows, and of the quick settings with the 18 px round their tiles.
pub const MENU_RADIUS: Pixels = px(20.);
pub const ROW_RADIUS: Pixels = px(12.);
pub const QUICK_RADIUS: Pixels = px(36.);
pub const QUICK_PADDING: Pixels = px(18.);

/// The shell's colour roles, from the same theme a window has.
#[derive(Clone, Copy, Debug)]
pub struct Shell {
    pub look: Look,
    /// Behind a menu, the quick settings and a dialog, and the line inside its edge.
    pub surface: Hsla,
    pub border: Hsla,
    /// A group of rows on it, and a notification.
    pub card: Hsla,
    /// Buttons, entries and tiles that are off: at rest, hovered and pressed.
    pub control: [Hsla; 3],
    pub text: Hsla,
    pub text_second: Hsla,
    /// The line between two groups of a menu's rows.
    pub separator: Hsla,
    pub track: Hsla,
    pub knob: Hsla,
    /// Tiles that are on and the filled part of a level: at rest, hovered and pressed.
    pub accent: [Hsla; 3],
    pub on_accent: Hsla,
    pub focus: Hsla,
    /// The volume display and the workspace switcher, dark in both schemes.
    pub osd: Hsla,
    pub on_osd: Hsla,
    pub shadow: Hsla,
    /// The one under a menu and the quick settings, lighter in light.
    pub panel_shadow: Hsla,
}

impl Shell {
    pub fn of(theme: &Theme) -> Self {
        let theme = &theme.on(Ground::Overlay);
        let (surface, dark) = (theme.surface.base, theme.is_dark());
        let tint = |share: f32| over(with_alpha(theme.text.primary, theme.text.primary.a * share), surface);
        let control = if dark { [0.09, 0.14, 0.205] } else { [0.12, 0.165, 0.225] }.map(tint);
        let card = if dark { tint(0.08) } else { theme.surface.raised };
        // A tile holds text, so its accent is the one text can be on.
        let accent = theme.accent_fill;
        let ink = theme.text.on_accent;
        let text = legible(theme.text.primary, &[surface, card, control[1], control[2]], 4.5);
        let keeps = |fill: Hsla| tone::reads(ink, fill, 4.5);
        let look = Look { focus_ring: theme.focus_ring, ..Look::of(theme) };
        Self {
            look,
            surface,
            border: tint(if dark { 0.06 } else { 0.09 }),
            card,
            control,
            text,
            // On a card and on a button too.
            text_second: legible(theme.text.secondary, &[surface, card, control[0]], 4.5),
            separator: with_alpha(text, text.a * if dark { 0.1 } else { 0.15 }),
            track: with_alpha(text, text.a * 0.1),
            knob: if dark { mix(surface, text, 0.886) } else { text },
            accent: [accent, tone::hovered(accent, ink, keeps), tone::pressed(accent, keeps)],
            on_accent: ink,
            focus: theme.focus_ring,
            osd: theme.surface.osd,
            on_osd: theme.text.on_osd,
            shadow: theme.widget.shadow,
            panel_shadow: with_alpha(theme.widget.shadow, theme.widget.shadow.a * if dark { 0.2 } else { 0.05 }),
        }
    }

    pub fn on_grid(self, grid: Grid) -> Self {
        Self { look: self.look.on_grid(grid), ..self }
    }

    fn fills<E: StatefulInteractiveElement + Styled>(element: E, fills: [Hsla; 3], pointer: &Pointer) -> E {
        let [rest, hover, press] = fills;
        pointer.style(element.bg(rest), move |s| s.bg(hover), move |s| s.bg(press))
    }

    /// A button in the bar: a pill 3 px inside the bar's height, which fills under the pointer and
    /// while its menu is `open`. `ink` is the bar's text colour. The bar is as high as its target.
    pub fn bar_button(&self, element: Stateful<Div>, ink: Hsla, open: bool, pointer: &Pointer) -> Stateful<Div> {
        let tint = |share: f32| with_alpha(ink, ink.a * share);
        let fills = if open { [0.28, 0.32, 0.32] } else { [0., 0.17, 0.28] }.map(tint);
        let element = element
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(BAR_PILL)
            .px(px(12.))
            .rounded_full()
            .text_color(ink)
            .text_size(self.look.text_size)
            .line_height(self.look.line_height)
            .font_weight(FontWeight::BOLD);
        Self::fills(element, fills, pointer)
    }

    /// The workspaces: a dot each, and a bar for the one in view. `at` is the position between
    /// them, so it follows a swipe: the bar flows from one dot into the next.
    pub fn dots(&self, ink: Hsla, count: usize, at: f32) -> Div {
        let wide = match count {
            0..=2 => 3.625,
            3..=5 => 3.25,
            _ => 2.75,
        };
        let grid = self.look.grid;
        let high = grid.snap(px(8.));
        let small = grid.centred(px(6.), high);
        div().flex().flex_none().items_center().gap(px(5.)).children((0..count).map(|i| {
            let near = (1. - (at - i as f32).abs()).clamp(0., 1.);
            let side = small + (high - small) * near;
            let width = high + (high * wide - high) * near;
            // The room of a full dot, so nothing beside it moves as it shrinks.
            div().flex().flex_none().items_center().justify_center().h(high).w(grid.round(width)).child(
                div()
                    .h(side)
                    .w(grid.round(side + (width - high)))
                    .rounded_full()
                    .bg(with_alpha(ink, ink.a * (0.5 + 0.5 * near))),
            )
        }))
    }

    /// The ring of a focused part rounded at `radius`, a child of it that takes no space: just inside
    /// its edge as GNOME Shell has it, and round one filled with the accent (`on`) with a gap between.
    pub fn focus_ring(&self, on: bool, radius: Pixels) -> Div {
        crate::ring::outline(self.look.grid, self.focus, radius, px(if on { 1. } else { -2. }), px(2.))
    }

    /// A menu's surface, with the room round its rows.
    pub fn menu(&self) -> Div {
        self.panel(MENU_RADIUS, px(6.)).min_w(px(220.))
    }

    /// The quick settings' surface.
    pub fn quick_settings(&self) -> Div {
        self.panel(QUICK_RADIUS, QUICK_PADDING)
    }

    fn panel(&self, radius: Pixels, padding: Pixels) -> Div {
        div()
            .flex()
            .flex_col()
            .rounded(self.look.grid.snap(radius))
            // Beside the line: 364 px of content make a panel of 402.
            .p(padding)
            .bg(self.surface)
            .border(self.look.grid.hair())
            .border_color(self.border)
            .shadow(vec![shadow::layer(self.panel_shadow, 1., 2., 4., 0.)])
            .text_color(self.text)
            .text_size(self.look.text_size)
            .line_height(self.look.line_height)
    }

    /// A row of a menu: nothing at rest.
    pub fn menu_row(&self, element: Stateful<Div>, pointer: &Pointer) -> Stateful<Div> {
        let tint = |share: f32| with_alpha(self.text, self.text.a * share);
        let element = element.flex().flex_none().items_center().gap(px(9.)).px(px(12.)).py(px(9.)).rounded(ROW_RADIUS);
        Self::fills(element, [tint(0.), tint(0.07), tint(0.09)], pointer)
    }

    /// What is under one row of a menu, or the dash's app in front, for
    /// [`track_at`](crate::selection::track_at): one shape that moves to the next, so what it is
    /// under takes [`Pointer::REST`]. `ink` is the text's colour.
    pub fn highlight(&self, ink: Hsla, radius: Pixels) -> Div {
        div().rounded(radius).bg(with_alpha(ink, ink.a * 0.07))
    }

    /// A line with a row's padding round it.
    pub fn menu_separator(&self) -> Div {
        div().flex_none().h(px(1.)).mx(px(12.)).my(px(9.)).bg(self.separator)
    }

    /// A quick settings tile's main part: `element` carries its click. `joined` when
    /// [`Shell::tile_menu`] follows it in the same row.
    pub fn tile(&self, element: Stateful<Div>, tile: Tile, pointer: &Pointer) -> Stateful<Div> {
        let ink = if tile.on { self.on_accent } else { self.text };
        // The second line is the text's own colour on a tile that is on: there is no room between
        // the two at 4.5:1.
        let second = if tile.on { ink } else { self.text_second };
        let text =
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(div().truncate().font_weight(FontWeight::BOLD).child(tile.title))
                .children(tile.subtitle.map(|line| {
                    div().truncate().text_size(px(12.)).line_height(px(15.)).text_color(second).child(line)
                }));
        let element = element
            .flex()
            .items_center()
            .gap(px(9.))
            .h(TILE_HEIGHT)
            .px(px(15.))
            .text_color(ink)
            .text_size(self.look.text_size)
            .line_height(self.look.line_height)
            .child(glyph(tile.icon, px(16.), ink, crate::button::STROKE))
            .child(text);
        let element = if tile.joined {
            element.w(TILE_WIDTH - TILE_ARROW - px(1.)).pr(px(6.)).rounded_l(TILE_HEIGHT / 2.)
        } else {
            element.w(TILE_WIDTH).rounded_full()
        };
        Self::fills(element, if tile.on { self.accent } else { self.control }, pointer)
    }

    /// The line and the arrow that open a tile's menu.
    pub fn tile_menu(&self, element: Stateful<Div>, on: bool, pointer: &Pointer) -> [AnyElement; 2] {
        let (ink, fills) = if on { (self.on_accent, self.accent) } else { (self.text, self.control) };
        // The arrow's part of a tile that is on is a step apart from the rest of it.
        let keeps = |fill: Hsla| tone::reads(ink, fill, 3.);
        let fills = if on { fills.map(|fill| tone::hovered(fill, ink, keeps)) } else { fills };
        let line = div().flex_none().w(self.look.grid.hair()).h(TILE_HEIGHT).bg(mix(fills[0], ink, 0.15));
        let element = element
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(TILE_ARROW)
            .h(TILE_HEIGHT)
            .rounded_r(TILE_HEIGHT / 2.)
            .child(glyph(Glyph::ChevronRight, px(16.), ink, crate::button::STROKE));
        [line.into_any_element(), Self::fills(element, fills, pointer).into_any_element()]
    }

    /// A round button of the quick settings' top row, or a small flat one beside a slider.
    pub fn round_button(&self, element: Stateful<Div>, icon: Glyph, flat: bool, pointer: &Pointer) -> Stateful<Div> {
        let side = px(if flat { 28. } else { 38. });
        let tint = |share: f32| with_alpha(self.text, self.text.a * share);
        let fills = if flat { [transparent_black(), tint(0.07), tint(0.09)] } else { self.control };
        let element =
            element.flex().flex_none().items_center().justify_center().size(side).rounded_full().child(glyph(
                icon,
                px(16.),
                self.text,
                crate::button::STROKE,
            ));
        Self::fills(element, fills, pointer)
    }

    /// A notification's banner, its content the caller's.
    pub fn banner(&self) -> Div {
        div()
            .flex()
            .flex_col()
            .w(BANNER_WIDTH)
            .min_h(BANNER_HEIGHT)
            .p(px(11.))
            .rounded(px(16.))
            .bg(self.card)
            .shadow(shadow::popover(self.shadow))
            .text_color(self.text)
            .text_size(self.look.text_size)
            .line_height(self.look.line_height)
    }

    /// The level pill: an icon, an optional name and how far it is, 0 to 1.
    pub fn osd(&self, icon: Glyph, label: Option<SharedString>, level: Option<f32>) -> Div {
        let ink = self.on_osd;
        let look = Look {
            progress_thickness: self.look.grid.snap(px(6.)),
            slider_min_length: px(160.),
            track: with_alpha(ink, ink.a * 0.1),
            accent: ink,
            ..self.look
        };
        let level = level.map(|level| crate::range::progress_bar(&look, Some(level), 0.).w(px(160.)));
        div()
            .flex()
            .items_center()
            .min_h(px(63.))
            .pl(px(18.))
            .pr(px(25.))
            .gap(px(12.))
            .rounded_full()
            .bg(self.osd)
            .shadow(shadow::popover(self.shadow))
            .text_color(ink)
            .text_size(self.look.text_size)
            .line_height(self.look.line_height)
            .child(glyph(icon, px(32.), ink, crate::button::STROKE * 2.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(label.map(|text| div().font_weight(FontWeight::BOLD).child(text)))
                    .children(level),
            )
    }

    /// An app in the dash: its icon in a tile that fills under the pointer, and the dot of one that
    /// runs. `ink` is the dash's text colour.
    pub fn dash_item(
        &self,
        element: Stateful<Div>,
        icon: impl IntoElement,
        icon_size: Pixels,
        ink: Hsla,
        running: bool,
        pointer: &Pointer,
    ) -> Stateful<Div> {
        let grid = self.look.grid;
        let side = icon_size + px(12.);
        let dot = grid.centred(px(5.), side);
        let tint = |share: f32| with_alpha(ink, ink.a * share);
        let dot =
            running.then(|| div().absolute().bottom(px(0.)).left((side - dot) / 2.).size(dot).rounded_full().bg(ink));
        let element = element
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(side)
            .rounded(px(16.))
            .child(icon)
            .children(dot);
        Self::fills(element, [tint(0.), tint(0.07), tint(0.09)], pointer)
    }
}

/// What a quick settings tile shows.
#[derive(Clone, Debug)]
pub struct Tile {
    pub icon: Glyph,
    pub title: SharedString,
    pub subtitle: Option<SharedString>,
    pub on: bool,
    pub joined: bool,
}
