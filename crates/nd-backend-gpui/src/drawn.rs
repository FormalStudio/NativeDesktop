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
    self, AnyElement, ElementId, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Refineable,
    StatefulInteractiveElement, StyleRefinement, Styled, WindowControlArea, div, px,
};
use nd_theme::Ground;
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

#[derive(Default)]
pub(crate) struct PageEntrance {
    page: Option<SharedString>,
    started: Option<f64>,
}

impl PageEntrance {
    fn offset(&mut self, page: &SharedString, now: f64, reduce: bool) -> f32 {
        if self.page.as_ref() != Some(page) {
            self.started = self.page.replace(page.clone()).map(|_| now);
        }
        let Some(started) = self.started else { return 0. };
        let t = ((now - started) / 0.300).max(0.) as f32;
        if reduce || t >= 1. {
            self.started = None;
            return 0.;
        }
        // EntranceNavigationTransitionInfo, starting when the new page replaces the old one.
        140. * (1. - crate::forms::look::cubic_bezier([0.1, 0.9, 0.2, 1.], t))
    }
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

fn toolbar_search_field<'a>(
    nodes: &'a std::collections::HashMap<NodeId, Node>,
    item: &Node,
) -> Option<(NodeId, &'a TextFieldProps)> {
    if props::<ToolbarItemProps>(item)?.persistent {
        return None;
    }
    let [field] = item.children.as_slice() else { return None };
    let node = nodes.get(field).filter(|n| is_kind::<TextFieldKind>(n))?;
    let props = props::<TextFieldProps>(node).filter(|p| p.field == FieldStyle::Search)?;
    Some((*field, props))
}

fn search_toggle(
    id: NodeId,
    name: gpui::SharedString,
    shown: bool,
    ink: gpui::Hsla,
    radius: gpui::Pixels,
    mode: impl Fn(bool, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    // `%button_basic_flat`: 7% hovered, 16% pressed; checked `$selected_color` 10%, 13%
    // hovered, 19% pressed.
    let tint = |share: f32| nd_theme::color::with_alpha(ink, ink.a * share);
    let (rest, hover, active) =
        if shown { (tint(0.10), tint(0.13), tint(0.19)) } else { (gpui::transparent_black(), tint(0.07), tint(0.16)) };
    div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::Button)
        .aria_label(name)
        .aria_toggled(if shown { gpui::Toggled::True } else { gpui::Toggled::False })
        .flex_none()
        .size(px(34.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius)
        .bg(rest)
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(active))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| mode(!shown, window, cx))
        .child(glyph(Glyph::Search, px(16.), ink, px(1.75)))
}

impl crate::backend::State {
    pub(crate) fn sidebar(&self, scaffold: NodeId) -> Option<(NodeId, &PaneProps)> {
        let node = self.nodes.get(&scaffold).filter(|n| is_kind::<Scaffold>(n))?;
        node.children.iter().find_map(|c| {
            let p = self.nodes.get(c).and_then(props::<PaneProps>)?;
            (p.role == PaneRole::Sidebar).then_some((*c, p))
        })
    }
}

impl crate::GpuiBackend {
    pub(crate) fn toggle_scaffold(&self, id: NodeId) -> Option<NodeId> {
        let state = self.state.try_borrow().ok()?;
        let node = state.nodes.get(&id)?;
        if props::<SystemItemProps>(node)?.item != SystemItem::ToggleSidebar {
            return None;
        }
        state.nodes.get(&node.parent?)?.parent
    }

    pub(crate) fn sidebar_expanded(&self, scaffold: NodeId) -> bool {
        if self.narrow_sidebars.borrow().contains_key(&scaffold) {
            self.overlaid_sidebars.borrow().contains(&scaffold)
                || self
                    .state
                    .borrow()
                    .sidebar(scaffold)
                    .is_some_and(|(pane, _)| self.reveals.borrow().get(&pane).is_some_and(|r| r.shown()))
        } else {
            self.state.borrow().sidebar(scaffold).is_some_and(|(_, p)| !p.collapsed)
                && !self.hidden_sidebars.borrow().contains(&scaffold)
        }
    }

    fn pane_now(&self) -> nd_core::time::Instant {
        self.state.borrow().app.as_ref().map_or_else(nd_core::time::Instant::now, |app| app.background_executor().now())
    }

    pub(crate) fn toggle_pane(&self, scaffold: NodeId) {
        let state = self.state.borrow();
        let Some((pane, p)) = state.sidebar(scaffold) else { return };
        if self.narrow_sidebars.borrow().contains_key(&scaffold) {
            if self.sidebar_expanded(scaffold) {
                self.dismiss_sidebar(scaffold);
            } else {
                if let Some(reveal) = self.reveals.borrow_mut().remove(&pane) {
                    let now = self.pane_now();
                    let from = reveal.progress(now);
                    if from > 0. {
                        let width = reveal.area.map(|area| area.size.width);
                        let slide = PaneSlide { open: true, from, since: now, width, drawn: None, floated: false };
                        self.pane_slides.borrow_mut().insert(pane, slide);
                    }
                }
                self.overlaid_sidebars.borrow_mut().insert(scaffold);
                state.events.emitter(pane).emit(SidebarRevealed { revealed: true });
            }
        } else {
            let mut hidden = self.hidden_sidebars.borrow_mut();
            let collapsed = !hidden.remove(&scaffold) && !p.collapsed;
            if collapsed {
                hidden.insert(scaffold);
            }
            state.events.emitter(pane).emit(PaneCollapsed { collapsed });
        }
    }

    pub(crate) fn dismiss_sidebar(&self, scaffold: NodeId) {
        self.close_sidebar(scaffold, self.platform_reduce_motion() != Some(true));
    }

    fn close_sidebar(&self, scaffold: NodeId, animate: bool) {
        let state = self.state.borrow();
        let overlaid = self.overlaid_sidebars.borrow_mut().remove(&scaffold);
        let Some((pane, _)) = state.sidebar(scaffold) else { return };
        let mut reveals = self.reveals.borrow_mut();
        let revealed = if animate {
            reveals.get_mut(&pane).is_some_and(|r| r.set(false, self.pane_now()))
        } else {
            reveals.remove(&pane).is_some_and(|r| r.shown())
        };
        if overlaid || revealed {
            state.events.emitter(pane).emit(SidebarRevealed { revealed: false });
        }
    }
}

pub(crate) struct SidebarFold {
    pub restore: Option<NodeId>,
    pub awaiting_feedback: bool,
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

impl crate::GpuiBackend {
    pub(crate) fn dismiss_search(
        &self,
        id: nd_core::WindowId,
        focused_only: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let state = self.state.borrow();
        for (field, _) in state.nodes.values().filter_map(|item| toolbar_search_field(&state.nodes, item)) {
            if (focused_only && !self.search_bars.borrow().contains_key(&field)) || self.window_of(field) != Some(id) {
                continue;
            }
            let focused = self.form_drawn.borrow().get(&field).is_some_and(|d| d.focus.is_focused(window));
            if focused || !focused_only {
                self.close_search(id, field, window, cx);
            }
        }
    }

    fn close_search(&self, id: nd_core::WindowId, field: NodeId, window: &mut gpui::Window, cx: &mut gpui::App) {
        self.search_bars.borrow_mut().remove(&field);
        let mut requests = self.focus_requests.borrow_mut();
        if requests.get(&id) == Some(&Some(field)) {
            requests.remove(&id);
        }
        drop(requests);
        if self.form_drawn.borrow().get(&field).is_some_and(|d| d.focus.is_focused(window)) {
            window.blur(cx);
            // The shortcut may already have returned focus to the results by the next pump.
            self.defer(move |app| {
                if app.focused(id) == Some(field) {
                    app.platform_focused(id, None);
                }
            });
        }
        let state = self.state.borrow();
        if state.nodes.get(&field).and_then(props::<TextFieldProps>).is_some_and(|p| !p.text.is_empty()) {
            state.events.emitter(field).emit(TextChanged { text: SharedString::default() });
        }
        window.refresh();
    }
}

/// A pane before its content.
struct PaneFrame {
    pane: gpui::Div,
    edge: Option<gpui::Div>,
    fill: Option<gpui::Hsla>,
    ground: Option<Ground>,
}

impl PaneFrame {
    fn around(
        self: Box<Self>,
        text: Option<gpui::Hsla>,
        header: Option<AnyElement>,
        children: Vec<AnyElement>,
    ) -> AnyElement {
        let Self { pane, edge, .. } = *self;
        let pane = pane.when_some(text, |pane, text| pane.text_color(text));
        match header {
            // The pane's own header bar over its body, as in libadwaita's split views; the
            // body keeps the pane's column so a full-height child fills what is left.
            Some(header) => pane
                .child(header)
                .child(div().flex_1().min_h_0().w_full().flex().flex_col().relative().children(children)),
            None => pane.children(children),
        }
        .children(edge)
        .into_any_element()
    }
}

/// A scaffold's title rows over its row of panes.
fn scaffold_column(
    fill: Option<gpui::Hsla>,
    bars: Vec<AnyElement>,
    row: gpui::Div,
    strip: Option<AnyElement>,
) -> AnyElement {
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .when_some(fill, |d, fill| d.bg(fill))
        .children(bars)
        .child(row)
        .children(strip)
        .into_any_element()
}

fn glass_frame(p: &GlassProps, backdrop: nd_gpui::backdrop::Backdrop, ink: gpui::Hsla) -> gpui::Div {
    nd_gpui::backdrop::apply(styled(&p.style), backdrop).text_color(ink).when(p.variant == GlassVariant::Regular, |g| {
        g.shadow(vec![gpui::BoxShadow {
            color: gpui::black().opacity(0.1),
            offset: gpui::point(px(0.), px(3.)),
            blur_radius: px(12.),
            spread_radius: px(0.),
            inset: false,
        }])
    })
}

fn flex(children: Vec<AnyElement>) -> AnyElement {
    div().flex().children(children).into_any_element()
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
        if let Some(element) = self.nav(id, kind, node, window, cx) {
            return Some(element);
        }
        if let Some(control) = self.form_control(id, kind, node, window, cx) {
            return Some(control);
        }
        if let Some(media) = self.media(id, kind, node, window, cx) {
            return Some(media);
        }
        // Each kind in a function of its own: an unoptimised build gives a function room for the
        // temporaries of all its branches, and every level of the tree holds one of these frames.
        if is::<Scaffold>(kind) {
            self.scaffold(id, node, window, cx)
        } else if is::<Pane>(kind) {
            self.pane(id, node, window, cx)
        } else if is::<Toolbar>(kind) || is::<Titlebar>(kind) {
            self.toolbar(id, node, window, cx)
        } else if is::<ToolbarItem>(kind) {
            match toolbar_search_field(self.nodes, node) {
                Some((field, search)) if self.theme().preset == nd_theme::Preset::Adwaita => {
                    self.search_item(id, node, field, search, window)
                }
                _ => self.toolbar_item(id, node, window, cx),
            }
        } else if is::<ToolbarSystemItem>(kind) {
            self.system_item(id, props::<SystemItemProps>(node)?)
        } else if is::<ToolbarTab>(kind) {
            self.toolbar_tab(id, node, props::<ToolbarTabProps>(node)?)
        } else if is::<TitlebarInset>(kind) {
            Some(flex(Vec::new()))
        } else if is::<Glass>(kind) {
            self.glass(id, node, window, cx)
        } else if is::<GlassGroup>(kind) {
            Some(flex(self.child_elements(node, window, cx)))
        } else if is::<SeparatorKind>(kind) {
            self.separator(id, node)
        } else if is::<Form>(kind) {
            self.form(id, node, window, cx)
        } else if is::<FormSection>(kind) {
            self.form_section(id, node, window, cx)
        } else if is::<FormRow>(kind) {
            self.form_row(id, node, window, cx)
        } else {
            None
        }
    }

    fn system_item(&self, id: NodeId, p: &SystemItemProps) -> Option<AnyElement> {
        Some(match p.item {
            SystemItem::ToggleSidebar => self.sidebar_toggle(id, &self.theme()),
            SystemItem::FlexibleSpace => div().flex_1().into_any_element(),
            SystemItem::Space => div().w(px(8.)).into_any_element(),
            _ => div().into_any_element(),
        })
    }

    fn child_elements(&self, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Vec<AnyElement> {
        node.children.iter().map(|c| self.node(*c, window, cx)).collect()
    }

    /// A scaffold: its toolbar as the title row, then its panes side by side.
    fn scaffold(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let theme = self.theme();
        let (bars, panes): (Vec<NodeId>, Vec<NodeId>) =
            node.children.iter().partition(|c| self.nodes.get(c).is_some_and(is_kind::<Toolbar>));
        self.fold_narrow_sidebar(id, &panes, window, cx);
        let split = self.split_headers(id, node, &bars, &theme);
        let outer = self.split.replace(split);
        let grabs = self.pane_grabs(id, &panes);
        let mica_fallback = theme.preset == nd_theme::Preset::Fluent
            && !self.backdrop_shows(theme.materials.sidebar)
            && panes
                .iter()
                .filter_map(|c| self.nodes.get(c))
                .any(|n| props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Content) && self.beside_sidebar(n));
        let view = theme.preset == nd_theme::Preset::Adwaita
            && panes.iter().filter_map(|c| self.nodes.get(c)?.props.downcast_ref::<PaneProps>()).any(|p| p.view_ground);
        let mut build = || {
            let bars: Vec<AnyElement> = bars.iter().map(|c| self.node(*c, window, cx)).collect();
            let panes: Vec<AnyElement> = panes.iter().map(|c| self.node(*c, window, cx)).collect();
            (bars, panes)
        };
        let fill = view.then_some(theme.surface.view);
        let (bars, panes) = match fill {
            Some(_) => self.grounded(Ground::View, || self.painted(id, fill, None, "view", build)),
            None => build(),
        };
        let strip = self.split.replace(outer).and_then(|s| s.strip);
        let ground = mica_fallback.then_some(theme.surface.sidebar);
        let row = Self::pane_row(ground, panes, grabs, self.overhangs(&node.children));
        Some(scaffold_column(fill, bars, row, strip))
    }

    /// The panes of a scaffold side by side.
    fn pane_row(ground: Option<gpui::Hsla>, panes: Vec<AnyElement>, grabs: Vec<AnyElement>, clips: bool) -> gpui::Div {
        // The grab areas come last, over the panes' content on both sides of each edge.
        let row =
            div().flex().flex_row().flex_1().min_h_0().when_some(ground, |row, ground| row.bg(ground)).children(panes);
        // Content held wide while a sidebar slides runs past the row's far edge.
        let row = if clips { row.overflow_hidden() } else { row };
        if grabs.is_empty() { row } else { row.relative().children(grabs) }
    }

    /// A pane on its own ground, held or clipped while it slides.
    fn pane(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let theme = self.theme();
        let ink = self.ink_text();
        let p = props::<PaneProps>(node)?;
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        let folded = p.role == PaneRole::Sidebar && self.sidebar_hidden(node);
        // The edge takes over only once the docked pane or toggle overlay has slid shut.
        if p.role == PaneRole::Sidebar
            && p.edge_reveal
            && (p.collapsed || folded)
            && !node.parent.is_some_and(|s| self.backend.overlaid_sidebars.borrow().contains(&s))
            && self.pane_slide(id, false, &theme).is_none()
        {
            return Some(self.revealed_sidebar(id, node, p, window, cx));
        }
        if p.role == PaneRole::Sidebar
            && node.parent.is_some_and(|s| self.backend.narrow_sidebars.borrow().contains_key(&s))
        {
            return Some(self.overlaid_sidebar(id, node, p, window, cx));
        }
        let rail = fluent && folded && !p.edge_reveal;
        let gone = p.role != PaneRole::Content && !rail && (p.collapsed || folded);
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
        let frame = self.pane_frame(id, node, p, rail, slide.is_some(), window);
        let (fill, ground) = (frame.fill, frame.ground);
        let header = self.take_pane_header(node, p.role);
        let offset = if fluent && p.role == PaneRole::Content && !self.ghost && !self.picture {
            self.page_offset(id, node)
        } else {
            0.
        };
        let children = |window: &mut gpui::Window, cx: &mut gpui::App| {
            let children = self.child_elements(node, window, cx);
            if offset <= 0. {
                return children;
            }
            window.request_animation_frame();
            let by = gpui::point(px(0.), px(offset));
            children.into_iter().map(|child| crate::gestures::offset(child, by)).collect()
        };
        let build = || {
            let text = Some(self.ink_text()).filter(|text| ground.is_some() && *text != ink);
            let children = self.painted(id, fill, None, "pane", || children(window, cx));
            frame.around(text, header, children)
        };
        let pane = self.over_ground(ground, build);
        Some(match slide {
            Some(slide) => self.slid(id, p.role, pane, slide, window),
            None => pane,
        })
    }

    /// `pane` while it slides, `shown` of its `width` out.
    fn slid(
        &self,
        id: NodeId,
        role: PaneRole,
        pane: AnyElement,
        (shown, width): (f32, f32),
        window: &mut gpui::Window,
    ) -> AnyElement {
        window.request_animation_frame();
        if self.backend.pane_slides.borrow().get(&id).is_some_and(|s| s.floated) {
            // Whole, over the content, while the slot under it opens.
            let panel = div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(px(width))
                .flex()
                .occlude()
                .map(|panel| self.forward_scroll(id, panel))
                .child(pane);
            div()
                .relative()
                .flex_none()
                .h_full()
                .w(px((width * shown).round()))
                .child(gpui::deferred(panel).with_priority(1))
                .into_any_element()
        } else {
            // Clipped to the share of its width shown, the pane held at full width against
            // the edge that meets the content, so it slides in from the window's edge.
            let held = div().flex_none().h_full().w(px(width)).flex().child(pane);
            div()
                .flex_none()
                .h_full()
                .w(px((width * shown).round()))
                .overflow_hidden()
                .flex()
                .when(role == PaneRole::Sidebar, |d| d.justify_end())
                .child(held)
                .into_any_element()
        }
    }

    /// The pane's box, its ground and its edge, without its content. Boxed: the caller holds it
    /// while it builds the children.
    fn pane_frame(
        &self,
        id: NodeId,
        node: &Node,
        p: &PaneProps,
        rail: bool,
        slides: bool,
        window: &mut gpui::Window,
    ) -> Box<PaneFrame> {
        let theme = self.theme();
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        let pane = styled(&p.style);
        let pane = match self.dragged_width(id, p) {
            Some(width) if !rail => pane.w(px(width)),
            _ => pane,
        };
        let pane = if rail { pane.w(px(48.)).min_w(px(48.)).flex_none() } else { pane };
        let adwaita = theme.preset == nd_theme::Preset::Adwaita;
        let second = p.role == PaneRole::Inspector && self.second_pane(node);
        let (ground, resting, backdrop, line) = if second {
            let s = &theme.surface;
            let line = theme.border.secondary_sidebar;
            (Ground::SecondarySidebar, s.secondary_sidebar, s.secondary_sidebar_backdrop, line)
        } else {
            (Ground::Sidebar, theme.surface.sidebar, theme.surface.sidebar_backdrop, theme.border.sidebar)
        };
        let own_ground = p.role != PaneRole::Content || p.sidebar_ground;
        let sidebar = match self.inactive(id, window) {
            share if !adwaita || !own_ground || share <= 0. => resting,
            share if share >= 1. => backdrop,
            share => nd_theme::color::mix(resting, backdrop, share),
        };
        let clear_sidebar = self.backdrop_shows(theme.materials.sidebar);
        // The divider is drawn over the pane's edge rather than as a border, so the pane's
        // content is as wide as its width, as beside NSSplitView's divider.
        let divider = || div().absolute().top_0().bottom_0().w(px(1.)).bg(line);
        let (pane, fill, edge) = match p.role {
            PaneRole::Sidebar | PaneRole::Inspector if clear_sidebar => (pane, None, None),
            PaneRole::Sidebar => {
                // None while it slides: drawn frames behind a native page that moves with
                // it, the line would trail the page across the sidebar's ground.
                let edge = (!fluent && !p.sidebar_ground && !slides).then(|| divider().right_0());
                (pane.relative().bg(sidebar), Some(sidebar), edge)
            }
            PaneRole::Inspector => (pane.relative().bg(sidebar), Some(sidebar), Some(divider().left_0())),
            PaneRole::Content if (clear_sidebar || fluent) && self.beside_sidebar(node) => {
                // NavigationView's content grid: CardStrokeColorDefault on its top and
                // leading edges (NavigationViewContentGridBorderThickness 1,1,0,0).
                // LayerFillColorDefault lets the wallpaper tint through. Without a compositor
                // the preset already has the result of laying it over SolidBackgroundFillColorBase.
                let fill = if fluent && clear_sidebar && theme.surface.base == theme.surface.layer {
                    gpui::rgba(if theme.is_dark() { 0x3a3a3a4c } else { 0xffffff80 }).into()
                } else if fluent {
                    theme.surface.base
                } else {
                    theme.surface.layer
                };
                let layer = pane.relative().bg(fill).rounded_tl(theme.radius.lg);
                let edge = fluent.then(|| {
                    let radius = theme.radius.lg;
                    let line = div().size_full().rounded_tl(radius).border_t_1().border_l_1();
                    let record = gpui::canvas(
                        move |bounds, window, _| crate::occlusion::hairline(window, bounds, radius),
                        |_, _, _, _| (),
                    );
                    div()
                        .absolute()
                        .inset_0()
                        .child(record.absolute().size_full())
                        .child(line.border_color(card_stroke(&theme)))
                });
                (layer, Some(if fluent { theme.surface.base } else { theme.surface.layer }), edge)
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
        let ground = match p.role {
            PaneRole::Sidebar | PaneRole::Inspector => Some(ground),
            PaneRole::Content if p.sidebar_ground => Some(ground),
            PaneRole::Content | PaneRole::Overlay => None,
        };
        Box::new(PaneFrame { pane, edge, fill, ground })
    }

    /// A toolbar or title bar as the title row, split over the panes when its scaffold asks for that.
    fn toolbar(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let theme = self.theme();
        let preset = theme.preset;
        let folded;
        let split = self.split.borrow().as_ref().filter(|s| node.parent == Some(s.scaffold)).map(|s| s.sidebar_at);
        let node = if preset == nd_theme::Preset::Adwaita
            && split.is_none_or(|at| at == SidebarAt::Shut)
            && node.parent.is_some_and(|s| {
                self.backend.narrow_sidebars.borrow().contains_key(&s)
                    || self.backend.hidden_sidebars.borrow().contains(&s)
                    || self.backend.state.borrow().sidebar(s).is_some_and(|(_, p)| p.collapsed)
            }) {
            folded = self.folded_toolbar(node);
            &folded
        } else {
            node
        };
        let search = self.toolbar_search(node);
        // WinUI's TitleBar takes a search box as its content, centred and stretched (the
        // Gallery's AutoSuggestBox); libadwaita's header bar shows a toggle for it instead
        // and the search bar under the header (`search_bar`).
        let fill = search.filter(|_| preset == nd_theme::Preset::Fluent);
        self.fill_field.set(fill.map(|(_, field, _)| field));
        let over_sidebar = if split == Some(SidebarAt::Shut) { 0 } else { self.over_sidebar(node) };
        let content_ground =
            self.split.borrow().as_ref().filter(|s| node.parent == Some(s.scaffold)).and_then(|s| s.content_ground);
        // The item that ends the sidebar's header is in the content's once half of the
        // sidebar is gone ([`slot`]).
        let moved = matches!(split, Some(SidebarAt::Sliding { shown, floated: false, .. }) if shown < 0.5);
        let mut items = node
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let over = split.is_some() && i < over_sidebar && !(moved && self.is_sidebar_end(c));
                let ground = if over { Some(Ground::Sidebar) } else { content_ground };
                self.over_ground(ground, || self.node(*c, window, cx))
            })
            .collect();
        self.fill_field.set(None);
        // A centred item (Messages' conversation) sits at the middle of its row.
        let mut centered = node
            .children
            .iter()
            .position(|c| {
                self.nodes.get(c).and_then(|n| n.props.downcast_ref::<ToolbarItemProps>()).is_some_and(|p| p.centered)
            })
            .map(|c| (c, Center::Item));
        if centered.is_none()
            && let Some((at, _, min)) = fill
        {
            centered = Some((at, Center::Search { min }));
        }
        let tabbed = self.group_tabs(node, &mut items, &mut centered);
        // libadwaita's view switcher takes the title's place in the header bar, and a macOS
        // preferences toolbar shows its tabs where the title would be. A WinUI title bar
        // keeps its caption at the leading edge, ahead of the tabs and set apart from them.
        let title = if tabbed && preset != nd_theme::Preset::Fluent {
            None
        } else {
            self.over_ground(content_ground, || self.toolbar_title(id, node))
        };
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
        let bar = search.filter(|_| preset == nd_theme::Preset::Adwaita).and_then(|(at, field, _)| {
            let ground = if split.is_some() && at < over_sidebar { Some(Ground::Sidebar) } else { content_ground };
            self.over_ground(ground, || self.search_bar(field, window, cx))
        });
        let with_bar = |header: AnyElement, bar: Option<AnyElement>| match bar {
            Some(bar) => div().w_full().flex_none().flex().flex_col().child(header).child(bar).into_any_element(),
            None => header,
        };
        if let Some(at) = split {
            // Split over the panes: what sits over the sidebar heads the sidebar, the title
            // and the rest head the content. The bar itself takes no room.
            let mut rest = items.split_off(over_sidebar);
            let mut centered = centered.and_then(|(c, k)| Some((c.checked_sub(over_sidebar)?, k)));
            let over = &node.children[..over_sidebar];
            // A sidebar header with no item and no window controls over it would be an
            // empty band (a tiling compositor draws no controls): the sidebar runs to the top.
            let holds = over.iter().filter_map(|c| self.nodes.get(c)).any(|n| {
                is_kind::<ToolbarItem>(n)
                    || props::<SystemItemProps>(n)
                        .is_some_and(|p| matches!(p.item, SystemItem::ToggleSidebar | SystemItem::ToggleInspector))
            });
            let holds = at != SidebarAt::Shut && (holds || self.insets.leading > 0.);
            // The controls at the window's end stay where they are while the inspector slides
            // under them.
            let covered = self.split.borrow().as_ref().map_or(0., |s| s.inspector.unwrap_or(0.));
            let mut content = nd_ui::TitlebarInsets {
                leading: if at == SidebarAt::Shut { self.insets.leading } else { 0. },
                trailing: (self.insets.trailing - covered).max(0.),
                ..self.insets
            };
            let mut head = nd_ui::TitlebarInsets { trailing: 0., ..self.insets };
            let mut strip = None;
            if let SidebarAt::Sliding { shown, width, floated } = at {
                let gap = theme.spacing.sm.as_f32();
                // A centred row holds its inset as a spacer, with a gap after it.
                let spaced = if centered.is_some() && self.insets.leading > 0. { gap * (1. - shown) } else { 0. };
                let folded = self.folded_run(over, gap) + if spaced > 0. { gap } else { 0. } + self.insets.leading;
                let lead = folded * (1. - shown);
                if let Some(moving) = over.iter().position(|c| self.is_sidebar_end(c)) {
                    let width = self.backend.bounds(over[moving]).map_or(0., |b| b.size.width);
                    let mut item = Some(std::mem::replace(&mut items[moving], div().into_any_element()));
                    let mut slot = |share: f32, whole: bool| {
                        slot(item.take_if(|_| whole || share > 0.5), width, share, gap, whole)
                    };
                    items[moving] = slot(if floated { 1. } else { shown }, floated);
                    rest.push(slot(1. - shown, false));
                }
                rest.insert(0, div().flex_none().w(px(lead)).mr(px(-gap)).into_any_element());
                if let Some((c, _)) = centered.as_mut() {
                    *c += 1;
                }
                content.leading = 0.;
                if !floated && holds {
                    head.leading += spaced;
                    head.trailing = -gap * (1. - shown);
                    let items = std::mem::take(&mut items).into_iter().zip(over).enumerate();
                    let items = items.map(|(at, (item, c))| self.sliding_item(item, c, at == 0, shown, gap)).collect();
                    let row_id = ElementId::NamedInteger("sidebar".into(), id.0);
                    let row =
                        self.grounded(Ground::Sidebar, || self.title_row(id, row_id, node, items, None, head, window));
                    let width = (width * shown).round() + lead;
                    strip = Some(div().absolute().top_0().left_0().w(px(width)).child(row).into_any_element());
                }
            }
            // While the strip shows the items, the sidebar slides under it with a blank header.
            let sidebar = holds.then(|| {
                let row_id = if strip.is_some() { "sidebar-under" } else { "sidebar" };
                let row_id = ElementId::NamedInteger(row_id.into(), id.0);
                self.grounded(Ground::Sidebar, || self.title_row(id, row_id, node, items, None, head, window))
            });
            let header = self.over_ground(content_ground, || {
                self.title_row(id, ElementId::Integer(id.0), node, rest, centered, content, window)
            });
            // A search over the sidebar opens its bar under the sidebar's header, as a
            // conversation list's search does in Fractal and Polari.
            let (sidebar_bar, bar) = match search {
                Some((at, _, _)) if at < over_sidebar => (bar, None),
                _ => (None, bar),
            };
            let header = with_bar(header, bar);
            // As in Nautilus, a group window's tab bar is the content's own, under its header.
            let header = match self.over_ground(content_ground, || self.take_tab_bar(id, window)) {
                Some(tabs) => div().w_full().flex_none().flex().flex_col().child(header).child(tabs).into_any_element(),
                None => header,
            };
            let mut split = self.split.borrow_mut();
            let split = split.as_mut().expect("split headers");
            split.strip = strip;
            split.sidebar = sidebar.map(|head| with_bar(head, sidebar_bar));
            // The content is held wide while the sidebar slides; its header ends at the window.
            split.content = Some(if split.overhang > 0. {
                div().w_full().flex_none().pr(px(split.overhang)).child(header).into_any_element()
            } else {
                header
            });
            // Nothing goes over the inspector but the window's end controls: with none
            // there (a tiling compositor), the inspector runs to the top.
            if split.inspector.is_some() && self.insets.trailing > 0. {
                let name = ElementId::NamedInteger("inspector".into(), id.0);
                let insets = nd_ui::TitlebarInsets { leading: 0., ..self.insets };
                let ground = if self.second_pane(node) { Ground::SecondarySidebar } else { Ground::Sidebar };
                split.inspector_header =
                    Some(self.grounded(ground, || self.title_row(id, name, node, Vec::new(), None, insets, window)));
            }
            return Some(div().into_any_element());
        }
        let header = self.title_row(id, ElementId::Integer(id.0), node, items, centered, self.insets, window);
        Some(with_bar(header, bar))
    }

    fn toolbar_item(
        &self,
        id: NodeId,
        node: &Node,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let theme = self.theme();
        let fills = self.fill_field.get().is_some_and(|f| node.children.contains(&f));
        let item = props::<ToolbarItemProps>(node)?;
        // The item occludes the title row under it, so a press on it is never a window drag
        // (on Windows, never the caption). That also hides it from the window root's pointer
        // listeners, which GPUI only calls where the root is hovered: the item hands its own
        // presses to the gesture router, so a tap on what it holds (Messages' conversation)
        // still fires.
        let (backend, wake, window_id) = (self.backend.clone(), self.wake.clone(), self.window_id);
        let (b2, w2, b3, w3) = (backend.clone(), wake.clone(), backend.clone(), wake.clone());
        let at = |p: gpui::Point<gpui::Pixels>| nd_core::Point { x: p.x.as_f32(), y: p.y.as_f32() };
        let wrapper = div()
            .flex()
            .when(fills, |d| d.w_full())
            .when(item.flexible, |d| d.flex_1().min_w_0())
            .occlude()
            .map(|panel| self.forward_scroll(id, panel))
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
            .children(self.child_elements(node, window, cx));
        Some(crate::overlay::wrapped_tip(wrapper, id, &theme, item.tooltip.as_ref()))
    }

    fn glass(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let look = self.look();
        let p = props::<GlassProps>(node)?;
        let b = glass_backdrop(p.variant, p.tint, nd_theme::color::is_dark(look.background), look.control);
        let children = self.painted(id, Some(b.fallback), None, "glass", || self.child_elements(node, window, cx));
        Some(glass_frame(p, b, self.ink_text()).children(children).into_any_element())
    }

    fn form(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let p = props::<FormProps>(node)?;
        let title = p.title.clone().map(|t| self.form_title(id, t, p.title_pinned));
        let children = self.child_elements(node, window, cx);
        Some(self.form_frame(id, title, p.title_pinned, children, window))
    }

    fn form_title(&self, id: NodeId, title: SharedString, pinned: bool) -> AnyElement {
        let theme = self.theme();
        let s = &theme.spacing;
        // WinUI sets a page's title in TitleLarge (28 px semibold); elsewhere the title style.
        let size = if theme.preset == nd_theme::Preset::Fluent {
            theme.type_scale.large_title
        } else {
            theme.type_scale.title
        };
        self.text_run(id, &title, Run::sized(size.as_f32()).weight(FontWeight::SEMIBOLD), None, None);
        div()
            .flex_none()
            .text_size(size)
            .font_weight(FontWeight::SEMIBOLD)
            .child(title)
            .when(pinned, |title| title.px(s.md).pt(s.md))
            .into_any_element()
    }

    /// The form scrolls itself, like AppKit's: rows past its height scroll under it rather than
    /// drawing over what follows. Its title scrolls with the rows unless pinned.
    fn form_frame(
        &self,
        id: NodeId,
        title: Option<AnyElement>,
        pinned: bool,
        children: Vec<AnyElement>,
        window: &mut gpui::Window,
    ) -> AnyElement {
        let theme = self.theme();
        let s = &theme.spacing;
        let rows = div().id(ElementId::Integer(id.0)).overflow_y_scroll().flex().flex_col().gap(s.xl).p(s.md);
        match (title, pinned) {
            (Some(title), true) => {
                let rows = self.scrolled(id, rows.children(children), crate::scrollbar::Fit::Flex, window);
                div().size_full().flex().flex_col().child(title).child(rows).into_any_element()
            }
            (title, _) => {
                self.scrolled(id, rows.children(title).children(children), crate::scrollbar::Fit::Fill, window)
            }
        }
    }

    fn form_section(
        &self,
        id: NodeId,
        node: &Node,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let p = props::<FormSectionProps>(node)?;
        let secondary = self.theme().text.secondary;
        if let Some(title) = &p.title {
            self.text_run(id, title, Run::BODY.weight(FontWeight::SEMIBOLD), Some(secondary), None);
        }
        let fill = Some(self.look().control);
        let rows = self.grounded(Ground::Raised, || {
            self.painted(id, fill, None, "form section", || self.child_elements(node, window, cx))
        });
        if let Some(footer) = &p.footer {
            self.text_run(id, footer, Run::sized(14.), Some(secondary), None);
        }
        Some(self.section_frame(p, rows))
    }

    fn section_frame(&self, p: &FormSectionProps, rows: Vec<AnyElement>) -> AnyElement {
        let (look, theme) = (self.look(), self.theme());
        let s = &theme.spacing;
        let secondary = theme.text.secondary;
        let title =
            p.title.clone().map(|t| div().mb(s.md).font_weight(FontWeight::SEMIBOLD).text_color(secondary).child(t));
        // WinUI draws a card's stroke outside its fill, over the layer under it.
        let edge = if theme.preset == nd_theme::Preset::Fluent {
            nd_theme::color::over(card_stroke(&theme), theme.surface.layer)
        } else {
            look.border
        };
        let rows = div()
            .flex()
            .flex_col()
            .rounded(theme.radius.lg)
            .border_1()
            .border_color(edge)
            .bg(look.control)
            .children(rows);
        let footer = p.footer.clone().map(|t| div().mt(s.sm).text_sm().text_color(secondary).child(t));
        div().flex().flex_col().flex_none().children(title).child(rows).children(footer).into_any_element()
    }

    fn form_row(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let p = props::<FormRowProps>(node)?;
        let text = self.row_text(id, p);
        let children = self.child_elements(node, window, cx);
        Some(self.row_frame(text, children))
    }

    /// The label and help of a form row.
    fn row_text(&self, id: NodeId, p: &FormRowProps) -> AnyElement {
        let label = self.text_run(id, &p.label, Run::BODY, None, None);
        let help = p.help.clone().map(|h| {
            let color = self.text_run(id, &h, Run::sized(14.), Some(self.theme().text.secondary), None);
            div().text_sm().text_color(color).child(h)
        });
        // The text column may shrink below its unwrapped width, so help wraps and leaves the
        // control its room.
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().text_color(label).child(p.label.clone()))
            .children(help)
            .into_any_element()
    }

    fn row_frame(&self, text: AnyElement, children: Vec<AnyElement>) -> AnyElement {
        let theme = self.theme();
        let s = &theme.spacing;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.md)
            .min_h(theme.control.row)
            .px(s.md)
            .py(s.sm)
            .child(text)
            .children(children)
            .into_any_element()
    }

    fn search_item(
        &self,
        id: NodeId,
        node: &Node,
        field: NodeId,
        search: &TextFieldProps,
        window: &mut gpui::Window,
    ) -> Option<AnyElement> {
        let theme = self.theme();
        let tip = props::<ToolbarItemProps>(node)?.tooltip.as_ref().or(search.tooltip.as_ref());
        let name =
            search.label.as_ref().or(tip).or(search.placeholder.as_ref()).cloned().unwrap_or_else(|| "Search".into());
        Some(
            search_toggle(
                id,
                name,
                self.search_shown(field, window),
                self.ink_text(),
                theme.radius.md,
                self.search_mode(field),
            )
            .when_some(tip, |button, text| crate::overlay::hover_tip(button, &theme, text.clone()))
            .into_any_element(),
        )
    }

    fn separator(&self, id: NodeId, node: &Node) -> Option<AnyElement> {
        let look = self.look();
        let p = props::<SeparatorProps>(node)?;
        self.painted(id, Some(look.border), None, "separator", || ());
        let line = div().bg(look.border);
        Some(if p.vertical { line.w(px(1.)).h_full() } else { line.h(px(1.)).w_full() }.into_any_element())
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
        column.push(body.children(rest).into_any_element());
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
        let narrow = sidebar.is_some_and(|(_, p)| {
            window.viewport_size().width.as_f32() < p.min_width.unwrap_or(PANE_MIN_WIDTH) + NARROW_CONTENT
        });
        let mut folds = self.backend.narrow_sidebars.borrow_mut();
        if narrow == folds.contains_key(&scaffold) {
            return;
        }
        self.backend.close_sidebar(scaffold, false);
        let report = if narrow {
            let open =
                sidebar.filter(|(_, p)| !p.collapsed && !self.backend.hidden_sidebars.borrow().contains(&scaffold));
            let restore = open.map(|(pane, _)| pane);
            folds.insert(scaffold, SidebarFold { restore, awaiting_feedback: restore.is_some() });
            restore.is_some()
        } else {
            folds
                .remove(&scaffold)
                .and_then(|fold| fold.restore)
                .is_some_and(|id| sidebar.is_some_and(|(pane, _)| pane == id))
        };
        drop(folds);
        if let Some((pane, _)) = sidebar {
            self.backend.pane_slides.borrow_mut().remove(&pane);
            if report {
                self.backend.state.borrow().events.emitter(pane).emit(PaneCollapsed { collapsed: narrow });
            }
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
        let width = self.dragged_width(id, p).or(p.width).or(p.min_width).unwrap_or(220.);
        let look = self.look();
        // `.overlay-pane`: libadwaita's sidebar takes the window's colour once it lies over the content.
        let adwaita = theme.preset == nd_theme::Preset::Adwaita;
        let ground = if adwaita { theme.palette.surface } else { theme.surface.sidebar };
        let content = self.grounded(Ground::Window, || {
            self.painted(id, Some(ground), None, "pane", || self.panel_children(node, window, cx))
        });
        let panel = styled(&p.style)
            .id(ElementId::NamedInteger("nd-overlaid-sidebar".into(), id.0))
            .absolute()
            .top_0()
            .left(px((shown - 1.) * width))
            .h_full()
            .w(px(width))
            .flex()
            .flex_col()
            .bg(ground)
            .border_r_1()
            .border_color(look.border)
            .shadow(vec![gpui::BoxShadow {
                color: gpui::black().opacity(0.12 * shown),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(12.),
                spread_radius: px(0.),
                inset: false,
            }])
            .occlude()
            .map(|panel| self.forward_scroll(id, panel))
            .children(content);
        let (backend, wake) = (self.backend.clone(), self.wake.clone());
        let catcher = div()
            .id(ElementId::NamedInteger("nd-overlaid-sidebar-dismiss".into(), id.0))
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w(window.viewport_size().width)
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                backend.dismiss_sidebar(scaffold);
                cx.stop_propagation();
                wake(cx);
                window.refresh();
            });
        let layer = div().absolute().top_0().left_0().h_full().when(open, |l| l.child(catcher)).child(panel);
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
        let now = self.backend.pane_now();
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
            .when(progress > 0. && progress < 1., |edge| edge.occlude())
            .on_hover(move |inside: &bool, window, cx| {
                let now = cx.background_executor().now();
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
        // GPUI rechecks hover on paint. The moving panel must never cover and uncover the strip.
        let mut slot = div().relative().flex_none().w(px(0.)).h_full().child(gpui::deferred(edge).with_priority(2));
        if progress > 0. || shown {
            let width = p.width.unwrap_or(240.).max(p.min_width.unwrap_or(0.));
            let reduce = self.backend.platform_reduce_motion() == Some(true);
            let x = if reduce { INSET } else { INSET + (progress - 1.) * (width + INSET) };
            let theme = self.theme();
            let (reveals, painted) = (self.backend.reveals.clone(), self.backend.reveals.clone());
            let content = styled(&p.style).size_full().children(self.panel_children(node, window, cx));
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
                .map(|panel| self.forward_scroll(id, panel))
                .on_hover(move |inside: &bool, window, cx| {
                    let left = (!*inside).then(|| cx.background_executor().now());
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

    /// Whether an inspector is the window's second side pane. libadwaita gives a pane inside the
    /// content of another split view the secondary sidebar's colours, until the outer one
    /// collapses into an overlay.
    fn second_pane(&self, node: &Node) -> bool {
        let Some((id, parent)) = node.parent.and_then(|p| Some((p, self.nodes.get(&p)?))) else { return false };
        !self.backend.narrow_sidebars.borrow().contains_key(&id)
            && parent
                .children
                .iter()
                .filter_map(|c| self.nodes.get(c))
                .any(|n| props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Sidebar))
    }

    fn page_offset(&self, id: NodeId, node: &Node) -> f32 {
        let page = node.parent.and_then(|p| self.nodes.get(&p)).and_then(|scaffold| {
            scaffold
                .children
                .iter()
                .filter_map(|c| self.nodes.get(c))
                .filter(|n| props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Sidebar))
                .flat_map(|pane| &pane.children)
                .filter_map(|c| self.nodes.get(c))
                .find_map(|n| props::<nd_components::SourceTreeProps>(n)?.selected.as_ref())
        });
        let mut pages = self.backend.pages.borrow_mut();
        let Some(page) = page else {
            pages.remove(&id);
            return 0.;
        };
        pages.entry(id).or_default().offset(page, self.time, self.backend.platform_reduce_motion() == Some(true))
    }

    /// Whether a pane has an open sidebar beside it in its scaffold.
    fn beside_sidebar(&self, node: &Node) -> bool {
        let Some(parent) = node.parent.and_then(|p| self.nodes.get(&p)) else { return false };
        let rails = self.theme().preset == nd_theme::Preset::Fluent;
        parent.children.iter().filter_map(|c| self.nodes.get(c)).any(|n| {
            props::<PaneProps>(n).is_some_and(|p| {
                p.role == PaneRole::Sidebar
                    && if self.sidebar_hidden(n) { rails && !p.edge_reveal } else { !p.collapsed }
            })
        })
    }

    /// The narrow scaffold whose sidebar `node` sits in: picking a row there takes the overlaid
    /// sidebar away to show what it picked, as libadwaita apps close theirs.
    pub(crate) fn narrow_scaffold_of(&self, node: &Node) -> Option<NodeId> {
        let mut at = node.parent;
        while let Some(id) = at {
            let n = self.nodes.get(&id)?;
            if props::<PaneProps>(n).is_some_and(|p| p.role == PaneRole::Sidebar) {
                return n.parent.filter(|s| self.backend.narrow_sidebars.borrow().contains_key(s));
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
            if let Some(p) = props::<PaneProps>(n).filter(|p| p.role == PaneRole::Sidebar) {
                let narrow = n.parent.is_some_and(|s| self.backend.narrow_sidebars.borrow().contains_key(&s));
                return !p.edge_reveal && !narrow && self.sidebar_hidden(n);
            }
            at = n.parent;
        }
        false
    }

    /// While the pane slides open or shut, the share of it shown and its width. `None` once it
    /// rests, and on the first draw: a pane the window opens with is simply there.
    fn pane_slide(&self, id: NodeId, open: bool, theme: &nd_theme::Theme) -> Option<(f32, f32)> {
        // One time for the whole frame: the headers read the slide before the panes do.
        let now = self.pane_time.get().unwrap_or_else(|| self.backend.pane_now());
        self.pane_time.set(Some(now));
        let mut slides = self.backend.pane_slides.borrow_mut();
        let slide = slides.entry(id).or_insert(PaneSlide {
            open,
            from: if open { 1. } else { 0. },
            since: now,
            width: None,
            drawn: None,
            floated: false,
        });
        let duration = theme.motion.normal.as_secs_f32() * crate::reveal::slowdown();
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
        let slides = self.backend.pane_slides.borrow();
        let sliding = |c: &NodeId| slides.get(c).is_some_and(|s| s.drawn.is_some());
        if row[at + 1..]
            .iter()
            .any(|c| pane(c).is_some_and(|p| p.role == PaneRole::Inspector && (!p.collapsed || sliding(c))))
        {
            return None;
        }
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
        let now = self.backend.pane_now();
        let Some(reveal) = self.backend.reveals.borrow_mut().remove(&id) else { return };
        if reveal.shown() {
            self.backend.state.borrow().events.emitter(id).emit(SidebarRevealed { revealed: false });
        }
        if reveal.progress(now) <= 0. {
            return;
        }
        let slide = PaneSlide { open: true, from: 0., since: now, width: None, drawn: None, floated: true };
        self.backend.pane_slides.borrow_mut().insert(id, slide);
    }

    fn forget_bounds(&self, node: &Node) {
        for c in &node.children {
            self.backend.bounds.borrow_mut().remove(c);
            if let Some(n) = self.nodes.get(c) {
                self.forget_bounds(n);
            }
        }
    }

    fn sidebar_hidden(&self, pane: &Node) -> bool {
        pane.parent.is_some_and(|scaffold| {
            self.backend.hidden_sidebars.borrow().contains(&scaffold)
                || self.backend.narrow_sidebars.borrow().contains_key(&scaffold)
        })
    }

    /// The toolbar's sidebar toggle: shows and hides its scaffold's sidebar, as AppKit's
    /// `toggleSidebar:` collapses the split view without the app's state changing.
    fn sidebar_toggle(&self, id: NodeId, theme: &nd_theme::Theme) -> AnyElement {
        let look = self.look();
        let backend = self.backend.clone();
        let wake = self.wake.clone();
        let scaffold = backend.toggle_scaffold(id);
        let expanded = scaffold.is_some_and(|s| backend.sidebar_expanded(s));
        // WinUI's TitleBar pane toggle: 40 wide, 2 px clear of the 48 px bar's edges.
        let secondary = theme.text.secondary;
        let (width, height) = match theme.preset {
            nd_theme::Preset::Fluent => (px(40.), px(44.)),
            nd_theme::Preset::Adwaita => (px(34.), px(34.)),
            _ => (theme.control.regular, theme.control.regular),
        };
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        let (hover, active) = if theme.preset == nd_theme::Preset::Adwaita {
            // `%button_basic_flat`.
            let ink = self.ink_text();
            let tint = |share: f32| nd_theme::color::with_alpha(ink, ink.a * share);
            (tint(0.07), tint(0.16))
        } else if fluent {
            (look.subtle_hover, look.subtle_active)
        } else {
            (look.control_hover, look.control_hover)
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
            .hover(move |s| s.bg(hover))
            .active(move |s| {
                let s = s.bg(active);
                if fluent { s.text_color(secondary) } else { s }
            })
            .occlude()
            // The title row's own press starts a window move.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .role(gpui::Role::Button)
            .aria_label("Toggle Sidebar")
            .aria_expanded(expanded)
            .map(|button| crate::overlay::hover_tip(button, theme, "Toggle Sidebar".into()))
            .on_click(move |_, window, cx| {
                if let Some(scaffold) = scaffold {
                    backend.toggle_pane(scaffold);
                    wake(cx);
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
        let (rest, hover, active) = match (selected, fluent) {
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
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(active))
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
                if selected {
                    self.painted(id, Some(theme.accent), None, "selected tab", || ());
                }
                tab.h(theme.control.regular)
                    .px(s.md)
                    .gap(s.sm)
                    .children(icon(color, 16.))
                    .child(label(color, Run::BODY))
            }
            nd_theme::Preset::MacOs => self.painted(id, selected.then_some(rest), None, "selected tab", || {
                let (glyph, text) = if selected { (theme.accent, ink) } else { (secondary, secondary) };
                tab.flex_col().gap(px(2.)).px(s.sm).py(px(3.)).min_w(px(56.)).children(icon(glyph, 20.)).child(
                    label(text, Run::sized(theme.type_scale.footnote.as_f32())).text_size(theme.type_scale.footnote),
                )
            }),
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
    fn group_tabs(&self, node: &Node, items: &mut Vec<AnyElement>, centered: &mut Option<(usize, Center)>) -> bool {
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
        let min_h = match theme.preset {
            nd_theme::Preset::Adwaita => px(47.),
            _ => theme.control.regular + s.sm * 2.,
        };
        let selected = props::<ToolbarProps>(node).and_then(|t| t.selected_tab.as_ref()).and_then(|active| {
            node.children
                .iter()
                .copied()
                .find(|c| self.nodes.get(c).and_then(props::<ToolbarTabProps>).is_some_and(|p| p.id == *active))
        });
        let row = if let Some(tab) = selected.filter(|_| element_id == ElementId::Integer(id.0)) {
            let ink = self.ink_text();
            let face = if theme.preset == nd_theme::Preset::Fluent {
                crate::selection::underline(theme.accent, px(1.))
            } else {
                div().rounded(theme.radius.md).bg(nd_theme::color::with_alpha(ink, ink.a * 0.1))
            };
            // Toolbar tabs may be grouped, centred or interleaved with other items.
            let bounds = self.backend.bounds.clone();
            crate::selection::track_at(tab, face, self.selection_time(), None, move |_| {
                let b = bounds.borrow().get(&tab).copied()?;
                Some(gpui::Bounds::new(
                    gpui::point(px(b.origin.x), px(b.origin.y)),
                    gpui::size(px(b.size.width), px(b.size.height)),
                ))
            })
        } else {
            div()
        };
        let mut row = row.id(element_id).p(s.sm).min_h(min_h);
        // libadwaita reserves a pixel for the shade even when the toolbar is flat.
        if theme.preset == nd_theme::Preset::Adwaita {
            row = row.pb(s.sm + px(1.));
        }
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
        let backdrop = self.backdrop_shows(theme.materials.toolbar);
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        let edge = !fluent && theme.preset != nd_theme::Preset::Adwaita && !backdrop;
        // In an inactive window libadwaita draws a title row's content at half opacity, as
        // WinUI draws its deactivated title bar's.
        let content = 1. - 0.5 * self.inactive(id, window);
        let row = row
            .flex()
            .flex_row()
            .items_center()
            .gap(s.sm)
            .w_full()
            .opacity(content)
            .window_control_area(WindowControlArea::Drag)
            .children(items);
        let row = if crate::window_handle::applies(theme.preset) {
            row.on_mouse_down(MouseButton::Left, crate::window_handle::press_bar)
                .child(crate::window_handle::handle_of(Some(id)))
        } else {
            row.on_mouse_down(MouseButton::Left, crate::render::press_title_bar)
        };
        let row = div()
            .w_full()
            .flex_none()
            .when(fluent && !backdrop, |d| d.bg(theme.surface.sidebar))
            .when(edge, |d| d.border_b_1().border_color(look.border))
            .child(row);
        if self.ghost || self.picture || self.in_panel.get() {
            return row.into_any_element();
        }
        self.leaves_room(insets);
        let (rows, window_id) = (self.backend.header_rows.clone(), self.window_id);
        div()
            .w_full()
            .flex_none()
            .on_children_prepainted(move |bounds, _, _| {
                for b in bounds.iter().filter(|b| b.origin.y < px(1.)) {
                    let mut rows = rows.borrow_mut();
                    let height = rows.entry(window_id).or_default();
                    *height = height.max(b.size.height.as_f32());
                }
            })
            .child(row)
            .into_any_element()
    }

    /// A toolbar's first search field: the item's index, the field and the width the app gave it.
    /// A persistent one is an item like any other.
    fn toolbar_search(&self, node: &Node) -> Option<(usize, NodeId, f32)> {
        node.children.iter().enumerate().find_map(|(at, c)| {
            let (field, props) = toolbar_search_field(self.nodes, self.nodes.get(c)?)?;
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
        // A draw can still see the previous query while TextChanged is in flight. Its
        // text alone must not put a dismissed field back into search mode.
        let active = requested || focused || bars.get(&field) == Some(&true);
        if active || text {
            bars.insert(field, active);
        } else {
            bars.remove(&field);
        }
        active || text
    }

    /// Opens or closes a toolbar search field's search bar. Opening focuses the field; closing
    /// clears it and gives up its focus, as `GtkSearchBar` leaves search mode.
    fn search_mode(&self, field: NodeId) -> impl Fn(bool, &mut gpui::Window, &mut gpui::App) + 'static {
        let backend = self.backend.clone();
        let (wake, window_id) = (self.wake.clone(), self.window_id);
        move |open, window, cx| {
            if open {
                backend.search_bars.borrow_mut().insert(field, true);
                backend.focus_requests.borrow_mut().insert(window_id, Some(field));
                backend.platform_focus.borrow_mut().push((window_id, Some(field)));
            } else {
                backend.close_search(window_id, field, window, cx);
            }
            wake(cx);
            window.refresh();
        }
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

    /// A sidebar heading can still be mounted on the frame that folds it. Keep the buttons
    /// available in the shared header, without the heading or the spaces that centred it.
    fn folded_toolbar(&self, node: &Node) -> Node {
        let mut folded = node.clone();
        let end = self.over_sidebar(node);
        let mut leading = Vec::new();
        let mut last = Vec::new();
        for id in &node.children[..end] {
            let Some(item) = self.nodes.get(id) else { continue };
            if self.is_sidebar_end(id) {
                last.push(*id);
                continue;
            }
            if props::<SystemItemProps>(item)
                .is_some_and(|p| matches!(p.item, SystemItem::Space | SystemItem::FlexibleSpace))
            {
                continue;
            }
            if self.is_heading(item) {
                self.backend.bounds.borrow_mut().remove(id);
                self.forget_bounds(item);
                continue;
            }
            leading.push(*id);
        }
        folded.children.splice(..end, leading);
        folded.children.extend(last);
        folded
    }

    /// A leading item of nothing but text: it names the sidebar, so it goes with it.
    fn is_heading(&self, item: &Node) -> bool {
        props::<ToolbarItemProps>(item).is_some_and(|p| p.leading)
            && matches!(item.children.as_slice(), [child]
                if self.nodes.get(child).is_some_and(|n| matches!(n.kind, nd_ui::backend::NodeKind::Text)))
    }

    fn is_sidebar_end(&self, id: &NodeId) -> bool {
        self.nodes.get(id).and_then(props::<ToolbarItemProps>).is_some_and(|p| p.sidebar_end)
    }

    /// The width the items over the sidebar take in the content's header once it is shut, each
    /// with the gap after it ([`Self::folded_toolbar`]).
    fn folded_run(&self, over: &[NodeId], gap: f32) -> f32 {
        let kept = over.iter().filter(|c| {
            self.nodes.get(c).is_some_and(|n| {
                let space = props::<SystemItemProps>(n).is_some_and(|p| p.item != SystemItem::ToggleSidebar);
                !space && !self.is_heading(n) && !self.is_sidebar_end(c)
            })
        });
        kept.filter_map(|c| self.backend.bounds(*c)).map(|b| b.size.width + gap).sum()
    }

    /// An item over the sidebar while `shown` of it is on screen: buttons ride to where the
    /// content's header has them, and a heading and the spaces go, their gaps with them.
    fn sliding_item(&self, item: AnyElement, id: &NodeId, first: bool, shown: f32, gap: f32) -> AnyElement {
        let Some(node) = self.nodes.get(id) else { return item };
        let gone = -gap * (1. - shown);
        let near = |d: gpui::Div| if first { d.mr(px(gone)) } else { d.ml(px(gone)) };
        match props::<SystemItemProps>(node).map(|p| p.item) {
            Some(SystemItem::FlexibleSpace) => near(div().flex_1()).into_any_element(),
            Some(SystemItem::Space) => {
                near(div().flex_none().w(px(8. * shown)).overflow_hidden()).child(item).into_any_element()
            }
            _ if self.is_heading(node) => {
                let text = div().flex_none().child(item);
                near(div().flex().min_w_0().overflow_hidden().opacity(shown)).child(text).into_any_element()
            }
            _ => item,
        }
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
    /// the libadwaita look, with a toolbar and a pane beside the content, until it has slid shut.
    fn split_headers(&self, id: NodeId, node: &Node, bars: &[NodeId], theme: &nd_theme::Theme) -> Option<SplitHeaders> {
        if theme.preset != nd_theme::Preset::Adwaita
            || bars.is_empty()
            || self.backend.narrow_sidebars.borrow().contains_key(&id)
        {
            return None;
        }
        let pane = |role: PaneRole| {
            node.children.iter().find_map(|c| {
                let n = self.nodes.get(c)?;
                Some((*c, n, props::<PaneProps>(n).filter(|p| p.role == role)?))
            })
        };
        let sidebar_at = pane(PaneRole::Sidebar).map_or(SidebarAt::Shut, |(c, n, p)| {
            let open = !p.collapsed && !self.sidebar_hidden(n);
            if !p.collapsed && p.edge_reveal {
                self.dock_floated(c);
            }
            match self.pane_slide(c, open, theme) {
                Some((shown, width)) => {
                    let floated = self.backend.pane_slides.borrow().get(&c).is_some_and(|s| s.floated);
                    SidebarAt::Sliding { shown, width, floated }
                }
                None if open => SidebarAt::Open,
                None => SidebarAt::Shut,
            }
        });
        let inspector = pane(PaneRole::Inspector).and_then(|(c, _, p)| match self.pane_slide(c, !p.collapsed, theme) {
            Some((shown, width)) => Some((width * shown).round()),
            None => (!p.collapsed)
                .then(|| self.backend.bounds(c).filter(|b| b.size.width > 0.).map_or(f32::INFINITY, |b| b.size.width)),
        });
        if sidebar_at == SidebarAt::Shut && inspector.is_none() {
            return None;
        }
        Some(SplitHeaders {
            scaffold: id,
            content_ground: pane(PaneRole::Content).filter(|(_, _, p)| p.sidebar_ground).map(|_| Ground::Sidebar),
            sidebar_at,
            inspector,
            overhang: pane(PaneRole::Content).and_then(|(c, n, _)| self.overhang(c, n)).unwrap_or(0.),
            strip: None,
            sidebar: None,
            content: None,
            inspector_header: None,
        })
    }

    /// The header bar the split toolbar left for a pane of the scaffold being built.
    fn take_pane_header(&self, node: &Node, role: PaneRole) -> Option<AnyElement> {
        let mut split = self.split.borrow_mut();
        let split = split.as_mut().filter(|s| node.parent == Some(s.scaffold))?;
        match role {
            PaneRole::Sidebar => split.sidebar.take(),
            PaneRole::Content => split.content.take(),
            PaneRole::Inspector => split.inspector_header.take(),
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
        let weight = if fluent { FontWeight::NORMAL } else { FontWeight::BOLD };
        let color = self.text_run(id, &title, Run::BODY.weight(weight), None, None);
        let label = div().min_w_0().truncate().font_weight(weight).text_color(color).child(title);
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

/// Where a scaffold's sidebar is, for the header bars over it and beside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SidebarAt {
    Open,
    /// `shown` of its `width` is on screen. `floated`: it docks from the edge reveal's panel,
    /// whole, with its header in it.
    Sliding {
        shown: f32,
        width: f32,
        floated: bool,
    },
    Shut,
}

/// A scaffold's header bars while its toolbar splits over its panes, each taken by its pane.
pub(crate) struct SplitHeaders {
    scaffold: NodeId,
    /// The content pane's own ground, where it is not the scaffold's.
    content_ground: Option<Ground>,
    sidebar_at: SidebarAt,
    /// The width of the inspector on screen.
    inspector: Option<f32>,
    /// How far the content runs past the window's edge ([`Build::overhang`]).
    overhang: f32,
    /// The sidebar's header while the sidebar slides: over the panes, its start at the window's.
    strip: Option<AnyElement>,
    sidebar: Option<AnyElement>,
    content: Option<AnyElement>,
    inspector_header: Option<AnyElement>,
}

/// Where a toolbar's `sidebar_end` item leaves one header and comes into the other: `share` of its
/// `width`, faded in from half way. `whole` keeps it as it is.
fn slot(item: Option<AnyElement>, width: f32, share: f32, gap: f32, whole: bool) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .justify_end()
        .when(!whole, |d| {
            d.w(px(width * share)).ml(px(-gap * (1. - share))).overflow_hidden().opacity((2. * share - 1.).max(0.))
        })
        .children(item)
        .into_any_element()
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
fn glass_backdrop(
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Element;

    #[test]
    fn page_entrance_only_rises_on_navigation() {
        let mut motion = PageEntrance::default();
        let a = SharedString::from("a");
        let b = SharedString::from("b");
        assert_eq!(motion.offset(&a, 0., false), 0.);
        assert!((motion.offset(&b, 1., false) - 140.).abs() < 0.001);
        assert!((0.1..40.).contains(&motion.offset(&b, 1.075, false)));
        assert_eq!(motion.offset(&b, 1.301, false), 0.);
        assert_eq!(motion.offset(&a, 2., true), 0.);
        assert_eq!(motion.offset(&a, 2.01, false), 0.);
    }

    #[test]
    fn search_toggle_reports_its_name_and_state_to_accesskit() {
        for (shown, state) in [(false, gpui::Toggled::False), (true, gpui::Toggled::True)] {
            let toggle = search_toggle(NodeId(1), "Search Notes".into(), shown, gpui::black(), px(9.), |_, _, _| {});
            assert_eq!(toggle.a11y_role(), Some(gpui::Role::Button));
            let mut node = gpui::accesskit::Node::new(gpui::Role::Button);
            toggle.write_a11y_info(&mut node);
            assert_eq!(node.label(), Some("Search Notes"));
            assert_eq!(node.toggled(), Some(state));
        }
    }
}
