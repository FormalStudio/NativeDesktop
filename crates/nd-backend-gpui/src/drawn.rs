//! Drawn implementations of the `nd-components` intents on GPUI (ARCHITECTURE.md 3.6): the same
//! tree that maps to `NSSplitViewController`, `NSToolbar` and `NSGlassEffectView` on AppKit
//! renders here as plain GPUI with the window's look. The Fluent and Linux skins refine these;
//! until then every intent lays its children out and reports its events.

use std::any::TypeId;

use nd_components::{
    Form, FormProps, FormRow, FormRowProps, FormSection, FormSectionProps, Glass, GlassGroup, GlassProps, Pane,
    PaneProps, PaneRole, Scaffold, SeparatorKind, SeparatorProps, SystemItem, SystemItemProps, TabSelected, Titlebar,
    TitlebarInset, TitlebarProps, Toolbar, ToolbarItem, ToolbarItemProps, ToolbarProps, ToolbarSystemItem, ToolbarTab,
    ToolbarTabProps,
};
use nd_components::{PANE_MIN_WIDTH, PaneCollapsed, REVEAL_EDGE, SidebarRevealed};
use nd_core::NodeId;
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, AnyElement, ElementId, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Refineable, StatefulInteractiveElement, StyleRefinement, Styled, WindowControlArea, div, px,
};
use nd_theme::preset::{GlassVariant, Material};
use nd_ui::backend::WidgetKind;
use nd_ui::with_titlebar_insets;

use crate::backend::Node;
use crate::forms::glyph::{Glyph, glyph};
use crate::render::{Build, Run};
use nd_components::icon::Icon;
use nd_components::{FieldStyle, TextChanged, TextFieldKind, TextFieldProps};
use nd_gpui::gpui::SharedString;

/// CardStrokeColorDefault: #0F000000 light, #19000000 dark.
pub(crate) fn card_stroke(theme: &nd_theme::Theme) -> gpui::Hsla {
    nd_theme::color::with_alpha(gpui::black(), if theme.is_dark() { 0.1 } else { 0.059 })
}

fn is<W: 'static>(kind: WidgetKind) -> bool {
    kind.type_id == TypeId::of::<W>()
}

fn styled(style: &StyleRefinement) -> gpui::Div {
    let mut d = div();
    d.style().refine(style);
    d
}

fn props<T: 'static>(node: &Node) -> Option<&T> {
    node.props.downcast_ref::<T>()
}

/// The least width the content keeps beside an open sidebar: in a narrower scaffold the sidebar
/// folds away and its toggle lays it over the content, as libadwaita's split views collapse
/// at a breakpoint and AppKit's split view collapses its sidebar when the window shrinks.
const NARROW_CONTENT: f32 = 360.;

type Scaffolds = std::rc::Rc<std::cell::RefCell<std::collections::HashSet<NodeId>>>;

/// The sidebar toggle of `scaffold`: a narrow scaffold lays its sidebar over the content or
/// takes it away again, a wide one shows or hides it beside the content.
pub(crate) fn toggle_sidebar(scaffold: NodeId, hidden: &Scaffolds, narrow: &Scaffolds, overlaid: &Scaffolds) {
    let set = if narrow.borrow().contains(&scaffold) { overlaid } else { hidden };
    let mut set = set.borrow_mut();
    if !set.remove(&scaffold) {
        set.insert(scaffold);
    }
}

pub(crate) type PaneSlides = std::rc::Rc<std::cell::RefCell<std::collections::HashMap<NodeId, PaneSlide>>>;

/// A sidebar or inspector opening or shutting: the share shown when it last turned, eased to
/// all or nothing.
pub(crate) struct PaneSlide {
    open: bool,
    from: f32,
    since: nd_core::time::Instant,
    /// Its width when last drawn open, which it slides at.
    width: Option<f32>,
    /// The whole points of it shown this frame while it slides, which content beside it
    /// overhangs by ([`Build::overhang`]).
    drawn: Option<f32>,
    /// It docks from the edge reveal's floating panel: it stays whole over the content while
    /// the content's edge moves out to it.
    floated: bool,
}

impl PaneSlide {
    fn target(&self) -> f32 {
        if self.open { 1. } else { 0. }
    }

    fn shown(&self, now: nd_core::time::Instant, duration: f32) -> f32 {
        let t = (now.duration_since(self.since).as_secs_f32() / duration.max(f32::EPSILON)).min(1.);
        let eased = 1. - (1. - t).powi(3);
        self.from + (self.target() - self.from) * eased
    }
}

impl Build<'_> {
    /// The drawn element for an `nd-components` intent, or `None` when `kind` is none of them.
    pub(crate) fn intent(
        &self,
        id: NodeId,
        kind: WidgetKind,
        node: &Node,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let children = |w: &mut gpui::Window, cx: &mut gpui::App| -> Vec<AnyElement> {
            node.children.iter().map(|c| self.node(*c, w, cx)).collect()
        };
        if let Some(element) = self.nav(id, kind, node, window, cx) {
            return Some(element);
        }
        if let Some(control) = self.form_control(id, kind, node, window, cx) {
            return Some(control);
        }
        if let Some(media) = self.media(id, kind, node, window, cx) {
            return Some(media);
        }
        let look = self.look();
        let theme = self.theme();
        let ink = self.ink_text();
        let element = if is::<Scaffold>(kind) {
            // Toolbar first as the title row, then the panes side by side.
            let (bars, panes): (Vec<NodeId>, Vec<NodeId>) =
                node.children.iter().partition(|c| self.nodes.get(c).is_some_and(is_kind::<Toolbar>));
            self.fold_narrow_sidebar(id, &panes, window, cx);
            let split = self.split_headers(id, node, &bars);
            let outer = self.split.replace(split);
            let bars: Vec<AnyElement> = bars.iter().map(|c| self.node(*c, window, cx)).collect();
            let grabs = self.pane_grabs(id, &panes);
            let panes: Vec<AnyElement> = panes.iter().map(|c| self.node(*c, window, cx)).collect();
            self.split.replace(outer);
            // The grab areas come last, over the panes' content on both sides of each edge.
            let row = div().flex().flex_row().flex_1().min_h_0().children(panes);
            // Content held wide while a sidebar slides runs past the row's far edge.
            let row = if self.overhangs(&node.children) { row.overflow_hidden() } else { row };
            let row = if grabs.is_empty() { row } else { row.relative().children(grabs) };
            let row = self.beside_phone_bar(row.into_any_element());
            div().size_full().flex().flex_col().children(bars).children(row).into_any_element()
        } else if is::<Pane>(kind) {
            let p = props::<PaneProps>(node)?;
            let fluent = theme.preset == nd_theme::Preset::Fluent;
            // Once it has slid shut: hiding it slides it away as any sidebar, and only then does
            // the leading edge take over.
            if p.role == PaneRole::Sidebar
                && p.collapsed
                && p.edge_reveal
                && self.pane_slide(id, false, &theme).is_none()
            {
                return Some(self.revealed_sidebar(id, node, p, window, cx));
            }
            if p.role == PaneRole::Sidebar
                && !p.collapsed
                && node.parent.is_some_and(|s| self.backend.narrow_sidebars.borrow().contains(&s))
            {
                return Some(self.overlaid_sidebar(id, node, p, window, cx));
            }
            if p.role == PaneRole::Content && self.stack_root_shown(node) {
                self.forget_bounds(node);
                return Some(div().into_any_element());
            }
            // Hidden by the toolbar toggle: WinUI's navigation pane folds to an icon rail,
            // elsewhere the sidebar goes.
            let rail = p.role == PaneRole::Sidebar && self.sidebar_hidden(node);
            let gone = p.role != PaneRole::Content && (p.collapsed || (rail && !fluent));
            if p.role == PaneRole::Sidebar && !p.collapsed && p.edge_reveal {
                self.dock_floated(id);
            }
            let slide = (p.role != PaneRole::Content).then(|| self.pane_slide(id, !gone, &theme)).flatten();
            if gone && slide.is_none() {
                // Its subtree stays in the tree, undrawn: bounds from when it showed would make
                // it look on screen to hit tests and automation.
                self.forget_bounds(node);
                return Some(div().into_any_element());
            }
            let rail = rail && !gone;
            let pane = styled(&p.style);
            let pane = match self.dragged_width(id, p) {
                Some(width) if !rail => pane.w(px(width)),
                _ => pane,
            };
            let pane = if rail { pane.w(px(48.)).min_w(px(48.)).flex_none() } else { pane };
            let adwaita = theme.preset == nd_theme::Preset::Adwaita;
            let sidebar = match self.inactive(id, window) {
                share if !adwaita || p.role == PaneRole::Content || share <= 0. => theme.surface.sidebar,
                share if share >= 1. => theme.sidebar_backdrop(),
                share => nd_theme::color::mix(theme.surface.sidebar, theme.sidebar_backdrop(), share),
            };
            // Over an OS backdrop (Mica) a see-through sidebar is the bare material, one surface
            // with the title row, and the content beside it sits on an opaque layer whose leading
            // corner takes the window's radius, as Windows' own apps lay it out.
            let clear_sidebar = self.backdrop_shows(theme.materials.sidebar);
            // The divider is drawn over the pane's edge rather than as a border, so the pane's
            // content is as wide as its width, as beside NSSplitView's divider.
            let divider = || div().absolute().top_0().bottom_0().w(px(1.)).bg(look.border);
            let (pane, fill, edge) = match p.role {
                PaneRole::Sidebar | PaneRole::Inspector if clear_sidebar => (pane, None, None),
                PaneRole::Sidebar => {
                    // None while it slides: drawn frames behind a native page that moves with
                    // it, the line would trail the page across the sidebar's ground.
                    let edge = (!p.sidebar_ground && slide.is_none()).then(|| divider().right_0());
                    (pane.relative().bg(sidebar), Some(sidebar), edge)
                }
                PaneRole::Inspector => (pane.relative().bg(sidebar), Some(sidebar), Some(divider().left_0())),
                PaneRole::Content if clear_sidebar && self.beside_sidebar(node) => {
                    // NavigationView's content grid: CardStrokeColorDefault on its top and
                    // leading edges (NavigationViewContentGridBorderThickness 1,1,0,0).
                    let layer = pane
                        .bg(theme.surface.layer)
                        .rounded_tl(theme.radius.lg)
                        .when(fluent, |p| p.border_t_1().border_l_1().border_color(card_stroke(&theme)));
                    (layer, Some(theme.surface.layer), None)
                }
                PaneRole::Content if p.sidebar_ground => (pane.bg(sidebar), Some(sidebar), None),
                PaneRole::Content | PaneRole::Overlay => (pane, None, None),
            };
            let pane = match (p.role == PaneRole::Content).then(|| self.overhang(id, node)).flatten() {
                Some(overhang) => {
                    window.request_animation_frame();
                    crate::occlusion::slide(window, sidebar);
                    pane.mr(px(-overhang))
                }
                None => pane,
            };
            let header = self.take_pane_header(node, p.role);
            let pane = self.painted(id, fill, None, "pane", || match header {
                // The pane's own header bar over its body, as in libadwaita's split views; the
                // body keeps the pane's column so a full-height child fills what is left.
                Some(header) => pane
                    .child(header)
                    .child(
                        div().flex_1().min_h_0().w_full().flex().flex_col().relative().children(children(window, cx)),
                    )
                    .children(edge)
                    .into_any_element(),
                None => pane.children(children(window, cx)).children(edge).into_any_element(),
            });
            let floated = self.backend.pane_slides.borrow().get(&id).is_some_and(|s| s.floated);
            match slide {
                // Whole, over the content, while the slot under it opens.
                Some((shown, width)) if floated => {
                    window.request_animation_frame();
                    let panel = div().absolute().top_0().left_0().h_full().w(px(width)).flex().occlude().child(pane);
                    div()
                        .relative()
                        .flex_none()
                        .h_full()
                        .w(px((width * shown).round()))
                        .child(gpui::deferred(panel).with_priority(1))
                        .into_any_element()
                }
                // Clipped to the share of its width shown, the pane held at full width against
                // the edge that meets the content, so it slides in from the window's edge.
                Some((shown, width)) => {
                    window.request_animation_frame();
                    let held = div().flex_none().h_full().w(px(width)).flex().child(pane);
                    div()
                        .flex_none()
                        .h_full()
                        .w(px((width * shown).round()))
                        .overflow_hidden()
                        .flex()
                        .when(p.role == PaneRole::Sidebar, |d| d.justify_end())
                        .child(held)
                        .into_any_element()
                }
                None => pane,
            }
        } else if is::<Toolbar>(kind) || is::<Titlebar>(kind) {
            let preset = theme.preset;
            let search = self.toolbar_search(node);
            // WinUI's TitleBar takes a search box as its content, centred and stretched (the
            // Gallery's AutoSuggestBox); libadwaita's header bar shows a toggle for it instead
            // and the search bar under the header (`search_bar`).
            let fill = search.filter(|_| preset == nd_theme::Preset::Fluent);
            self.fill_field.set(fill.map(|(_, field, _)| field));
            let mut items = children(window, cx);
            self.fill_field.set(None);
            // A centred item (Messages' conversation) sits at the middle of its row.
            let mut centered = node
                .children
                .iter()
                .position(|c| {
                    self.nodes
                        .get(c)
                        .and_then(|n| n.props.downcast_ref::<ToolbarItemProps>())
                        .is_some_and(|p| p.centered)
                })
                .map(|c| (c, Center::Item));
            if centered.is_none()
                && let Some((at, _, min)) = fill
            {
                centered = Some((at, Center::Search { min }));
            }
            let over_sidebar = self.over_sidebar(node);
            let tabbed = self.group_tabs(node, &mut items, &mut centered, window.viewport_size().width.as_f32());
            // libadwaita's view switcher takes the title's place in the header bar, and a macOS
            // preferences toolbar shows its tabs where the title would be. A WinUI title bar
            // keeps its caption at the leading edge, ahead of the tabs and set apart from them,
            // and a phone look's top bar keeps its title over tabs it moved out of the row.
            let keeps_title = preset == nd_theme::Preset::Fluent || crate::forms::look::is_phone(preset);
            let title = if tabbed && !keeps_title { None } else { self.toolbar_title(id, node) };
            if let Some((at, title)) = title {
                // libadwaita centres the title widget between the start and end widgets; the
                // start ones run up to the first flexible space.
                let adwaita = preset == nd_theme::Preset::Adwaita && centered.is_none();
                let at = if adwaita {
                    let system = |c: &NodeId| {
                        self.nodes.get(c).and_then(|n| n.props.downcast_ref::<SystemItemProps>()).map(|p| p.item)
                    };
                    node.children[at..]
                        .iter()
                        .position(|c| system(c) == Some(SystemItem::FlexibleSpace))
                        .map_or(items.len(), |p| at + p)
                } else {
                    at
                };
                if let Some((c, _)) = centered.as_mut()
                    && at <= *c
                {
                    *c += 1;
                }
                if adwaita {
                    centered = Some((at, Center::Title));
                }
                items.insert(at, title);
            }
            let bar = search
                .filter(|_| preset == nd_theme::Preset::Adwaita)
                .and_then(|(_, field, _)| self.search_bar(field, window, cx));
            let with_bar = |header: AnyElement, bar: Option<AnyElement>| match bar {
                Some(bar) => div().w_full().flex_none().flex().flex_col().child(header).child(bar).into_any_element(),
                None => header,
            };
            if self.split.borrow().as_ref().is_some_and(|s| node.parent == Some(s.scaffold)) {
                // Split over the panes: what sits over the sidebar heads the sidebar, the title
                // and the rest head the content. The bar itself takes no room.
                let rest = items.split_off(over_sidebar);
                let centered = centered.and_then(|(c, k)| Some((c.checked_sub(over_sidebar)?, k)));
                let mut split = self.split.borrow_mut();
                let split = split.as_mut().expect("split headers");
                let (sidebar, content, inspector) = split.insets(self.insets);
                // A sidebar header with no item and no window controls over it would be an
                // empty band (a tiling compositor draws no controls): the sidebar runs to the top.
                let holds = node.children[..over_sidebar].iter().filter_map(|c| self.nodes.get(c)).any(|n| {
                    is_kind::<ToolbarItem>(n)
                        || props::<SystemItemProps>(n)
                            .is_some_and(|p| matches!(p.item, SystemItem::ToggleSidebar | SystemItem::ToggleInspector))
                });
                split.sidebar = (holds || sidebar.leading > 0. || sidebar.trailing > 0.).then(|| {
                    self.title_row(
                        id,
                        ElementId::NamedInteger("sidebar".into(), id.0),
                        node,
                        items,
                        None,
                        sidebar,
                        window,
                    )
                });
                let header = self.title_row(id, ElementId::Integer(id.0), node, rest, centered, content, window);
                // A search over the sidebar opens its bar under the sidebar's header, as a
                // conversation list's search does in Fractal and Polari.
                let (sidebar_bar, bar) = match search {
                    Some((at, _, _)) if at < over_sidebar => (bar, None),
                    _ => (None, bar),
                };
                if let Some(head) = split.sidebar.take() {
                    split.sidebar = Some(with_bar(head, sidebar_bar));
                }
                split.content = Some(with_bar(header, bar));
                // Nothing goes over the inspector but the window's end controls: with none
                // there (a tiling compositor), the inspector runs to the top.
                if let Some(insets) = inspector.filter(|i| i.trailing > 0.) {
                    split.inspector = Some(self.title_row(
                        id,
                        ElementId::NamedInteger("inspector".into(), id.0),
                        node,
                        Vec::new(),
                        None,
                        insets,
                        window,
                    ));
                }
                return Some(div().into_any_element());
            }
            let header = self.title_row(id, ElementId::Integer(id.0), node, items, centered, self.insets, window);
            with_bar(header, bar)
        } else if is::<ToolbarItem>(kind)
            && theme.preset == nd_theme::Preset::Adwaita
            && !props::<ToolbarItemProps>(node).is_some_and(|p| p.persistent)
            && let Some((field, _)) = self.search_field_in(node)
        {
            self.search_toggle(id, field, window)
        } else if is::<ToolbarItem>(kind) {
            let fills = self.fill_field.get().is_some_and(|f| node.children.contains(&f));
            let flexible = props::<ToolbarItemProps>(node).is_some_and(|p| p.flexible);
            // The item occludes the title row under it, so a press on it is never a window drag
            // (on Windows, never the caption). That also hides it from the window root's pointer
            // listeners, which GPUI only calls where the root is hovered: the item hands its own
            // presses to the gesture router, so a tap on what it holds (Messages' conversation)
            // still fires.
            let (backend, wake, window_id) = (self.backend.clone(), self.wake.clone(), self.window_id);
            let (b2, w2, b3, w3) = (backend.clone(), wake.clone(), backend.clone(), wake.clone());
            let at = |p: gpui::Point<gpui::Pixels>| nd_core::Point { x: p.x.as_f32(), y: p.y.as_f32() };
            div()
                .flex()
                .when(fills, |d| d.w_full())
                .when(flexible, |d| d.flex_1().min_w_0())
                .occlude()
                .capture_any_mouse_down(move |e, window, cx| {
                    if e.button == MouseButton::Left {
                        let (p, m) = (at(e.position), crate::gestures::key_modifiers(&e.modifiers));
                        backend.gesture_input(window_id, window, cx, &wake, |g, tree| {
                            g.pointer(window_id, nd_gesture::PointerPhase::Down, p, m, tree)
                        });
                    }
                })
                .capture_any_mouse_up(move |e, window, cx| {
                    if e.button == MouseButton::Left {
                        let (p, m) = (at(e.position), crate::gestures::key_modifiers(&e.modifiers));
                        b2.gesture_input(window_id, window, cx, &w2, |g, tree| {
                            g.pointer(window_id, nd_gesture::PointerPhase::Up, p, m, tree)
                        });
                    }
                })
                .on_mouse_move(move |e, window, cx| {
                    if e.pressed_button == Some(MouseButton::Left) {
                        let (p, m) = (at(e.position), crate::gestures::key_modifiers(&e.modifiers));
                        b3.gesture_input(window_id, window, cx, &w3, |g, tree| {
                            g.pointer(window_id, nd_gesture::PointerPhase::Move, p, m, tree)
                        });
                    }
                })
                .children(children(window, cx))
                .into_any_element()
        } else if is::<ToolbarSystemItem>(kind) {
            match props::<SystemItemProps>(node)?.item {
                SystemItem::ToggleSidebar => self.sidebar_toggle(id, node, &theme),
                SystemItem::FlexibleSpace => div().flex_1().into_any_element(),
                SystemItem::Space => div().w(px(8.)).into_any_element(),
                _ => div().into_any_element(),
            }
        } else if is::<ToolbarTab>(kind) {
            let p = props::<ToolbarTabProps>(node)?;
            self.toolbar_tab(id, node, p)?
        } else if is::<TitlebarInset>(kind) {
            div().into_any_element()
        } else if is::<Glass>(kind) {
            let p = props::<GlassProps>(node)?;
            let b = glass_backdrop(p.variant, p.tint, nd_theme::color::is_dark(look.background), look.control);
            let glass = nd_gpui::backdrop::apply(styled(&p.style), b).text_color(ink).when(
                p.variant == GlassVariant::Regular,
                |g| {
                    g.shadow(vec![gpui::BoxShadow {
                        color: gpui::black().opacity(0.1),
                        offset: gpui::point(px(0.), px(3.)),
                        blur_radius: px(12.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                },
            );
            self.painted(id, Some(b.fallback), None, "glass", || {
                glass.children(children(window, cx)).into_any_element()
            })
        } else if is::<GlassGroup>(kind) {
            div().flex().children(children(window, cx)).into_any_element()
        } else if is::<SeparatorKind>(kind) {
            let p = props::<SeparatorProps>(node)?;
            self.painted(id, Some(look.border), None, "separator", || ());
            let line = div().bg(look.border);
            if p.vertical { line.w(px(1.)).h_full() } else { line.h(px(1.)).w_full() }.into_any_element()
        } else if is::<Form>(kind) {
            // The form scrolls itself, like AppKit's: rows past its height scroll under it rather
            // than drawing over what follows. Its title scrolls with the rows unless pinned.
            let s = &theme.spacing;
            let p = props::<FormProps>(node).cloned().unwrap_or_default();
            let title = p.title.map(|t| {
                // WinUI sets a page's title in TitleLarge (28 px semibold); elsewhere the title style.
                let size = if theme.preset == nd_theme::Preset::Fluent {
                    theme.type_scale.large_title
                } else {
                    theme.type_scale.title
                };
                self.text_run(id, &t, Run::sized(size.as_f32()).weight(FontWeight::SEMIBOLD), None, None);
                div().flex_none().text_size(size).font_weight(FontWeight::SEMIBOLD).child(t)
            });
            let rows = div().id(ElementId::Integer(id.0)).overflow_y_scroll().flex().flex_col().gap(s.xl).p(s.md);
            match (title, p.title_pinned) {
                (Some(title), true) => {
                    let rows = rows.children(children(window, cx));
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(title.px(s.md).pt(s.md))
                        .child(self.scrolled(id, rows, crate::scrollbar::Fit::Flex, window))
                        .into_any_element()
                }
                (title, _) => {
                    let rows = rows.children(title).children(children(window, cx));
                    self.scrolled(id, rows, crate::scrollbar::Fit::Fill, window)
                }
            }
        } else if is::<FormSection>(kind) {
            let p = props::<FormSectionProps>(node)?;
            let s = &theme.spacing;
            let secondary = theme.text.secondary;
            let title = p.title.clone().map(|t| {
                self.text_run(id, &t, Run::BODY.weight(FontWeight::SEMIBOLD), Some(secondary), None);
                div().mb(s.md).font_weight(FontWeight::SEMIBOLD).text_color(secondary).child(t)
            });
            // WinUI draws a card's stroke outside its fill, over the layer under it.
            let edge = if theme.preset == nd_theme::Preset::Fluent {
                nd_theme::color::over(card_stroke(&theme), theme.surface.layer)
            } else {
                look.border
            };
            // iOS 26's inset grouped sections and Material 3 Expressive's list groups have no
            // outline.
            let outlined = !matches!(theme.preset, nd_theme::Preset::Ios | nd_theme::Preset::Material);
            let rows = self.painted(id, Some(look.control), None, "form section", || {
                div()
                    .flex()
                    .flex_col()
                    .rounded(theme.radius.lg)
                    .when(outlined, |d| d.border_1().border_color(edge))
                    .bg(look.control)
                    .children(children(window, cx))
            });
            let footer = p.footer.clone().map(|t| {
                self.text_run(id, &t, Run::sized(14.), Some(secondary), None);
                div().mt(s.sm).text_sm().text_color(secondary).child(t)
            });
            div().flex().flex_col().flex_none().children(title).child(rows).children(footer).into_any_element()
        } else if is::<FormRow>(kind) {
            let p = props::<FormRowProps>(node)?;
            // A phone look's rows set their label at the controls' size beside them (iOS's 17 pt
            // body, Material's Body Large) over a smaller supporting line.
            let phone = crate::forms::look::is_phone(theme.preset);
            let (label_size, help_size) = if phone {
                let look = crate::forms::FormLook::of(&theme);
                (Some(look.text_size), if theme.preset == nd_theme::Preset::Ios { 15. } else { 14. })
            } else {
                (None, 14.)
            };
            let label_run = label_size.map_or(Run::BODY, |s| Run::sized(s.as_f32()));
            let label = self.text_run(id, &p.label, label_run, None, None);
            let help = p.help.clone().map(|h| {
                let color = self.text_run(id, &h, Run::sized(help_size), Some(theme.text.secondary), None);
                let help = div().text_color(color).child(h);
                if phone { help.text_size(px(help_size)) } else { help.text_sm() }
            });
            let s = &theme.spacing;
            // The text column may shrink below its unwrapped width, so help wraps and leaves the
            // control its room.
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(s.md)
                .min_h(theme.control.row)
                .px(s.md)
                .py(s.sm)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div().text_color(label).when_some(label_size, |d, s| d.text_size(s)).child(p.label.clone()),
                        )
                        .children(help),
                )
                .children(children(window, cx))
                .into_any_element()
        } else {
            return None;
        };
        Some(element)
    }
}

impl Build<'_> {
    /// A view holding a toolbar outside a scaffold (a settings window's tabs over its body), as
    /// a column: the title row on top, then a body with the view's own layout and padding in
    /// the height the row leaves. On AppKit the toolbar takes no part in the content's layout,
    /// so a `size_full` sibling fits the window; drawn in the view's flow, it would run past
    /// the window's bottom by the row's height. `Err` hands the children back unchanged.
    pub(crate) fn headed_by_toolbar(
        &self,
        node: &Node,
        props: &nd_ui::DivProps,
        children: Vec<AnyElement>,
    ) -> Result<(nd_ui::DivProps, Vec<AnyElement>), Vec<AnyElement>> {
        let bars: Vec<bool> = node.children.iter().map(|c| self.nodes.get(c).is_some_and(is_kind::<Toolbar>)).collect();
        // A view nd scrolls shifts its own children, which a body between them would break.
        if !bars.contains(&true) || bars.len() != children.len() || props.gestures.scroll.any() {
            return Err(children);
        }
        let mut column = Vec::new();
        let mut rest = Vec::new();
        for (child, bar) in children.into_iter().zip(bars) {
            if bar { column.push(child) } else { rest.push(child) }
        }
        let own = &props.style;
        let mut body = div().flex_1().min_h_0().w_full();
        let style = body.style();
        style.display = own.display;
        style.flex_direction = own.flex_direction;
        style.flex_wrap = own.flex_wrap;
        style.align_items = own.align_items;
        style.align_content = own.align_content;
        style.justify_content = own.justify_content;
        style.gap = own.gap.clone();
        style.padding = own.padding.clone();
        let body = body.children(rest).into_any_element();
        column.extend(self.beside_phone_bar(body));
        let mut headed = props.clone();
        let style = &mut headed.style;
        style.display = Some(gpui::Display::Flex);
        style.flex_direction = Some(gpui::FlexDirection::Column);
        style.flex_wrap = None;
        style.align_items = None;
        style.align_content = None;
        style.justify_content = None;
        style.gap = Default::default();
        style.padding = Default::default();
        Ok((headed, column))
    }

    /// `body` with the tabs a phone look took out of the toolbar built just before it: the
    /// navigation bar or tab bar under it, or the rail beside it.
    fn beside_phone_bar(&self, body: AnyElement) -> Vec<AnyElement> {
        match self.phone_bar.take() {
            None => vec![body],
            Some((crate::forms::look::PhoneTabs::Rail, rail)) => vec![
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(rail)
                    .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(body))
                    .into_any_element(),
            ],
            Some((_, bar)) => vec![body, bar],
        }
    }

    /// Marks `scaffold` narrow while its window leaves the content less than [`NARROW_CONTENT`]
    /// beside the sidebar among `panes` at its narrowest. Folding and unfolding is immediate, as at a libadwaita
    /// breakpoint; widening past it drops an overlaid sidebar back into the row.
    fn fold_narrow_sidebar(&self, scaffold: NodeId, panes: &[NodeId], window: &gpui::Window, cx: &mut gpui::App) {
        let sidebar = panes.iter().find_map(|c| {
            let p = self.nodes.get(c).and_then(|n| props::<PaneProps>(n))?;
            (p.role == PaneRole::Sidebar).then_some((*c, p))
        });
        // The breakpoint is the window's width, as libadwaita's are: against the narrowest the
        // sidebar goes, so dragging it wider never folds it.
        // A phone look's compact window never holds the sidebar beside the content.
        let width = window.viewport_size().width.as_f32();
        let preset = self.theme().preset;
        let compact = crate::forms::look::is_phone(preset)
            && crate::forms::look::SizeClass::of(width) == crate::forms::look::SizeClass::Compact;
        let narrow =
            sidebar.is_some_and(|(_, p)| compact || width < p.min_width.unwrap_or(PANE_MIN_WIDTH) + NARROW_CONTENT);
        let was = self.backend.narrow_sidebars.borrow().contains(&scaffold);
        if narrow == was {
            return;
        }
        if narrow {
            self.backend.narrow_sidebars.borrow_mut().insert(scaffold);
            // iOS's compact split view collapses to a navigation stack rooted at the sidebar.
            if preset == nd_theme::Preset::Ios {
                self.backend.overlaid_sidebars.borrow_mut().insert(scaffold);
            }
        } else {
            self.backend.narrow_sidebars.borrow_mut().remove(&scaffold);
            self.backend.overlaid_sidebars.borrow_mut().remove(&scaffold);
        }
        if let Some((pane, _)) = sidebar {
            self.backend.pane_slides.borrow_mut().remove(&pane);
            // Folded out of the row is collapsed, as AppKit's split view reports a sidebar it
            // collapses on a window resize.
            self.backend.state.borrow().events.emitter(pane).emit(PaneCollapsed { collapsed: narrow });
            (self.wake)(cx);
        }
    }

    /// The sidebar of a narrow scaffold: nothing in the row, and while its toggle has it open,
    /// a panel over the content's leading edge that slides in and out. A press on the content
    /// beside it closes it, as libadwaita's overlay split view does.
    fn overlaid_sidebar(
        &self,
        id: NodeId,
        node: &Node,
        p: &PaneProps,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let Some(scaffold) = node.parent else { return div().into_any_element() };
        let open = self.backend.overlaid_sidebars.borrow().contains(&scaffold);
        let theme = self.theme();
        if theme.preset == nd_theme::Preset::Ios {
            // The stack's root: the sidebar in the whole row until a row pushes the content.
            if !open {
                self.forget_bounds(node);
                return div().into_any_element();
            }
            let content = node.children.iter().map(|c| self.node(*c, window, cx)).collect::<Vec<_>>();
            return self.painted(id, Some(theme.surface.sidebar), None, "pane", || {
                styled(&p.style)
                    .flex_1()
                    .w_full()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(theme.surface.sidebar)
                    .children(content)
                    .into_any_element()
            });
        }
        let shown = match self.pane_slide(id, open, &theme) {
            Some((shown, _)) => {
                window.request_animation_frame();
                shown
            }
            None if open => 1.,
            None => 0.,
        };
        let slot = div().relative().flex_none().w(px(0.)).h_full();
        if shown <= 0. {
            self.forget_bounds(node);
            return slot.into_any_element();
        }
        let viewport = window.viewport_size();
        let material = theme.preset == nd_theme::Preset::Material;
        // Material's modal navigation drawer (md.comp.navigation-drawer.modal): up to 360 dp,
        // leaving 56 dp of the window beside it, on surfaceContainerLow with the large corner at
        // its trailing end, over a scrim of 32%.
        let width = if material {
            (viewport.width.as_f32() - 56.).min(360.)
        } else {
            self.dragged_width(id, p).or(p.width).or(p.min_width).unwrap_or(220.)
        };
        let look = self.look();
        let content = node.children.iter().map(|c| self.node(*c, window, cx)).collect::<Vec<_>>();
        let panel = styled(&p.style)
            .id(ElementId::NamedInteger("nd-overlaid-sidebar".into(), id.0))
            .absolute()
            .top_0()
            .left(px((shown - 1.) * width))
            .h_full()
            .w(px(width))
            .flex()
            .flex_col();
        let panel = if material {
            panel.pt(theme.spacing.md).bg(theme.surface.raised).rounded_r(px(16.))
        } else {
            panel.bg(theme.surface.sidebar).border_r_1().border_color(look.border).shadow(vec![gpui::BoxShadow {
                color: gpui::black().opacity(0.12 * shown),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(12.),
                spread_radius: px(0.),
                inset: false,
            }])
        };
        let panel = panel.occlude().children(content);
        let (overlaid, wake) = (self.backend.overlaid_sidebars.clone(), self.wake.clone());
        let catcher = div()
            .id(ElementId::NamedInteger("nd-overlaid-sidebar-dismiss".into(), id.0))
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w(viewport.width)
            .when(material, |c| c.bg(gpui::black().opacity(0.32 * shown)))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                overlaid.borrow_mut().remove(&scaffold);
                cx.stop_propagation();
                wake(cx);
                window.refresh();
            });
        // Material's drawer covers the whole window, its top app bar included.
        let layer = div().absolute().left_0();
        let layer =
            if material { layer.top(px(-self.title_bottom.get())).h(viewport.height) } else { layer.top_0().h_full() };
        let layer = layer.when(open, |l| l.child(catcher)).child(panel);
        slot.child(gpui::deferred(layer).with_priority(1)).into_any_element()
    }

    /// A collapsed `edge_reveal()` sidebar: a strip along the leading edge that slides the
    /// sidebar in as a floating panel over the content while the pointer is on it or the panel.
    /// Takes no room in the row; both paint above the panes after it.
    fn revealed_sidebar(
        &self,
        id: NodeId,
        node: &Node,
        p: &PaneProps,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        use crate::reveal::{INSET, RADIUS};
        let now = nd_core::time::Instant::now();
        let emit = self.backend.state.borrow().events.emitter(id);
        let wake = self.wake.clone();
        let (progress, moving, shown) = {
            let mut reveals = self.backend.reveals.borrow_mut();
            let reveal = reveals.entry(id).or_default();
            let pointer = window.mouse_position();
            if reveal.settle(now, nd_core::Point { x: pointer.x.as_f32(), y: pointer.y.as_f32() }) {
                emit.emit(SidebarRevealed { revealed: false });
                wake(cx);
            }
            (reveal.progress(now), reveal.moving(now), reveal.shown())
        };
        if moving {
            window.request_animation_frame();
        }
        let (reveals, edge_emit, edge_wake) = (self.backend.reveals.clone(), emit.clone(), wake.clone());
        let edge = div()
            .id(ElementId::NamedInteger("nd-reveal-edge".into(), id.0))
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w(px(REVEAL_EDGE))
            .on_hover(move |inside: &bool, window, cx| {
                let now = nd_core::time::Instant::now();
                let mut reveals = reveals.borrow_mut();
                let reveal = reveals.entry(id).or_default();
                // Off the strip without reaching the panel hides it as leaving the panel does.
                if !*inside {
                    reveal.pointer_left(Some(now));
                } else if reveal.set(true, now) {
                    edge_emit.emit(SidebarRevealed { revealed: true });
                    edge_wake(cx);
                }
                window.refresh();
            });
        // A grab, so a page's native surface under the strip gives it the pointer.
        let edge = crate::occlusion::Occluding::grab(edge);
        let mut slot = div().relative().flex_none().w(px(0.)).h_full().child(gpui::deferred(edge));
        if progress > 0. || shown {
            let width = p.width.unwrap_or(240.).max(p.min_width.unwrap_or(0.));
            let reduce = cx.reduce_motion();
            let x = if reduce { INSET } else { INSET + (progress - 1.) * (width + INSET) };
            let theme = self.theme();
            let (reveals, painted) = (self.backend.reveals.clone(), self.backend.reveals.clone());
            let content = styled(&p.style)
                .size_full()
                .children(node.children.iter().map(|c| self.node(*c, window, cx)).collect::<Vec<_>>());
            let panel = div()
                .id(ElementId::NamedInteger("nd-reveal-panel".into(), id.0))
                .absolute()
                .top(px(INSET))
                .bottom(px(INSET))
                .left(px(x))
                .w(px(width))
                .rounded(px(RADIUS))
                .overflow_hidden()
                .bg(theme.surface.sidebar)
                .border_1()
                .border_color(self.look().border)
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::black().opacity(0.28),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(18.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .opacity(if reduce { progress } else { 1. })
                .occlude()
                .on_hover(move |inside: &bool, window, _| {
                    let left = (!*inside).then(nd_core::time::Instant::now);
                    reveals.borrow_mut().entry(id).or_default().pointer_left(left);
                    window.refresh();
                })
                .child(content)
                .child(
                    gpui::canvas(
                        move |b, _, _| {
                            let area = nd_core::Rect::new(
                                b.origin.x.as_f32(),
                                b.origin.y.as_f32(),
                                b.size.width.as_f32(),
                                b.size.height.as_f32(),
                            );
                            painted.borrow_mut().entry(id).or_default().area = Some(area);
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                );
            slot = slot.child(gpui::deferred(panel).with_priority(1));
        } else {
            self.forget_bounds(node);
        }
        slot.into_any_element()
    }

    /// Whether a surface of `material` shows the window's OS backdrop (Mica) through.
    fn backdrop_shows(&self, material: Material) -> bool {
        material != Material::Opaque && self.hooks.backdrop(self.window_id)
    }

    /// Whether `content` sits under the root of iOS's navigation stack, which shows the sidebar
    /// in its place until a row pushes it.
    fn stack_root_shown(&self, content: &Node) -> bool {
        self.theme().preset == nd_theme::Preset::Ios
            && content.parent.is_some_and(|s| {
                self.backend.narrow_sidebars.borrow().contains(&s)
                    && self.backend.overlaid_sidebars.borrow().contains(&s)
            })
    }

    /// Whether a pane has an open sidebar beside it in its scaffold.
    fn beside_sidebar(&self, node: &Node) -> bool {
        let Some(parent) = node.parent.and_then(|p| self.nodes.get(&p)) else { return false };
        let rails = self.theme().preset == nd_theme::Preset::Fluent;
        parent.children.iter().filter_map(|c| self.nodes.get(c)).any(|n| {
            props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Sidebar && !p.collapsed)
                && (rails || !self.sidebar_hidden(n))
        })
    }

    /// The narrow scaffold whose sidebar `node` sits in: picking a row there takes the overlaid
    /// sidebar away to show what it picked, as libadwaita apps close theirs.
    pub(crate) fn narrow_scaffold_of(&self, node: &Node) -> Option<NodeId> {
        let mut at = node.parent;
        while let Some(id) = at {
            let n = self.nodes.get(&id)?;
            if props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Sidebar) {
                return n.parent.filter(|s| self.backend.narrow_sidebars.borrow().contains(s));
            }
            at = n.parent;
        }
        None
    }

    /// Whether `node` sits in a sidebar the toolbar toggle folded to a rail, which only WinUI
    /// has: elsewhere a hidden sidebar slides away in full, and a narrow scaffold's sidebar
    /// draws in full over the content.
    pub(crate) fn in_hidden_sidebar(&self, node: &Node) -> bool {
        if self.theme().preset != nd_theme::Preset::Fluent {
            return false;
        }
        let mut at = node.parent;
        while let Some(id) = at {
            let Some(n) = self.nodes.get(&id) else { return false };
            if props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Sidebar) {
                let narrow = n.parent.is_some_and(|s| self.backend.narrow_sidebars.borrow().contains(&s));
                return !narrow && self.sidebar_hidden(n);
            }
            at = n.parent;
        }
        false
    }

    /// While the pane slides open or shut, the share of it shown and its width. `None` once it
    /// rests, and on the first draw: a pane the window opens with is simply there.
    fn pane_slide(&self, id: NodeId, open: bool, theme: &nd_theme::Theme) -> Option<(f32, f32)> {
        let now = nd_core::time::Instant::now();
        let mut slides = self.backend.pane_slides.borrow_mut();
        let slide = slides.entry(id).or_insert(PaneSlide {
            open,
            from: if open { 1. } else { 0. },
            since: now,
            width: None,
            drawn: None,
            floated: false,
        });
        let duration = theme.motion.normal.as_secs_f32();
        let reduce = self.backend.platform_reduce_motion() == Some(true);
        if slide.open != open {
            slide.from = if reduce { slide.target() } else { slide.shown(now, duration) };
            (slide.open, slide.since, slide.floated) = (open, now, false);
        }
        if reduce {
            slide.from = slide.target();
        }
        let shown = slide.shown(now, duration);
        slide.drawn = None;
        if shown == slide.target() {
            // At rest open, the tracked bounds are the pane's own (sliding, they are the clip's).
            if open && let Some(b) = self.backend.bounds(id).filter(|b| b.size.width > 0.) {
                slide.width = Some(b.size.width);
            }
            return None;
        }
        let width = slide.width.or(self.nodes.get(&id).and_then(|n| props::<PaneProps>(n)).and_then(|p| p.width))?;
        slide.drawn = Some((width * shown).round());
        Some((shown, width))
    }

    /// While a sidebar beside `content` slides, how far the content runs past its far edge: it
    /// keeps the width it has with the sidebar shut and its near edge follows the sidebar, so a
    /// page in it is laid out once per slide rather than on every frame, and never shows a strip
    /// it has not painted yet (Arc's and Safari's sidebars). Not beside an open inspector, which
    /// the overhang would run under; an overlay pane lies over the row and does not count.
    fn overhang(&self, id: NodeId, content: &Node) -> Option<f32> {
        let row = &self.nodes.get(&content.parent?)?.children;
        let at = row.iter().position(|c| *c == id)?;
        let pane = |c: &NodeId| self.nodes.get(c).and_then(|n| props::<PaneProps>(n));
        if row[at + 1..].iter().filter_map(pane).any(|p| p.role == PaneRole::Inspector && !p.collapsed) {
            return None;
        }
        let slides = self.backend.pane_slides.borrow();
        let overhang: f32 = row[..at]
            .iter()
            .filter(|c| pane(c).is_some_and(|p| p.role == PaneRole::Sidebar))
            .filter_map(|c| slides.get(c)?.drawn)
            .sum();
        (overhang > 0.).then_some(overhang)
    }

    /// Whether the content among `panes` overhangs a sliding sidebar ([`Self::overhang`]).
    fn overhangs(&self, panes: &[NodeId]) -> bool {
        panes.iter().any(|c| {
            self.nodes.get(c).is_some_and(|n| {
                props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Content) && self.overhang(*c, n).is_some()
            })
        })
    }

    /// An edge-reveal sidebar docking: from a floating panel that was in, it docks where it is
    /// and the content moves out to it, rather than the panel going and the sidebar sliding in.
    fn dock_floated(&self, id: NodeId) {
        let now = nd_core::time::Instant::now();
        let Some(reveal) = self.backend.reveals.borrow_mut().remove(&id) else { return };
        if reveal.progress(now) <= 0. {
            return;
        }
        let slide = PaneSlide { open: true, from: 0., since: now, width: None, drawn: None, floated: true };
        self.backend.pane_slides.borrow_mut().insert(id, slide);
        self.backend.state.borrow().events.emitter(id).emit(SidebarRevealed { revealed: false });
    }

    fn forget_bounds(&self, node: &Node) {
        for c in &node.children {
            self.backend.bounds.borrow_mut().remove(c);
            if let Some(n) = self.nodes.get(c) {
                self.forget_bounds(n);
            }
        }
    }

    /// Whether the drawn toolbar toggle hid the sidebar of the scaffold `pane` sits in, or the
    /// scaffold is too narrow for it beside the content.
    fn sidebar_hidden(&self, pane: &Node) -> bool {
        pane.parent.is_some_and(|scaffold| {
            self.backend.hidden_sidebars.borrow().contains(&scaffold)
                || self.backend.narrow_sidebars.borrow().contains(&scaffold)
        })
    }

    /// The toolbar's sidebar toggle: shows and hides its scaffold's sidebar, as AppKit's
    /// `toggleSidebar:` collapses the split view without the app's state changing.
    fn sidebar_toggle(&self, id: NodeId, node: &Node, theme: &nd_theme::Theme) -> AnyElement {
        let look = self.look();
        let scaffold = node.parent.and_then(|toolbar| self.nodes.get(&toolbar)).and_then(|toolbar| toolbar.parent);
        let hidden = self.backend.hidden_sidebars.clone();
        let (narrow, overlaid) = (self.backend.narrow_sidebars.clone(), self.backend.overlaid_sidebars.clone());
        if let Some(phone) = self.phone_sidebar_toggle(id, scaffold, theme) {
            return phone;
        }
        // WinUI's TitleBar pane toggle: 40 wide, 2 px clear of the 48 px bar's edges.
        let (width, height) = match theme.preset {
            nd_theme::Preset::Fluent => (px(40.), px(44.)),
            _ => (theme.control.regular, theme.control.regular),
        };
        div()
            .id(ElementId::Integer(id.0))
            .flex_none()
            .w(width)
            .h(height)
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius.md)
            .hover(move |s| s.bg(look.control_hover))
            .occlude()
            // The title row's own press starts a window move.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, _| {
                if let Some(scaffold) = scaffold {
                    toggle_sidebar(scaffold, &hidden, &narrow, &overlaid);
                }
                window.refresh();
            })
            .child(if theme.preset == nd_theme::Preset::Fluent {
                // GlobalNavigationButton, from Segoe Fluent Icons where Windows ships it.
                glyph(Glyph::of(Icon::Menu), px(16.), self.ink_text(), px(1.5))
            } else {
                glyph(Glyph::of(Icon::PanelLeft), px(16.), self.ink_text(), px(1.75)).into_any_element()
            })
            .into_any_element()
    }

    /// The sidebar toggle of a phone look. Material's top app bar leads with a menu icon button
    /// (md.comp.icon-button.standard: a 24 dp icon in a 48 dp target, a 40 dp state layer) that
    /// opens the drawer in a compact window. iOS's navigation bar shows no toggle at the stack's
    /// root and a back button, a 44 pt glass circle with the chevron, once a row pushed the
    /// content. `None` off the phone looks.
    fn phone_sidebar_toggle(
        &self,
        id: NodeId,
        scaffold: Option<NodeId>,
        theme: &nd_theme::Theme,
    ) -> Option<AnyElement> {
        let ink = self.ink_text();
        let toggle = |hidden: &Scaffolds, narrow: &Scaffolds, overlaid: &Scaffolds| {
            let (hidden, narrow, overlaid) = (hidden.clone(), narrow.clone(), overlaid.clone());
            move |_: &gpui::ClickEvent, window: &mut gpui::Window, _: &mut gpui::App| {
                if let Some(scaffold) = scaffold {
                    toggle_sidebar(scaffold, &hidden, &narrow, &overlaid);
                }
                window.refresh();
            }
        };
        let on_click =
            toggle(&self.backend.hidden_sidebars, &self.backend.narrow_sidebars, &self.backend.overlaid_sidebars);
        let button =
            div().id(ElementId::Integer(id.0)).flex_none().flex().items_center().justify_center().rounded_full();
        match theme.preset {
            nd_theme::Preset::Material => {
                let look = crate::forms::FormLook::of(theme);
                let (hover, pressed) = (look.fill_hover, look.fill_active);
                Some(
                    button
                        .size(px(48.))
                        .group("nd-phone-toggle")
                        .on_click(on_click)
                        .child(
                            div()
                                .id("nd-phone-toggle-layer")
                                .size(px(40.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .group_hover("nd-phone-toggle", move |s| s.bg(hover))
                                .group_active("nd-phone-toggle", move |s| s.bg(pressed))
                                .child(glyph(Glyph::of(Icon::Menu), px(24.), ink, px(1.75))),
                        )
                        .into_any_element(),
                )
            }
            nd_theme::Preset::Ios => {
                let narrow = scaffold.is_some_and(|s| self.backend.narrow_sidebars.borrow().contains(&s));
                let root = scaffold.is_some_and(|s| self.backend.overlaid_sidebars.borrow().contains(&s));
                if !narrow {
                    return None;
                }
                if root {
                    return Some(div().into_any_element());
                }
                let glass = glass_backdrop(GlassVariant::Regular, None, theme.is_dark(), theme.surface.raised);
                let button = nd_gpui::backdrop::apply(button.size(px(44.)), glass)
                    .role(gpui::Role::Button)
                    .aria_label("Back")
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::black().opacity(0.1),
                        offset: gpui::point(px(0.), px(3.)),
                        blur_radius: px(12.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .active(|s| s.opacity(0.6))
                    .on_click(on_click)
                    .child(glyph(Glyph::ChevronLeft, px(22.), ink, px(2.)));
                Some(button.into_any_element())
            }
            _ => None,
        }
    }

    /// A toolbar tab in the platform's own selector: libadwaita's view switcher button (icon and
    /// label on a flat toggle, checked at a 10% tint), WinUI's `SelectorBar` item (secondary
    /// text at rest, an accent pill under the selected one), a macOS preferences toolbar item
    /// (icon over label, the selected one on a rounded fill with its icon in the accent), and
    /// on plain GPUI the flat toggle.
    fn toolbar_tab(&self, id: NodeId, node: &Node, p: &ToolbarTabProps) -> Option<AnyElement> {
        let toolbar = node.parent?;
        let selected = self.nodes.get(&toolbar).and_then(props::<ToolbarProps>).and_then(|t| t.selected_tab.as_ref())
            == Some(&p.id);
        let theme = self.theme();
        let preset = theme.preset;
        let ink = self.ink_text();
        let secondary = theme.text.secondary;
        // `%button_basic_flat`, as the search toggle: 7% hovered, 16% pressed; checked 10%, 13%
        // hovered, 19% pressed.
        let tint = |share: f32| nd_theme::color::with_alpha(ink, ink.a * share);
        let fluent = preset == nd_theme::Preset::Fluent;
        let flat = fluent || crate::forms::look::is_phone(preset);
        let (rest, hover, active) = match (selected, flat) {
            (true, false) => (tint(0.10), tint(0.13), tint(0.19)),
            _ => (gpui::transparent_black(), tint(0.07), tint(0.16)),
        };
        let emit = self.backend.state.borrow().events.emitter(toolbar);
        let wake = self.wake.clone();
        let tab_id = p.id.clone();
        let tab = div()
            .id(ElementId::Integer(id.0))
            .role(gpui::Role::Tab)
            .aria_label(p.label.clone())
            .aria_selected(selected)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius.md)
            .bg(rest)
            // The phone looks draw their own pressed states.
            .when(!crate::forms::look::is_phone(preset), |t| {
                t.hover(move |s| s.bg(hover)).active(move |s| s.bg(active))
            })
            .occlude()
            .on_click(move |_, _, cx| {
                emit.emit(TabSelected { id: tab_id.clone() });
                wake(cx);
            });
        let icon = |color: gpui::Hsla, size: f32| p.icon.map(|i| glyph(Glyph::of(i), px(size), color, px(1.75)));
        let label = |color: gpui::Hsla, run: Run| {
            let color = self.text_run(id, &p.label, run, Some(color), None);
            div().text_color(color).child(p.label.clone())
        };
        let s = &theme.spacing;
        let element = match preset {
            nd_theme::Preset::Fluent => {
                let color = if selected { ink } else { secondary };
                let pill = selected.then(|| {
                    self.painted(id, Some(theme.accent), None, "selected tab", || {
                        // SelectorBarItem's selection indicator: 16 by 3, centred under the item.
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(px(1.))
                            .flex()
                            .justify_center()
                            .child(div().w(px(16.)).h(px(3.)).rounded_full().bg(theme.accent))
                    })
                });
                tab.h(theme.control.regular)
                    .px(s.md)
                    .gap(s.sm)
                    .children(icon(color, 16.))
                    .child(label(color, Run::BODY))
                    .children(pill)
            }
            nd_theme::Preset::MacOs => self.painted(id, selected.then_some(rest), None, "selected tab", || {
                let (glyph, text) = if selected { (theme.accent, ink) } else { (secondary, secondary) };
                tab.flex_col().gap(px(2.)).px(s.sm).py(px(3.)).min_w(px(56.)).children(icon(glyph, 20.)).child(
                    label(text, Run::sized(theme.type_scale.footnote.as_f32())).text_size(theme.type_scale.footnote),
                )
            }),
            nd_theme::Preset::Ios | nd_theme::Preset::Material => {
                let marks = crate::nav::Marks::default();
                let tab = crate::tab_bar::phone_tab(tab, &theme, p.icon, &p.label, selected, &marks);
                self.record_marks(id, marks.take());
                tab
            }
            nd_theme::Preset::Adwaita | nd_theme::Preset::Plain => {
                self.painted(id, selected.then_some(rest), None, "selected tab", || {
                    tab.h(theme.control.regular)
                        .px(s.md)
                        .gap(s.sm)
                        .children(icon(ink, 16.))
                        .child(label(ink, Run::BODY))
                })
            }
        };
        Some(element.into_any_element())
    }

    /// Gathers a toolbar's run of tabs into one selector among `items`: centred in the row as
    /// libadwaita's view switcher and a macOS preferences toolbar sit, unless the row centres
    /// something else, and set apart from the caption before it on Windows. Whether the toolbar
    /// has tabs.
    fn group_tabs(
        &self,
        node: &Node,
        items: &mut Vec<AnyElement>,
        centered: &mut Option<(usize, Center)>,
        width: f32,
    ) -> bool {
        let tabs: Vec<usize> = node
            .children
            .iter()
            .enumerate()
            .filter(|(_, c)| self.nodes.get(c).is_some_and(is_kind::<ToolbarTab>))
            .map(|(at, _)| at)
            .collect();
        let (Some(&first), Some(&last)) = (tabs.first(), tabs.last()) else { return false };
        if last + 1 - first != tabs.len() || items.len() != node.children.len() {
            return true;
        }
        let theme = self.theme();
        let group: Vec<AnyElement> = items.drain(first..=last).collect();
        // A phone look's tabs leave the title row for its navigation bar, rail or tab bar.
        if let Some(place) = crate::forms::look::PhoneTabs::of(&theme, width) {
            let bar = crate::tab_bar::phone_tab_bar(&theme, place, width, group);
            self.phone_bar.replace(Some((place, bar)));
            if let Some((c, _)) = centered.as_mut()
                && *c > last
            {
                *c -= last + 1 - first;
            }
            return true;
        }
        let selector = div().flex().flex_row().items_center().gap(theme.spacing.xs).children(group);
        let selector = match theme.preset {
            nd_theme::Preset::Fluent => selector.ml(theme.spacing.md),
            _ => selector,
        };
        items.insert(first, selector.into_any_element());
        if let Some((c, _)) = centered.as_mut()
            && *c > last
        {
            *c -= last - first;
        }
        if centered.is_none() && matches!(theme.preset, nd_theme::Preset::Adwaita | nd_theme::Preset::MacOs) {
            *centered = Some((first, Center::Item));
        }
        true
    }

    /// A title row: it moves the window and keeps clear of the OS controls by `insets`.
    #[allow(clippy::too_many_arguments)]
    fn title_row(
        &self,
        id: NodeId,
        element_id: ElementId,
        node: &Node,
        items: Vec<AnyElement>,
        centered: Option<(usize, Center)>,
        insets: nd_ui::TitlebarInsets,
        window: &mut gpui::Window,
    ) -> AnyElement {
        let theme = self.theme();
        let look = self.look();
        // Defaults, then the app's style, then the OS insets added on top of both: the insets
        // pad out from whatever padding the row ends up with.
        let s = &theme.spacing;
        // libadwaita's header bar is 47 px whether or not it draws its shade.
        // UINavigationBar's 44 pt and Material's 64 dp top app bar.
        let min_h = match theme.preset {
            nd_theme::Preset::Adwaita => px(47.),
            nd_theme::Preset::Ios => px(44.),
            nd_theme::Preset::Material => px(64.),
            _ => theme.control.regular + s.sm * 2.,
        };
        let mut row = div().id(element_id).p(s.sm).min_h(min_h);
        // WinUI's TitleBar: 2 px of padding and the buttons' own 2 px margin before the first.
        if theme.preset == nd_theme::Preset::Fluent {
            row = row.pl(px(4.)).py(px(2.));
        }
        if let Some(p) = props::<TitlebarProps>(node) {
            row.style().refine(&p.style);
        }
        let merged = row.style().clone();
        // A centred item sits at the middle of the row: the items before and after it go in two
        // groups that share what is left equally, each holding its own OS inset, so the centre
        // stays put on resize and the groups never shrink under their content (the centre gives
        // way instead of overlapping them).
        let row_insets =
            if centered.is_some() { nd_ui::TitlebarInsets { leading: 0., trailing: 0., ..insets } } else { insets };
        *row.style() = with_titlebar_insets(&merged, row_insets);
        let mut items = items;
        let items = match centered {
            Some((c, kind)) if c < items.len() => {
                let after: Vec<AnyElement> = items.split_off(c + 1);
                let center = items.pop().expect("the centred item");
                let center = match kind {
                    Center::Item => div().flex_none().child(center),
                    // A title gives way first, ellipsized, as a header bar's title label does.
                    Center::Title => div().flex().min_w_0().overflow_hidden().child(center),
                    // WinUI's title bar search: stretched up to the Gallery's 580 px, never
                    // under the width the app gave the field.
                    Center::Search { min } => {
                        div().flex().flex_basis(px(SEARCH_MAX)).max_w(px(SEARCH_MAX)).min_w(px(min)).child(center)
                    }
                };
                let side = || div().flex().flex_row().items_center().gap(s.sm).flex_1().flex_basis(px(0.));
                // The insets are spacers, not padding: a group's padding would add to its flex
                // basis and push the centre off the middle by half the inset.
                // A zero inset adds no spacer: the group's gap would still push its first item in.
                let inset = |w: f32| (w > 0.).then(|| div().flex_none().w(px(w)));
                vec![
                    side().children(inset(insets.leading)).children(items).into_any_element(),
                    center.into_any_element(),
                    side().justify_end().children(after).children(inset(insets.trailing)).into_any_element(),
                ]
            }
            _ => items,
        };
        // libadwaita's title row is a toolbar view's flat top bar, with no shade under it.
        // iOS 26's navigation bar and Material's top app bar draw no line under them either.
        let edge =
            !matches!(theme.preset, nd_theme::Preset::Adwaita | nd_theme::Preset::Ios | nd_theme::Preset::Material)
                && !self.backdrop_shows(theme.materials.toolbar);
        // In an inactive window libadwaita draws a title row's content at half opacity, as
        // WinUI draws its deactivated title bar's.
        let content = 1. - 0.5 * self.inactive(id, window);
        let row = row.flex().flex_row().items_center().gap(s.sm).w_full().opacity(content);
        // A phone look's window fills the screen and never moves.
        let row = if crate::forms::look::is_phone(theme.preset) {
            row
        } else {
            row.window_control_area(WindowControlArea::Drag).on_mouse_down(
                MouseButton::Left,
                |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        window.zoom_window();
                    } else {
                        crate::render::start_window_move(window);
                    }
                },
            )
        };
        let row = row.children(items);
        div()
            .w_full()
            .flex_none()
            .when(edge, |d| d.border_b_1().border_color(look.border))
            .child(row)
            .into_any_element()
    }

    /// The search field a toolbar item holds, with its props, when the item is one.
    fn search_field_in(&self, item: &Node) -> Option<(NodeId, &TextFieldProps)> {
        let [field] = item.children.as_slice() else { return None };
        let node = self.nodes.get(field).filter(|n| is_kind::<TextFieldKind>(n))?;
        let props = props::<TextFieldProps>(node).filter(|p| p.field == FieldStyle::Search)?;
        Some((*field, props))
    }

    /// A toolbar's first search field: the item's index, the field and the width the app gave it.
    /// A persistent one is an item like any other.
    fn toolbar_search(&self, node: &Node) -> Option<(usize, NodeId, f32)> {
        node.children.iter().enumerate().find_map(|(at, c)| {
            let item = self.nodes.get(c).filter(|n| is_kind::<ToolbarItem>(n))?;
            if props::<ToolbarItemProps>(item).is_some_and(|p| p.persistent) {
                return None;
            }
            let (field, props) = self.search_field_in(item)?;
            let width = match props.style.size.width {
                Some(gpui::Length::Definite(gpui::DefiniteLength::Absolute(gpui::AbsoluteLength::Pixels(w)))) => {
                    w.as_f32()
                }
                _ => SEARCH_MIN,
            };
            Some((at, field, width))
        })
    }

    /// Whether a toolbar search field's libadwaita search bar shows: the toggle opened it, or
    /// the field holds text or focus (Ctrl+F moves focus there), which keeps it open.
    fn search_shown(&self, field: NodeId, window: &gpui::Window) -> bool {
        let text = self.nodes.get(&field).and_then(props::<TextFieldProps>).is_some_and(|p| !p.text.is_empty());
        let requested = self.backend.focus_requests.borrow().get(&self.window_id) == Some(&Some(field));
        let focused = self.backend.form_drawn.borrow().get(&field).is_some_and(|d| d.focus.is_focused(window));
        let mut bars = self.backend.search_bars.borrow_mut();
        if text || requested || focused {
            bars.insert(field);
        }
        bars.contains(&field)
    }

    /// Opens or closes a toolbar search field's search bar. Opening focuses the field; closing
    /// clears it and gives up its focus, as `GtkSearchBar` leaves search mode.
    fn search_mode(&self, field: NodeId) -> impl Fn(bool, &mut gpui::Window, &mut gpui::App) + 'static {
        let backend = self.backend.clone();
        let (wake, window_id) = (self.wake.clone(), self.window_id);
        let emit = self.backend.state.borrow().events.emitter(field);
        let text = self.nodes.get(&field).and_then(props::<TextFieldProps>).is_some_and(|p| !p.text.is_empty());
        move |open, window, cx| {
            if open {
                backend.search_bars.borrow_mut().insert(field);
                backend.focus_requests.borrow_mut().insert(window_id, Some(field));
                backend.platform_focus.borrow_mut().push((window_id, Some(field)));
            } else {
                backend.search_bars.borrow_mut().remove(&field);
                let mut requests = backend.focus_requests.borrow_mut();
                if requests.get(&window_id) == Some(&Some(field)) {
                    requests.remove(&window_id);
                }
                drop(requests);
                let focused = backend.form_drawn.borrow().get(&field).is_some_and(|d| d.focus.is_focused(window));
                if focused {
                    window.blur(cx);
                    backend.platform_focus.borrow_mut().push((window_id, None));
                }
                if text {
                    emit.emit(TextChanged { text: SharedString::default() });
                }
            }
            wake(cx);
            window.refresh();
        }
    }

    /// libadwaita's search button: a flat toggle in the header bar, checked while the search
    /// bar shows.
    fn search_toggle(&self, id: NodeId, field: NodeId, window: &mut gpui::Window) -> AnyElement {
        let theme = self.theme();
        let ink = self.ink_text();
        let shown = self.search_shown(field, window);
        // `%button_basic_flat`: 7% hovered, 16% pressed; checked `$selected_color` 10%, 13%
        // hovered, 19% pressed.
        let tint = |share: f32| nd_theme::color::with_alpha(ink, ink.a * share);
        let (rest, hover, active) = if shown {
            (tint(0.10), tint(0.13), tint(0.19))
        } else {
            (gpui::transparent_black(), tint(0.07), tint(0.16))
        };
        let mode = self.search_mode(field);
        div()
            .id(ElementId::Integer(id.0))
            .flex_none()
            .size(theme.control.regular)
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius.md)
            .bg(rest)
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(active))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| mode(!shown, window, cx))
            .child(glyph(Glyph::Search, px(16.), ink, px(1.75)))
            .into_any_element()
    }

    /// libadwaita's search bar under the header that holds the toggle: the field centred in
    /// a flat bar, as a toolbar view's top bar draws `GtkSearchBar` (6 px all round, no
    /// shade). Esc leaves search mode. `None` while it is closed.
    fn search_bar(&self, field: NodeId, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        if !self.search_shown(field, window) {
            self.backend.bounds.borrow_mut().remove(&field);
            if let Some(node) = self.nodes.get(&field) {
                self.forget_bounds(node);
            }
            return None;
        }
        let mode = self.search_mode(field);
        // GtkSearchBar: 6 px around the entry over a 1 px line of `--headerbar-shade-color`.
        let shade =
            nd_theme::color::with_alpha(gpui::rgb(0x000006).into(), if self.theme().is_dark() { 0.36 } else { 0.12 });
        Some(
            div()
                .w_full()
                .flex_none()
                .flex()
                .justify_center()
                .p(px(6.))
                .border_b_1()
                .border_color(shade)
                .on_key_down(move |e: &gpui::KeyDownEvent, window, cx| {
                    if e.keystroke.key == "escape" {
                        cx.stop_propagation();
                        mode(false, window, cx);
                    }
                })
                .child(self.node(field, window, cx))
                .into_any_element(),
        )
    }

    /// How many of a toolbar's items sit over the sidebar: the sidebar toggle, the tracking
    /// separator and the leading items, the run the title follows.
    fn over_sidebar(&self, node: &Node) -> usize {
        let system =
            |c: &NodeId| self.nodes.get(c).and_then(|n| n.props.downcast_ref::<SystemItemProps>()).map(|p| p.item);
        let item = |c: &NodeId| self.nodes.get(c).and_then(|n| n.props.downcast_ref::<ToolbarItemProps>());
        // Spaces between leading items stay over the sidebar, so its header bar can hold start and
        // end buttons; spaces after the last one belong to the content.
        let run = node
            .children
            .iter()
            .take_while(|c| {
                matches!(
                    system(c),
                    Some(
                        SystemItem::ToggleSidebar
                            | SystemItem::SidebarTrackingSeparator
                            | SystemItem::FlexibleSpace
                            | SystemItem::Space
                    )
                ) || item(c).is_some_and(|p| p.leading)
            })
            .count();
        node.children[..run]
            .iter()
            .rposition(|c| !matches!(system(c), Some(SystemItem::FlexibleSpace | SystemItem::Space)))
            .map_or(0, |last| last + 1)
    }

    /// Whether a scaffold's toolbar splits into a header bar per pane, as libadwaita's
    /// `AdwNavigationSplitView` and `AdwOverlaySplitView` lay out Files and Settings: only on
    /// the libadwaita look, with a toolbar and an open sidebar.
    fn split_headers(&self, id: NodeId, node: &Node, bars: &[NodeId]) -> Option<SplitHeaders> {
        if self.theme().preset != nd_theme::Preset::Adwaita || bars.is_empty() {
            return None;
        }
        let shown = |role: PaneRole| {
            node.children.iter().filter_map(|c| self.nodes.get(c)).any(|n| {
                props::<PaneProps>(n).is_some_and(|p| p.role == role && !p.collapsed)
                    && !(role == PaneRole::Sidebar && self.sidebar_hidden(n))
            })
        };
        shown(PaneRole::Sidebar).then(|| SplitHeaders {
            scaffold: id,
            inspector_shown: shown(PaneRole::Inspector),
            sidebar: None,
            content: None,
            inspector: None,
        })
    }

    /// The header bar the split toolbar left for a pane of the scaffold being built.
    fn take_pane_header(&self, node: &Node, role: PaneRole) -> Option<AnyElement> {
        let mut split = self.split.borrow_mut();
        let split = split.as_mut().filter(|s| node.parent == Some(s.scaffold))?;
        match role {
            PaneRole::Sidebar => split.sidebar.take(),
            PaneRole::Content => split.content.take(),
            PaneRole::Inspector => split.inspector.take(),
            PaneRole::Overlay => None,
        }
    }

    /// A toolbar's title and the child index it goes in at: after the sidebar toggle and the
    /// leading items. The toolbar's own `title` shows whatever else it holds (empty hides it);
    /// without one, the window's title fills the leading run when the app put nothing before the
    /// first flexible space.
    fn toolbar_title(&self, id: NodeId, node: &Node) -> Option<(usize, AnyElement)> {
        let props = props::<ToolbarProps>(node).filter(|p| !p.hide_title)?;
        let system =
            |c: &NodeId| self.nodes.get(c).and_then(|n| n.props.downcast_ref::<SystemItemProps>()).map(|p| p.item);
        let item = |c: &NodeId| self.nodes.get(c).and_then(|n| n.props.downcast_ref::<ToolbarItemProps>());
        let title = match &props.title {
            Some(title) => title.clone(),
            None => {
                let before_space = node.children.iter().take_while(|c| system(c) != Some(SystemItem::FlexibleSpace));
                if before_space.clone().any(|c| item(c).is_some()) {
                    return None;
                }
                self.backend.state.borrow().windows.get(&self.window_id)?.title.clone()
            }
        };
        if title.is_empty() {
            return None;
        }
        let at = self.over_sidebar(node);
        // A WinUI title bar sets the title in the 12 pt Caption style, regular weight.
        let theme = self.theme();
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        // iOS 26's navigation bar leads with its large title, 34 pt bold; Material's small top
        // app bar title is Title Large (md.comp.top-app-bar.small.headline), 22 sp regular.
        let (weight, size) = match theme.preset {
            nd_theme::Preset::Fluent => (FontWeight::NORMAL, None),
            nd_theme::Preset::Ios => (FontWeight::BOLD, Some(px(34.))),
            nd_theme::Preset::Material => (FontWeight::NORMAL, Some(px(22.))),
            _ => (FontWeight::BOLD, None),
        };
        let run = size.map_or(Run::BODY, |s| Run::sized(s.as_f32())).weight(weight);
        let color = self.text_run(id, &title, run, None, None);
        let label = div()
            .min_w_0()
            .truncate()
            .font_weight(weight)
            .text_color(color)
            .when_some(size, |l, size| l.text_size(size))
            .child(title);
        // TitleBarLeftHeaderPaddingWidth: 14 px after the buttons' margin, 16 from the edge
        // when the title leads.
        let label = if fluent {
            label.text_size(theme.type_scale.caption).ml(if at == 0 { px(12.) } else { px(8.) })
        } else {
            label
        };
        Some((at, label.into_any_element()))
    }
}

/// A scaffold's header bars while its toolbar splits over its panes, each taken by its pane.
pub(crate) struct SplitHeaders {
    scaffold: NodeId,
    inspector_shown: bool,
    sidebar: Option<AnyElement>,
    content: Option<AnyElement>,
    inspector: Option<AnyElement>,
}

impl SplitHeaders {
    /// The OS insets each header keeps clear of: the start controls over the sidebar, the end
    /// ones over the last pane. The inspector's header exists only when the inspector shows.
    fn insets(
        &self,
        window: nd_ui::TitlebarInsets,
    ) -> (nd_ui::TitlebarInsets, nd_ui::TitlebarInsets, Option<nd_ui::TitlebarInsets>) {
        let sidebar = nd_ui::TitlebarInsets { trailing: 0., ..window };
        let middle = nd_ui::TitlebarInsets { leading: 0., ..window };
        if self.inspector_shown {
            (sidebar, nd_ui::TitlebarInsets { trailing: 0., ..middle }, Some(middle))
        } else {
            (sidebar, middle, None)
        }
    }
}

fn is_kind<W: 'static>(node: &Node) -> bool {
    matches!(node.kind, nd_ui::backend::NodeKind::Widget(w) if is::<W>(w))
}

/// What sits at the middle of a title row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Center {
    /// The app's centred item (`centered_item`), at its own size.
    Item,
    /// libadwaita's title widget.
    Title,
    /// WinUI's title bar search box; `min` is the width the app gave the field.
    Search { min: f32 },
}

/// The Gallery's `AutoSuggestBox` `MaxWidth` in the title bar.
const SEARCH_MAX: f32 = 580.;
/// A toolbar search field's least width when the app gave it none.
const SEARCH_MIN: f32 = 200.;

/// What `glass()` draws: macOS 27's `NSGlassEffectView` fitted over a known backdrop (atoll's
/// chrome-glass fixture). Clear glass is the same in both appearances. `fallback` fills it
/// under gpui-fast, which cannot blur.
pub(crate) fn glass_backdrop(
    variant: GlassVariant,
    tint: Option<gpui::Hsla>,
    dark: bool,
    fallback: gpui::Hsla,
) -> nd_gpui::backdrop::Backdrop {
    let srgb = |r: u8, g: u8, b: u8, a: f32| -> gpui::Hsla {
        gpui::Rgba { r: r as f32 / 255., g: g as f32 / 255., b: b as f32 / 255., a }.into()
    };
    let (blur, saturation, fitted) = match (variant, dark) {
        (GlassVariant::Regular, true) => (10., 1.5, srgb(75, 73, 68, 0.58)),
        (GlassVariant::Regular, false) => (12., 1.43, srgb(255, 254, 252, 0.55)),
        (GlassVariant::Clear, _) => (4., 1.07, srgb(255, 255, 255, 0.13)),
    };
    let tint = tint.unwrap_or(fitted);
    nd_gpui::backdrop::Backdrop {
        blur: px(blur),
        saturation,
        tint,
        highlight: (0.25, px(0.5)),
        desktop: false,
        fallback: if tint == fitted { fallback } else { tint.opacity(1.) },
    }
}
