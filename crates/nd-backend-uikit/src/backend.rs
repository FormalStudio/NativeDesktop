//! The UIKit side of the backend seam (ARCHITECTURE.md 3.15). Retained nodes own UIViews; one
//! transaction is one `CATransaction` with implicit animations off.
//!
//! Chrome intents map to the highest-level system component (3.10): `toolbar()` to the
//! window's `UINavigationBar`, `glass()` to `UIGlassEffect`, overlays to presented view
//! controllers, `scaffold()` to `UISplitViewController` (`crate::scaffold`), whose columns
//! each carry their own navigation bar.
//!
//! Source lists and virtual lists are collection views (`backend::lists`), form controls and
//! forms their UIKit controls and grouped lists (`crate::forms`), tab strips a
//! `UITabBarController`, the command palette and toasts their own presenters, and app-registered
//! kinds go through `crate::custom`. Any other widget kind is [`Native::Unmapped`]: a plain
//! container its composed children lay out in, with one dev warning per kind.
//!
//! Theme: native controls draw with system colours. What an override changes (an accent, a
//! radius scale, a forced appearance) reaches them through [`NativeTheme`], per window from the
//! app and per subtree from a container's [`SubtreeScope`], applied after each transaction.

use std::any::TypeId;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use nd_components::{
    CommandPaletteKind, CommandPaletteProps, Glass, GlassGroup, GlassGroupProps, GlassProps, Pane, PaneProps, PaneRole,
    Scaffold, ScaffoldProps, SeparatorKind, SeparatorProps, SplitKind, SplitPaneKind, SplitPaneProps, SplitProps,
    SubtreeScope, SystemItem, SystemItemProps, TabStripKind, TabStripProps, TabStyle, Titlebar, TitlebarInset,
    TitlebarProps, ToastOverlayKind, ToastOverlayProps, Toolbar, ToolbarItem, ToolbarItemProps, ToolbarProps,
    ToolbarSystemItem, ToolbarTab,
};
use nd_core::{NodeId, Rect, Size, WindowId};
use nd_theme::{NativeTheme, Scheme, Theme, ThemeRefinement, ThemeRegistry};
use nd_ui::backend::{AvailableSpace, Backend, Constraint, NodeKind, Props, PropsPatch, SurfaceOp};
use nd_ui::events::EventQueue;
use nd_ui::overlay::Overlay;
use nd_ui::{Button, ButtonProps, DivProps, OverlayProps, RootProps, WindowControls};
use objc2::rc::Retained;
use objc2::{MainThreadOnly, Message};
use objc2_foundation::MainThreadMarker;
use objc2_quartz_core::CATransaction;
use objc2_ui_kit::{UIBarButtonItem, UIColor, UINavigationController, UIView, UIViewController};

mod automation;
mod lists;
mod screens;

use crate::button::NativeButton;
use crate::events::Wake;
use crate::forms::FormControl;
use crate::glass::{GlassGroupNative, GlassNative};
use crate::look::{Color, TextLook, ViewLook};
use crate::overlay::OverlayNative;
use crate::palette::PaletteNative;
use crate::scaffold::{PaneNative, ScaffoldNative};
use crate::system_colors::style_for;
use crate::tabs::TabsNative;
use crate::toast::ToastNative;
use crate::toolbar::{Entry, ToolbarItemNative, ToolbarNative};
use crate::views::{NdLayerView, NdRootView, NdTextView, cg_rect, place};

enum Native {
    Root(Retained<NdLayerView>),
    Layer(Retained<NdLayerView>),
    Text(Retained<NdTextView>),
    Button(Box<NativeButton>),
    Glass(Box<GlassNative>),
    GlassGroup(GlassGroupNative),
    /// The split view controller; its panes are its columns.
    Scaffold(Box<ScaffoldNative>),
    Pane(Box<PaneNative>),
    Toolbar(ToolbarNative),
    ToolbarItem(ToolbarItemNative),
    /// A toolbar's system item: the inspector toggle shows in a scaffold's content bar, the
    /// rest show nothing.
    SystemItem(SystemItem),
    /// A node iOS draws nothing for: window controls, titlebar insets and toolbar tabs.
    Nothing,
    Titlebar(Retained<NdLayerView>),
    /// `split()` and its panes: plain views laid out by their flex weights. iOS has no
    /// draggable divider between two views, so the ratio is the app's alone.
    Styled(Retained<NdLayerView>),
    /// A forms control (`crate::forms`): text fields, toggles, choices, values, pickers.
    Control(ControlNode),
    Separator(Retained<UIView>, bool),
    /// Presented over its window; never a subview of its parent, which is its anchor.
    Overlay(Box<OverlayNative>),
    /// A widget a crate outside the backend registered (`crate::custom`), or a canvas.
    Custom(Box<dyn crate::custom::CustomNative>),
    /// A widget with no UIKit mapping yet, its composed children laid out inside.
    Unmapped(Retained<NdLayerView>),
    /// A tab strip: a segmented control, or the window's tab bar controller (`crate::tabs`).
    Tabs(Box<TabsNative>),
    /// `toast_overlay()`: a hidden handle; the toasts show over its window (`crate::toast`).
    Toasts(ToastNative),
    /// `command_palette()`: a hidden handle; the palette is a sheet over its window
    /// (`crate::palette`).
    Palette(PaletteNative),
    /// An `nd-virtual` list as a collection view (`crate::virtual_list`).
    List(Box<crate::virtual_list::ListNative>),
    /// `source_tree()` as a sidebar collection view (`crate::source_list`).
    SourceTree(Box<crate::source_list::SourceTreeNative>),
    /// `form()` as an inset grouped list (`crate::form`); its sections and rows have no view.
    Form(Box<crate::form::FormNative>),
    FormSection(nd_components::FormSectionProps, Vec<NodeId>),
    FormRow(nd_components::FormRowProps, Option<NodeId>),
}

pub(crate) struct ControlNode {
    pub control: Box<dyn FormControl>,
    pub kind: nd_ui::backend::WidgetKind,
    pub props: Props,
}

impl Native {
    /// The view the parent holds.
    fn view(&self) -> Option<&UIView> {
        match self {
            Native::Root(v) | Native::Layer(v) | Native::Titlebar(v) | Native::Styled(v) | Native::Unmapped(v) => {
                Some(v)
            }
            Native::Scaffold(s) => Some(&s.host),
            Native::Pane(p) => Some(&p.content),
            Native::Text(v) => Some(v),
            Native::Button(b) => Some(&b.button),
            Native::Glass(g) => Some(g.view()),
            Native::GlassGroup(g) => Some(g.view()),
            Native::Control(c) => Some(c.control.view()),
            Native::Separator(v, _) => Some(v),
            Native::Custom(c) => Some(c.view()),
            Native::Tabs(t) => Some(t.view()),
            Native::Toasts(t) => Some(t.view()),
            Native::Palette(p) => Some(p.view()),
            Native::List(_) | Native::SourceTree(_) | Native::Form(_) => lists::view(self),
            Native::Toolbar(_)
            | Native::ToolbarItem(_)
            | Native::SystemItem(_)
            | Native::Nothing
            | Native::FormSection(..)
            | Native::FormRow(..)
            | Native::Overlay(_) => None,
        }
    }

    /// The view that becomes first responder when nd focuses the node.
    fn key_view(&self) -> Option<Retained<UIView>> {
        match self {
            Native::Control(c) => Some(c.control.focus_view().retain()),
            Native::Custom(c) => c.focus_view().or_else(|| Some(c.view().retain())),
            _ => self.view().map(|v| v.retain()),
        }
    }

    /// The view children are added to.
    fn container(&self) -> Option<&UIView> {
        match self {
            Native::Root(v) | Native::Layer(v) | Native::Titlebar(v) | Native::Styled(v) | Native::Unmapped(v) => {
                Some(v)
            }
            Native::Scaffold(s) => Some(&s.host),
            Native::Pane(p) => Some(&p.content),
            Native::Glass(g) => Some(&g.content),
            Native::GlassGroup(g) => Some(&g.content),
            Native::Overlay(o) => Some(&o.content),
            Native::Custom(c) => c.container(),
            _ => None,
        }
    }

    /// The layer view behind a container node, for its look and theme.
    fn layer_view(&self) -> Option<&NdLayerView> {
        match self {
            Native::Root(v) | Native::Layer(v) | Native::Titlebar(v) | Native::Styled(v) | Native::Unmapped(v) => {
                Some(v)
            }
            Native::Scaffold(s) => Some(&s.host),
            Native::Pane(p) => Some(&p.content),
            Native::Glass(g) => Some(&g.content),
            Native::GlassGroup(g) => Some(&g.content),
            _ => None,
        }
    }
}

pub(crate) struct WindowRecord {
    pub root: Retained<NdRootView>,
    pub nav: Retained<UINavigationController>,
    pub controller: Retained<UIViewController>,
}

struct State {
    mtm: MainThreadMarker,
    nodes: HashMap<NodeId, Native>,
    windows: HashMap<WindowId, WindowRecord>,
    open: Option<WindowId>,
    events: EventQueue,
    wake: Wake,
    parents: HashMap<NodeId, NodeId>,
    node_window: HashMap<NodeId, WindowId>,
    scopes: HashMap<NodeId, SubtreeScope>,
    window_native: HashMap<WindowId, NativeTheme>,
    /// What windows with no theme of their own get: the app-level override.
    default_native: NativeTheme,
    system_scheme: Scheme,
    theme_dirty: HashSet<WindowId>,
    /// Windows whose navigation bar must be rebuilt at commit.
    bars_dirty: HashSet<WindowId>,
    /// Windows with a scaffold whose split view controller may need a (new) parent at commit.
    scaffolds_dirty: HashSet<WindowId>,
    /// `overflow_*_scroll()` divs: the scroll view inside the div's layer view and the document
    /// their children go in.
    scrolls: HashMap<NodeId, crate::scroll_view::ScrollBox>,
    /// Text nodes with rich text, whose colour tokens resolve again when their theme changes.
    rich_text: HashMap<NodeId, Props>,
    /// The app's resolved themes, for custom widgets that draw their own content.
    registry: Option<ThemeRegistry>,
    warned: HashSet<&'static str>,
    /// `nd-virtual` row tags by row root node.
    row_tags: HashMap<NodeId, nd_virtual::RowTag>,
    /// Forms whose sections or rows changed, rebuilt at commit.
    forms_dirty: HashSet<NodeId>,
    /// The size nd laid each form row's control out at.
    form_sizes: HashMap<NodeId, (f64, f64)>,
    weak: Weak<RefCell<State>>,
}

/// The UIKit backend. A cheap handle: `nd-ui`'s `App` owns one clone as its `Box<dyn Backend>`,
/// window hosts and the chrome services keep others.
#[derive(Clone)]
pub struct UiKitBackend(Rc<RefCell<State>>);

fn props<'a, T: 'static>(props: &'a Props, kind: &str) -> &'a T {
    props.downcast_ref::<T>().unwrap_or_else(|| panic!("{kind} node needs {} props", std::any::type_name::<T>()))
}

fn is<W: 'static>(kind: nd_ui::backend::WidgetKind) -> bool {
    kind.type_id == TypeId::of::<W>()
}

/// The subtree scope a node's props carry, if any.
fn scope_of(p: &Props) -> Option<SubtreeScope> {
    if let Some(d) = p.downcast_ref::<DivProps>() {
        return d.scope.as_ref().and_then(|s| s.get::<SubtreeScope>()).cloned();
    }
    if let Some(g) = p.downcast_ref::<GlassProps>() {
        return Some(g.scope.clone());
    }
    p.downcast_ref::<ScaffoldProps>().map(|s| s.scope.clone())
}

fn gesture_host(div: &DivProps, emit: nd_ui::events::Emit, wake: &Wake) -> Option<crate::gestures::GestureHost> {
    (!div.gestures.is_empty()).then(|| crate::gestures::GestureHost { set: div.gestures, emit, wake: wake.clone() })
}

fn insert_before(list: &mut Vec<NodeId>, node: NodeId, before: Option<NodeId>) {
    list.retain(|n| *n != node);
    let at = before.and_then(|b| list.iter().position(|n| *n == b)).unwrap_or(list.len());
    list.insert(at, node);
}

impl UiKitBackend {
    pub fn new(mtm: MainThreadMarker) -> Self {
        crate::icon_view::register();
        crate::custom::register::<nd_components::media::ImageKind>(crate::image::ImageWidget);
        let state = Rc::new_cyclic(|weak| {
            RefCell::new(State {
                mtm,
                nodes: HashMap::new(),
                windows: HashMap::new(),
                open: None,
                events: EventQueue::default(),
                wake: Wake::default(),
                parents: HashMap::new(),
                node_window: HashMap::new(),
                scopes: HashMap::new(),
                window_native: HashMap::new(),
                default_native: NativeTheme::default(),
                system_scheme: Scheme::Light,
                theme_dirty: HashSet::new(),
                bars_dirty: HashSet::new(),
                scaffolds_dirty: HashSet::new(),
                scrolls: HashMap::new(),
                rich_text: HashMap::new(),
                registry: None,
                warned: HashSet::new(),
                row_tags: HashMap::new(),
                forms_dirty: HashSet::new(),
                form_sizes: HashMap::new(),
                weak: weak.clone(),
            })
        });
        Self(state)
    }

    /// Runs `callback` on the main run loop turn after a native callback queued an event.
    pub fn on_wake(&self, callback: impl Fn() + 'static) {
        self.0.borrow().wake.set_callback(callback);
    }

    pub(crate) fn add_window(&self, id: WindowId, record: WindowRecord) {
        let mut state = self.0.borrow_mut();
        let native = state.window_native.get(&id).cloned().unwrap_or_else(|| state.default_native.clone());
        record.nav.setOverrideUserInterfaceStyle(style_for(native.appearance));
        state.windows.insert(id, record);
        state.theme_dirty.insert(id);
        state.bars_dirty.insert(id);
    }

    pub(crate) fn remove_window(&self, id: WindowId) {
        if let Ok(mut state) = self.0.try_borrow_mut() {
            state.windows.remove(&id);
        }
    }

    pub fn view(&self, node: NodeId) -> Option<Retained<UIView>> {
        self.0.borrow().nodes.get(&node)?.view().map(|v| v.retain())
    }

    /// The bar button item a toolbar button shows as: its own view is not on screen.
    pub(crate) fn bar_item(&self, node: NodeId) -> Option<Retained<UIBarButtonItem>> {
        self.0.borrow().nodes.values().find_map(|n| match n {
            Native::ToolbarItem(item) if item.child == Some(node) => item.bar.borrow().clone(),
            _ => None,
        })
    }

    /// The window a node lives in now.
    pub fn node_window(&self, node: NodeId) -> Option<WindowId> {
        self.0.borrow().node_window.get(&node).copied()
    }

    /// The controller alerts and menus present over in `window`: its topmost presented one.
    pub fn top_controller(&self, window: WindowId) -> Option<Retained<UIViewController>> {
        let state = self.0.borrow();
        let mut top: Retained<UIViewController> = Retained::into_super(state.windows.get(&window)?.nav.clone());
        while let Some(next) = top.presentedViewController() {
            top = next;
        }
        Some(top)
    }

    /// Reports side pane widths the split view changed since the last check.
    fn check_resizes(&self) {
        let Ok(state) = self.0.try_borrow() else { return };
        let mut fired = false;
        for (node, native) in &state.nodes {
            if let Native::Pane(p) = native
                && let Some(event) = p.take_resize()
            {
                state.events.emitter(*node).emit(event);
                fired = true;
            }
        }
        if fired {
            state.wake.wake();
        }
    }

    /// The scheme windows follow when nothing forces one; subtree overrides resolve against it.
    pub fn set_system_scheme(&self, scheme: Scheme) {
        let mut state = self.0.borrow_mut();
        if state.system_scheme != scheme {
            state.system_scheme = scheme;
            let windows: Vec<WindowId> = state.windows.keys().copied().collect();
            state.theme_dirty.extend(windows);
            if state.open.is_none() {
                state.apply_dirty_themes();
            }
        }
    }

    /// What native controls take from the window's theme (app and window overrides merged).
    pub fn set_window_theme(&self, window: WindowId, theme: NativeTheme) {
        let mut state = self.0.borrow_mut();
        if state.window_native.get(&window) == Some(&theme) {
            return;
        }
        if let Some(record) = state.windows.get(&window) {
            record.nav.setOverrideUserInterfaceStyle(style_for(theme.appearance));
        }
        state.window_native.insert(window, theme);
        state.theme_dirty.insert(window);
        if state.open.is_none() {
            state.apply_dirty_themes();
        }
    }

    /// The theme windows without one of their own get (the app-level override).
    pub fn set_default_theme(&self, theme: NativeTheme) {
        let mut state = self.0.borrow_mut();
        if state.default_native != theme {
            state.default_native = theme;
            let windows: Vec<WindowId> = state.windows.keys().copied().collect();
            state.theme_dirty.extend(windows);
            if state.open.is_none() {
                state.apply_dirty_themes();
            }
        }
    }

    /// The app's theme registry, which custom widgets draw their own content from.
    pub fn set_theme_registry(&self, registry: ThemeRegistry) {
        let mut state = self.0.borrow_mut();
        state.registry = Some(registry);
        state.retheme_custom(None);
    }

    /// The app's forced appearance; `None` follows the system. Every window's controller takes
    /// it unless the window forces its own.
    pub fn set_app_appearance(&self, scheme: Option<Scheme>) {
        let state = self.0.borrow();
        for (id, record) in &state.windows {
            let own = state.window_native.get(id).and_then(|t| t.appearance);
            record.nav.setOverrideUserInterfaceStyle(style_for(own.or(scheme)));
        }
    }
}

impl State {
    fn window(&self) -> &WindowRecord {
        let id = self.open.expect("seam ops arrive inside begin/commit");
        self.windows.get(&id).unwrap_or_else(|| panic!("window {id:?} has no host"))
    }

    fn native(&self, node: NodeId) -> &Native {
        self.nodes.get(&node).unwrap_or_else(|| panic!("{node:?} is not a live node"))
    }

    fn view(&self, node: NodeId) -> Option<&UIView> {
        self.native(node).view()
    }

    /// Warns once per widget kind that UIKit shows it as a plain container.
    fn unmapped(&mut self, name: &'static str) {
        if cfg!(debug_assertions) && self.warned.insert(name) {
            eprintln!("nd: {name} has no UIKit mapping yet; its children lay out in a plain view.");
        }
    }

    /// Asks `window` to lay out again and the backend to check pane widths: what a column the
    /// split view resized or gave new bars needs.
    fn pane_hook(&self, window: WindowId) -> crate::scaffold::Hook {
        let root = self.windows.get(&window).map(|r| objc2::rc::Weak::from_retained(&r.root));
        let weak = self.weak.clone();
        // Columns resize inside UIKit's layout pass, after the root's; the next turn lays the
        // panes' content out at their new size.
        Rc::new(move || {
            let (root, weak) = (root.clone(), weak.clone());
            crate::events::defer(move || {
                if let Some(root) = root.and_then(|r| r.load()) {
                    root.setNeedsLayout();
                }
                if let Some(state) = weak.upgrade() {
                    UiKitBackend(state).check_resizes();
                }
            });
        })
    }

    /// The scaffold in `window`, if it has one.
    fn scaffold(&self, window: WindowId) -> Option<&ScaffoldNative> {
        self.nodes.iter().find_map(|(id, n)| match n {
            Native::Scaffold(s) if self.node_window.get(id) == Some(&window) => Some(&**s),
            _ => None,
        })
    }

    /// The column controllers of `scaffold`, whose bars take the window's toolbar.
    fn columns(&self, scaffold: &ScaffoldNative, record: &WindowRecord) -> crate::toolbar::Columns {
        let column = |role: PaneRole| {
            scaffold.panes.iter().find(|(_, r)| *r == role).and_then(|(n, _)| match self.nodes.get(n) {
                Some(Native::Pane(p)) => p.column.as_ref().map(|c| c.controller.clone()),
                _ => None,
            })
        };
        let sidebar = column(PaneRole::Sidebar);
        crate::toolbar::Columns {
            large: sidebar.is_none(),
            sidebar,
            content: column(PaneRole::Content),
            title: self
                .nodes
                .iter()
                .find(|(_, n)| matches!(n, Native::Scaffold(s) if std::ptr::eq(&**s, scaffold)))
                .map_or_else(|| record.controller.clone(), |(id, _)| self.scaffold_host(*id, record))
                .title(),
        }
    }

    /// Marks the navigation bar of the window `node` is in for a rebuild.
    fn mark_bar(&mut self, node: NodeId) {
        if let Some(window) = self.node_window.get(&node).copied().or(self.open) {
            self.bars_dirty.insert(window);
        }
    }

    /// `node` and every node under it now live in window `to`: nd moved a view between windows.
    fn move_to_window(&mut self, node: NodeId, from: WindowId, to: WindowId) {
        let under = |mut n: NodeId| loop {
            if n == node {
                return true;
            }
            match self.parents.get(&n) {
                Some(p) => n = *p,
                None => return false,
            }
        };
        let moved: Vec<NodeId> =
            self.node_window.iter().filter(|(n, w)| **w == from && under(**n)).map(|(n, _)| *n).collect();
        for n in &moved {
            self.node_window.insert(*n, to);
        }
        self.theme_dirty.insert(from);
        self.theme_dirty.insert(to);
        self.bars_dirty.insert(from);
        self.bars_dirty.insert(to);
    }

    fn overlay_anchor(
        &self,
        parent: NodeId,
        window: Option<WindowId>,
    ) -> (Option<Retained<UIView>>, Option<Retained<UIViewController>>) {
        let anchor = self.nodes.get(&parent).and_then(|p| p.view().or(p.container())).map(|v| v.retain());
        let over = window.and_then(|w| self.windows.get(&w)).map(|r| {
            let mut top: Retained<UIViewController> = Retained::into_super(r.nav.clone());
            while let Some(next) = top.presentedViewController() {
                top = next;
            }
            top
        });
        (anchor, over)
    }

    fn attach(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        self.parents.insert(node, parent);
        if let (Some(from), Some(to)) = (self.node_window.get(&node).copied(), self.node_window.get(&parent).copied())
            && from != to
        {
            self.move_to_window(node, from, to);
        }
        if !self.node_window.contains_key(&node)
            && let Some(window) = self.node_window.get(&parent).copied()
        {
            self.node_window.insert(node, window);
        }
        if let Some(window) = self.node_window.get(&node).copied() {
            self.theme_dirty.insert(window);
        }
        if let Some(Native::Overlay(overlay)) = self.nodes.get(&node) {
            let (anchor, over) = self.overlay_anchor(parent, self.node_window.get(&node).copied());
            overlay.attach(anchor, over);
            return;
        }
        let column = matches!(self.nodes.get(&node), Some(Native::Pane(_)))
            .then(|| self.node_window.get(&node).map(|w| self.pane_hook(*w)))
            .flatten();
        let emit = self.events.emitter(node);
        match self.nodes.get_disjoint_mut([&parent, &node]) {
            [Some(Native::Scaffold(scaffold)), Some(Native::Pane(pane))] => {
                if let Some(hook) = column {
                    scaffold.insert(node, pane, emit, hook);
                }
                self.mark_bar(node);
                return;
            }
            // A toolbar anywhere in the tree is the window's navigation bar.
            [Some(_), Some(Native::Toolbar(toolbar))] => {
                toolbar.dirty.set(true);
                self.mark_bar(node);
                return;
            }
            [Some(Native::Toolbar(toolbar)), Some(_)] => {
                insert_before(&mut toolbar.children, node, before);
                self.mark_bar(parent);
                return;
            }
            [Some(Native::ToolbarItem(item)), Some(_)] => {
                item.child = Some(node);
                self.mark_bar(parent);
                return;
            }
            _ => {}
        }
        if self.attach_widget(parent, node, before) {
            return;
        }
        if let Some(strip) = self.tab_stack(parent) {
            if let Some(Native::Tabs(t)) = self.nodes.get_mut(&strip)
                && let Some(bar) = t.bar.as_mut()
            {
                insert_before(&mut bar.pages, node, before);
            }
            let column = self.tab_column(node).map(|c| c.view.clone());
            if let (Some(column), Some(view)) = (column, self.view(node)) {
                column.addSubview(view);
            }
            return;
        }
        let scroll_doc = self.scrolls.get(&parent).map(|s| Retained::into_super(s.document.clone()));
        let (Some(container), Some(view)) =
            (scroll_doc.as_deref().or_else(|| self.native(parent).container()), self.view(node))
        else {
            return;
        };
        match before.and_then(|b| self.view(b)) {
            Some(sibling) if sibling.superview().is_some_and(|s| std::ptr::eq(&*s, container)) => {
                container.insertSubview_belowSubview(view, sibling)
            }
            _ => container.addSubview(view),
        }
    }

    fn detach(&mut self, node: NodeId) {
        let parent = self.parents.remove(&node);
        if let Some(Native::Overlay(overlay)) = self.nodes.get(&node) {
            overlay.detach();
            return;
        }
        if self.detach_widget(node, parent) {
            return;
        }
        match parent.map(|p| self.nodes.get_disjoint_mut([&p, &node])) {
            Some([Some(Native::Scaffold(scaffold)), Some(Native::Pane(pane))]) => {
                scaffold.remove(node, pane);
                self.mark_bar(node);
            }
            Some([Some(_), Some(Native::Toolbar(_))]) => {
                if let Some(record) = self.node_window.get(&node).and_then(|w| self.windows.get(w)) {
                    crate::toolbar::apply(&record.nav, &record.controller, None);
                }
                self.mark_bar(node);
            }
            Some([Some(Native::Toolbar(toolbar)), Some(_)]) => {
                toolbar.children.retain(|n| *n != node);
                self.mark_bar(node);
            }
            Some([Some(Native::ToolbarItem(item)), Some(_)]) => {
                item.child = None;
                self.mark_bar(node);
            }
            _ => {
                if let Some(strip) = parent.and_then(|p| self.tab_stack(p))
                    && let Some(Native::Tabs(t)) = self.nodes.get_mut(&strip)
                    && let Some(bar) = t.bar.as_mut()
                {
                    bar.pages.retain(|n| *n != node);
                }
                if let Some(view) = self.nodes.get(&node).and_then(Native::view) {
                    view.removeFromSuperview();
                }
            }
        }
    }

    /// Builds the navigation bar of `window` from the toolbar in its tree, or hides it.
    fn rebuild_bar(&self, window: WindowId) {
        let Some(record) = self.windows.get(&window) else { return };
        let scaffold = self.scaffold(window);
        // A toolbar in a tab's page is that tab's bar; any other is the window's.
        let mut toolbar = None;
        let mut tabbed: Vec<Retained<UIViewController>> = Vec::new();
        for (id, n) in &self.nodes {
            let Native::Toolbar(t) = n else { continue };
            if self.node_window.get(id) != Some(&window) || !self.parents.contains_key(id) {
                continue;
            }
            match self.hosting_column(*id) {
                Some(controller) => {
                    let columns = crate::toolbar::Columns {
                        sidebar: None,
                        title: controller.title(),
                        content: Some(controller.clone()),
                        large: true,
                    };
                    crate::toolbar::apply_columns(&columns, Some((&t.props, self.bar_entries(t, None))));
                    tabbed.push(controller);
                }
                None => toolbar = Some(t),
            }
        }
        for tabs in self.nodes.values() {
            let Native::Tabs(t) = tabs else { continue };
            for column in t.bar.iter().flat_map(|b| &b.columns) {
                if !tabbed.iter().any(|c| std::ptr::eq(&**c, &*column.controller)) {
                    let columns = crate::toolbar::Columns {
                        sidebar: None,
                        title: column.controller.title(),
                        content: Some(column.controller.clone()),
                        large: true,
                    };
                    crate::toolbar::apply_columns(&columns, None);
                }
            }
        }
        let Some(toolbar) = toolbar else {
            crate::toolbar::apply(&record.nav, &record.controller, None);
            if let Some(scaffold) = scaffold {
                crate::toolbar::apply_columns(&self.columns(scaffold, record), None);
            }
            return;
        };
        let entries = self.bar_entries(toolbar, scaffold);
        match scaffold {
            // The split's columns carry the bars; the window's own stays hidden under them.
            Some(scaffold) => {
                crate::toolbar::apply(&record.nav, &record.controller, None);
                crate::toolbar::apply_columns(&self.columns(scaffold, record), Some((&toolbar.props, entries)));
            }
            None => crate::toolbar::apply(&record.nav, &record.controller, Some((&toolbar.props, entries))),
        }
    }

    /// The tab column page `node` lays out in, while a tab bar hosts it.
    fn tab_column(&self, node: NodeId) -> Option<&crate::scaffold::Column> {
        self.nodes.values().find_map(|n| match n {
            Native::Tabs(t) => t.column_of(node),
            _ => None,
        })
    }

    /// The tab strip whose page stack `stack` is, while a tab bar hosts its pages.
    fn tab_stack(&self, stack: NodeId) -> Option<NodeId> {
        self.nodes.iter().find_map(|(id, n)| match n {
            Native::Tabs(t) if t.bar.as_ref().is_some_and(|b| b.stack == stack) => Some(*id),
            _ => None,
        })
    }

    /// Hands a tab view that is the window to a tab bar controller: its strip's view (a tab
    /// view's root) fills the window's content, and its presentation leaves the choice to the
    /// platform. Runs at commit, once the frames say where the tab view sits.
    fn promote_tabs(&mut self, window: WindowId) {
        let Some(record) = self.windows.get(&window) else { return };
        let content = record.root.content().bounds().size;
        let controller = record.controller.clone();
        let strips: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|(id, n)| {
                matches!(n, Native::Tabs(t) if t.bar.is_none() && t.props.presentation == TabStyle::Automatic)
                    && self.node_window.get(id) == Some(&window)
            })
            .map(|(id, _)| *id)
            .collect();
        for strip in strips {
            let Some(tab_view) = self.parents.get(&strip).copied() else { continue };
            let Some(view) = self.nodes.get(&tab_view).and_then(Native::view) else { continue };
            let fills = view.frame().size == content
                && view.superview().is_some_and(|s| std::ptr::eq(&*s, &**record.root.content()));
            if !fills {
                continue;
            }
            let Some(stack) = self.parents.iter().find(|(n, p)| **p == tab_view && **n != strip).map(|(n, _)| *n)
            else {
                continue;
            };
            let Some(stack_view) = self.nodes.get(&stack).and_then(Native::container).map(|v| v.retain()) else {
                continue;
            };
            let pages: Vec<(NodeId, Retained<UIView>)> = stack_view
                .subviews()
                .iter()
                .filter_map(|sub| {
                    let node =
                        self.parents.iter().filter(|(_, p)| **p == stack).map(|(n, _)| *n).find(|n| {
                            self.nodes.get(n).and_then(Native::view).is_some_and(|v| std::ptr::eq(v, &*sub))
                        })?;
                    Some((node, sub.retain()))
                })
                .collect();
            let hook = self.pane_hook(window);
            if let Some(Native::Tabs(t)) = self.nodes.get_mut(&strip) {
                t.promote(&controller, stack, pages, hook);
            }
            self.bars_dirty.insert(window);
            self.scaffolds_dirty.insert(window);
        }
    }

    /// The controller a scaffold's split view controller is the child of: the tab column it
    /// lays out in, else the window's.
    fn scaffold_host(&self, scaffold: NodeId, record: &WindowRecord) -> Retained<UIViewController> {
        let parent = self.parents.get(&scaffold).copied();
        parent.and_then(|p| self.hosting_column(p)).unwrap_or_else(|| record.controller.clone())
    }

    /// Puts each scaffold's split view controller under its host: a scaffold in a tab's page
    /// fills that tab (whose own bar hides under the split's column bars), any other the window.
    fn place_scaffolds(&mut self, window: WindowId) {
        let Some(record) = self.windows.get(&window) else { return };
        for (id, native) in &self.nodes {
            let Native::Scaffold(s) = native else { continue };
            if self.node_window.get(id) != Some(&window) {
                continue;
            }
            let host = self.scaffold_host(*id, record);
            if !std::ptr::eq(&*host, &*record.controller)
                && let Some(nav) = host.navigationController()
            {
                nav.setNavigationBarHidden_animated(true, false);
            }
            let split = s.split.clone();
            // Adding a child controller mid-transaction would run its appearance callbacks
            // inside the window's layout pass.
            crate::events::defer(move || {
                if split.parentViewController().is_some_and(|p| !std::ptr::eq(&*p, &*host)) {
                    crate::scaffold::uninstall(&split);
                }
                crate::scaffold::install(&split, &host);
            });
        }
        self.bars_dirty.insert(window);
    }

    /// The controller of the tab column `node` lays out in, if it is in a tab bar's page and
    /// not inside a scaffold there, whose columns have their own bars.
    fn hosting_column(&self, node: NodeId) -> Option<Retained<UIViewController>> {
        let mut at = Some(node);
        while let Some(n) = at {
            if matches!(self.nodes.get(&n), Some(Native::Scaffold(_))) {
                return None;
            }
            for native in self.nodes.values() {
                if let Native::Tabs(t) = native
                    && let Some(column) = t.column_of(n)
                {
                    return Some(column.controller.clone());
                }
            }
            at = self.parents.get(&n).copied();
        }
        None
    }

    /// What `toolbar`'s items show in a bar.
    fn bar_entries(&self, toolbar: &ToolbarNative, scaffold: Option<&ScaffoldNative>) -> Vec<Entry> {
        toolbar
            .children
            .iter()
            .filter_map(|child| {
                let item = match self.nodes.get(child) {
                    Some(Native::ToolbarItem(item)) => item,
                    Some(Native::SystemItem(SystemItem::ToggleInspector)) => {
                        let scaffold = scaffold.filter(|s| s.has(PaneRole::Inspector))?;
                        return Some(Entry::Item(scaffold.inspector_toggle(), crate::toolbar::Placement::Trailing));
                    }
                    _ => return None,
                };
                let placement = crate::toolbar::placement(&item.props);
                let entry = match self.nodes.get(&item.child?)? {
                    Native::Button(b) => {
                        let mut kept = item.bar.borrow_mut();
                        let bar = match kept.as_ref() {
                            Some(bar) => {
                                bar.setPrimaryAction(Some(&b.bar_action()));
                                bar.clone()
                            }
                            None => kept
                                .insert(UIBarButtonItem::initWithPrimaryAction(
                                    UIBarButtonItem::alloc(self.mtm),
                                    Some(&b.bar_action()),
                                ))
                                .clone(),
                        };
                        bar.setEnabled(b.props().enabled);
                        Entry::Item(bar, placement)
                    }
                    Native::Nothing => return None,
                    Native::Control(c) if let Some(search) = c.control.search_controller() => Entry::Search(search),
                    other => {
                        let view = other.view()?.retain();
                        if item.props.centered {
                            Entry::Title(view)
                        } else {
                            Entry::Item(crate::toolbar::custom(self.mtm, &view), placement)
                        }
                    }
                };
                Some(entry)
            })
            .collect()
    }

    /// The window's background runs edge to edge under the bars and the home indicator: the
    /// colour of the first full-size view at the root, else the system background.
    fn paint_edges(&self, window: WindowId) {
        let Some(record) = self.windows.get(&window) else { return };
        let content = record.root.content();
        let size = content.bounds().size;
        let mut color = None;
        for child in content.subviews().iter() {
            let Some(layer) = child.downcast_ref::<NdLayerView>() else { continue };
            if child.frame().size == size
                && let Some(background) = layer.look().background
            {
                color = Some(background.ui_color());
                break;
            }
        }
        record.root.setBackgroundColor(Some(&color.unwrap_or_else(UIColor::systemBackgroundColor)));
    }

    /// The theme native controls see at `node`: the window's, refined by every scope above.
    fn effective(&self, node: NodeId, memo: &mut HashMap<NodeId, NativeTheme>) -> NativeTheme {
        if let Some(t) = memo.get(&node) {
            return t.clone();
        }
        let base = match self.parents.get(&node) {
            Some(parent) => self.effective(*parent, memo),
            None => self
                .node_window
                .get(&node)
                .and_then(|w| self.window_native.get(w))
                .unwrap_or(&self.default_native)
                .clone(),
        };
        let theme = match self.scopes.get(&node).and_then(|s| s.theme.as_ref()) {
            Some(refinement) => base.refine(refinement, self.system_scheme),
            None => base,
        };
        memo.insert(node, theme.clone());
        theme
    }

    fn apply_theme(&mut self, window: WindowId) {
        let mut memo = HashMap::new();
        let nodes: Vec<NodeId> = self.node_window.iter().filter(|(_, w)| **w == window).map(|(n, _)| *n).collect();
        for node in nodes {
            let theme = self.effective(node, &mut memo);
            let forced: Option<&ThemeRefinement> = self.scopes.get(&node).and_then(|s| s.theme.as_ref());
            let style = forced.and_then(|r| r.appearance).map(|_| style_for(theme.appearance));
            let outer = match self.parents.get(&node) {
                Some(parent) => self.effective(*parent, &mut memo),
                None => theme.clone(),
            };
            let flips =
                theme.appearance.unwrap_or(self.system_scheme) != outer.appearance.unwrap_or(self.system_scheme);
            match self.nodes.get_mut(&node) {
                Some(Native::Glass(g)) => {
                    g.set_radius_scale(theme.radius_scale);
                    g.content.set_radius_scale(theme.radius_scale);
                    if let Some(style) = style {
                        g.view().setOverrideUserInterfaceStyle(style);
                    }
                }
                Some(Native::Button(b)) => b.set_accent(theme.accent),
                Some(Native::Control(c)) => {
                    c.control.set_accent(theme.accent);
                    c.control.set_font_family(theme.font.as_deref());
                    c.control.appearance_changed();
                }
                Some(Native::Text(v)) => v.set_family(theme.font.as_deref()),
                Some(other) => {
                    if let Some(v) = other.layer_view() {
                        v.set_radius_scale(theme.radius_scale);
                        if let Some(style) = style {
                            v.setOverrideUserInterfaceStyle(style);
                        }
                        v.set_surface(flips.then_some(Color::Background));
                    }
                }
                None => {}
            }
        }
    }

    fn apply_dirty_themes(&mut self) {
        let windows: Vec<WindowId> = self.theme_dirty.drain().collect();
        for window in &windows {
            self.apply_theme(*window);
        }
        for window in windows {
            self.retheme_custom(Some(window));
            self.retheme_text(window);
        }
    }

    /// What a text node draws. Rich text resolves its colour tokens under the node's theme,
    /// which plain text never needs.
    fn text_look(&mut self, node: NodeId, window: WindowId, p: &Props) -> TextLook {
        let text: &nd_ui::TextProps = props(p, "Text");
        let theme = text.rich.is_some().then(|| self.theme_of(node, window));
        match theme {
            Some(_) => self.rich_text.insert(node, p.clone()),
            None => self.rich_text.remove(&node),
        };
        TextLook::from_props(text, theme.as_ref())
    }

    fn retheme_text(&mut self, window: WindowId) {
        let nodes: Vec<(NodeId, Props)> = self
            .rich_text
            .iter()
            .filter(|(n, _)| self.node_window.get(n) == Some(&window))
            .map(|(n, p)| (*n, p.clone()))
            .collect();
        for (node, p) in nodes {
            let look = self.text_look(node, window, &p);
            if let Some(Native::Text(view)) = self.nodes.get(&node) {
                view.set_props(&look);
            }
        }
    }

    /// The theme in effect at `node`: its window's, under every subtree scope above it.
    fn theme_of(&self, node: NodeId, window: WindowId) -> Theme {
        let fallback;
        let registry = match &self.registry {
            Some(r) => r,
            None => {
                fallback = ThemeRegistry::default();
                &fallback
            }
        };
        let mut chain = Vec::new();
        let mut at = Some(node);
        while let Some(id) = at {
            if let Some(refinement) = self.scopes.get(&id).and_then(|s| s.theme.clone()) {
                chain.push(refinement);
            }
            at = self.parents.get(&id).copied();
        }
        let mut composed: Option<ThemeRefinement> = None;
        for refinement in chain.into_iter().rev() {
            composed = Some(match composed {
                Some(outer) => refinement.over(&outer),
                None => refinement,
            });
        }
        match composed {
            Some(r) => registry.resolve_subtree(Some(window), &r),
            None => registry.window_theme(window).clone(),
        }
    }

    /// Hands custom widgets in `window` (every window for `None`) the theme at their node.
    fn retheme_custom(&mut self, window: Option<WindowId>) {
        let nodes: Vec<(NodeId, WindowId)> = self
            .nodes
            .iter()
            .filter(|(_, n)| matches!(n, Native::Custom(_)))
            .filter_map(|(id, _)| Some((*id, *self.node_window.get(id)?)))
            .filter(|(_, w)| window.is_none_or(|x| x == *w))
            .collect();
        for (node, window) in nodes {
            let theme = self.theme_of(node, window);
            if let Some(Native::Custom(c)) = self.nodes.get_mut(&node) {
                c.set_theme(&theme);
            }
        }
    }

    fn set_scope(&mut self, node: NodeId, scope: Option<SubtreeScope>) {
        let menu = scope.as_ref().is_some_and(|s| s.context_menu);
        let changed = self.scopes.get(&node) != scope.as_ref();
        match scope {
            Some(s) => self.scopes.insert(node, s),
            None => self.scopes.remove(&node),
        };
        if changed && let Some(window) = self.node_window.get(&node) {
            self.theme_dirty.insert(*window);
        }
        let emit = menu.then(|| self.events.emitter(node));
        match self.nodes.get(&node) {
            Some(Native::Layer(v)) => v.set_menu(emit),
            Some(Native::Glass(g)) => g.content.set_menu(emit),
            _ => {}
        }
    }

    fn custom_cx<'a>(&self, node: NodeId, window: WindowId, p: &'a Props) -> crate::custom::CustomCx<'a> {
        crate::custom::CustomCx {
            mtm: self.mtm,
            node,
            window,
            props: p,
            emit: self.events.emitter(node),
            wake: crate::custom::Waker(self.wake.clone()),
            theme: self.theme_of(node, window),
        }
    }
}

impl Backend for UiKitBackend {
    fn set_event_queue(&mut self, events: EventQueue) {
        self.0.borrow_mut().events = events;
    }

    fn begin(&mut self, window: WindowId) {
        let mut state = self.0.borrow_mut();
        assert!(state.open.is_none(), "transactions do not nest");
        state.open = Some(window);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
    }

    fn create(&mut self, node: NodeId, kind: NodeKind, p: &Props) {
        let mut state = self.0.borrow_mut();
        let mtm = state.mtm;
        let window = state.open.expect("inside a transaction");
        let text_look = (kind == NodeKind::Text).then(|| state.text_look(node, window, p));
        let emit = state.events.emitter(node);
        let wake = state.wake.clone();
        let native = match kind {
            NodeKind::Root => {
                let _: &RootProps = props(p, "Root");
                Native::Root(state.window().root.content().retain())
            }
            NodeKind::View => {
                let div = props::<DivProps>(p, "View");
                let view = NdLayerView::new(mtm, &ViewLook::of_div(div));
                view.set_gestures(gesture_host(div, emit.clone(), &wake));
                view.set_press_target(div.active.is_some().then(|| (emit.clone(), wake.clone())));
                if div.gestures.scroll.any() {
                    state.scrolls.insert(node, crate::scroll_view::ScrollBox::new(mtm, &view, div.gestures.scroll));
                }
                Native::Layer(view)
            }
            NodeKind::Text => {
                let look = text_look.expect("a text node's look");
                let view = NdTextView::new(mtm, &look);
                view.set_link_target(look.has_links().then(|| (emit.clone(), wake.clone())));
                Native::Text(view)
            }
            NodeKind::Widget(w) if is::<Button>(w) => {
                Native::Button(Box::new(NativeButton::new(mtm, emit, wake, props(p, "Button"))))
            }
            NodeKind::Widget(w) if is::<WindowControls>(w) || is::<TitlebarInset>(w) => Native::Nothing,
            NodeKind::Widget(w) if is::<ToolbarSystemItem>(w) => {
                Native::SystemItem(props::<SystemItemProps>(p, "ToolbarSystemItem").item)
            }
            NodeKind::Widget(w) if is::<ToolbarTab>(w) => Native::Nothing,
            NodeKind::Widget(w) if is::<Glass>(w) => Native::Glass(Box::new(GlassNative::new(mtm, props(p, "Glass")))),
            NodeKind::Widget(w) if is::<GlassGroup>(w) => {
                Native::GlassGroup(GlassGroupNative::new(mtm, props::<GlassGroupProps>(p, "GlassGroup").spacing))
            }
            NodeKind::Widget(w) if is::<Scaffold>(w) => {
                let _: &ScaffoldProps = props(p, "Scaffold");
                let scaffold = ScaffoldNative::new(mtm, wake.clone());
                scaffold.set_hook(state.pane_hook(window));
                state.scaffolds_dirty.insert(window);
                Native::Scaffold(Box::new(scaffold))
            }
            NodeKind::Widget(w) if is::<Pane>(w) => {
                Native::Pane(Box::new(PaneNative::new(mtm, props::<PaneProps>(p, "Pane"))))
            }
            NodeKind::Widget(w) if is::<Toolbar>(w) => Native::Toolbar(ToolbarNative::new(props(p, "Toolbar"))),
            NodeKind::Widget(w) if is::<ToolbarItem>(w) => {
                Native::ToolbarItem(ToolbarItemNative::new(props::<ToolbarItemProps>(p, "ToolbarItem")))
            }
            NodeKind::Widget(w) if is::<Titlebar>(w) => {
                let look = ViewLook::from_style(&props::<TitlebarProps>(p, "Titlebar").style);
                Native::Titlebar(NdLayerView::new(mtm, &look))
            }
            NodeKind::Widget(_) if let Some(native) = lists::create(mtm, kind, p, emit.clone(), wake.clone()) => native,
            NodeKind::Widget(w)
                if let Some(control) =
                    crate::forms::create(w, p, crate::forms::Ctx { mtm, emit: emit.clone(), wake: wake.clone() }) =>
            {
                Native::Control(ControlNode { control, kind: w, props: p.clone() })
            }
            NodeKind::Widget(w)
                if is::<TabStripKind>(w) && props::<TabStripProps>(p, "TabStrip").presentation != TabStyle::Strip =>
            {
                Native::Tabs(Box::new(TabsNative::new(mtm, emit, wake, props(p, "TabStrip"))))
            }
            NodeKind::Widget(w) if is::<SeparatorKind>(w) => {
                Native::Separator(crate::controls::separator(mtm), props::<SeparatorProps>(p, "Separator").vertical)
            }
            NodeKind::Widget(w) if is::<SplitKind>(w) || is::<SplitPaneKind>(w) => {
                Native::Styled(NdLayerView::new(mtm, &ViewLook::from_style(split_style(p))))
            }
            NodeKind::Widget(w) if is::<CommandPaletteKind>(w) => {
                Native::Palette(PaletteNative::new(mtm, emit, wake, props::<CommandPaletteProps>(p, "CommandPalette")))
            }
            NodeKind::Widget(w) if is::<ToastOverlayKind>(w) => {
                Native::Toasts(ToastNative::new(mtm, emit, wake, props::<ToastOverlayProps>(p, "ToastOverlay")))
            }
            NodeKind::Widget(w) if is::<Overlay>(w) => {
                Native::Overlay(Box::new(OverlayNative::new(mtm, props::<OverlayProps>(p, "Overlay"), emit, wake)))
            }
            NodeKind::Widget(w) if let Some(custom) = crate::custom::lookup(w.type_id) => {
                Native::Custom(custom.create(&state.custom_cx(node, window, p)))
            }
            NodeKind::Canvas => Native::Custom(crate::canvas::create(&state.custom_cx(node, window, p))),
            NodeKind::Widget(w) => {
                state.unmapped(w.name);
                Native::Unmapped(NdLayerView::new(mtm, &ViewLook::default()))
            }
            NodeKind::Image => {
                state.unmapped("img");
                Native::Unmapped(NdLayerView::new(mtm, &ViewLook::default()))
            }
        };
        state.nodes.insert(node, native);
        state.node_window.insert(node, window);
        state.tag_row(node, p);
        let scope = scope_of(p);
        if scope.is_some() {
            state.set_scope(node, scope);
        }
        state.theme_dirty.insert(window);
    }

    fn insert(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        self.0.borrow_mut().attach(parent, node, before);
    }

    fn move_node(&mut self, node: NodeId, parent: NodeId, before: Option<NodeId>) {
        // addSubview re-parents in place: the view keeps its layer, state and first responder.
        let mut state = self.0.borrow_mut();
        if state.parents.get(&node) != Some(&parent) {
            state.detach(node);
        }
        state.attach(parent, node, before);
    }

    fn remove(&mut self, node: NodeId) {
        self.0.borrow_mut().detach(node);
    }

    fn update(&mut self, node: NodeId, patch: &PropsPatch) {
        let mut state = self.0.borrow_mut();
        let events = state.events.clone();
        let wake = state.wake.clone();
        if let Some(scope) = scope_of(&patch.new) {
            state.set_scope(node, Some(scope));
        } else if state.scopes.contains_key(&node) {
            state.set_scope(node, None);
        }
        let window = state.node_window.get(&node).copied();
        let mut recreate_control = false;
        let mut scroll_axes = None;
        let mut bar = false;
        let mut pane_changed = false;
        let custom_cx = match (state.nodes.get(&node), window) {
            (Some(Native::Custom(_)), Some(window)) => Some(state.custom_cx(node, window, &patch.new)),
            _ => None,
        };
        let is_text = matches!(state.nodes.get(&node), Some(Native::Text(_)));
        let text_look = match window {
            Some(window) if is_text => Some(state.text_look(node, window, &patch.new)),
            _ => None,
        };
        let in_item =
            state.parents.get(&node).is_some_and(|p| matches!(state.nodes.get(p), Some(Native::ToolbarItem(_))));
        events.programmatic(|| match state.nodes.get_mut(&node).unwrap_or_else(|| panic!("{node:?} is not live")) {
            Native::Custom(c) => {
                if let Some(cx) = &custom_cx {
                    c.update(cx);
                }
            }
            Native::Layer(v) => {
                let div = props::<DivProps>(&patch.new, "View");
                let old = props::<DivProps>(&patch.old, "View");
                v.set_props(&ViewLook::of_div(div));
                if old.active.is_some() != div.active.is_some() {
                    v.set_press_target(div.active.is_some().then(|| (events.emitter(node), wake.clone())));
                }
                if old.gestures != div.gestures {
                    v.set_gestures(gesture_host(div, events.emitter(node), &wake));
                    scroll_axes = Some(div.gestures.scroll);
                }
            }
            Native::Titlebar(v) => {
                v.set_props(&ViewLook::from_style(&props::<TitlebarProps>(&patch.new, "Titlebar").style))
            }
            Native::Styled(v) => v.set_props(&ViewLook::from_style(split_style(&patch.new))),
            Native::Text(v) => {
                let look = text_look.clone().expect("a text node's look");
                v.set_link_target(look.has_links().then(|| (events.emitter(node), wake.clone())));
                v.set_props(&look);
            }
            Native::Button(b) => {
                b.update(props::<ButtonProps>(&patch.new, "Button"));
                bar = in_item;
            }
            Native::Glass(g) => g.update(props(&patch.new, "Glass")),
            Native::Toasts(t) => t.update(props(&patch.new, "ToastOverlay")),
            Native::Palette(p) => p.update(props(&patch.new, "CommandPalette")),
            Native::GlassGroup(g) => g.set_spacing(props::<GlassGroupProps>(&patch.new, "GlassGroup").spacing),
            Native::Pane(_) => pane_changed = true,
            Native::Toolbar(t) => {
                t.props = props::<ToolbarProps>(&patch.new, "Toolbar").clone();
                bar = true;
            }
            Native::ToolbarItem(i) => {
                i.props = props::<ToolbarItemProps>(&patch.new, "ToolbarItem").clone();
                bar = true;
            }
            Native::Control(c) => {
                recreate_control = crate::forms::labeled(c.kind, &patch.old)
                    != crate::forms::labeled(c.kind, &patch.new)
                    || !c.control.update(&patch.old, &patch.new);
                c.props = patch.new.clone();
            }
            Native::Separator(_, vertical) => *vertical = props::<SeparatorProps>(&patch.new, "Separator").vertical,
            Native::Overlay(o) => o.update(props(&patch.new, "Overlay")),
            Native::Tabs(t) => {
                t.update(props(&patch.new, "TabStrip"));
                bar = true;
            }
            Native::Root(_) | Native::Scaffold(_) | Native::SystemItem(_) | Native::Nothing | Native::Unmapped(_) => {}
            Native::List(_)
            | Native::SourceTree(_)
            | Native::Form(_)
            | Native::FormSection(..)
            | Native::FormRow(..) => {}
        });
        state.update_widget(node, &patch.new);
        state.updated(node, &patch.new);
        if bar {
            state.mark_bar(node);
        }
        if pane_changed {
            let pane = props::<PaneProps>(&patch.new, "Pane");
            let parent = state.parents.get(&node).copied().unwrap_or(node);
            match state.nodes.get_disjoint_mut([&parent, &node]) {
                [Some(Native::Scaffold(scaffold)), Some(Native::Pane(p))] => p.update(pane, Some(&**scaffold)),
                [_, Some(Native::Pane(p))] => p.update(pane, None),
                _ => {}
            }
        }
        if let (Some(axes), Some(Native::Layer(v))) = (scroll_axes, state.nodes.get(&node)) {
            let v = v.clone();
            match (state.scrolls.get(&node), axes.any()) {
                (Some(s), true) => s.set_axes(axes),
                (Some(_), false) => {
                    if let Some(s) = state.scrolls.remove(&node) {
                        s.dissolve(&v);
                    }
                }
                (None, true) => {
                    let mtm = state.mtm;
                    state.scrolls.insert(node, crate::scroll_view::ScrollBox::adopt(mtm, &v, axes));
                }
                (None, false) => {}
            }
        }
        if recreate_control && let Some(Native::Control(c)) = state.nodes.get(&node) {
            let (kind, p) = (c.kind, c.props.clone());
            let cx = crate::forms::Ctx { mtm: state.mtm, emit: state.events.emitter(node), wake: state.wake.clone() };
            // Built inside `programmatic`, so the initial value the fresh control takes never echoes.
            let control = events.programmatic(|| crate::forms::create(kind, &p, cx)).expect("a forms kind");
            let old = state.nodes.insert(node, Native::Control(ControlNode { control, kind, props: p }));
            if let Some(old) = old.as_ref().and_then(Native::view)
                && let Some(container) = old.superview()
            {
                let new_view = state.view(node).expect("control view");
                new_view.setBounds(old.bounds());
                new_view.setCenter(old.center());
                container.insertSubview_aboveSubview(new_view, old);
                old.removeFromSuperview();
            }
            if in_item {
                state.mark_bar(node);
            }
            let row =
                state.parents.get(&node).copied().filter(|p| matches!(state.nodes.get(p), Some(Native::FormRow(..))));
            if let Some(row) = row {
                if let Some(Native::Control(c)) = state.nodes.get(&node) {
                    c.control.in_row(true);
                }
                state.mark_form(row);
            }
        }
        if let Some(window) = window {
            state.theme_dirty.insert(window);
        }
    }

    fn reaffirm(&mut self, node: NodeId) {
        let mut state = self.0.borrow_mut();
        let events = state.events.clone();
        if let Some(Native::Control(c)) = state.nodes.get_mut(&node) {
            let props = c.props.clone();
            // Old and new are the same props: only controlled values whose native side drifted
            // from them are set again.
            events.programmatic(|| c.control.update(&props, &props));
        }
    }

    fn set_frame(&mut self, node: NodeId, frame: Rect) {
        if self.0.borrow_mut().frame_widget(node, frame) {
            return;
        }
        let state = self.0.borrow();
        match state.nodes.get(&node) {
            Some(Native::Overlay(overlay)) => {
                overlay.set_size(frame);
                return;
            }
            Some(Native::Glass(glass)) => {
                glass.set_frame(cg_rect(frame));
                return;
            }
            // Floats over the split view's columns, in the split view's coordinates.
            Some(Native::Pane(pane)) if pane.column.is_none() => {
                let scaffold = state.parents.get(&node).and_then(|p| match state.nodes.get(p) {
                    Some(Native::Scaffold(s)) => Some(s.overlay_frame(cg_rect(frame))),
                    _ => None,
                });
                place(&pane.content, scaffold.unwrap_or_else(|| cg_rect(frame)));
                return;
            }
            _ => {}
        }
        let Some(view) = state.view(node) else { return };
        // The navigation bar places a bar item's view; nd gives it its size.
        let in_item =
            state.parents.get(&node).is_some_and(|p| matches!(state.nodes.get(p), Some(Native::ToolbarItem(_))));
        if in_item {
            let bounds = objc2_core_foundation::CGRect::new(view.bounds().origin, cg_rect(frame).size);
            if view.bounds() != bounds {
                view.setBounds(bounds);
            }
            return;
        }
        place(view, cg_rect(frame));
    }

    fn surface(&mut self, _node: NodeId, _op: &SurfaceOp) {}

    fn focus(&mut self, node: Option<NodeId>) {
        let state = self.0.borrow();
        let native = node.and_then(|n| state.nodes.get(&n));
        let view = native.and_then(Native::key_view);
        let root = state.window().root.clone();
        drop(state);
        match view {
            Some(view) => {
                view.becomeFirstResponder();
            }
            None => {
                root.endEditing(true);
            }
        }
        let state = self.0.borrow();
        if let Some(Native::Control(c)) = node.and_then(|n| state.nodes.get(&n)) {
            c.control.focused();
        }
    }

    fn release(&mut self, node: NodeId) {
        let mut state = self.0.borrow_mut();
        let native = state.nodes.remove(&node);
        if matches!(native, Some(Native::Toolbar(_)) | Some(Native::ToolbarItem(_))) {
            state.mark_bar(node);
        }
        match &native {
            Some(Native::Scaffold(scaffold)) => scaffold.uninstall(),
            Some(Native::Tabs(t)) => {
                if let Some(bar) = &t.bar {
                    crate::scaffold::uninstall(&bar.controller);
                }
            }
            _ => {}
        }
        state.parents.remove(&node);
        state.node_window.remove(&node);
        state.scopes.remove(&node);
        state.scrolls.remove(&node);
        state.rich_text.remove(&node);
        state.release_widget(node);
        drop(state);
        drop(native);
    }

    fn commit(&mut self, window: WindowId) {
        let mut state = self.0.borrow_mut();
        assert_eq!(state.open, Some(window), "commit closes the open transaction");
        state.promote_tabs(window);
        if state.scaffolds_dirty.remove(&window) {
            state.place_scaffolds(window);
        }
        if state.bars_dirty.remove(&window) {
            state.rebuild_bar(window);
        }
        let customs: Vec<NodeId> = state
            .nodes
            .iter()
            .filter(|(id, n)| matches!(n, Native::Custom(_)) && state.node_window.get(id) == Some(&window))
            .map(|(id, _)| *id)
            .collect();
        for id in customs {
            if let Some(Native::Custom(c)) = state.nodes.get_mut(&id) {
                c.committed();
            }
        }
        for (node, scroll) in &state.scrolls {
            if state.node_window.get(node) == Some(&window) {
                scroll.fit_document();
            }
        }
        state.commit_widgets(window);
        state.track_scrollers(window);
        state.paint_edges(window);
        state.apply_dirty_themes();
        CATransaction::commit();
        // After the content's frames are committed, so an overlay opens over laid-out content;
        // outer overlays first, since a nested one presents over its parent's controller.
        let mut overlays: Vec<NodeId> = state
            .nodes
            .iter()
            .filter(|(n, native)| matches!(native, Native::Overlay(_)) && state.node_window.get(n) == Some(&window))
            .map(|(n, _)| *n)
            .collect();
        overlays.sort();
        state.open = None;
        let weak = state.weak.clone();
        drop(state);
        // Presenting runs UIKit's layout of the presenting window, which frames this backend.
        crate::events::defer(move || {
            let Some(state) = weak.upgrade() else { return };
            let Ok(state) = state.try_borrow() else { return };
            for node in overlays {
                if let Some(Native::Overlay(overlay)) = state.nodes.get(&node) {
                    overlay.present();
                }
            }
        });
    }

    fn measure(&mut self, node: NodeId, constraint: Constraint) -> Size {
        let width = match constraint.width {
            AvailableSpace::Definite(w) => Some(w),
            AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
        };
        let state = self.0.borrow();
        match state.native(node) {
            // In the family the window's theme sets now: a font override may reach the view
            // only at this frame's commit, after layout has measured.
            Native::Text(v) => {
                let theme =
                    state.node_window.get(&node).map(|w| state.window_native.get(w).unwrap_or(&state.default_native));
                v.measure_in(width, theme.map(|t| t.font.as_deref()))
            }
            Native::Button(b) => b.measure(),
            Native::Control(c) => c.control.measure(width),
            Native::Tabs(t) => t.measure(),
            Native::SourceTree(s) => s.measure(),
            Native::Custom(c) => c.measure(width),
            Native::Separator(v, vertical) => {
                let line = crate::controls::hairline(v);
                if *vertical { Size { width: line, height: 0. } } else { Size { width: 0., height: line } }
            }
            _ => Size::default(),
        }
    }

    fn boundary_size(&self, node: NodeId) -> Option<Size> {
        let state = self.0.try_borrow().ok()?;
        match state.nodes.get(&node)? {
            Native::Pane(p) => p.boundary(),
            _ => state.tab_column(node).map(crate::scaffold::Column::boundary),
        }
    }

    fn boundary_insets(&self, node: NodeId) -> nd_ui::backend::BoundaryInsets {
        match self.0.try_borrow().ok().as_ref().and_then(|s| s.nodes.get(&node)) {
            Some(Native::Pane(p)) => p.insets(),
            Some(_) => {
                let state = self.0.try_borrow();
                state.ok().and_then(|s| s.tab_column(node).map(|c| c.insets())).unwrap_or_default()
            }
            None => nd_ui::backend::BoundaryInsets::default(),
        }
    }

    fn boundary_width(&self, node: NodeId) -> Option<f32> {
        self.0.try_borrow().ok()?.boundary_width(node)
    }

    fn retains_frames(&self) -> bool {
        true
    }

    fn hosts(&self, window: WindowId) -> bool {
        self.0.borrow().windows.contains_key(&window)
    }

    fn probe(&self, node: NodeId) -> nd_ui::semantics::Probe {
        self.probe_node(node)
    }

    fn window_state(&self, window: WindowId) -> Option<nd_ui::semantics::WindowState> {
        self.window_state_of(window)
    }

    fn perform(
        &mut self,
        node: NodeId,
        action: &nd_ui::semantics::SemanticAction,
    ) -> Result<(), nd_ui::semantics::ActionError> {
        self.perform_action(node, action)
    }

    fn synthesize(
        &mut self,
        window: WindowId,
        input: &nd_ui::semantics::SyntheticInput,
    ) -> Result<(), nd_ui::semantics::ActionError> {
        self.post(window, input)
    }

    fn capture(&mut self, window: WindowId) -> Result<nd_ui::semantics::Capture, nd_ui::semantics::ActionError> {
        self.capture_window(window)
    }

    fn set_window_title(&mut self, window: WindowId, title: &str) {
        if let Some(record) = self.0.borrow().windows.get(&window) {
            record.controller.setTitle(Some(&objc2_foundation::NSString::from_str(title)));
        }
    }

    fn haptic(&mut self, haptic: nd_gesture::Haptic) {
        // The generators play through a view's window; any of the app's will do.
        let root = self.0.borrow().windows.values().next().map(|w| w.root.clone());
        if let Some(root) = root {
            crate::gestures::play(&root, haptic);
        }
    }
}

/// A split's or a split pane's own style.
fn split_style(p: &Props) -> &nd_ui::StyleRefinement {
    match p.downcast_ref::<SplitProps>() {
        Some(split) => &split.style,
        None => &props::<SplitPaneProps>(p, "SplitPane").style,
    }
}
