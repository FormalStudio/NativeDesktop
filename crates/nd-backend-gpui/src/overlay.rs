//! The overlay layer on GPUI (ARCHITECTURE.md 6.3): every overlay draws in GPUI's deferred layer,
//! above all content of its window and above every native surface element, nested overlays above
//! their parents. Input is captured there:
//! - The overlay's content occludes what is under it, so presses, scrolls and hover never reach
//!   a button or surface below.
//! - A non-passive overlay lays a transparent backdrop over the window. A press on it is
//!   consumed; on a light-dismiss overlay it also asks the overlay to close. A modal backdrop
//!   blocks scrolling outside too; a light-dismiss one lets scrolling through to content outside
//!   the overlay, as AppKit does.
//! - A cover fills the window, so its outside is its scrim: a press where nothing it holds draws
//!   or takes input closes a light-dismiss cover. Scrolling never passes a cover.
//! - Passive overlays (tooltips) take no input.
//!
//! Context menus are a drawn menu in the same layer, opened through [`GpuiChrome`]; items
//! dispatch their action from the window's focused node, as a key binding would.
//!
//! Native surfaces composited by the OS above GPUI's base layer (WebView2, WPE subsurfaces) need
//! gpui-fast's overlay composition surface to stay under this layer; that arrives with the M8
//! engines. Today's GPU test surface draws inside GPUI, so the deferred layer covers it already.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use nd_components::services::{AlertCallback, ChromeServices, OpenCallback, SaveCallback};
use nd_components::{
    AboutPanel, Alert, ContextMenu, ImageFit, ImagePipeline, ImageProps, Menu, MenuButton, MenuButtonFace, MenuImage,
    MenuItem, OpenDialog, SaveDialog,
};
use nd_core::semantic::{Role, SemanticNode};
use nd_core::time::Instant;
use nd_core::{NodeId, Point, Rect, WindowId};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, Anchor, AnyElement, Bounds, DispatchPhase, ElementId, HitboxBehavior, InteractiveElement, IntoElement,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Refineable, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, anchored, canvas, deferred, div, fill, hsla, point, px,
};
use nd_theme::color::with_alpha;
use nd_ui::backend::NodeKind;
use nd_ui::semantics::part_id;
use nd_ui::{DismissCause, Dismissed, DivProps, Modality, OverlayKind, OverlayProps, Placement, SurfaceProps};

use crate::backend::{GpuiBackend, Node};
use crate::forms::glyph::{Glyph, glyph};
use crate::occlusion::Occluding;
use crate::render::{Build, Tracked};
use crate::ties::Tie;

#[derive(Clone, Copy)]
struct TipStyle {
    fill: gpui::Hsla,
    ink: gpui::Hsla,
    radius: Pixels,
}

impl TipStyle {
    fn adwaita(theme: &nd_theme::Theme) -> Self {
        Self { fill: with_alpha(theme.scrim, 0.8), ink: theme.text.on_osd, radius: theme.radius.md }
    }

    fn apply<E: Styled>(self, element: E) -> E {
        element
            .bg(self.fill)
            .text_color(self.ink)
            .border_1()
            .border_color(with_alpha(gpui::white(), 0.1))
            .rounded(self.radius)
            .px(px(10.))
            .py(px(6.))
    }
}

struct AdwaitaTip {
    style: TipStyle,
    text: SharedString,
    family: SharedString,
    size: Pixels,
    owner: Bounds<Pixels>,
}

impl gpui::Render for AdwaitaTip {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        crate::occlusion::follow_frames(cx);
        let owner = self.owner;
        let viewport = window.viewport_size();
        let margin = window.client_inset().unwrap_or_default() + px(6.);
        let room = viewport - gpui::size(margin * 2., margin * 2.);
        let text = window.text_system();
        let font = text.resolve_font(&gpui::font(self.family.clone()));
        let ch = text.ch_advance(font, self.size).unwrap_or(self.size * 0.5);
        let label = self
            .style
            .apply(div())
            .font_family(self.family.clone())
            .text_size(self.size)
            .natural_line_height(px(18.))
            .max_w((ch * 50. + px(22.)).min(room.width.max(px(0.))))
            .max_h(room.height.max(px(0.)))
            .overflow_hidden()
            .child(self.text.clone());
        anchored_tip(label, TipAnchor::Control(owner), viewport, margin)
    }
}

pub(crate) enum TipAnchor {
    Control(Bounds<Pixels>),
    Pointer(gpui::Point<Pixels>),
}

pub(crate) fn anchored_tip(
    label: impl IntoElement,
    anchor: TipAnchor,
    viewport: gpui::Size<Pixels>,
    margin: Pixels,
) -> impl IntoElement {
    let mut label = Occluding::passive(label).into_any_element();
    canvas(
        move |_, window, cx| {
            let size = label.layout_as_root(
                gpui::size(gpui::AvailableSpace::MaxContent, gpui::AvailableSpace::MaxContent),
                window,
                cx,
            );
            let (center, y) = match anchor {
                TipAnchor::Control(owner) => {
                    let below = owner.bottom() + px(4.);
                    let above = owner.top() - px(4.) - size.height;
                    let y = if below + size.height <= viewport.height - margin
                        || above < margin && owner.center().y < viewport.height / 2.
                    {
                        below
                    } else {
                        above
                    };
                    (owner.center().x, y)
                }
                TipAnchor::Pointer(at) => {
                    let above = at.y - px(20.) - size.height;
                    (at.x, if above >= margin { above } else { at.y + px(20.) })
                }
            };
            let x = center - size.width / 2.;
            let x = x.min(viewport.width - margin - size.width).max(margin);
            let y = y.min(viewport.height - margin - size.height).max(margin);
            label.prepaint_at(point(x.round(), y.round()), window, cx);
            label
        },
        |_, mut label, window, cx| label.paint(window, cx),
    )
}

pub(crate) fn flyout_enter<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    reduce: bool,
) -> AnyElement {
    use gpui::AnimationExt as _;
    if reduce {
        return element.into_any_element();
    }
    element
        .with_animation(id, gpui::Animation::new(Duration::from_millis(83)), |el, t| el.opacity(t))
        .into_any_element()
}

pub(crate) fn wrapped_tip(
    wrapper: gpui::Div,
    id: NodeId,
    theme: &nd_theme::Theme,
    text: Option<&SharedString>,
) -> AnyElement {
    if matches!(theme.preset, nd_theme::Preset::Adwaita | nd_theme::Preset::Fluent)
        && let Some(text) = text
    {
        hover_tip(wrapper.id(ElementId::Integer(id.0)), theme, text.clone()).into_any_element()
    } else {
        wrapper.into_any_element()
    }
}

pub(crate) fn hover_tip<E: StatefulInteractiveElement + ParentElement>(
    element: E,
    theme: &nd_theme::Theme,
    text: SharedString,
) -> E {
    use gpui::AppContext as _;
    if !matches!(theme.preset, nd_theme::Preset::Adwaita | nd_theme::Preset::Fluent) {
        let tip = crate::render::FluentTip::of(theme, text);
        return element.tooltip(move |_, cx| cx.new(|_| tip.clone()).into());
    }
    if theme.preset == nd_theme::Preset::Fluent {
        let tip = crate::render::FluentTip::of(theme, text);
        return element.tooltip(move |window, cx| cx.new(|_| tip.clone().at_pointer(window.mouse_position())).into());
    }
    let owner = Rc::new(std::cell::Cell::new(Bounds::default()));
    let bounds = owner.clone();
    let track = canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full();
    let style = TipStyle::adwaita(theme);
    let family = theme.fonts.body.family.clone();
    let size = theme.type_scale.body;
    element.child(track).tooltip_show_delay(Duration::from_millis(500)).tooltip(move |_, cx| {
        cx.new(|_| AdwaitaTip { style, text: text.clone(), family: family.clone(), size, owner: owner.get() }).into()
    })
}

/// Stacking inside GPUI's deferred layer, one order for every overlay kind: toasts lowest (they
/// never block), framework panels (the command palette) and overlays above them, nested overlays
/// above their parents, the context menu on top.
/// Under toasts and panels: a shared element in flight only needs to clear the content.
pub(crate) const HERO_PRIORITY: usize = 0;
pub(crate) const TOAST_PRIORITY: usize = 1;
pub(crate) const PANEL_PRIORITY: usize = 10;
pub(crate) const MENU_PRIORITY: usize = usize::MAX;
/// A drag's picture, over everything but the context menu.
pub(crate) const DRAG_PRIORITY: usize = MENU_PRIORITY - 1;

/// The gap between an anchor and what it anchors.
const GAP: f32 = 4.;
/// A panel's top edge sits this far down the window, as a fraction of its height.
const PANEL_TOP: f32 = 0.18;

fn flip_menu(height: Pixels, above: Pixels, below: Pixels) -> bool {
    height > below && above > below
}

/// Where each open submenu was last placed, in window coordinates, by depth.
type Placed = Rc<RefCell<std::collections::BTreeMap<usize, Bounds<Pixels>>>>;

/// An open drawn context menu: where, and its items.
pub(crate) struct MenuOverlay {
    opened: std::cell::Cell<Option<f64>>,
    closing: Option<f64>,
    /// The node that asked for it, which its paints are recorded under.
    pub node: NodeId,
    /// What it closes with.
    pub tie: Option<Tie>,
    pub at: Point,
    /// `at` is the menu's bottom left corner rather than its top left.
    pub above: bool,
    pub content: MenuContent,
    /// The open submenus, each one's index among the items of the level above.
    pub open: Vec<usize>,
    /// The row the keyboard is on, in the innermost open level.
    pub hot: Option<usize>,
    /// The button the keyboard is on while `hot` is a row of them. Kept as it passes other rows,
    /// so up and down keep their column.
    pub column: usize,
    /// GNOME's menus: one popover, its submenus pages of it, instead of menus beside each other.
    pub paged: bool,
    /// The page the open one is taking over from.
    pub turn: Option<crate::adwaita_menu::Turn>,
    /// The open page's position when it is taller than the window.
    pub scroll: gpui::ScrollHandle,
    /// The side it opened to, so that a page of another height keeps it.
    pub upwards: Rc<std::cell::Cell<Option<bool>>>,
    /// The mouse went down in the menu.
    pub pressed: Rc<std::cell::Cell<bool>>,
    /// The row the pointer is on: as it last moved, and while a move is on its way through them.
    pub pointed: Option<crate::adwaita_menu::Over>,
    pub over: Rc<std::cell::Cell<Option<crate::adwaita_menu::Over>>>,
    /// The width of its widest page, once measured.
    pub wide: Rc<std::cell::Cell<Option<Pixels>>>,
    /// The size of each page shown so far, by its path.
    pub sizes: crate::adwaita_menu::Sizes,
    /// Where the open page has to scroll to for the row the keyboard went to.
    pub reveal: std::cell::Cell<Option<crate::adwaita_menu::Reveal>>,
    pub pictures: crate::menu_pictures::Pictures,
    /// Bumped by every hover and key, so a delayed submenu switch from an older hover lapses.
    pub hover_generation: u64,
    /// The levels the pointer is over, by depth.
    pub pointer_in: std::collections::BTreeSet<usize>,
    /// Where the pointer last moved over a row.
    pub pointer: Option<Point>,
    pub placed: Placed,
    /// Where the top level was laid out in its last frame; `None` until one draws it.
    pub shown: Rc<std::cell::Cell<Option<Rect>>>,
    pub spots: Spots,
    /// The single keystroke bound to each action, as the menu shows it ("Ctrl+C").
    pub shortcuts: Vec<(Box<dyn gpui::Action>, SharedString)>,
    /// What the user typed to select a row, and when the last key of it came.
    typed: String,
    typed_at: Option<Instant>,
}

/// Where the open level's rows and buttons are in the window, by their part of the menu's ids.
pub(crate) type Spots = Rc<RefCell<std::collections::HashMap<usize, Rect>>>;

pub(crate) fn row_part(row: usize) -> usize {
    row + 1
}

/// Past the rows' own parts, one block of ids per row of buttons.
pub(crate) fn button_part(row: usize, column: usize) -> usize {
    (row + 1) * 1000 + column
}

/// Fills the element it is a child of and records where that is, unless it is scrolled out of view.
pub(crate) fn spot(spots: &Spots, part: usize) -> impl IntoElement + use<> {
    let spots = spots.clone();
    let record = move |b: gpui::Bounds<Pixels>, window: &mut gpui::Window, _: &mut gpui::App| {
        if window.content_mask().bounds.contains(&b.center()) {
            let (at, size) = (b.origin, b.size);
            let rect = Rect::new(at.x.as_f32(), at.y.as_f32(), size.width.as_f32(), size.height.as_f32());
            spots.borrow_mut().insert(part, rect);
        }
    };
    canvas(record, |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

/// One row of a menu level for the keyboard: whether it takes the keyboard, whether it opens a
/// submenu, and its title.
type KeyRow = (bool, bool, SharedString);

/// Keys typed further apart than this start a new type-select prefix.
const TYPE_SELECT_PAUSE: Duration = Duration::from_secs(1);

impl MenuOverlay {
    pub(crate) fn new(node: NodeId, at: Point, above: bool, content: MenuContent) -> Self {
        Self {
            opened: Default::default(),
            closing: None,
            node,
            tie: None,
            at,
            above,
            content,
            open: Vec::new(),
            hot: None,
            column: 0,
            paged: false,
            turn: None,
            scroll: Default::default(),
            upwards: Default::default(),
            pressed: Default::default(),
            pointed: None,
            over: Default::default(),
            wide: Default::default(),
            sizes: Default::default(),
            reveal: Default::default(),
            pictures: Default::default(),
            hover_generation: 0,
            pointer_in: Default::default(),
            pointer: None,
            placed: Default::default(),
            shown: Default::default(),
            spots: Default::default(),
            shortcuts: Vec::new(),
            typed: String::new(),
            typed_at: None,
        }
    }

    /// Whether a type-select prefix is being typed, so Space extends it instead of choosing.
    pub(crate) fn typing(&self) -> bool {
        !self.typed.is_empty() && self.typed_at.is_some_and(|t| t.elapsed() <= TYPE_SELECT_PAUSE)
    }

    /// Type-select, as macOS's menus take it: keys typed within a second of each other build a
    /// prefix, and the keyboard moves to the first row that takes it and whose title starts with
    /// it.
    fn type_select(&mut self, c: char, rows: &[KeyRow]) {
        if !self.typing() {
            self.typed.clear();
        }
        self.typed_at = Some(Instant::now());
        self.typed.extend(c.to_lowercase());
        if let Some(at) = starting_with(rows, &self.typed) {
            self.hot = Some(at);
        }
    }

    pub(crate) fn shortcut(&self, action: &dyn gpui::Action) -> Option<SharedString> {
        self.shortcuts.iter().find(|(a, _)| a.partial_eq(action)).map(|(_, keys)| keys.clone())
    }

    /// The items of the innermost open level; none in a presenter's menu.
    pub(crate) fn level(&self) -> &[MenuItem] {
        let MenuContent::Actions(items) = &self.content else { return &[] };
        let mut level: &[MenuItem] = items;
        for &at in &self.open {
            let Some(MenuItem::Submenu(sub)) = level.get(at) else { break };
            level = &sub.items;
        }
        level
    }

    /// The buttons of row `at` in the innermost open level, when it is a row of them.
    fn buttons_at(&self, at: usize) -> Option<&[MenuButton]> {
        match self.level().get(at) {
            Some(MenuItem::Buttons { buttons, .. }) => Some(buttons),
            _ => None,
        }
    }

    /// The keyboard came to the row it is on: in a row of buttons, the enabled one nearest its
    /// column takes it.
    fn land(&mut self) {
        let Some(buttons) = self.hot.and_then(|h| self.buttons_at(h)) else { return };
        let near = (0..buttons.len()).filter(|&i| buttons[i].enabled).min_by_key(|&i| i.abs_diff(self.column));
        self.column = near.unwrap_or(0);
    }

    /// Moves along the row of buttons `at`, wrapping. False when `at` is no such row, or when
    /// `forward` is false and the keyboard is on its first button in a submenu, where Left closes
    /// the submenu that hangs beside its menu.
    fn along(&mut self, at: usize, forward: bool) -> bool {
        let Some(buttons) = self.buttons_at(at) else { return false };
        let enabled: Vec<usize> = (0..buttons.len()).filter(|&i| buttons[i].enabled).collect();
        let Some(now) = enabled.iter().position(|&i| i == self.column) else { return false };
        if !forward && now == 0 && !self.open.is_empty() && !self.paged {
            return false;
        }
        let n = enabled.len();
        self.column = enabled[if forward { (now + 1) % n } else { (now + n - 1) % n }];
        true
    }

    /// The keyboard came to a row of buttons from before or after it: `land` takes the first or
    /// last enabled one.
    fn enter_row(&mut self, first: bool) {
        if self.hot.is_some_and(|h| self.buttons_at(h).is_some()) {
            self.column = if first { 0 } else { usize::MAX };
        }
    }

    /// Whether row `at` of the innermost open level is on; `None` when it is no toggle.
    fn checked_at(&self, at: usize) -> Option<bool> {
        match &self.content {
            MenuContent::Actions(_) => match self.level().get(at)? {
                MenuItem::Action { checked, .. } => *checked,
                _ => None,
            },
            MenuContent::Rows(rows, _) => match rows.get(at)? {
                MenuRow::Item { checked, .. } => *checked,
                MenuRow::Separator => None,
            },
        }
    }

    /// Moves along the row of buttons `at` without wrapping. False past its ends.
    fn tab_along(&mut self, at: usize, forward: bool) -> bool {
        let Some(buttons) = self.buttons_at(at) else { return false };
        let on = |i: &usize| buttons[*i].enabled;
        let next = if forward {
            (self.column + 1..buttons.len()).find(on)
        } else {
            (0..self.column.min(buttons.len())).rev().find(on)
        };
        self.column = next.unwrap_or(self.column);
        next.is_some()
    }

    /// The rows of the innermost open level.
    pub(crate) fn innermost(&self) -> Vec<KeyRow> {
        let mut rows: Vec<KeyRow> = match &self.content {
            MenuContent::Actions(_) => self
                .level()
                .iter()
                .map(|item| match item {
                    MenuItem::Action { enabled, label, .. } => (*enabled, false, label.clone()),
                    MenuItem::Submenu(sub) => (true, true, sub.title.clone()),
                    MenuItem::Buttons { buttons, .. } => {
                        (buttons.iter().any(|b| b.enabled), false, SharedString::default())
                    }
                    MenuItem::Separator | MenuItem::Heading(_) | MenuItem::Role(_) => {
                        (false, false, SharedString::default())
                    }
                })
                .collect(),
            MenuContent::Rows(rows, _) => rows
                .iter()
                .map(|row| match row {
                    MenuRow::Item { enabled, label, .. } => (*enabled, false, label.clone()),
                    MenuRow::Separator => (false, false, SharedString::default()),
                })
                .collect(),
        };
        rows.extend(self.back_row().map(|_| (true, false, SharedString::default())));
        rows
    }

    /// The action of row `at` in the innermost open level.
    pub(crate) fn action_at(&self, at: usize) -> Option<Box<dyn gpui::Action>> {
        match self.level().get(at) {
            Some(MenuItem::Buttons { buttons, .. }) => {
                buttons.get(self.column).filter(|b| b.enabled).map(|b| b.action.boxed_clone())
            }
            Some(MenuItem::Action { action, enabled: true, .. }) => Some(action.boxed_clone()),
            _ => None,
        }
    }
}

/// Which leading columns a menu level keeps for its rows.
#[derive(Clone, Copy)]
struct Columns {
    check: bool,
    icon: bool,
}

/// What one menu row shows.
struct Cell<'a> {
    label: &'a SharedString,
    enabled: bool,
    /// `None` for an item that is no toggle.
    checked: Option<bool>,
    icon: Option<nd_components::Icon>,
    image: Option<AnyElement>,
    shortcut: Option<SharedString>,
    submenu: bool,
    /// Drawn hovered: the keyboard is on it, or its submenu is open.
    lit: bool,
    /// The keyboard is on it.
    focused: bool,
    /// On the level the keyboard is in.
    innermost: bool,
}

/// MenuFlyoutSubItem's chevron: ChevronRightMed from Segoe Fluent Icons where Windows ships it.
fn chevron_right(color: gpui::Hsla) -> AnyElement {
    if cfg!(target_os = "windows") {
        crate::fluent_icons::glyph('\u{E974}', px(12.), color).into_any_element()
    } else {
        glyph(Glyph::ChevronRight, px(12.), color, px(1.))
    }
}

/// A menu row's button, its focus ring included.
const BUTTON: f32 = 38.;

/// How long the pointer stays off the menu before its open submenus close: Windows' default
/// MenuShowDelay, which WinUI's CascadingMenuHelper reads.
const SUBMENU_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// How long the pointer may rest while it heads for an open submenu before the row under it
/// takes over.
const AIM_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// Whether a pointer that moved from `from` to `to` is heading for the submenu at `sub`: `to`
/// lies inside the triangle from `from` to the corners of the submenu's edge that faces it.
fn heading_for(from: Point, to: Point, sub: Bounds<Pixels>) -> bool {
    let (left, right) = (sub.left().as_f32(), sub.right().as_f32());
    let (top, bottom) = (sub.top().as_f32(), sub.bottom().as_f32());
    let x = if from.x <= left {
        left
    } else if from.x >= right {
        right
    } else {
        return false;
    };
    let cross = |a: Point, b: Point, p: Point| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let (b, c) = (Point { x, y: top }, Point { x, y: bottom });
    let (d1, d2, d3) = (cross(from, b, to), cross(b, c, to), cross(c, from, to));
    let negative = d1 < 0. || d2 < 0. || d3 < 0.;
    let positive = d1 > 0. || d2 > 0. || d3 > 0.;
    to != from && !(negative && positive)
}

/// A key's step from `from` to the next row that takes the keyboard, wrapping, `forward` or back.
fn step(rows: &[KeyRow], from: Option<usize>, forward: bool) -> Option<usize> {
    let n = rows.len();
    if n == 0 {
        return None;
    }
    let start = match (from, forward) {
        (Some(i), true) => i + 1,
        (Some(i), false) => i + n - 1,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    (0..n).map(|k| if forward { (start + k) % n } else { (start + n - k) % n }).find(|&i| rows[i].0)
}

/// The first row that takes the keyboard whose title starts with `prefix`, ignoring case.
fn starting_with(rows: &[KeyRow], prefix: &str) -> Option<usize> {
    rows.iter().position(|(takes, _, title)| *takes && title.to_lowercase().starts_with(prefix))
}

pub(crate) enum MenuContent {
    /// The app's menu: a chosen item dispatches its action from the focused node.
    Actions(Vec<MenuItem>),
    /// A presenter's menu ([`GpuiBackend::show_menu`]): the choice goes to its callback.
    Rows(Vec<MenuRow>, Option<MenuResponse>),
}

/// One row of a menu a presenter shows with [`GpuiBackend::show_menu`].
#[derive(Clone, Debug, PartialEq)]
pub enum MenuRow {
    /// `checked` is `None` for an item that is no toggle.
    Item {
        label: SharedString,
        enabled: bool,
        checked: Option<bool>,
    },
    Separator,
}

/// Told the index of the row picked in a menu shown with [`GpuiBackend::show_menu`], or `None`
/// when it closed without a pick.
pub type MenuResponse = Box<dyn FnOnce(Option<usize>)>;

/// Whether a press at `at` falls on the scrim of the cover `cover`: nothing it holds draws or
/// takes input there. A container counts through a fill or a gesture of its own, and a picture
/// fitted inside its box only where it is drawn, which `picture` says for one that zooms.
fn on_scrim(
    nodes: &std::collections::HashMap<NodeId, Node>,
    bounds: &std::collections::HashMap<NodeId, Rect>,
    cover: NodeId,
    at: Point,
    picture: &dyn Fn(NodeId) -> Option<Rect>,
) -> bool {
    fn contains(r: &Rect, p: Point) -> bool {
        p.x >= r.origin.x && p.y >= r.origin.y && p.x < r.origin.x + r.size.width && p.y < r.origin.y + r.size.height
    }
    fn shows(
        nodes: &std::collections::HashMap<NodeId, Node>,
        bounds: &std::collections::HashMap<NodeId, Rect>,
        id: NodeId,
        at: Point,
        picture: &dyn Fn(NodeId) -> Option<Rect>,
    ) -> bool {
        let Some(node) = nodes.get(&id) else { return false };
        let div = node.props.downcast_ref::<DivProps>();
        if div.is_some_and(|d| d.style.visibility == Some(gpui::Visibility::Hidden))
            || node.props.downcast_ref::<OverlayProps>().is_some()
        {
            return false;
        }
        let drawn = bounds.get(&id).is_some_and(|b| match (node.kind, div) {
            (NodeKind::View, Some(d)) => {
                let fill = d
                    .style
                    .background
                    .as_ref()
                    .and_then(|f| f.color())
                    .and_then(|b| b.as_solid())
                    .is_some_and(|c| c.a > 0.);
                (fill || !d.gestures.is_empty()) && contains(b, at)
            }
            (NodeKind::View, None) => false,
            _ => match node.props.downcast_ref::<ImageProps>() {
                Some(p) if p.fit == ImageFit::Contain => {
                    let (w, h) = p.intrinsic(ImagePipeline::global()).unwrap_or((0, 0));
                    if w == 0 || h == 0 {
                        contains(b, at)
                    } else {
                        let scale = (b.size.width / w as f32).min(b.size.height / h as f32);
                        let size = nd_core::Size { width: w as f32 * scale, height: h as f32 * scale };
                        let origin = Point {
                            x: b.origin.x + (b.size.width - size.width) / 2.,
                            y: b.origin.y + (b.size.height - size.height) / 2.,
                        };
                        contains(&Rect { origin, size }, at)
                    }
                }
                _ => contains(b, at) && picture(id).is_none_or(|r| contains(&r, at)),
            },
        });
        drawn || node.children.iter().any(|c| shows(nodes, bounds, *c, at, picture))
    }
    nodes.get(&cover).is_some_and(|n| !n.children.iter().any(|c| shows(nodes, bounds, *c, at, picture)))
}

impl Build<'_> {
    pub(crate) fn overlay_depth(&self, id: NodeId) -> usize {
        let mut depth = 0;
        let mut at = self.nodes.get(&id).and_then(|n| n.parent);
        while let Some(n) = at {
            // A leaving overlay's snapshot holds only its own subtree.
            let Some(node) = self.nodes.get(&n) else { break };
            if node.props.downcast_ref::<OverlayProps>().is_some() {
                depth += 1;
            }
            at = node.parent;
        }
        depth
    }

    pub(crate) fn overlay(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> AnyElement {
        self.overlay_with(id, node, None, window, cx)
    }

    /// The overlay `id`, or with `exit` its ghost animating out: `exit` is the eased progress
    /// and the anchor's bounds as they were. A ghost takes no input.
    pub(crate) fn overlay_with(
        &self,
        id: NodeId,
        node: &Node,
        exit: Option<(f32, Option<Rect>)>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let props = node.props.downcast_ref::<OverlayProps>().expect("Overlay node needs OverlayProps");
        let ground = match props.kind {
            OverlayKind::Cover | OverlayKind::Tooltip => nd_theme::Ground::Window,
            _ => nd_theme::Ground::Overlay,
        };
        self.grounded(ground, || self.overlay_panel(id, node, props, exit, window, cx))
    }

    fn overlay_panel(
        &self,
        id: NodeId,
        node: &Node,
        props: &OverlayProps,
        exit: Option<(f32, Option<Rect>)>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let theme = self.theme();
        let passive = props.modality == Modality::Passive || exit.is_some();
        // GTK 4's popovers close at once, so libadwaita's look leaves no ghost to animate out.
        let closes_animated = theme.preset != nd_theme::Preset::Adwaita;
        if exit.is_none() && props.modality != Modality::Passive && closes_animated {
            self.backend.overlay_exits.seen(
                id,
                self.window_id,
                self.subtree(id),
                node.parent.and_then(|p| self.backend.bounds(p)),
            );
        }
        let mut content = div().id(ElementId::Integer(id.0));
        content.style().refine(&props.style);
        content.style().position = Some(gpui::Position::Relative);
        // The app's own background, or the theme's overlay surface; content builds over it.
        let styled = props.style.background.as_ref().and_then(|f| f.color()).and_then(|b| b.as_solid());
        let cover = props.kind == OverlayKind::Cover;
        let adwaita = theme.preset == nd_theme::Preset::Adwaita;
        let tip = (adwaita && props.kind == OverlayKind::Tooltip).then(|| TipStyle::adwaita(&theme));
        let fill =
            styled.unwrap_or_else(|| if cover { theme.scrim } else { tip.map_or(theme.surface.overlay, |t| t.fill) });
        let ink = tip.map_or(theme.text.primary, |t| t.ink);
        if cover {
            content = content.bg(fill).size_full();
        } else if styled.is_none()
            && let Some(tip) = tip
        {
            content = tip.apply(content);
        } else if styled.is_none() && adwaita {
            // `popover > contents`: 15 px corners, a 14% black edge and two soft shadows.
            let look = crate::forms::FormLook::of(&theme);
            content = content
                .bg(fill)
                .border_1()
                .border_color(look.popover_stroke)
                .rounded(theme.radius.xl)
                .shadow(look.popover_shadows());
        } else if styled.is_none() {
            // WinUI's ToolTip takes the control radius, its flyouts the overlay radius.
            let fluent_tip = props.kind == OverlayKind::Tooltip && theme.preset == nd_theme::Preset::Fluent;
            let radius = if fluent_tip { theme.radius.md } else { theme.radius.lg };
            content = content.border_1().rounded(radius);
            content = if theme.preset == nd_theme::Preset::Fluent {
                // SurfaceStrokeColorFlyout and the flyout shadow, as the drawn menus.
                let look = crate::forms::look::FormLook::fluent(&theme);
                let (offset, blur) =
                    if fluent_tip { crate::render::TIP_SHADOW } else { (look.popover_shadow.1, look.popover_shadow.2) };
                look.flyout_surface(content).border_color(look.popover_stroke).shadow(vec![gpui::BoxShadow {
                    color: look.popover_shadow.0,
                    offset: point(px(0.), offset),
                    blur_radius: blur,
                    spread_radius: px(0.),
                    inset: false,
                }])
            } else {
                content.bg(fill).border_color(theme.border.subtle).shadow_md()
            };
        }
        let children: Vec<AnyElement> =
            self.painted(id, Some(fill), Some(ink), "overlay", || self.panel_children(node, window, cx));
        if !passive {
            let scrim = (cover && props.modality == Modality::LightDismiss).then(|| {
                let emit = self.backend.state.borrow().events.emitter(id);
                (emit, self.wake.clone(), self.backend.clone(), self.window_id)
            });
            content = self
                .feed_gestures(content)
                .occlude()
                .on_any_mouse_down(move |event, _, cx| {
                    cx.stop_propagation();
                    let Some((emit, wake, backend, window_id)) = &scrim else { return };
                    let at = Point { x: event.position.x.as_f32(), y: event.position.y.as_f32() };
                    let on_scrim = {
                        let (state, bounds) = (backend.state.borrow(), backend.bounds.borrow());
                        on_scrim(&state.nodes, &bounds, id, at, &|n| backend.image_view_rect(n))
                    };
                    if event.button == gpui::MouseButton::Left && on_scrim {
                        backend.swallow_release(*window_id);
                        emit.emit(Dismissed { reason: DismissCause::OutsidePress });
                        wake(cx);
                    }
                })
                .map(|panel| self.forward_scroll(id, panel));
        }
        // Popovers, menus and panels come in with the look's entrance: a short rise and a fade
        // over its normal duration (WinUI's "fast out, slow in", 167 ms; the panel takes the slow
        // one), or only the fade when the OS has animations off. Tooltips just appear.
        let content = content.children(children);
        let reduce = self.backend.platform_reduce_motion() == Some(true);
        // A cover is the whole window: it fades, it does not rise.
        let rise = match props.placement {
            _ if cover => 0.,
            Placement::Above => -8.,
            _ => 8.,
        };
        let content = if let Some((t, _)) = exit {
            content.opacity(1. - t).mt(px(rise * t)).into_any_element()
        } else if passive || adwaita {
            // GTK 4's popovers open at once.
            content.into_any_element()
        } else {
            let fluent = theme.preset == nd_theme::Preset::Fluent;
            // Reduce motion keeps the fade and leaves out the rise.
            let rise = if reduce { 0. } else { rise };
            let duration = if reduce {
                nd_ui::REDUCED_FADE
            } else if props.kind == OverlayKind::Panel {
                theme.motion.slow
            } else {
                theme.motion.normal
            };
            let ease: fn(f32) -> f32 = if fluent {
                |t| crate::forms::look::cubic_bezier([0., 0., 0., 1.], t)
            } else {
                |t| 1. - (1. - t).powi(3)
            };
            gpui::AnimationExt::with_animation(
                content,
                ElementId::NamedInteger("nd-overlay-enter".into(), id.0),
                gpui::Animation::new(duration).with_easing(ease),
                move |el, t| el.opacity(t).mt(px(rise * (1. - t))),
            )
            .into_any_element()
        };
        let content = Tracked::new(id, content, self.backend);
        let content = if passive { Occluding::passive(content) } else { Occluding::surface(content) };

        let viewport = window.viewport_size();
        let positioned = if cover {
            div().absolute().top_0().left_0().w(viewport.width).h(viewport.height).child(content).into_any_element()
        } else if props.kind == OverlayKind::Panel {
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(viewport.width)
                .h(viewport.height)
                .flex()
                .flex_col()
                .items_center()
                .pt(viewport.height * PANEL_TOP)
                .child(content)
                .into_any_element()
        } else {
            let mut layer = anchored().snap_to_window_with_margin(px(8.));
            let anchor = match exit {
                Some((_, anchor)) => anchor,
                None => node.parent.and_then(|p| self.backend.bounds(p)),
            };
            if let Some(a) = anchor {
                let (left, top, right, bottom) =
                    (a.origin.x, a.origin.y, a.origin.x + a.size.width, a.origin.y + a.size.height);
                let (at, corner) = match props.placement {
                    Placement::Below => (point(px(left), px(bottom + GAP)), Anchor::TopLeft),
                    Placement::Above => (point(px(left), px(top - GAP)), Anchor::BottomLeft),
                    Placement::Leading => (point(px(left - GAP), px(top)), Anchor::TopRight),
                    Placement::Trailing => (point(px(right + GAP), px(top)), Anchor::TopLeft),
                };
                layer = layer.position(at).anchor(corner);
            }
            layer.child(content).into_any_element()
        };

        let layer = if passive {
            positioned
        } else {
            let emit = self.backend.state.borrow().events.emitter(id);
            let (wake, backend, window_id) = (self.wake.clone(), self.backend.clone(), self.window_id);
            let light = props.modality == Modality::LightDismiss;
            let mut backdrop = self.feed_gestures(div().id(ElementId::Name(format!("nd-backdrop-{}", id.0).into())));
            backdrop = if light && !cover { backdrop.block_mouse_except_scroll() } else { backdrop.occlude() };
            let backdrop = backdrop
                .absolute()
                .top_0()
                .left_0()
                .w(viewport.width)
                .h(viewport.height)
                .on_any_mouse_down(move |_, _, cx| {
                    cx.stop_propagation();
                    backend.swallow_release(window_id);
                    if light {
                        emit.emit(Dismissed { reason: DismissCause::OutsidePress });
                        wake(cx);
                    }
                })
                .child(positioned);
            anchored().position(point(px(0.), px(0.))).child(Occluding::backdrop(backdrop)).into_any_element()
        };
        deferred(layer).with_priority(PANEL_PRIORITY + 1 + self.overlay_depth(id)).into_any_element()
    }

    // Occlusion hides the window listener. A floating sidebar can have a zero-width layout
    // slot, so start at the painted panel or the page underneath can win the hit test.
    pub(crate) fn forward_scroll<E: InteractiveElement + ParentElement>(&self, root: NodeId, panel: E) -> E {
        let (backend, wake, id) = (self.backend.clone(), self.wake.clone(), self.window_id);
        let roots = self.trackpad_roots.clone();
        let trackpad = canvas(
            move |bounds, window, _| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                roots.borrow_mut().push((hitbox.id, root));
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        panel.child(trackpad).on_scroll(move |event, window, cx| {
            cx.stop_propagation();
            backend.gesture_input(id, window, cx, &wake, |g, (nodes, bounds, _)| {
                g.scroll(id, event, (nodes, bounds, root))
            });
        })
    }

    /// Hands the pointer to nd's gesture recognizers from inside the overlay layer. The host
    /// feeds them from the window's root, whose hitbox an occluding overlay hides, so a tap inside
    /// an overlay would otherwise never be seen. Where the press lands is still nd's hit test.
    fn feed_gestures(&self, element: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
        let feed = |phase: nd_gesture::PointerPhase| {
            let (backend, wake, window_id) = (self.backend.clone(), self.wake.clone(), self.window_id);
            move |at: gpui::Point<Pixels>,
                  modifiers: &gpui::Modifiers,
                  window: &mut gpui::Window,
                  cx: &mut gpui::App| {
                backend.gesture_pointer(
                    window_id,
                    (phase, Point { x: at.x.as_f32(), y: at.y.as_f32() }),
                    crate::gestures::key_modifiers(modifiers),
                    &wake,
                    window,
                    cx,
                )
            }
        };
        let (down, up, moved) = (
            feed(nd_gesture::PointerPhase::Down),
            feed(nd_gesture::PointerPhase::Up),
            feed(nd_gesture::PointerPhase::Move),
        );
        element
            .capture_any_mouse_down(move |e, window, cx| {
                if e.button == gpui::MouseButton::Left {
                    down(e.position, &e.modifiers, window, cx);
                }
            })
            .capture_any_mouse_up(move |e, window, cx| {
                if e.button == gpui::MouseButton::Left {
                    up(e.position, &e.modifiers, window, cx);
                }
            })
            .on_mouse_move(move |e, window, cx| {
                if e.pressed_button == Some(gpui::MouseButton::Left) {
                    moved(e.position, &e.modifiers, window, cx);
                }
            })
    }

    /// A native surface. The GPU test pattern draws stripes and counts the pointer input that
    /// reaches it: an event counts only when the surface's hitbox is the one under the pointer,
    /// the same test GPUI's own handlers apply. Web pages need the M8 engines; until then they show
    /// the pattern too.
    pub(crate) fn surface(&self, id: NodeId, node: &Node) -> AnyElement {
        let props = node.props.downcast_ref::<SurfaceProps>().expect("NativeSurface node needs SurfaceProps");
        let counts = self.backend.surface_counts.clone();
        let wake = self.wake.clone();
        let mut element = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds: Bounds<Pixels>, hitbox, window, _| {
                window.paint_quad(fill(bounds, hsla(0.6, 0.6, 0.45, 1.)));
                let stripe = bounds.size.width / 8.;
                for i in (0..8).step_by(2) {
                    let origin = point(bounds.origin.x + stripe * i as f32, bounds.origin.y);
                    window.paint_quad(fill(
                        Bounds::new(origin, gpui::size(stripe, bounds.size.height)),
                        hsla(0.6, 0.7, 0.55, 1.),
                    ));
                }
                let count = |f: fn(&mut nd_ui::InputCounts)| {
                    let counts = counts.clone();
                    let wake = wake.clone();
                    move |window: &gpui::Window, cx: &mut gpui::App| {
                        f(counts.borrow_mut().entry(id).or_default());
                        let _ = window;
                        wake(cx);
                    }
                };
                let (h, down) = (hitbox.clone(), count(|c| c.down += 1));
                window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && h.is_hovered(window) {
                        down(window, cx);
                    }
                });
                let (h, up) = (hitbox.clone(), count(|c| c.up += 1));
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && h.is_hovered(window) {
                        up(window, cx);
                    }
                });
                let (h, moved) = (hitbox.clone(), count(|c| c.moved += 1));
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && h.is_hovered(window) {
                        moved(window, cx);
                    }
                });
                let (h, wheel) = (hitbox, count(|c| c.wheel += 1));
                window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && h.should_handle_scroll(window) {
                        wheel(window, cx);
                    }
                });
            },
        );
        element.style().refine(&props.style);
        element.into_any_element()
    }

    /// A row of buttons in a menu, `lit` the one the keyboard is on. GNOME's are round and spread
    /// over the menu's width, as its emoji and zoom rows are; WinUI's are CommandBarFlyout's
    /// primary commands, on the control radius from the leading edge.
    fn menu_buttons(
        &self,
        row: usize,
        label: &SharedString,
        buttons: &[MenuButton],
        lit: Option<usize>,
        spots: Option<&Spots>,
        live: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = &self.theme();
        let surface = theme.surface.overlay;
        let look = crate::forms::FormLook::of(theme);
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        let (hovered, pressed) =
            if fluent { (look.subtle_hover, look.subtle_active) } else { (theme.hover(surface), theme.hover(surface)) };
        // The ring needs a gap to show on the accent fill, so the fill sits 3 px inside it.
        let inner = if fluent { look.radius } else { px(BUTTON / 2. - 3.) };
        let line = div()
            .id(ElementId::Integer(row as u64))
            .role(gpui::Role::Group)
            .aria_label(label.clone())
            .flex()
            .flex_row()
            .items_center()
            .px(px(4.));
        let line = if fluent { line.gap(px(2.)) } else { line.justify_between() };
        line.children(buttons.iter().enumerate().map(|(i, b)| {
            let lit = lit == Some(i);
            let group = SharedString::from(format!("nd-menu-button-{row}-{i}"));
            let on = b.selected == Some(true);
            let ink = match (b.enabled, on) {
                (false, _) => theme.text.tertiary,
                (true, true) => theme.text.on_accent,
                (true, false) => theme.text.primary,
            };
            let face = match &b.face {
                MenuButtonFace::Icon(icon) => {
                    let art = crate::nav::icon_glyph(Some(*icon)).map(|g| glyph(g, px(16.), ink, px(1.5)));
                    div().children(art).into_any_element()
                }
                MenuButtonFace::Emoji(emoji) => {
                    div().text_size(px(18.)).line_height(px(24.)).child(emoji.clone()).into_any_element()
                }
            };
            let fill = div()
                .id("fill")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(inner)
                .when(!b.enabled, |d| d.opacity(0.5))
                .child(face);
            let fill = if on {
                fill.bg(theme.accent_fill)
            } else if b.enabled {
                let fill = if lit { fill.bg(hovered) } else { fill };
                if !live {
                    return fill;
                }
                fill.group_hover(group.clone(), move |s| s.bg(hovered))
                    .group_active(group.clone(), move |s| s.bg(pressed))
            } else {
                fill
            };
            let ring = if lit { look.focus_ring } else { gpui::transparent_black() };
            let button = div()
                .id(ElementId::Integer(i as u64))
                .group(group)
                .flex_none()
                .size(px(BUTTON))
                .p(px(1.))
                .border_2()
                .border_color(ring)
                .rounded(inner + px(3.))
                .role(if b.selected.is_some() { gpui::Role::MenuItemCheckBox } else { gpui::Role::MenuItem })
                .aria_label(b.label.clone())
                .when_some(b.selected, |d, on| d.aria_toggled(crate::a11y::toggled(on)))
                .when(lit, |d| d.aria_focused())
                .child(fill)
                .children(spots.map(|s| spot(s, button_part(row, i))));
            if !live {
                return button;
            }
            let button = hover_tip(button, theme, b.label.clone());
            if !b.enabled {
                return crate::a11y::disabled(button, true);
            }
            let (backend, wake, window, action) =
                (self.backend.clone(), self.wake.clone(), self.window_id, b.action.boxed_clone());
            button.on_click(move |_, _, cx| {
                backend.choose(window, action.boxed_clone());
                wake(cx);
            })
        }))
    }

    /// The window's open context menu, drawn above everything, with a light-dismiss backdrop.
    pub(crate) fn menu(
        &self,
        active: Option<&MenuOverlay>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let mut closing = self.backend.closing_menus.borrow_mut();
        let id = self.window_id;
        if let Some(menu) = active {
            closing.remove(&id);
            menu.spots.borrow_mut().clear();
            if menu.paged {
                let popover = self.adwaita_menu(menu, window, cx);
                return Some(self.menu_backdrop(popover, window));
            }
            return Some(self.menu_view(menu, window, cx, None));
        }
        let menu = closing.get_mut(&id)?;
        let age = self.time - *menu.closing.get_or_insert(self.time);
        if age >= 0.083
            || self.backend.platform_reduce_motion() == Some(true)
            || self.theme().preset != nd_theme::Preset::Fluent
        {
            closing.remove(&id);
            return None;
        }
        window.request_animation_frame();
        Some(self.menu_view(menu, window, cx, Some(1. - (age / 0.083) as f32)))
    }

    fn menu_view(
        &self,
        menu: &MenuOverlay,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
        fading: Option<f32>,
    ) -> AnyElement {
        let live = fading.is_none();
        let surface_of = |child| if live { Occluding::surface(child) } else { Occluding::passive(child) };
        let pictures = self.menu_pictures(menu, window, cx);
        let theme = self.theme();
        let marks = crate::nav::Marks::default();
        let (surface, body) = (theme.surface.overlay, theme.type_scale.body);
        let regular = gpui::FontWeight::NORMAL;
        marks.fill("context menu", surface, &[]);
        let viewport = window.viewport_size();
        let window_id = self.window_id;
        // WinUI's MenuFlyout (MenuFlyout_themeresources.xaml): the overlay radius,
        // SurfaceStrokeColorFlyout and the flyout shadow; items inset 4,2 on the control radius
        // with the narrow padding 11,4,11,5 a mouse or keyboard opens them with, subtle fills,
        // 28 px check and icon columns, Caption accelerators and a 12 px chevron 24 px after the
        // text, both TextFillColorSecondary.
        let fluent = (theme.preset == nd_theme::Preset::Fluent).then(|| crate::forms::look::FormLook::fluent(&theme));
        let secondary = theme.text.secondary;
        let list = |id: &'static str| {
            let list = div().id(id).flex().flex_col().min_w(px(180.)).border_1().text_color(theme.text.primary);
            let list = list.when(live, |list| list.role(gpui::Role::Menu));
            let list = match fluent {
                Some(look) => look
                    .flyout_surface(list)
                    .py(px(2.))
                    .text_size(body)
                    // Segoe UI's natural line at 14 px, which a MenuFlyoutItem's TextBlock keeps.
                    .natural_line_height(px(19.))
                    .rounded(theme.radius.lg)
                    .border_color(look.popover_stroke)
                    .shadow(vec![gpui::BoxShadow {
                        color: look.popover_shadow.0,
                        offset: point(px(0.), look.popover_shadow.1),
                        blur_radius: look.popover_shadow.2,
                        spread_radius: px(0.),
                        inset: false,
                    }]),
                None => {
                    list.bg(surface).py(px(4.)).rounded(theme.radius.md).border_color(theme.border.subtle).shadow_md()
                }
            };
            list.when(live, |list| list.occlude().on_any_mouse_down(|_, _, cx| cx.stop_propagation()))
        };
        let hovered = match fluent {
            Some(look) => look.subtle_hover,
            None => theme.hover(surface),
        };
        let row = |i: usize, columns: Columns, cell: Cell<'_>| {
            let Cell { label, enabled, checked: toggle, icon, image, shortcut, submenu, lit, focused, innermost } =
                cell;
            let checked = toggle == Some(true);
            let ink = if enabled { theme.text.primary } else { theme.text.tertiary };
            marks.text(label, ink, &[surface], body, regular);
            let mut row = match fluent {
                Some(look) => div()
                    .id(ElementId::Integer(i as u64))
                    .mx(px(4.))
                    .my(px(2.))
                    .px(look.padding_x)
                    .pt(px(4.))
                    .pb(px(5.))
                    .flex()
                    .items_center()
                    .rounded(look.radius),
                None => div().id(ElementId::Integer(i as u64)).px(px(12.)).py(px(4.)).flex().items_center(),
            };
            row = row
                .role(if toggle.is_some() { gpui::Role::MenuItemCheckBox } else { gpui::Role::MenuItem })
                .aria_label(label.clone())
                .when_some(toggle, |d, on| d.aria_toggled(crate::a11y::toggled(on)))
                .when(focused, |d| d.aria_focused())
                .children((live && innermost).then(|| spot(&menu.spots, row_part(i))));
            row = crate::a11y::disabled(row, !enabled);
            if columns.check {
                let mark = match fluent {
                    Some(_) => div()
                        .flex_none()
                        .w(px(28.))
                        .flex()
                        .items_center()
                        .children(checked.then(|| glyph(Glyph::Check, px(12.), ink, px(1.5))))
                        .into_any_element(),
                    None => div().w(px(16.)).child(if checked { "\u{2713}" } else { "" }).into_any_element(),
                };
                row = row.child(mark);
            }
            if columns.icon {
                let art = icon.and_then(|i| crate::nav::icon_glyph(Some(i))).map(|g| glyph(g, px(16.), ink, px(1.5)));
                let art = image.or(art);
                row = row.child(div().flex_none().w(px(28.)).flex().items_center().children(art));
            }
            row = row.child(div().flex_1().child(label.clone()));
            // Trailing, in the row's own colour family: WinUI's Caption accelerators, and on
            // GNOME a dimmed label at the item's size.
            if let Some(keys) = shortcut {
                let size = if fluent.is_some() { px(12.) } else { body };
                let color = if enabled { secondary } else { theme.text.tertiary };
                marks.text(&keys, color, &[surface], size, regular);
                row = row.child(div().flex_none().ml(px(24.)).text_size(size).text_color(color).child(keys));
            }
            if submenu {
                row = match fluent {
                    Some(_) => row.child(div().flex_none().ml(px(24.)).child(chevron_right(secondary))),
                    None => row.child(div().flex_none().ml(px(16.)).child("\u{203a}")),
                };
            }
            if lit {
                row = row.bg(hovered);
            }
            if !live {
                row.text_color(ink)
            } else if enabled {
                let pressed = match fluent {
                    Some(look) => look.subtle_active,
                    None => theme.hover(surface),
                };
                row.hover(move |s| s.bg(hovered)).active(move |s| s.bg(pressed))
            } else {
                row.text_color(theme.text.tertiary)
            }
        };
        let separator = || {
            marks.fill("menu separator", theme.separator, &[surface]);
            let line = div().h(px(1.)).bg(theme.separator);
            match fluent {
                // MenuFlyoutSeparator: full width, 1 px clear of the items' own 2 px margins.
                Some(_) => line.my(px(1.)).into_any_element(),
                None => line.my(px(4.)).into_any_element(),
            }
        };
        let animate = fluent.is_some() && self.backend.platform_reduce_motion() != Some(true);
        let reveal = if animate {
            let start = menu.opened.get().unwrap_or(self.time);
            menu.opened.set(Some(start));
            let t = ((menu.closing.unwrap_or(self.time) - start) / 0.250).clamp(0., 1.) as f32;
            if t < 1. {
                window.request_animation_frame();
            }
            crate::forms::look::cubic_bezier([0., 0., 0., 1.], t)
        } else {
            1.
        };
        let present = |level: gpui::Stateful<gpui::Div>, depth: usize| {
            if let Some(opacity) = fading {
                level.opacity(if depth == 0 { opacity } else { 1. }).into_any_element()
            } else if animate && depth > 0 {
                flyout_enter(level, ElementId::NamedInteger("nd-menu-open".into(), depth as u64), false)
            } else {
                level.into_any_element()
            }
        };
        // WinUI's MenuFlyout has no titled groups; its Caption style is what its settings lists use.
        let heading = |i: usize, label: &SharedString| {
            marks.text(label, secondary, &[surface], px(12.), gpui::FontWeight::SEMIBOLD);
            div()
                .px(fluent.map_or(px(12.), |look| px(4.) + look.padding_x))
                .pt(px(6.))
                .pb(px(2.))
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(secondary)
                .id(ElementId::Name(format!("heading-{i}").into()))
                .role(gpui::Role::Label)
                .aria_label(label.clone())
                .child(label.clone())
                .into_any_element()
        };
        let list = match &menu.content {
            MenuContent::Actions(items) => {
                // Each level of submenus, the open one's index in the level above it.
                let mut levels: Vec<(&[MenuItem], Option<usize>)> = vec![(items, None)];
                for &at in &menu.open {
                    let (level, _) = levels[levels.len() - 1];
                    let Some(MenuItem::Submenu(sub)) = level.get(at) else { break };
                    let last = levels.len() - 1;
                    levels[last].1 = Some(at);
                    levels.push((&sub.items, None));
                }
                let innermost = levels.len() - 1;
                // Built from the innermost out: a submenu hangs off its row in the level above.
                let mut child: Option<AnyElement> = None;
                for (depth, (items, open)) in levels.iter().enumerate().rev() {
                    let columns = Columns {
                        check: items.iter().any(|i| matches!(i, MenuItem::Action { checked: Some(true), .. })),
                        icon: items.iter().any(|i| match i {
                            MenuItem::Action { icon, image, .. } => {
                                image.is_some() || fluent.is_some() && icon.is_some()
                            }
                            _ => false,
                        }),
                    };
                    let (backend, wake) = (self.backend.clone(), self.wake.clone());
                    let mut level =
                        list(if depth == 0 { "nd-context-menu" } else { "nd-context-submenu" }).when(live, |list| {
                            list.on_hover(move |hovered: &bool, _, cx| {
                                backend.point_at_menu_level(window_id, depth, *hovered, wake.clone(), cx)
                            })
                        });
                    let path: Vec<usize> = menu.open.iter().copied().take(depth).collect();
                    for (i, item) in items.iter().enumerate() {
                        let lit = depth == innermost && menu.hot == Some(i);
                        // Moving over a row of this level opens its submenu, or closes the open one.
                        let (backend, wake) = (self.backend.clone(), self.wake.clone());
                        let hover = |sub: Option<usize>| {
                            let (backend, wake) = (backend.clone(), wake.clone());
                            let mut open = path.clone();
                            open.extend(sub);
                            move |e: &MouseMoveEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                                let at = Point { x: e.position.x.as_f32(), y: e.position.y.as_f32() };
                                backend.hover_menu(window_id, depth, open.clone(), at, wake.clone(), cx);
                            }
                        };
                        level = level.child(match item {
                            MenuItem::Separator => separator(),
                            MenuItem::Heading(label) => heading(i, label),
                            MenuItem::Action { label, action, enabled, checked, icon, image, .. } => {
                                let shortcut = menu.shortcut(&**action);
                                let cell = Cell {
                                    label,
                                    enabled: *enabled,
                                    checked: *checked,
                                    icon: icon.filter(|_| fluent.is_some()),
                                    image: image.as_ref().and_then(|i| pictures.get(i)).map(|art| {
                                        let fit = ImageFit::Contain;
                                        let art = crate::media::image::picture(art.clone(), fit, &Default::default());
                                        div().size(px(MenuImage::SIZE)).child(art).into_any_element()
                                    }),
                                    shortcut,
                                    submenu: false,
                                    lit,
                                    focused: lit,
                                    innermost: depth == innermost,
                                };
                                let row = row(i, columns, cell).when(live, |r| r.on_mouse_move(hover(None)));
                                if *enabled && live {
                                    let (backend, wake, action) =
                                        (self.backend.clone(), self.wake.clone(), action.boxed_clone());
                                    row.on_click(move |_, _, cx| {
                                        backend.choose(window_id, action.boxed_clone());
                                        wake(cx);
                                    })
                                    .into_any_element()
                                } else {
                                    row.into_any_element()
                                }
                            }
                            MenuItem::Submenu(sub) => {
                                let shown = *open == Some(i);
                                let cell = Cell {
                                    label: &sub.title,
                                    enabled: true,
                                    checked: None,
                                    icon: None,
                                    image: None,
                                    shortcut: None,
                                    submenu: true,
                                    lit: lit || shown,
                                    focused: lit,
                                    innermost: depth == innermost,
                                };
                                // A click opens it at once, as WinUI's MenuFlyoutSubItem does for
                                // every pointer; hovering opens it too.
                                let (backend, wake) = (self.backend.clone(), self.wake.clone());
                                let mut target = path.clone();
                                target.push(i);
                                let mut row = row(i, columns, cell).aria_expanded(shown).relative().when(live, |r| {
                                    r.on_mouse_move(hover(Some(i))).on_click(move |_, _, cx| {
                                        if backend.open_submenu(window_id, target.clone()) {
                                            wake(cx);
                                        }
                                    })
                                });
                                if shown && let Some(sub) = child.take() {
                                    // From the row to the menu's outer edge: the row's inset and
                                    // the border.
                                    let edge = if fluent.is_some() { px(5.) } else { px(1.) };
                                    row = row.child(Beside {
                                        edge,
                                        child: surface_of(sub).into_any_element(),
                                        placed: (menu.placed.clone(), depth + 1),
                                    });
                                }
                                row.into_any_element()
                            }
                            MenuItem::Role(_) => div().into_any_element(),
                            MenuItem::Buttons { label, buttons } => self
                                .menu_buttons(
                                    i,
                                    label,
                                    buttons,
                                    lit.then_some(menu.column),
                                    (live && depth == innermost).then_some(&menu.spots),
                                    live,
                                )
                                .when(live, |r| r.on_mouse_move(hover(None)))
                                .into_any_element(),
                        });
                    }
                    child = Some(present(level, depth));
                }
                child.expect("a menu has a top level")
            }
            MenuContent::Rows(rows, _) => {
                let columns = Columns {
                    check: rows.iter().any(|r| matches!(r, MenuRow::Item { checked: Some(true), .. })),
                    icon: false,
                };
                let mut level = list("nd-context-menu");
                for (i, item) in rows.iter().enumerate() {
                    level = level.child(match item {
                        MenuRow::Separator => separator(),
                        MenuRow::Item { label, enabled, checked } => {
                            let cell = Cell {
                                label,
                                enabled: *enabled,
                                checked: *checked,
                                icon: None,
                                image: None,
                                shortcut: None,
                                submenu: false,
                                lit: menu.hot == Some(i),
                                focused: menu.hot == Some(i),
                                innermost: true,
                            };
                            let row = row(i, columns, cell);
                            if *enabled && live {
                                let (backend, wake) = (self.backend.clone(), self.wake.clone());
                                row.on_click(move |_, _, cx| {
                                    backend.finish_menu(window_id, Some(i));
                                    wake(cx);
                                })
                                .into_any_element()
                            } else {
                                row.into_any_element()
                            }
                        }
                    });
                }
                present(level, 0)
            }
        };
        if live {
            self.record_marks(menu.node, marks.take());
        }
        let shown = menu.shown.clone();
        let mut list = surface_of(list).into_any_element();
        let at = menu.at;
        let above = menu.above;
        let button = self
            .nodes
            .get(&menu.node)
            .filter(|n| crate::backend::is_button(n.kind))
            .and_then(|_| self.backend.bounds(menu.node))
            .filter(|b| at.y == b.origin.y + b.size.height);
        let positioned = canvas(
            move |_, window, cx| {
                let size = list.layout_as_root(
                    gpui::Size::new(gpui::AvailableSpace::MaxContent, gpui::AvailableSpace::MaxContent),
                    window,
                    cx,
                );
                let margin = px(8.) + window.client_inset().unwrap_or_default();
                let x = px(at.x).min(viewport.width - margin - size.width).max(margin);
                let mut above = above;
                let mut y = if above { px(at.y) - size.height } else { px(at.y) };
                if !above
                    && let Some(button) = button
                    && flip_menu(size.height, px(button.origin.y) - margin, viewport.height - margin - y)
                {
                    above = true;
                    y = px(button.origin.y) - size.height;
                }
                let y = y.min(viewport.height - margin - size.height).max(margin);
                let origin = point(x.round(), y.round());
                list.prepaint_at(origin, window, cx);
                shown.set(Some(Rect::new(
                    origin.x.as_f32(),
                    origin.y.as_f32(),
                    size.width.as_f32(),
                    size.height.as_f32(),
                )));
                // MenuPopupThemeTransition opens from half height. Keep row hit targets
                // fixed from the first frame, even when the pointer opens a submenu at once.
                let hidden = (size.height * (0.5 * (1. - reveal))).round();
                let mask = (hidden > px(0.)).then(|| {
                    let mut bounds = Bounds::new(point(px(0.), px(0.)), viewport);
                    if above {
                        bounds.origin.y = origin.y + hidden;
                    } else {
                        bounds.size.height = origin.y + size.height - hidden;
                    }
                    gpui::ContentMask { bounds }
                });
                (list, mask)
            },
            |_, (mut list, mask), window, cx| window.with_content_mask(mask, |w| list.paint(w, cx)),
        )
        .absolute()
        .size_full();
        if !live {
            let layer = div().w(viewport.width).h(viewport.height).child(positioned);
            return deferred(anchored().position(point(px(0.), px(0.))).child(layer))
                .with_priority(MENU_PRIORITY)
                .into_any_element();
        }
        self.menu_backdrop(positioned, window)
    }

    /// The window under an open menu: a press on it closes the menu and goes no further.
    fn menu_backdrop(&self, menu: impl IntoElement, window: &gpui::Window) -> AnyElement {
        let (viewport, window_id) = (window.viewport_size(), self.window_id);
        let backend = self.backend.clone();
        let wake = self.wake.clone();
        let backdrop = div()
            .id("nd-context-menu-backdrop")
            .block_mouse_except_scroll()
            .absolute()
            .top_0()
            .left_0()
            .w(viewport.width)
            .h(viewport.height)
            .on_any_mouse_down(move |_, _, cx| {
                cx.stop_propagation();
                backend.swallow_release(window_id);
                backend.close_menu(window_id);
                wake(cx);
            })
            .child(menu);
        deferred(anchored().position(point(px(0.), px(0.))).child(Occluding::backdrop(backdrop)))
            .with_priority(MENU_PRIORITY)
            .into_any_element()
    }
}

impl MenuOverlay {
    /// The menu closed without a pick: a presenter's callback hears `None`.
    fn dismissed(self) {
        if let MenuContent::Rows(_, Some(respond)) = self.content {
            respond(None);
        }
    }
}

impl GpuiBackend {
    /// The window's open drawn menu as a node, its innermost level's rows as items, once a frame
    /// has drawn it. Until then a Chrome-style page under it may still have the keyboard, which
    /// the page hands back as it is drawn with the menu over it.
    pub(crate) fn menu_node(&self, window: WindowId) -> Option<SemanticNode> {
        let state = self.state.try_borrow().ok()?;
        let menu = state.menus.get(&window)?;
        let bounds = menu.shown.get()?;
        let node = |part, role, kind: &str, name: SharedString, enabled, bounds, children| SemanticNode {
            id: part_id(menu.node, part),
            role,
            kind: kind.into(),
            name: name.to_string(),
            value: None,
            test_id: None,
            placeholder: None,
            enabled,
            focused: false,
            checked: None,
            selected: None,
            expanded: None,
            bounds,
            visible: true,
            children,
        };
        let spots = menu.spots.borrow();
        let entry = |part, name, enabled| {
            node(part, Role::MenuItem, "MenuItem", name, enabled, spots.get(&part).copied(), Vec::new())
        };
        let mut items = Vec::new();
        if let Some(back) = menu.back_row() {
            let name = menu.title().cloned().unwrap_or_default();
            let mut item = entry(row_part(back), name, true);
            item.focused = menu.hot == Some(back);
            items.push(item);
        }
        for (i, (enabled, _, label)) in menu.innermost().into_iter().enumerate() {
            if let Some(buttons) = menu.buttons_at(i) {
                items.extend(buttons.iter().enumerate().map(|(j, b)| {
                    let mut item = entry(button_part(i, j), b.label.clone(), b.enabled);
                    item.checked = b.selected;
                    item.focused = menu.hot == Some(i) && menu.column == j;
                    item
                }));
            } else if !label.is_empty() {
                let mut item = entry(row_part(i), label, enabled);
                item.checked = menu.checked_at(i);
                item.focused = menu.hot == Some(i);
                items.push(item);
            }
        }
        Some(node(0, Role::Menu, "Menu", SharedString::default(), true, Some(bounds), items))
    }

    /// Closes the window's context menu and queues `action` for its focused node.
    pub(crate) fn choose(&self, window: WindowId, action: Box<dyn gpui::Action>) {
        self.note_open_menu(window);
        self.close_menu(window);
        self.state.borrow_mut().actions.push((window, action));
    }

    fn note(&self, window: WindowId, menu: Option<&MenuOverlay>) {
        if let Some((menu, shown)) = menu.and_then(|m| Some((m, m.shown.get()?))) {
            self.note_menu(window, shown, menu.above, menu.tie.clone());
        }
    }

    /// Remembers where the open menu is, for an action that leaves it open.
    pub(crate) fn note_open_menu(&self, window: WindowId) {
        self.note(window, self.state.borrow().menus.get(&window));
    }

    pub(crate) fn close_menu(&self, window: WindowId) -> bool {
        self.finish_menu(window, None)
    }

    /// Closes the window's menu and tells a presenter's callback what was picked. False when none
    /// is open.
    pub(crate) fn finish_menu(&self, window: WindowId, row: Option<usize>) -> bool {
        let mut menu = {
            let mut state = self.state.borrow_mut();
            let Some(menu) = state.menus.remove(&window) else { return false };
            state.dirty.insert(window);
            menu
        };
        let response = match &mut menu.content {
            MenuContent::Rows(_, response) => response.take(),
            MenuContent::Actions(_) => None,
        };
        if menu.opened.get().is_some() {
            self.closing_menus.borrow_mut().insert(window, menu);
        }
        if let Some(respond) = response {
            respond(row);
        }
        true
    }

    /// Pops a menu of `rows` up over `node` at `at` (the node's coordinates) in `window`, drawn
    /// like the app's context menus, and hands `respond` the picked row, or `None` once it closes
    /// without a pick (Esc, a press outside, another menu). For presenters with menus of their
    /// own: a web engine's context menu.
    pub fn show_menu(&self, window: WindowId, node: NodeId, at: Point, rows: Vec<MenuRow>, respond: MenuResponse) {
        let origin = self.bounds(node).map_or(Point::default(), |b| b.origin);
        let content = MenuContent::Rows(rows, Some(respond));
        let at = Point { x: origin.x + at.x, y: origin.y + at.y };
        self.put_menu(window, MenuOverlay::new(node, at, false, content));
        self.wake();
    }

    fn put_menu(&self, window: WindowId, mut menu: MenuOverlay) {
        // A picker asked for from here on in place of a menu that is gone must not take this one's.
        self.forget_menu(window);
        menu.paged = self.adwaita(window);
        let replaced = {
            let mut state = self.state.borrow_mut();
            state.dirty.insert(window);
            state.menus.insert(window, menu)
        };
        if let Some(old) = replaced {
            old.dismissed();
        }
    }

    fn adwaita(&self, window: WindowId) -> bool {
        self.state.borrow().theme.window_theme(window).preset == nd_theme::Preset::Adwaita
    }

    /// Shows the submenus at `open` in the window's context menu. False when they already show.
    pub(crate) fn open_submenu(&self, window: WindowId, open: Vec<usize>) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(menu) = state.menus.get_mut(&window) else { return false };
        if menu.open == open {
            return false;
        }
        menu.open = open;
        state.dirty.insert(window);
        true
    }

    /// The pointer moved to `at` over a row at `depth` of the window's menu that asks for the
    /// submenus at `open`. Opening one deeper is at once, and so is closing or switching an open one, unless
    /// the pointer is heading for that submenu: inside the triangle from where it last was to the
    /// submenu's near edge, as macOS menus aim. Then the switch waits until the pointer rests for
    /// [`AIM_DELAY`] or turns away, so a slant across the rows below keeps the submenu.
    pub(crate) fn hover_menu(
        &self,
        window: WindowId,
        depth: usize,
        open: Vec<usize>,
        at: Point,
        wake: crate::backend::Wake,
        cx: &mut gpui::App,
    ) {
        let generation = {
            let mut state = self.state.borrow_mut();
            let Some(menu) = state.menus.get_mut(&window) else { return };
            menu.hover_generation += 1;
            let from = menu.pointer.replace(at);
            let lit = menu.hot.take().is_some();
            let deeper = menu.open == open || open.starts_with(&menu.open);
            let aiming = !deeper
                && from.is_some_and(|from| {
                    menu.placed.borrow().get(&(depth + 1)).is_some_and(|&sub| heading_for(from, at, sub))
                });
            if !aiming {
                let changed = menu.open != open;
                menu.open = open;
                if changed || lit {
                    state.dirty.insert(window);
                    drop(state);
                    wake(cx);
                }
                return;
            }
            let generation = menu.hover_generation;
            if lit {
                state.dirty.insert(window);
                drop(state);
                wake(cx);
            }
            generation
        };
        let backend = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(AIM_DELAY).await;
            cx.update(|cx| {
                let switched = {
                    let mut state = backend.state.borrow_mut();
                    match state.menus.get_mut(&window) {
                        Some(menu) if menu.hover_generation == generation && menu.open != open => {
                            menu.open = open;
                            state.dirty.insert(window);
                            true
                        }
                        _ => false,
                    }
                };
                if switched {
                    wake(cx);
                }
            });
        })
        .detach();
    }

    /// The pointer entered or left the menu level at `depth`. Once it has been outside every
    /// level for [`SUBMENU_DELAY`], the open submenus close.
    pub(crate) fn point_at_menu_level(
        &self,
        window: WindowId,
        depth: usize,
        inside: bool,
        wake: crate::backend::Wake,
        cx: &mut gpui::App,
    ) {
        let generation = {
            let mut state = self.state.borrow_mut();
            let Some(menu) = state.menus.get_mut(&window) else { return };
            menu.hover_generation += 1;
            if inside {
                menu.pointer_in.insert(depth);
                return;
            }
            menu.pointer_in.remove(&depth);
            if menu.open.is_empty() {
                return;
            }
            menu.hover_generation
        };
        let backend = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SUBMENU_DELAY).await;
            cx.update(|cx| {
                let closed = {
                    let mut state = backend.state.borrow_mut();
                    match state.menus.get_mut(&window) {
                        // A level that closed under the pointer never reports it left.
                        Some(menu)
                            if menu.hover_generation == generation
                                && !menu.pointer_in.iter().any(|&d| d <= menu.open.len()) =>
                        {
                            menu.open.clear();
                            state.dirty.insert(window);
                            true
                        }
                        _ => false,
                    }
                };
                if closed {
                    wake(cx);
                }
            });
        })
        .detach();
    }

    /// A key while the window's menu is open, as WinUI's menus take it: Up and Down move along
    /// the innermost level, Right, Enter and Space open the submenu under the keyboard, Left and
    /// Esc close it (Esc closes the menu from its top level), Enter and Space choose an item.
    /// GNOME's take Left on the back row only, Esc closes the whole menu and Space changes a toggle
    /// without closing it.
    /// In a row of buttons Left and Right move along it first. Home and End go to the level's
    /// first and last row; Tab and Shift+Tab step through everything in it.
    /// A character key type-selects a row, as macOS's menus do.
    /// False when the key is not the menu's.
    pub(crate) fn menu_key(&self, window: WindowId, key: &str, shift: bool) -> bool {
        enum Then {
            Stay,
            Close,
            Choose(Box<dyn gpui::Action>),
            Respond(usize),
            Activate(usize, bool),
        }
        let then = {
            let mut state = self.state.borrow_mut();
            let Some(menu) = state.menus.get_mut(&window) else { return false };
            let rows = menu.innermost();
            let hot = menu.hot.filter(|&h| rows.get(h).is_some_and(|r| r.0));
            let back = menu.back_row();
            let open_hot = |menu: &mut MenuOverlay| {
                let Some(h) = hot.filter(|&h| rows[h].1) else { return false };
                if menu.paged {
                    let mut open = menu.open.clone();
                    open.push(h);
                    menu.turn_to(open);
                    return true;
                }
                menu.open.push(h);
                menu.hot = step(&menu.innermost(), None, true);
                true
            };
            let then = match key {
                "space" if menu.typing() => {
                    menu.type_select(' ', &rows);
                    Then::Stay
                }
                _ if key.chars().count() == 1 => {
                    key.chars().for_each(|c| menu.type_select(c, &rows));
                    Then::Stay
                }
                "down" | "up" => {
                    menu.hot = step(&rows, hot, key == "down");
                    Then::Stay
                }
                "right" => {
                    match hot {
                        Some(h) if menu.along(h, true) => {}
                        None => {
                            let first = step(&rows, None, true).filter(|&i| menu.buttons_at(i).is_some());
                            menu.hot = first;
                        }
                        _ => {
                            open_hot(menu);
                        }
                    }
                    Then::Stay
                }
                "left" => {
                    if hot.is_some_and(|h| menu.along(h, false)) {
                    } else if menu.paged {
                        // On any other row GTK keeps the key and does nothing.
                        if hot.is_some() && hot == back {
                            let open = menu.open[..menu.open.len() - 1].to_vec();
                            menu.turn_to(open);
                        }
                    } else if let Some(at) = menu.open.pop() {
                        menu.hot = Some(at);
                    }
                    Then::Stay
                }
                "escape" if menu.paged => Then::Close,
                "escape" => match menu.open.pop() {
                    Some(at) => {
                        menu.hot = Some(at);
                        Then::Stay
                    }
                    None => Then::Close,
                },
                "home" | "end" => {
                    menu.hot = match back {
                        Some(back) if key == "home" => Some(back),
                        _ => step(&rows, back, key == "home"),
                    };
                    menu.enter_row(key == "home");
                    Then::Stay
                }
                // GTK's menus move with Tab as with the arrows, through the buttons of a row too.
                "tab" => {
                    if !hot.is_some_and(|h| menu.tab_along(h, !shift)) {
                        menu.hot = step(&rows, hot, !shift);
                        menu.enter_row(!shift);
                    }
                    Then::Stay
                }
                // They act on what is under the menu.
                "pageup" | "pagedown" | "backspace" | "delete" | "insert" => Then::Stay,
                "enter" | "space" if shift => Then::Stay,
                "enter" | "space" if menu.paged => hot.map_or(Then::Stay, |h| Then::Activate(h, key == "space")),
                "enter" | "space" => match hot {
                    Some(_) if open_hot(menu) => Then::Stay,
                    Some(h) => match &menu.content {
                        MenuContent::Rows(..) => Then::Respond(h),
                        MenuContent::Actions(_) => menu.action_at(h).map_or(Then::Stay, Then::Choose),
                    },
                    None => Then::Stay,
                },
                _ => return false,
            };
            menu.land();
            menu.reveal();
            menu.hover_generation += 1;
            state.dirty.insert(window);
            then
        };
        match then {
            Then::Stay => {}
            Then::Close => {
                self.close_menu(window);
            }
            Then::Choose(action) => self.choose(window, action),
            Then::Respond(row) => {
                self.finish_menu(window, Some(row));
            }
            Then::Activate(row, keep) => self.activate_row(window, row, None, keep),
        }
        true
    }

    /// Whether `node` has a drawn control's state, for tests: a released node keeps none.
    pub fn holds_control_state(&self, node: NodeId) -> bool {
        self.form_drawn.borrow().contains_key(&node)
    }

    /// Whether the window shows a context menu, for tests and Esc.
    pub fn menu_open(&self, window: WindowId) -> bool {
        self.state.borrow().menus.contains_key(&window)
    }

    /// A backdrop consumed a press: the release that ends it is consumed too, even once the
    /// overlay closed under it, so nothing below sees half a click.
    pub(crate) fn swallow_release(&self, window: WindowId) {
        self.state.borrow_mut().swallow_up.insert(window);
    }

    /// One pointer event for the gesture recognizers of `window`, delivered as the host
    /// delivers its own.
    pub(crate) fn gesture_pointer(
        &self,
        window: WindowId,
        (phase, at): (nd_gesture::PointerPhase, Point),
        modifiers: nd_gesture::KeyModifiers,
        wake: &crate::backend::Wake,
        gpui_window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let outputs = {
            let state = self.state.borrow();
            let Some(root) = state.windows.get(&window).and_then(|w| w.root) else { return };
            let bounds = self.bounds.borrow();
            self.gestures.pointer(window, phase, at, modifiers, (&state.nodes, &bounds, root))
        };
        let (queued, scrolled) = crate::gestures::deliver(self, outputs);
        if queued {
            wake(cx);
        }
        if scrolled || self.gestures.needs_frame(window) {
            gpui_window.refresh();
        }
    }

    pub(crate) fn clear_swallow(&self, window: WindowId) {
        let mut state = self.state.borrow_mut();
        state.swallow_up.remove(&window);
        state.keyed_menus.remove(&window);
    }

    pub(crate) fn take_swallow(&self, window: WindowId) -> bool {
        self.state.borrow_mut().swallow_up.remove(&window)
    }

    pub(crate) fn take_actions(&self) -> Vec<(WindowId, Box<dyn gpui::Action>)> {
        std::mem::take(&mut self.state.borrow_mut().actions)
    }
}

/// [`ChromeServices`] on GPUI: drawn context menus in the overlay layer, drawn alerts and the
/// about panel ([`crate::dialogs`]). Menu bars fold into the command palette and file dialogs go
/// through the portal in the OS lanes; until then they answer with the cancel result.
pub struct GpuiChrome(GpuiBackend);

impl GpuiChrome {
    pub fn new(backend: GpuiBackend) -> Rc<Self> {
        Rc::new(Self(backend))
    }
}

impl ChromeServices for GpuiChrome {
    fn set_menus(&self, _cx: &mut nd_ui::App, _menus: Vec<Menu>) {}

    fn show_context_menu(
        &self,
        cx: &mut nd_ui::App,
        window: WindowId,
        node: NodeId,
        x: f32,
        y: f32,
        menu: ContextMenu,
    ) {
        let origin = self.0.bounds(node).map_or(Point::default(), |b| b.origin);
        let at = Point { x: origin.x + x, y: origin.y + y };
        let gtk = self.0.adwaita(window);
        let mut overlay = MenuOverlay::new(node, at, menu.above, MenuContent::Actions(menu.items));
        overlay.tie = menu.tied.map(|to| self.0.tie(node, to));
        overlay.shortcuts = cx
            .key_bindings()
            .iter()
            .rev()
            .filter_map(|b| match b.keystrokes() {
                [one] => Some((b.action().boxed_clone(), accelerator_text(one.modifiers(), one.key(), gtk))),
                _ => None,
            })
            .collect();
        if self.0.state.borrow_mut().keyed_menus.remove(&window) {
            overlay.hot = step(&overlay.innermost(), None, true);
            overlay.land();
        }
        self.0.put_menu(window, overlay);
    }

    fn emoji_picker(
        &self,
        _cx: &mut nd_ui::App,
        window: WindowId,
        picker: nd_components::EmojiPicker,
        done: nd_components::emoji::EmojiCallback,
    ) {
        self.0.open_picker(window, picker, done);
    }

    fn dismiss_menus(&self, _cx: &mut nd_ui::App, window: WindowId) {
        self.0.close_menu(window);
        self.0.cancel_pickers(window);
    }

    fn alert(&self, _cx: &mut nd_ui::App, window: WindowId, alert: Alert, done: AlertCallback) {
        self.0.show_alert(window, alert, done);
    }

    fn about(&self, _cx: &mut nd_ui::App, window: Option<WindowId>, about: AboutPanel) {
        self.0.show_about(window, about);
    }

    fn open_dialog(&self, cx: &mut nd_ui::App, _window: WindowId, _dialog: OpenDialog, done: OpenCallback) {
        done(None::<Vec<PathBuf>>, cx);
    }

    fn save_dialog(&self, cx: &mut nd_ui::App, _window: WindowId, _dialog: SaveDialog, done: SaveCallback) {
        done(None, cx);
    }
}

/// A key binding as a menu row shows it on Windows: "Ctrl+Shift+S". With `gtk`, as GTK's
/// `gtk_accelerator_get_label` writes it: "Shift+Ctrl+S". The platform key is Super on Linux.
fn accelerator_text(modifiers: &gpui::Modifiers, key: &str, gtk: bool) -> SharedString {
    let platform = if cfg!(target_os = "macos") {
        "Cmd"
    } else if cfg!(target_os = "windows") {
        "Win"
    } else {
        "Super"
    };
    let mut parts: Vec<String> = Vec::new();
    let (control, alt) = ((modifiers.control, "Ctrl"), (modifiers.alt, "Alt"));
    let (shift, platform) = ((modifiers.shift, "Shift"), (modifiers.platform, platform));
    let order = if gtk { [shift, control, alt, platform] } else { [control, platform, alt, shift] };
    for (on, name) in order {
        if on {
            parts.push(name.into());
        }
    }
    let mut chars = key.chars();
    let key = match key {
        "backspace" if gtk => "BackSpace".into(),
        "delete" if gtk => "Delete".into(),
        "escape" if gtk => "Escape".into(),
        "enter" if gtk => "Return".into(),
        "pageup" if gtk => "Page Up".into(),
        "pagedown" if gtk => "Page Down".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Del".into(),
        "escape" => "Esc".into(),
        "enter" => "Enter".into(),
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        _ => chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default(),
    };
    parts.push(key);
    parts.join("+").into()
}

/// Seconds and curve an overlay takes to leave, by look: WinUI's "gentle exit"
/// (cubic-bezier(1, 0, 1, 1), 167 ms); elsewhere the look's fast motion, easing in.
pub(crate) fn exit_timing(theme: &nd_theme::Theme) -> (f64, fn(f32) -> f32) {
    if theme.preset == nd_theme::Preset::Fluent {
        (0.167, |t| crate::forms::look::cubic_bezier([1., 0., 1., 1.], t))
    } else {
        (theme.motion.fast.as_secs_f64(), |t| t * t * t)
    }
}

/// An overlay's subtree and where it hung, as last drawn.
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub window: nd_core::WindowId,
    pub nodes: std::collections::HashMap<NodeId, Node>,
    pub anchor: Option<Rect>,
    /// When it closed; `None` while it is open.
    pub left: Option<nd_core::time::Instant>,
}

/// Open overlays' snapshots and the closed ones still animating out.
#[derive(Clone, Default)]
pub(crate) struct Exits(Rc<RefCell<std::collections::HashMap<NodeId, Snapshot>>>);

impl Exits {
    pub fn seen(
        &self,
        id: NodeId,
        window: nd_core::WindowId,
        nodes: std::collections::HashMap<NodeId, Node>,
        anchor: Option<Rect>,
    ) {
        self.0.borrow_mut().insert(id, Snapshot { window, nodes, anchor, left: None });
    }

    /// `id` closed: it starts leaving, unless motion is off (then it is forgotten). Returns its
    /// window when it leaves.
    pub fn leave(&self, id: NodeId, reduce: bool) -> Option<nd_core::WindowId> {
        let mut map = self.0.borrow_mut();
        let snapshot = map.get_mut(&id)?;
        if snapshot.left.is_some() {
            return None;
        }
        if reduce {
            map.remove(&id);
            return None;
        }
        snapshot.left = Some(nd_core::time::Instant::now());
        Some(snapshot.window)
    }

    /// The overlays of `window` animating out, with how long ago each closed. Ones done after
    /// `duration` are dropped.
    pub fn leaving(&self, window: nd_core::WindowId, duration: f64) -> Vec<(NodeId, Snapshot, f64)> {
        let mut map = self.0.borrow_mut();
        let now = nd_core::time::Instant::now();
        map.retain(|_, s| s.left.is_none_or(|at| now.duration_since(at).as_secs_f64() < duration));
        map.iter()
            .filter(|(_, s)| s.window == window)
            .filter_map(|(id, s)| s.left.map(|at| (*id, s.clone(), now.duration_since(at).as_secs_f64())))
            .collect()
    }
}

impl Build<'_> {
    /// `id` and every node under it.
    fn subtree(&self, id: NodeId) -> std::collections::HashMap<NodeId, Node> {
        let mut out = std::collections::HashMap::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if let Some(node) = self.nodes.get(&n) {
                stack.extend(node.children.iter().copied());
                out.insert(n, node.clone());
            }
        }
        out
    }
}

/// A submenu beside its row: past the menu's trailing edge, or past its leading edge when the
/// window has no room there, never over the menu itself. Its first row lines up with the row it
/// opens from, and it stays inside the window vertically.
struct Beside {
    /// From the row's sides to the menu's outer edges.
    edge: Pixels,
    child: AnyElement,
    /// Where the submenu lands is recorded here under its depth, for the pointer's aim.
    placed: (Placed, usize),
}

impl Beside {
    /// How far the submenu reaches back over the menu's edge.
    const OVERLAP: Pixels = px(2.);
    /// From the submenu's top to its first row's top: the list's padding and border.
    const LEAD: Pixels = px(5.);
    const MARGIN: Pixels = px(8.);

    /// The submenu's origin for a row at `row`, in a window of `viewport`.
    fn place(
        row: Bounds<Pixels>,
        size: gpui::Size<Pixels>,
        edge: Pixels,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::Point<Pixels> {
        let (left, right) = (Self::MARGIN, viewport.width - Self::MARGIN);
        let after = row.right() + edge - Self::OVERLAP;
        let before = row.left() - edge + Self::OVERLAP - size.width;
        let x = if after + size.width <= right {
            after
        } else if before >= left {
            before
        } else if right - row.right() >= row.left() {
            // Room on neither side: the wider one, kept inside the window.
            (right - size.width).max(left).min(after)
        } else {
            left.max(before)
        };
        let y = (row.top() - Self::LEAD).min(viewport.height - Self::MARGIN - size.height).max(Self::MARGIN);
        point(x, y)
    }
}

impl gpui::Element for Beside {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    // Laid out as the row's own box; the submenu is laid out on its own in prepaint, at its
    // natural size, so the row's width does not squeeze it.
    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = gpui::Style { position: gpui::Position::Absolute, ..Default::default() };
        style.inset = gpui::Edges::all(px(0.).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let size = self.child.layout_as_root(
            gpui::Size::new(gpui::AvailableSpace::MaxContent, gpui::AvailableSpace::MaxContent),
            window,
            cx,
        );
        let inset = window.client_inset().unwrap_or_default();
        let mut viewport = window.viewport_size();
        viewport.width -= inset * 2.;
        viewport.height -= inset * 2.;
        let row = Bounds { origin: bounds.origin - point(inset, inset), size: bounds.size };
        let at = Self::place(row, size, self.edge, viewport) + point(inset, inset);
        self.placed.0.borrow_mut().insert(self.placed.1, Bounds { origin: at, size });
        self.child.prepaint_at(at, window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        self.child.paint(window, cx);
    }
}

impl IntoElement for Beside {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use nd_gpui::gpui::{Bounds, point, px, size};

    #[test]
    fn a_tall_menu_uses_the_side_with_more_room() {
        for (height, above, below, flip) in [
            (201., 100., 200., false),
            (201., 200., 100., true),
            (201., 200., 200., false),
            (200., 240., 200., false),
            (200., 200., 199., true),
        ] {
            assert_eq!(super::flip_menu(px(height), px(above), px(below)), flip);
        }
    }

    /// A submenu to the right of the pointer: moves toward its near edge aim, others do not.
    #[test]
    fn heading_for_the_submenus_near_edge() {
        let sub = Bounds { origin: point(px(200.), px(100.)), size: size(px(180.), px(120.)) };
        let from = super::Point { x: 100., y: 110. };
        let at = |x, y| super::Point { x, y };
        assert!(super::heading_for(from, at(150., 130.), sub), "down and right, toward the submenu");
        assert!(super::heading_for(from, at(150., 108.), sub), "level with its top row");
        assert!(!super::heading_for(from, at(100., 140.), sub), "straight down, away from it");
        assert!(!super::heading_for(from, at(150., 60.), sub), "up past its top");
        assert!(!super::heading_for(from, at(80., 110.), sub), "back to the left");
        assert!(!super::heading_for(from, from, sub), "resting");
        // A submenu placed to the pointer's left aims the same way, mirrored.
        let left = Bounds { origin: point(px(-100.), px(100.)), size: size(px(80.), px(120.)) };
        assert!(super::heading_for(from, at(60., 130.), left));
        assert!(!super::heading_for(from, at(150., 130.), left));
    }

    #[test]
    fn type_select_finds_the_first_row_that_takes_the_prefix() {
        let row = |takes, title: &'static str| (takes, false, title.into());
        let rows = [
            row(true, "Reload"),
            row(false, "Put Tab to Sleep"),
            row(true, "Put Tab Here"),
            row(true, "Close Tab"),
            row(true, "Close Other Tabs"),
        ];
        assert_eq!(super::starting_with(&rows, "p"), Some(2), "a row that does not take the keyboard is passed over");
        assert_eq!(super::starting_with(&rows, "close"), Some(3));
        assert_eq!(super::starting_with(&rows, "close o"), Some(4));
        assert_eq!(super::starting_with(&rows, "x"), None);
    }

    #[test]
    fn accelerators_read_as_the_platform_writes_them() {
        let keys = |binding: &'static str| {
            let k = nd_gpui::gpui::Keystroke::parse(binding).expect("keystroke");
            super::accelerator_text(&k.modifiers, &k.key, false).to_string()
        };
        assert_eq!(keys("ctrl-shift-t"), "Ctrl+Shift+T");
        assert_eq!(keys("ctrl-,"), "Ctrl+,");
        assert_eq!(keys("alt-up"), "Alt+Up");
        assert_eq!(keys("f2"), "F2");
        if cfg!(target_os = "linux") {
            assert_eq!(keys("super-l"), "Super+L");
        }
    }

    /// What `gtk_accelerator_get_label` of GTK 4.24 returns for the same keys.
    #[test]
    fn gnome_accelerators_read_as_gtk_writes_them() {
        for (binding, label) in [
            ("ctrl-shift-s", "Shift+Ctrl+S"),
            ("ctrl-alt-x", "Ctrl+Alt+X"),
            ("alt-shift-up", "Shift+Alt+Up"),
            ("ctrl-,", "Ctrl+,"),
            ("delete", "Delete"),
            ("backspace", "BackSpace"),
            ("escape", "Escape"),
            ("enter", "Return"),
            ("pageup", "Page Up"),
            ("f2", "F2"),
        ] {
            let k = nd_gpui::gpui::Keystroke::parse(binding).expect("keystroke");
            assert_eq!(super::accelerator_text(&k.modifiers, &k.key, true).as_ref(), label);
        }
    }

    use super::Beside;

    const WINDOW: nd_gpui::gpui::Size<nd_gpui::gpui::Pixels> = size(px(800.), px(600.));

    #[test]
    fn a_submenu_opens_past_the_trailing_edge_when_it_fits() {
        let row = Bounds { origin: point(px(100.), px(200.)), size: size(px(180.), px(28.)) };
        let at = Beside::place(row, size(px(200.), px(120.)), px(1.), WINDOW);
        assert_eq!(at, point(px(279.), px(195.)));
    }

    #[test]
    fn a_submenu_with_no_room_after_opens_before_the_menu_not_over_it() {
        let row = Bounds { origin: point(px(560.), px(200.)), size: size(px(180.), px(28.)) };
        let at = Beside::place(row, size(px(200.), px(120.)), px(1.), WINDOW);
        assert_eq!(at, point(px(561.) - px(200.), px(195.)));
        assert!(at.x + px(200.) <= row.left() + px(2.), "it ends at the menu's edge, overlapping by 2 px at most");
    }

    #[test]
    fn a_submenu_near_the_bottom_stays_in_the_window() {
        let row = Bounds { origin: point(px(100.), px(560.)), size: size(px(180.), px(28.)) };
        let at = Beside::place(row, size(px(200.), px(120.)), px(1.), WINDOW);
        assert_eq!(at.y, px(600. - 8. - 120.));
    }
}
