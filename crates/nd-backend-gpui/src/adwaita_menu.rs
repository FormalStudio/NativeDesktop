//! GNOME's menus, drawn as GtkPopoverMenu draws them with libadwaita's stylesheet
//! (`popover.menu`): one popover whose submenus are pages that slide in under a back row, rows
//! 32 px high on the 9 px radius inside 6 px of padding, and fills that are shares of the text
//! colour, so a theme's own colours carry through.
//!
//! The pointer and the keyboard move the same highlight, as focus follows the pointer in a
//! GtkPopoverMenu.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use nd_components::{ImageFit, MenuButton, MenuButtonFace, MenuImage, MenuItem};
use nd_core::{Rect, WindowId};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, AnyElement, AvailableSpace, Axis, BoxShadow, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseExitEvent, MouseMoveEvent, ParentElement, Pixels, RenderImage, ScrollHandle, SharedString, Size,
    Stateful, StatefulInteractiveElement, Styled, canvas, div, hsla, point, px,
};
use nd_theme::{TextStyle, Theme};
use nd_ui::semantics::part_id;

use crate::forms::glyph::{Glyph, glyph};
use crate::occlusion::Occluding;
use crate::overlay::{MenuContent, MenuOverlay, MenuRow, button_part, hover_tip, row_part, spot};
use crate::render::Build;
use crate::scrollbar::{Frame, ScrollbarLook, Source, indicator};

/// `popover.menu > contents`' min-width.
const MIN_WIDTH: Pixels = px(120.);
/// The padding round a page of items.
const INSET: Pixels = px(6.);
/// `modelbutton`'s own padding.
const PADDING: Pixels = px(12.);
/// A check, radio or arrow, which reaches 2 px into the row's padding.
const REACH: Pixels = px(-2.);
const GAP: Pixels = px(6.);
/// The menu's distance to the window's edges.
const MARGIN: Pixels = px(8.);
/// How far a scrolled page fades out at an edge it continues past.
const FADE: Pixels = px(16.);

/// Pages' sizes by their path, before the window's room limits them.
pub(crate) type Sizes = Rc<RefCell<HashMap<Vec<usize>, Size<Pixels>>>>;

/// How many of the widest rows of a menu are laid out to find its width.
const WIDEST: usize = 24;

/// A row the keyboard went to, as a child of its page. The first and the last take the page to its
/// very end, past the headings and the padding there.
#[derive(Clone, Copy)]
pub(crate) struct Reveal {
    child: usize,
    first: bool,
    last: bool,
}

impl Reveal {
    /// Scrolls the row clear of the fades. False while the page is still to be laid out.
    fn apply(self, scroll: &ScrollHandle) -> bool {
        let (view, max) = (scroll.bounds(), scroll.max_offset().y);
        let Some(row) = scroll.bounds_for_item(self.child).filter(|_| view.size.height > px(0.)) else { return false };
        let from = match self {
            Self { first: true, .. } => px(0.),
            Self { last: true, .. } => -max,
            _ => scroll.offset().y,
        };
        let (top, bottom) = (row.top() - view.top(), row.bottom() - view.top());
        let y = from.min(view.size.height - FADE - bottom).max(FADE - top).max(-max).min(px(0.));
        scroll.set_offset(point(px(0.), y));
        true
    }
}

/// A row under the pointer, and the button in it.
pub(crate) type Over = (usize, Option<usize>);

/// Two pages changing places: GtkStack's slide-left-right, 200 ms on an ease-out cubic.
pub(crate) struct Turn {
    /// The page that leaves, as the submenus open on it.
    from: Vec<usize>,
    scroll: ScrollHandle,
    /// The frame time it started at, once a frame has drawn it.
    begun: Cell<Option<f64>>,
    /// Where in the slide it started, for one turned back half way.
    skip: f32,
    shown: Cell<f32>,
}

fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

impl MenuOverlay {
    /// The back row's index: after the items, so stepping past either end comes to it.
    pub(crate) fn back_row(&self) -> Option<usize> {
        (self.paged && !self.open.is_empty()).then(|| self.level().len())
    }

    /// Slides to the page at `open`, the keyboard on its back row or, on the way back, on the row
    /// that had opened the page left behind.
    pub(crate) fn turn_to(&mut self, open: Vec<usize>) {
        let from = std::mem::replace(&mut self.open, open);
        let skip = match self.turn.take() {
            // The slide so far, run backwards: the inverse of `ease_out` at what is still to go.
            Some(turn) if turn.from == self.open && turn.begun.get().is_some() => 1. - turn.shown.get().powf(1. / 3.),
            _ => 0.,
        };
        self.hot = if self.open.len() < from.len() { from.get(self.open.len()).copied() } else { self.back_row() };
        self.pointed = None;
        let scroll = std::mem::take(&mut self.scroll);
        self.turn = Some(Turn { from, scroll, begun: Cell::new(None), skip, shown: Cell::new(0.) });
        self.reveal();
    }

    /// Has the next frame scroll the row the keyboard is on into view.
    pub(crate) fn reveal(&self) {
        let Some(hot) = self.hot else { return };
        let rows = self.innermost();
        let back = self.back_row();
        let items = &rows[..back.unwrap_or(rows.len())];
        let (first, last) = (items.iter().position(|r| r.0), items.iter().rposition(|r| r.0));
        self.reveal.set(Some(Reveal {
            child: if back == Some(hot) { 0 } else { hot + usize::from(back.is_some()) },
            first: Some(hot) == back.or(first),
            last: Some(hot) == last,
        }));
    }

    /// The path of every page: the menu itself and each submenu.
    fn pages(&self) -> Vec<Vec<usize>> {
        fn walk(items: &[MenuItem], path: &[usize], out: &mut Vec<Vec<usize>>) {
            out.push(path.to_vec());
            for (at, item) in items.iter().enumerate() {
                if let MenuItem::Submenu(sub) = item {
                    walk(&sub.items, &[path, &[at]].concat(), out);
                }
            }
        }
        let mut out = Vec::new();
        walk(self.page(&[]).0, &[], &mut out);
        out
    }

    /// The items of the open levels, and of a page on its way out.
    pub(crate) fn on_show(&self) -> impl Iterator<Item = &MenuItem> {
        let open = (0..=self.open.len()).map(|depth| &self.open[..depth]);
        open.chain(self.turn.iter().map(|turn| &turn.from[..])).flat_map(|path| self.page(path).0)
    }

    /// The title of the open submenu.
    pub(crate) fn title(&self) -> Option<&SharedString> {
        self.page(&self.open).1
    }

    /// The items of the page at `path`, and its title when it is a submenu's.
    fn page(&self, path: &[usize]) -> (&[MenuItem], Option<&SharedString>) {
        let MenuContent::Actions(items) = &self.content else { return (&[], None) };
        path.iter().fold((&items[..], None), |(items, title), &at| match items.get(at) {
            Some(MenuItem::Submenu(sub)) => (&sub.items, Some(&sub.title)),
            _ => (items, title),
        })
    }
}

/// What a row shows.
struct Row<'a> {
    label: &'a SharedString,
    enabled: bool,
    checked: Option<bool>,
    radio: bool,
    image: Option<&'a MenuImage>,
    shortcut: Option<SharedString>,
    submenu: bool,
}

enum Line<'a> {
    Row(Row<'a>),
    Buttons(&'a SharedString, &'a [MenuButton]),
    Heading(&'a SharedString),
    Separator,
    Nothing,
}

impl MenuOverlay {
    fn lines(&self, path: &[usize]) -> Vec<Line<'_>> {
        match &self.content {
            MenuContent::Actions(_) => self
                .page(path)
                .0
                .iter()
                .map(|item| match item {
                    MenuItem::Action { label, action, enabled, checked, radio, image, .. } => Line::Row(Row {
                        label,
                        enabled: *enabled,
                        checked: *checked,
                        radio: *radio,
                        image: image.as_ref(),
                        shortcut: self.shortcut(&**action),
                        submenu: false,
                    }),
                    MenuItem::Submenu(sub) => Line::Row(Row {
                        label: &sub.title,
                        enabled: true,
                        checked: None,
                        radio: false,
                        image: None,
                        shortcut: None,
                        submenu: true,
                    }),
                    MenuItem::Buttons { label, buttons } => Line::Buttons(label, buttons),
                    MenuItem::Heading(label) => Line::Heading(label),
                    MenuItem::Separator => Line::Separator,
                    MenuItem::Role(_) => Line::Nothing,
                })
                .collect(),
            MenuContent::Rows(rows, _) => rows
                .iter()
                .map(|row| match row {
                    MenuRow::Separator => Line::Separator,
                    MenuRow::Item { label, enabled, checked } => Line::Row(Row {
                        label,
                        enabled: *enabled,
                        checked: *checked,
                        radio: false,
                        image: None,
                        shortcut: None,
                        submenu: false,
                    }),
                })
                .collect(),
        }
    }
}

/// Which leading columns a page keeps: GTK holds one for all its rows once any of them has a mark.
#[derive(Clone, Copy, Default)]
struct Columns {
    mark: bool,
    image: bool,
}

impl Columns {
    fn of(lines: &[Line<'_>]) -> Self {
        lines.iter().fold(Self::default(), |c, line| match line {
            Line::Row(row) => Self { mark: c.mark || row.checked.is_some(), image: c.image || row.image.is_some() },
            _ => c,
        })
    }
}

/// The colours and sizes every page shares.
struct Sheet<'a> {
    theme: &'a Theme,
    ink: Hsla,
    row_height: Pixels,
    line_height: Pixels,
    images: HashMap<MenuImage, Arc<RenderImage>>,
}

impl Sheet<'_> {
    fn tint(&self, share: f32) -> Hsla {
        self.ink.opacity(share)
    }

    /// The box a check or radio sits in.
    fn mark(&self, checked: Option<bool>, radio: bool) -> gpui::Div {
        let mark = div().flex_none().size(px(18.)).ml(REACH).mr(GAP).flex().items_center().justify_center();
        match (checked, radio) {
            (Some(on), true) => mark
                .rounded_full()
                .border_1()
                .border_color(self.tint(0.3))
                .when(on, |d| d.child(div().size(px(8.)).rounded_full().bg(self.ink))),
            (Some(true), false) => mark.child(glyph(Glyph::Check, px(15.), self.ink, px(2.))),
            _ => mark,
        }
    }

    fn arrow(&self, back: bool) -> gpui::Div {
        let icon = if back { Glyph::ChevronLeft } else { Glyph::ChevronRight };
        div().flex_none().size(px(16.)).child(glyph(icon, px(16.), self.tint(0.3), px(1.5)))
    }

    /// The fill of a row or button the highlight is on, and while it is held.
    fn button<E: StatefulInteractiveElement + Styled>(&self, element: E, lit: bool, radius: Pixels) -> E {
        let (selected, pressed) = (self.tint(0.1), self.tint(0.19));
        let element = element.rounded(radius).active(move |s| s.bg(pressed));
        if lit { element.bg(selected) } else { element }
    }
}

/// The menu's box in a window of `room`: flipped above the point or anchor it has no room under, moved
/// along to stay inside, and cut to the window when it is larger.
struct Spot {
    x: Pixels,
    /// The edge it hangs from, downwards or upwards.
    below: Pixels,
    above: Pixels,
}

impl Spot {
    fn upwards(&self, height: Pixels, room: Rect) -> bool {
        let (top, bottom) = (px(room.origin.y), px(room.origin.y + room.size.height));
        self.below + height > bottom && self.above - top > bottom - self.below
    }

    fn place(&self, size: Size<Pixels>, upwards: bool, room: Rect) -> gpui::Point<Pixels> {
        let (left, top) = (px(room.origin.x), px(room.origin.y));
        let (right, bottom) = (left + px(room.size.width), top + px(room.size.height));
        let y = if upwards { self.above - size.height } else { self.below };
        point(self.x.min(right - size.width).max(left).round(), y.min(bottom - size.height).max(top).round())
    }
}

impl Build<'_> {
    pub(crate) fn adwaita_menu(&self, menu: &MenuOverlay, window: &mut gpui::Window, cx: &mut gpui::App) -> AnyElement {
        let theme = self.theme();
        let (surface, ink) = (theme.surface.overlay, theme.text.primary);
        let body = theme.text_styles[TextStyle::Body];
        let sheet = Sheet {
            theme: &theme,
            ink,
            row_height: theme.control.menu_row,
            line_height: body.line_height,
            images: self.menu_pictures(menu, window, cx),
        };
        let marks = crate::nav::Marks::default();
        marks.fill("context menu", surface, &[]);
        // A page laid out only for its size leaves no marks.
        let unseen = crate::nav::Marks::default();
        let page = |path: &[usize], only: Option<&[usize]>, live: bool, marks: &crate::nav::Marks| {
            self.adwaita_page(menu, path, only, live, &sheet, marks)
                .p(INSET)
                .min_w(MIN_WIDTH)
                .text_size(body.size)
                .line_height(body.line_height)
                .text_color(ink)
        };

        let duration = theme.motion.fast.as_secs_f64();
        let still = self.backend.platform_reduce_motion() == Some(true) || duration <= 0.;
        let turn = menu.turn.as_ref().filter(|_| !still).and_then(|turn| {
            let begun = turn.begun.get().unwrap_or(self.time - duration * f64::from(turn.skip));
            turn.begun.set(Some(begun));
            let t = ((self.time - begun) / duration) as f32;
            turn.shown.set(ease_out(t));
            (t < 1.).then_some((turn, ease_out(t)))
        });
        let sizes = menu.sizes.clone();
        // A page is measured once: a toggle that changes keeps its size.
        let measured = |path: &[usize]| {
            let page = (!sizes.borrow().contains_key(path)).then(|| page(path, None, false, &unseen));
            (path.to_vec(), page)
        };
        if let Some(reveal) = menu.reveal.get()
            && reveal.apply(&menu.scroll)
        {
            menu.reveal.set(None);
        }
        let unrevealed = menu.reveal.get().is_some();
        let coming = (measured(&menu.open), page(&menu.open, None, true, &marks), menu.scroll.clone());
        let wide = menu.wide.clone();
        // GtkStack gives all its pages the width of the widest.
        let widest: Vec<_> = if wide.get().is_none() {
            let rows = self.widest_rows(menu, &sheet, window);
            rows.iter().map(|(path, rows)| page(path, Some(rows), false, &unseen)).collect()
        } else {
            Vec::new()
        };
        let leaving = turn.map(|(turn, eased)| {
            window.request_animation_frame();
            let forward = menu.open.len() > turn.from.len();
            (measured(&turn.from), page(&turn.from, None, false, &marks), turn.scroll.clone(), eased, forward)
        });
        self.record_marks(menu.node, marks.take());

        let bar_id = part_id(menu.node, BAR_PART);
        let bar = ScrollbarLook::of(&theme).filter(|_| leaving.is_none()).and_then(|look| {
            let bounds = menu.scroll.bounds();
            let frame = Frame {
                backend: self.backend,
                source: Source::Handle(menu.scroll.clone()),
                window: self.window_id,
                node: bar_id,
                time: self.time,
                axis: Axis::Vertical,
                length: bounds.size.height.as_f32(),
                cross: bounds.size.width.as_f32(),
                reduce_motion: still,
            };
            indicator(look, frame, window)
        });

        let spot = {
            let at = point(px(menu.at.x), px(menu.at.y));
            // Under a button, it flips over the button instead of over the point.
            let button = self
                .nodes
                .get(&menu.node)
                .filter(|n| crate::backend::is_button(n.kind))
                .and_then(|_| self.backend.bounds(menu.node))
                .filter(|b| menu.at.y == b.origin.y + b.size.height);
            // GTK points at the pixel under the pointer, so the menu starts below it.
            let below = if button.is_some() { at.y } else { at.y + px(1.) };
            Spot { x: at.x, below, above: button.map_or(at.y, |b| px(b.origin.y)) }
        };
        let radius = theme.radius.xl;
        let (upwards, shown) = (menu.upwards.clone(), menu.shown.clone());
        let always_above = menu.above;
        let (pressed, over) = (menu.pressed.clone(), menu.over.clone());
        let scrollbars = self.backend.scrollbars.clone();
        let (backend, wake, window_id) = (self.backend.clone(), self.wake.clone(), self.window_id);
        let viewport = window.viewport_size();
        let ring = hsla(0., 0., 0., 0.05);
        let shadows = {
            let mut shadows = vec![BoxShadow {
                color: ring,
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(1.),
                inset: false,
            }];
            shadows.extend(crate::forms::FormLook::of(&theme).popover_shadows());
            shadows
        };
        let clear = nd_theme::color::with_alpha(surface, 0.);
        canvas(
            move |_, window, cx| {
                let margin = MARGIN + window.client_inset().unwrap_or_default();
                let room = Rect::new(
                    margin.as_f32(),
                    margin.as_f32(),
                    (viewport.width - margin * 2.).max(px(0.)).as_f32(),
                    (viewport.height - margin * 2.).max(px(0.)).as_f32(),
                );
                let mut natural = |page: Stateful<gpui::Div>| {
                    let any = Size::new(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                    let size = page.into_any_element().layout_as_root(any, window, cx);
                    Size::new(size.width.ceil(), size.height.ceil())
                };
                let (measured, coming, scroll) = coming;
                let widest = widest.into_iter().map(|page| natural(page).width).fold(px(0.), Pixels::max);
                let mut size_of = |(path, page): (Vec<usize>, Option<Stateful<gpui::Div>>)| match page {
                    Some(page) => *sizes.borrow_mut().entry(path).or_insert(natural(page)),
                    None => sizes.borrow()[&path],
                };
                let target = size_of(measured);
                let width = wide.get().unwrap_or(widest).max(target.width);
                wide.set(Some(width));
                let fit = |page: Size<Pixels>| {
                    Size::new(width.min(px(room.size.width)), page.height.min(px(room.size.height)))
                };
                let target = fit(target);
                let (size, pages) = match leaving {
                    None => (target, vec![(coming, scroll, target, px(0.))]),
                    Some((measured, leaving, left, eased, forward)) => {
                        let from = fit(size_of(measured));
                        let height = (from.height + (target.height - from.height) * eased).round();
                        let size = Size::new(target.width, height);
                        let travel = if forward { size.width } else { -size.width };
                        let x = (travel * (1. - eased)).round();
                        (size, vec![(leaving, left, from, x - travel), (coming, scroll, target, x)])
                    }
                };
                // Kept once decided, so a taller submenu does not throw the menu to the other side.
                let up = upwards.get().unwrap_or_else(|| always_above || spot.upwards(size.height, room));
                upwards.set(Some(up));
                let origin = spot.place(size, up, room);

                let alone = pages.len() == 1;
                let mut popover = div()
                    .id("nd-context-menu")
                    .role(gpui::Role::Menu)
                    .relative()
                    .w(size.width)
                    .h(size.height)
                    .rounded(radius)
                    .bg(surface)
                    .shadow(shadows)
                    .occlude()
                    .on_any_mouse_down(move |_, _, cx| {
                        pressed.set(true);
                        cx.stop_propagation();
                    })
                    .on_mouse_move(move |_: &MouseMoveEvent, window, _| {
                        if scrollbars.pointer_moved(bar_id) {
                            window.refresh();
                        }
                    });
                let mut slide = div().absolute().top_0().left_0().size_full().overflow_hidden();
                for (page, scroll, natural, x) in pages {
                    let (offset, max) = (-scroll.offset().y, scroll.max_offset().y);
                    slide = slide.child(
                        page.absolute()
                            .top_0()
                            .left(x)
                            .w(size.width)
                            .h(size.height.max(if alone { px(0.) } else { natural.height }))
                            .overflow_y_scroll()
                            .track_scroll(&scroll),
                    );
                    if alone && max > px(0.) {
                        let fade = |up: bool| {
                            let strip = div().absolute().left_0().right_0().h(FADE).bg(gpui::linear_gradient(
                                if up { 180. } else { 0. },
                                gpui::linear_color_stop(surface, 0.),
                                gpui::linear_color_stop(clear, 1.),
                            ));
                            if up { strip.top_0().rounded_t(radius) } else { strip.bottom_0().rounded_b(radius) }
                        };
                        slide = slide
                            .when(offset > px(0.5), |d| d.child(fade(true)))
                            .when(offset < max - px(0.5), |d| d.child(fade(false)));
                    }
                }
                popover = popover.child(slide).children(bar);
                let mut popover = Occluding::surface(popover).into_any_element();
                let exact = Size::new(AvailableSpace::Definite(size.width), AvailableSpace::Definite(size.height));
                popover.layout_as_root(exact, window, cx);
                popover.prepaint_at(origin, window, cx);
                if unrevealed {
                    window.request_animation_frame();
                }
                shown.set(Some(Rect::new(
                    origin.x.as_f32(),
                    origin.y.as_f32(),
                    size.width.as_f32(),
                    size.height.as_f32(),
                )));
                popover
            },
            move |_, mut popover, window, cx| {
                // Registered before the rows, so it bubbles after them, once they told where the
                // pointer is.
                let (left, exit_wake) = (backend.clone(), wake.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.bubble() && backend.pointer_at(window_id, Some(event.position), over.take()) {
                        wake(cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase.bubble() && left.pointer_at(window_id, None, None) {
                        exit_wake(cx);
                    }
                });
                popover.paint(window, cx);
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// The rows that can be a menu's widest, by page. Every page counts, so a long submenu is not
    /// laid out for it: the rows are ranked by their characters' advances, which leave out kerning.
    fn widest_rows(
        &self,
        menu: &MenuOverlay,
        sheet: &Sheet<'_>,
        window: &gpui::Window,
    ) -> Vec<(Vec<usize>, Vec<usize>)> {
        let text = window.text_system();
        let font = text.resolve_font(&sheet.theme.fonts.body);
        let size = sheet.theme.text_styles[TextStyle::Body].size;
        let mut advances = HashMap::new();
        let mut run = |label: &str| {
            let advance = |c| text.advance(font, size, c).map_or(size, |advance| advance.width);
            label.chars().map(|c| *advances.entry(c).or_insert_with(|| advance(c))).fold(px(0.), |sum, a| sum + a)
        };
        let pages = menu.pages();
        let mut rows = Vec::new();
        for (page, path) in pages.iter().enumerate() {
            let lines = menu.lines(path);
            let columns = Columns::of(&lines);
            let column = px(22.);
            let lead = PADDING * 2. + column * f32::from(u8::from(columns.mark) + u8::from(columns.image));
            if let Some(title) = menu.page(path).1 {
                rows.push((run(title) + PADDING * 2. + px(40.), page, lines.len()));
            }
            rows.extend(lines.iter().enumerate().map(|(i, line)| {
                let width = match line {
                    Line::Row(row) => {
                        let keys = row.shortcut.as_ref().map_or(px(0.), |keys| run(keys) + PADDING);
                        lead + run(row.label) + keys + if row.submenu { px(20.) } else { px(0.) }
                    }
                    Line::Buttons(_, buttons) => lead + sheet.row_height * buttons.len() as f32,
                    // Bold runs wider than the regular advances.
                    Line::Heading(label) => run(label) * 1.1 + px(64.),
                    Line::Separator | Line::Nothing => px(0.),
                };
                (width, page, i)
            }));
        }
        rows.sort_by(|a, b| b.0.as_f32().total_cmp(&a.0.as_f32()));
        let mut widest: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
        for (_, page, row) in rows.into_iter().take(WIDEST) {
            widest.entry(page).or_default().push(row);
        }
        widest.into_iter().map(|(page, rows)| (pages[page].clone(), rows)).collect()
    }

    /// The rows of the page at `path`, one child each, or only the ones named in `only`. A page that
    /// is not `live` is on its way out and takes no input.
    fn adwaita_page(
        &self,
        menu: &MenuOverlay,
        path: &[usize],
        only: Option<&[usize]>,
        live: bool,
        sheet: &Sheet<'_>,
        marks: &crate::nav::Marks,
    ) -> Stateful<gpui::Div> {
        let (items, title) = menu.page(path);
        let lines = menu.lines(path);
        let columns = Columns::of(&lines);
        let hot = menu.hot.filter(|_| live);
        let mut page = div().id(SharedString::from(format!("page-{path:?}-{live}"))).flex().flex_col();
        if let Some(title) = title {
            let back = items.len();
            let lit = hot == Some(back);
            marks.text(title, sheet.ink, &[sheet.theme.surface.overlay], sheet.line_height, FontWeight::NORMAL);
            let row = div()
                .id("back")
                .role(gpui::Role::MenuItem)
                .aria_label(title.clone())
                .when(lit, |d| d.aria_focused())
                .relative()
                .flex_none()
                .min_h(sheet.row_height)
                .pl(PADDING + px(22.))
                .pr(PADDING + px(18.))
                .flex()
                .items_center()
                .justify_center()
                .child(sheet.arrow(true).absolute().left(PADDING + REACH))
                .child(div().min_w_0().truncate().child(title.clone()));
            let row = row.children(live.then(|| spot(&menu.spots, row_part(back))));
            let row = sheet.button(row, lit, sheet.theme.radius.md);
            page = page.child(if live { self.row_input(row, menu, back, None) } else { row });
        }
        for (i, line) in lines.iter().enumerate().filter(|(i, _)| only.is_none_or(|only| only.contains(i))) {
            let after_line = i > 0 && matches!(lines[i - 1], Line::Separator);
            page = page.child(match line {
                Line::Row(row) => {
                    let element = self.adwaita_row(i, row, columns, hot == Some(i), sheet, marks);
                    let element = element.children(live.then(|| spot(&menu.spots, row_part(i))));
                    if live && row.enabled {
                        self.row_input(element, menu, i, None).into_any_element()
                    } else {
                        element.into_any_element()
                    }
                }
                Line::Buttons(label, buttons) => {
                    let lit = (hot == Some(i)).then_some(menu.column);
                    self.adwaita_buttons(menu, i, label, buttons, columns, lit, live, sheet).into_any_element()
                }
                Line::Heading(label) => {
                    let color = sheet.tint(0.55);
                    marks.text(label, color, &[sheet.theme.surface.overlay], sheet.line_height, FontWeight::BOLD);
                    // The section's line comes with its title.
                    div()
                        .id(ElementId::Integer(i as u64))
                        .role(gpui::Role::Label)
                        .aria_label((*label).clone())
                        .flex_none()
                        .flex()
                        .flex_col()
                        .when(i > 0 && !after_line, |d| d.child(self.adwaita_separator(sheet)))
                        .child(
                            div()
                                .px(px(32.))
                                .py(px(4.))
                                .truncate()
                                .font_weight(FontWeight::BOLD)
                                .text_color(color)
                                .child(SharedString::clone(label)),
                        )
                        .into_any_element()
                }
                Line::Separator => {
                    marks.fill("menu separator", sheet.tint(0.15), &[sheet.theme.surface.overlay]);
                    self.adwaita_separator(sheet).into_any_element()
                }
                Line::Nothing => div().into_any_element(),
            });
        }
        page
    }

    fn adwaita_separator(&self, sheet: &Sheet<'_>) -> gpui::Div {
        div().flex_none().h(px(1.)).my(px(6.)).bg(sheet.tint(0.15))
    }

    fn adwaita_row(
        &self,
        at: usize,
        row: &Row<'_>,
        columns: Columns,
        lit: bool,
        sheet: &Sheet<'_>,
        marks: &crate::nav::Marks,
    ) -> Stateful<gpui::Div> {
        let Row { label, enabled, checked, radio, image, shortcut, submenu } = row;
        let (surface, size) = (sheet.theme.surface.overlay, sheet.line_height);
        if *enabled {
            marks.text(label, sheet.ink, &[surface], size, FontWeight::NORMAL);
        }
        let role = match (checked, radio) {
            (Some(_), true) => gpui::Role::MenuItemRadio,
            (Some(_), false) => gpui::Role::MenuItemCheckBox,
            _ => gpui::Role::MenuItem,
        };
        let element = div()
            .id(ElementId::Integer(at as u64))
            .role(role)
            .aria_label((*label).clone())
            .when_some(*checked, |d, on| d.aria_toggled(crate::a11y::toggled(on)))
            .when(*submenu, |d| d.aria_expanded(false))
            .when(lit, |d| d.aria_focused())
            .flex_none()
            .min_h(sheet.row_height)
            .px(PADDING)
            .flex()
            .items_center()
            .when(columns.mark, |d| d.child(sheet.mark(*checked, *radio).when(!*enabled, |d| d.opacity(0.5))))
            .when(columns.image, |d| {
                let art = image.and_then(|image| sheet.images.get(image)).cloned();
                let art = art.map(|art| crate::media::image::picture(art, ImageFit::Contain, &Default::default()));
                d.child(
                    div()
                        .flex_none()
                        .size(px(MenuImage::SIZE))
                        .mr(GAP)
                        .when(!*enabled, |d| d.opacity(0.5))
                        .children(art),
                )
            })
            .child(div().flex_auto().min_w_0().truncate().when(!*enabled, |d| d.opacity(0.5)).child((*label).clone()))
            .when_some(shortcut.clone(), |d, keys| {
                let color = sheet.tint(0.55);
                marks.text(&keys, color, &[surface], size, FontWeight::NORMAL);
                d.child(div().flex_none().ml(PADDING).whitespace_nowrap().text_color(color).child(keys))
            })
            .when(*submenu, |d| d.child(sheet.arrow(false).ml(GAP).mr(REACH)));
        if *enabled {
            sheet.button(element, lit, sheet.theme.radius.md)
        } else {
            // The accelerator keeps its own dim colour.
            crate::a11y::disabled(element, true)
        }
    }

    /// `inline-buttons`: 32 px buttons from the leading edge, with no ring or border.
    #[allow(clippy::too_many_arguments)]
    fn adwaita_buttons(
        &self,
        menu: &MenuOverlay,
        row: usize,
        label: &SharedString,
        buttons: &[MenuButton],
        columns: Columns,
        lit: Option<usize>,
        live: bool,
        sheet: &Sheet<'_>,
    ) -> Stateful<gpui::Div> {
        let line = div()
            .id(ElementId::Integer(row as u64))
            .role(gpui::Role::Group)
            .aria_label(label.clone())
            .flex_none()
            .flex()
            .items_center()
            .px(PADDING)
            .when(columns.mark, |d| d.child(sheet.mark(None, false)));
        line.children(buttons.iter().enumerate().map(|(i, b)| {
            let lit = lit == Some(i);
            let face = match &b.face {
                MenuButtonFace::Icon(icon) => {
                    let art = crate::nav::icon_glyph(Some(*icon)).map(|g| glyph(g, px(16.), sheet.ink, px(1.5)));
                    div().children(art).into_any_element()
                }
                MenuButtonFace::Emoji(emoji) => {
                    div().text_size(px(18.)).line_height(px(24.)).child(emoji.clone()).into_any_element()
                }
            };
            let button = div()
                .id(ElementId::Integer(i as u64))
                .role(if b.selected.is_some() { gpui::Role::MenuItemCheckBox } else { gpui::Role::MenuItem })
                .aria_label(b.label.clone())
                .when_some(b.selected, |d, on| d.aria_toggled(crate::a11y::toggled(on)))
                .when(lit, |d| d.aria_focused())
                .flex_none()
                .size(sheet.row_height)
                .flex()
                .items_center()
                .justify_center()
                .child(face)
                .children(live.then(|| spot(&menu.spots, button_part(row, i))));
            let button = hover_tip(button, sheet.theme, b.label.clone());
            if !b.enabled {
                return crate::a11y::disabled(button.opacity(0.3), true);
            }
            let mut button = sheet.button(button, lit, sheet.theme.radius.md);
            if b.selected == Some(true) {
                button = button.bg(sheet.tint(if lit { CHECKED_LIT } else { CHECKED }));
            }
            if live { self.row_input(button, menu, row, Some(i)) } else { button }
        }))
    }

    /// The highlight, the click, and the release of a press that began outside the menu.
    fn row_input(
        &self,
        row: Stateful<gpui::Div>,
        menu: &MenuOverlay,
        at: usize,
        column: Option<usize>,
    ) -> Stateful<gpui::Div> {
        let window = self.window_id;
        let (clicked, click_wake) = (self.backend.clone(), self.wake.clone());
        let (released, release_wake, pressed) = (self.backend.clone(), self.wake.clone(), menu.pressed.clone());
        let over = menu.over.clone();
        // Not `on_hover`, which takes a key press for the pointer leaving.
        row.on_mouse_move(move |_, _, _| over.set(Some((at, column))))
            .on_click(move |_, _, cx| {
                clicked.activate_row(window, at, column, false);
                click_wake(cx);
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                if !pressed.get() {
                    released.activate_row(window, at, column, false);
                    release_wake(cx);
                }
            })
    }
}

/// The scroll bar's part of the node a menu opened on, past the parts of its items.
const BAR_PART: usize = 900_000;

/// A checked button's share of the text colour. GTK gives the highlight the same one, which hides
/// the keyboard on a checked button, so that is a step darker here.
const CHECKED: f32 = 0.1;
const CHECKED_LIT: f32 = 0.15;

impl crate::backend::GpuiBackend {
    /// The pointer moved to `position`, or out of the window, over a row or none. The highlight follows it from row to
    /// row and stays where the keys took it while the pointer keeps to one. True when it moved.
    fn pointer_at(&self, window: WindowId, position: Option<gpui::Point<Pixels>>, over: Option<Over>) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(menu) = state.menus.get_mut(&window) else { return false };
        let position = position.map(|at| nd_core::Point { x: at.x.as_f32(), y: at.y.as_f32() });
        // A page that slides under a still pointer leaves the highlight on its back row.
        let still = position.is_some() && menu.pointer == position;
        menu.pointer = position;
        if still || menu.pointed == over {
            return false;
        }
        menu.pointed = over;
        let before = (menu.hot, menu.column);
        menu.hot = over.map(|(row, _)| row);
        if let Some((_, Some(column))) = over {
            menu.column = column;
        }
        let changed = before != (menu.hot, menu.column);
        if changed {
            state.dirty.insert(window);
        }
        changed
    }

    /// Runs a row of the open page. With `keep`, a toggle changes in place and the menu stays, as
    /// Space does in a GtkPopoverMenu.
    pub(crate) fn activate_row(&self, window: WindowId, at: usize, column: Option<usize>, keep: bool) {
        enum Then {
            Nothing,
            Stay,
            Choose(Box<dyn gpui::Action>),
            Respond,
        }
        let then = {
            let mut state = self.state.borrow_mut();
            let Some(menu) = state.menus.get_mut(&window) else { return };
            if let Some(column) = column {
                menu.column = column;
            }
            let then = if menu.back_row() == Some(at) {
                let mut open = menu.open.clone();
                open.pop();
                menu.turn_to(open);
                Then::Nothing
            } else if matches!(menu.level().get(at), Some(MenuItem::Submenu(_))) {
                let mut open = menu.open.clone();
                open.push(at);
                menu.turn_to(open);
                Then::Nothing
            } else if matches!(menu.content, MenuContent::Rows(..)) {
                Then::Respond
            } else {
                match menu.action_at(at) {
                    Some(action) if keep && menu.toggle(at) => {
                        state.actions.push((window, action));
                        Then::Stay
                    }
                    Some(action) => Then::Choose(action),
                    None => Then::Nothing,
                }
            };
            state.dirty.insert(window);
            then
        };
        match then {
            Then::Nothing => {}
            Then::Stay => self.note_open_menu(window),
            Then::Choose(action) => self.choose(window, action),
            Then::Respond => {
                self.finish_menu(window, Some(at));
            }
        }
    }
}

impl MenuOverlay {
    /// Flips the toggle at `at` of the open page, or picks it among its radio neighbours. False for
    /// a row that is no toggle.
    fn toggle(&mut self, at: usize) -> bool {
        let column = self.column;
        let open = self.open.clone();
        let MenuContent::Actions(items) = &mut self.content else { return false };
        let mut level = items;
        for step in open {
            let Some(MenuItem::Submenu(sub)) = level.get_mut(step) else { return false };
            level = &mut sub.items;
        }
        match level.get_mut(at) {
            Some(MenuItem::Action { checked: Some(on), radio: false, .. }) => *on = !*on,
            Some(MenuItem::Action { checked: Some(_), radio: true, .. }) => {
                let ends = |item: &MenuItem| matches!(item, MenuItem::Separator | MenuItem::Heading(_));
                let first = level[..at].iter().rposition(ends).map_or(0, |i| i + 1);
                let last = level[at..].iter().position(ends).map_or(level.len(), |i| at + i);
                for (i, item) in level.iter_mut().enumerate().take(last).skip(first) {
                    if let MenuItem::Action { checked: Some(on), radio: true, .. } = item {
                        *on = i == at;
                    }
                }
            }
            Some(MenuItem::Buttons { buttons, .. }) => {
                match buttons.get_mut(column).and_then(|b| b.selected.as_mut()) {
                    Some(on) => *on = !*on,
                    None => return false,
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_flips_over_its_point_then_moves_along_then_shrinks_to_the_window() {
        let room = Rect::new(8., 8., 784., 584.);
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
