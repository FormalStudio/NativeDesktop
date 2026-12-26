//! The GPUI side of the backend seam (ARCHITECTURE.md 3.15). Seam ops only edit a retained copy of
//! each window's tree; nothing here touches GPUI. A commit marks the window for a redraw, and the
//! window's GPUI view builds elements from the copy when GPUI draws it ([`crate::render`]). GPUI
//! lays out with its own Taffy, so frames and measures never reach this backend.

use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use nd_core::platform::Feature;
use nd_core::{NodeId, Point, Rect, Size, WindowId};
use nd_gpui::gpui::{self, AnyWindowHandle, AsyncApp};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::backend::{
    Backend, Constraint, DropRelease, DropTarget, NodeKind, PaintedTarget, Props, PropsPatch, SurfaceOp,
};
use nd_ui::events::EventQueue;
use nd_ui::semantics::{ActionError, Capture, Paint, Probe, SemanticAction, SyntheticInput, WindowState};
use nd_ui::{App, Button, ButtonProps, CapturePrivacy, ClickEvent, InputCounts, SurfaceProps};

use crate::os::SetPrivate;
use crate::render::{Place, Released};
use crate::virtual_list::ListDrop;

#[derive(Clone)]
pub(crate) struct Node {
    pub kind: NodeKind,
    pub props: Props,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

#[derive(Default)]
pub(crate) struct WindowRecord {
    pub root: Option<NodeId>,
    pub handle: Option<AnyWindowHandle>,
    /// The window as of its last frame, for reads that arrive while GPUI is drawing.
    pub state: WindowState,
    /// What a toolbar with no title of its own shows.
    pub title: nd_gpui::gpui::SharedString,
    /// The app keeps it out of captures.
    pub private: bool,
}

impl nd_ui::semantics::NoteTree for State {
    fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.nodes.get(&node)?.parent
    }

    fn children(&self, node: NodeId) -> &[NodeId] {
        self.nodes.get(&node).map_or(&[], |n| &n.children)
    }

    fn role(&self, node: NodeId) -> nd_ui::Role {
        self.nodes.get(&node).map_or(nd_ui::Role::Generic, |n| nd_ui::semantics::role_of(n.kind, &n.props))
    }

    fn note(&self, node: NodeId) -> Option<nd_ui::semantics::ControlNote> {
        let node = self.nodes.get(&node)?;
        nd_ui::semantics::note_of(node.kind, &node.props)
    }

    fn hidden(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(crate::gestures::invisible)
    }
}

/// Drawn controls the user focused, by window, waiting for the host's next pump.
pub(crate) type PlatformFocus = Rc<RefCell<Vec<(WindowId, Option<NodeId>)>>>;

/// Called from a native callback with GPUI's app, to schedule the host's pump on the next turn.
pub(crate) type Wake = Rc<dyn Fn(&mut gpui::App)>;

/// Work for the app at the host's next pump (see [`GpuiBackend::defer`]).
pub type Deferred = Box<dyn FnOnce(&mut App)>;

pub(crate) type ThemeListener = Rc<dyn Fn(&mut App, OsTheme)>;

/// Told of files dropped onto an app window, at a point in window coordinates.
pub type FileDropListener = Rc<dyn Fn(WindowId, Vec<std::path::PathBuf>, (f32, f32))>;

/// Told when the app gains (`true`) or loses its last active window.
pub type ActivationListener = Rc<dyn Fn(bool)>;

pub(crate) struct State {
    pub nodes: HashMap<NodeId, Node>,
    pub windows: HashMap<WindowId, WindowRecord>,
    open: Option<WindowId>,
    pub events: EventQueue,
    /// Windows whose retained tree changed since GPUI last drew them.
    pub dirty: BTreeSet<WindowId>,
    pub app: Option<AsyncApp>,
    #[cfg(target_os = "linux")]
    pub initial_smoothing: Option<gpui::FontSmoothing>,
    pub wake: Option<Wake>,
    /// Synthetic input waiting for the host's next pump, which dispatches it with the app free.
    pending: Vec<(WindowId, gpui::PlatformInput)>,
    /// Each window's open drawn context menu.
    pub menus: HashMap<WindowId, crate::overlay::MenuOverlay>,
    /// Windows whose keyboard asked for the menu about to open: it opens on its first item.
    pub keyed_menus: std::collections::HashSet<WindowId>,
    /// Menu items chosen since the last pump, dispatched from the window's focused node.
    pub actions: Vec<(WindowId, Box<dyn gpui::Action>)>,
    /// Windows whose next mouse release ends a press an overlay backdrop consumed.
    pub swallow_up: std::collections::HashSet<WindowId>,
    /// Every colour the elements paint comes from here: the app's registry once `nd` hands it
    /// over, until then one following the platform's scheme.
    pub theme: ThemeRegistry,
    pub platform_scheme: Option<Scheme>,
    /// Whether the Adwaita look takes the icon theme's icons.
    pub symbolic_icons: bool,
    pub theme_listener: Option<ThemeListener>,
    pub file_drop_listener: Option<FileDropListener>,
    pub activation_listener: Option<ActivationListener>,
    /// What each window painted in its last build.
    pub paints: HashMap<WindowId, Vec<Paint>>,
    /// How each GPUI window is kept out of captures, where the OS can, and whether it is.
    set_private: HashMap<AnyWindowHandle, (SetPrivate, bool)>,
    /// The OS windows that take files of other apps to move them.
    pub moves_files: HashSet<AnyWindowHandle>,
    /// The app keeps running with no window open (it has a tray item).
    pub outlive_windows: bool,
    /// The app asked to quit; the host's next pump does.
    pub quit: bool,
}

/// Files dragged in from outside the app while the pointer is over its windows.
#[derive(Default)]
pub(crate) struct ExternalDrag {
    /// The nd session for it has begun.
    pub active: bool,
    /// The latest move not yet handed to the app. Every window's root sees each move; the last
    /// to write it is the topmost.
    pub moved: Option<(WindowId, nd_core::Point, nd_ui::KeyModifiers)>,
    /// The window the pointer was last over, where a release drops.
    pub over: Option<WindowId>,
    pub paths: Vec<std::path::PathBuf>,
}

/// The GPUI backend. A cheap handle: `nd-ui`'s `App` owns one clone as its `Box<dyn Backend>`, the
/// host and every window view keep others.
#[derive(Clone)]
pub struct GpuiBackend {
    pub(crate) state: Rc<RefCell<State>>,
    /// Each node's bounds in window coordinates as of the last paint, written by the elements
    /// while GPUI prepaints; kept apart from `state` so a paint never contends with a seam op.
    pub(crate) bounds: Rc<RefCell<HashMap<NodeId, Rect>>>,
    /// Height of the header row along each window's top edge as of the last paint. A toolbar's
    /// node bounds do not give it: they hold its search bar too, and nothing once it splits.
    pub(crate) header_rows: Rc<RefCell<HashMap<WindowId, f32>>>,
    /// Where GPUI last laid each node out, written beside `bounds`.
    pub(crate) laid: Rc<RefCell<crate::render::Layouts>>,
    /// Nodes to scroll into view in their window's next draw.
    into_view: Rc<RefCell<Vec<(WindowId, NodeId)>>>,
    /// What a drawn forms control keeps between frames (a text field's caret and selection, a
    /// slider mid-drag), by node; dropped when the node is released.
    pub(crate) form_drawn: Rc<RefCell<HashMap<NodeId, crate::forms::Drawn>>>,
    /// The size each `.on_resize()` div last reported.
    pub(crate) reported_sizes: Rc<RefCell<HashMap<NodeId, (f32, f32)>>>,
    /// Where each press held on an `.active` div went down, in the window.
    pub(crate) presses: Rc<RefCell<HashMap<NodeId, gpui::Point<gpui::Pixels>>>>,
    /// nd focus moves the drawn controls have yet to follow, by window. The window's next draw
    /// gives the target GPUI focus, or blurs when nd focus left the drawn controls.
    pub(crate) focus_requests: Rc<RefCell<HashMap<WindowId, Option<NodeId>>>>,
    /// Focus the user gave a drawn control (a click), for the host to record in nd.
    pub(crate) platform_focus: PlatformFocus,
    /// The button whose click the app is answering, by window, so a picker it asks for opens at
    /// that button. The window's next press or key clears it.
    pub(crate) invoker: Rc<RefCell<HashMap<WindowId, NodeId>>>,
    /// The key that answered a menu, picker, palette or dialog, until it is let go
    /// ([`crate::held_keys`]).
    pub(crate) taken_key: Rc<RefCell<Option<String>>>,
    /// Windows showing access key tips ([`crate::access_keys`]).
    pub(crate) key_tips: crate::access_keys::Showing,
    /// Pointer input each native surface received, written by its paint-time listeners.
    pub(crate) surface_counts: Rc<RefCell<HashMap<NodeId, InputCounts>>>,
    /// The app's menus, drawn above the windows of a single canvas.
    pub(crate) menu_bar: Rc<RefCell<crate::canvas::MenuBar>>,
    /// Work [`GpuiBackend::defer`] queued for the next pump.
    deferred: Rc<RefCell<Vec<Deferred>>>,
    /// An outside file drag, carried as an nd drag session.
    pub(crate) external_drag: Rc<RefCell<ExternalDrag>>,
    /// The window whose press the platform's drag has taken over, and the files that carries
    /// (`Div::drag_out_files`).
    pub(crate) files_handed: Rc<RefCell<Option<(WindowId, nd_ui::DragItem)>>>,
    /// Where files were let go that the platform has not named yet.
    pub(crate) held_at: Rc<Cell<Option<(WindowId, nd_core::Point)>>>,
    /// How many things of the drag from outside have no path.
    pub(crate) files_left_out: Rc<Cell<usize>>,
    /// Whether the files dropped on a window were taken, for the app they come from.
    pub(crate) settled_drops: Rc<RefCell<Vec<(WindowId, bool)>>>,
    /// What a drop where the drag is does, and what its window was last told.
    pub(crate) drop_action: Rc<Cell<Option<(WindowId, nd_ui::DropAction)>>>,
    pub(crate) told_action: Rc<Cell<Option<(WindowId, nd_ui::DropAction)>>>,
    /// Presenter state of each `nd-virtual` list, by its node.
    pub(crate) lists: crate::virtual_list::Presenters,
    /// Gesture recognition and scroll physics per window.
    pub(crate) gestures: crate::gestures::Gestures,
    /// Controls' fills fading between rest, hover and pressed.
    pub(crate) fades: nd_adwaita::Fades<NodeId>,
    /// Drawn scroll bars' state, by scroll view.
    pub(crate) scrollbars: crate::scrollbar::Scrollbars,
    /// When each window redraws next for drawn state that changes on a timer: one timer each.
    refresh_timers: Rc<RefCell<HashMap<WindowId, nd_core::time::Instant>>>,
    /// Each open overlay's subtree as last drawn, and the closed ones still animating out.
    pub(crate) overlay_exits: crate::overlay::Exits,
    pub(crate) menu_icons: crate::menu_pictures::Found,
    /// Each window's lifted drag picture.
    pub(crate) drag_pictures: crate::drag_picture::Pictures,
    /// Per-node state of the drawn navigation widgets ([`crate::nav`]).
    pub(crate) drawn: crate::nav::DrawnMap,
    /// Scaffolds whose sidebar the drawn toolbar toggle hid, as AppKit's split view collapses
    /// it without the app's state changing.
    pub(crate) hidden_sidebars: Rc<RefCell<std::collections::HashSet<NodeId>>>,
    /// Narrow scaffolds and the pane owed an expand event, if the fold closed it.
    pub(crate) narrow_sidebars: Rc<RefCell<HashMap<NodeId, crate::drawn::SidebarFold>>>,
    /// Narrow scaffolds whose sidebar the toggle laid over the content.
    pub(crate) overlaid_sidebars: Rc<RefCell<std::collections::HashSet<NodeId>>>,
    /// Visible toolbar search bars, true when focus or the toggle keeps the bar open even
    /// with an empty query.
    pub(crate) search_bars: Rc<RefCell<HashMap<NodeId, bool>>>,
    /// Sidebars and inspectors sliding open or shut, by pane.
    pub(crate) pane_slides: crate::drawn::PaneSlides,
    pub(crate) pages: Rc<RefCell<HashMap<NodeId, crate::drawn::PageEntrance>>>,
    /// Collapsed `edge_reveal()` sidebars sliding in and out over the content, by pane.
    pub(crate) reveals: Rc<RefCell<HashMap<NodeId, crate::reveal::Reveal>>>,
    /// Split divider drags in progress, by split node.
    pub(crate) splits: crate::split::SplitDrags,
    pub(crate) pane_resizes: crate::pane_resize::PaneResizing,
    /// The drawn alerts and about panels showing ([`crate::dialogs`]).
    pub(crate) dialogs: crate::dialogs::Dialogs,
    /// Emoji pickers the app opened ([`crate::picker`]).
    pub(crate) pickers: crate::picker::Shared,
    pub(crate) closing_menus: Rc<RefCell<HashMap<WindowId, crate::overlay::MenuOverlay>>>,
    /// What the host and the seam share about tabs ([`crate::window_tabs`]).
    pub(crate) tab_seam: Rc<RefCell<crate::window_tabs::TabSeam>>,
}

impl Default for GpuiBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn props<'a, T: 'static>(props: &'a Props, kind: &str) -> &'a T {
    props.downcast_ref::<T>().unwrap_or_else(|| panic!("{kind} node needs {} props", std::any::type_name::<T>()))
}

pub(crate) fn is_button(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Widget(w) if w.type_id == TypeId::of::<Button>())
}

fn not_actionable(why: impl Into<String>) -> ActionError {
    ActionError::NotActionable(why.into())
}

impl GpuiBackend {
    pub fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(State {
                nodes: HashMap::new(),
                windows: HashMap::new(),
                open: None,
                events: EventQueue::default(),
                dirty: BTreeSet::new(),
                app: None,
                #[cfg(target_os = "linux")]
                initial_smoothing: None,
                wake: None,
                pending: Vec::new(),
                menus: HashMap::new(),
                actions: Vec::new(),
                swallow_up: Default::default(),
                keyed_menus: Default::default(),
                theme: ThemeRegistry::new(Preset::current()),
                platform_scheme: None,
                symbolic_icons: true,
                theme_listener: None,
                file_drop_listener: None,
                activation_listener: None,
                paints: HashMap::new(),
                set_private: HashMap::new(),
                moves_files: HashSet::new(),
                outlive_windows: false,
                quit: false,
            })),
            bounds: Rc::default(),
            header_rows: Rc::default(),
            laid: Rc::default(),
            into_view: Rc::default(),
            form_drawn: Rc::default(),
            reported_sizes: Rc::default(),
            presses: Rc::default(),
            focus_requests: Rc::default(),
            platform_focus: Rc::default(),
            invoker: Rc::default(),
            taken_key: Rc::default(),
            key_tips: Rc::default(),
            surface_counts: Rc::default(),
            deferred: Rc::default(),
            pickers: Rc::default(),
            external_drag: Rc::default(),
            files_handed: Rc::default(),
            held_at: Rc::default(),
            files_left_out: Rc::default(),
            settled_drops: Rc::default(),
            drop_action: Rc::default(),
            told_action: Rc::default(),
            menu_bar: Rc::default(),
            lists: Rc::default(),
            gestures: crate::gestures::Gestures::default(),
            fades: nd_adwaita::Fades::default(),
            scrollbars: crate::scrollbar::Scrollbars::default(),
            refresh_timers: Rc::default(),
            overlay_exits: crate::overlay::Exits::default(),
            menu_icons: Rc::default(),
            drag_pictures: crate::drag_picture::Pictures::default(),
            drawn: Rc::default(),
            hidden_sidebars: Rc::default(),
            narrow_sidebars: Rc::default(),
            overlaid_sidebars: Rc::default(),
            search_bars: Rc::default(),
            pane_slides: Rc::default(),
            pages: Rc::default(),
            reveals: Rc::default(),
            splits: Rc::default(),
            pane_resizes: Rc::default(),
            dialogs: Rc::default(),
            closing_menus: Rc::default(),
            tab_seam: Rc::default(),
        }
    }

    /// Redraws `window` once `after` has passed, for drawn state that changes on a timer (a
    /// scroll bar fading out). The soonest one asked for counts; that frame asks again for the rest.
    pub(crate) fn refresh_after(&self, window: WindowId, after: std::time::Duration) {
        let Some(app) = self.state.borrow().app.clone() else { return };
        let due = app.background_executor().now() + after;
        if self.refresh_timers.borrow().get(&window).is_some_and(|at| *at <= due) {
            return;
        }
        self.refresh_timers.borrow_mut().insert(window, due);
        let (timers, handle) = (self.refresh_timers.clone(), self.window_handle(window));
        app.spawn(async move |cx| {
            cx.background_executor().timer(after).await;
            if timers.borrow().get(&window) != Some(&due) {
                return;
            }
            timers.borrow_mut().remove(&window);
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, window, _| window.refresh());
            }
        })
        .detach();
    }

    /// Runs `f` on the app at the host's next pump, outside every entity lease and GPUI update.
    /// For services answering from a browser or OS callback (a picked file, a clipboard read).
    pub fn defer(&self, f: impl FnOnce(&mut App) + 'static) {
        self.deferred.borrow_mut().push(Box::new(f));
        self.wake();
    }

    /// Hides or shows the sidebar of the window's outermost scaffold that has one, as its
    /// toolbar toggle does.
    fn toggle_sidebar(&self, window: WindowId) {
        let state = self.state.borrow();
        let mut queue: std::collections::VecDeque<NodeId> =
            state.windows.get(&window).and_then(|w| w.root).into_iter().collect();
        while let Some(id) = queue.pop_front() {
            let Some(node) = state.nodes.get(&id) else { continue };
            if state.sidebar(id).is_some() {
                self.toggle_pane(id);
                break;
            }
            queue.extend(node.children.iter().copied());
        }
        drop(state);
        self.state.borrow_mut().dirty.insert(window);
        self.wake();
    }

    /// The app's menu bar, for a single canvas to draw (the web). Other GPUI desktops fold
    /// menus into the command palette and ignore it.
    pub fn set_menu_bar(&self, menus: Vec<nd_components::Menu>) {
        self.menu_bar.borrow_mut().set(menus);
        let mut state = self.state.borrow_mut();
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
    }

    /// Puts `text` on the platform clipboard (the async Clipboard API on the web), on the next
    /// turn, outside the GPUI update an app handler runs in.
    pub fn write_clipboard_text(&self, text: String) {
        let Some(app) = self.state.borrow().app.clone() else { return };
        app.spawn(async move |cx| cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text))))
            .detach();
    }

    /// Reads the clipboard's text and hands it to `done` on the app. On the web the browser may
    /// ask the user first, and refuses outside a user gesture; `done` then gets `None`.
    pub fn read_clipboard_text(&self, done: impl FnOnce(Option<String>, &mut App) + 'static) {
        let Some(app) = self.state.borrow().app.clone() else { return };
        let backend = self.clone();
        app.spawn(async move |cx| {
            let read = cx.update(|cx| cx.read_from_clipboard_async());
            let text = read.await.ok().flatten().and_then(|item| item.text());
            backend.defer(move |app| done(text, app));
        })
        .detach();
    }

    /// What another program needs to open a window over `window` and give it the focus, asked of
    /// the display server on the next turn. Empty for a window that is not there. Call it while
    /// the key or press that wants the other window is handled.
    pub fn hand_over(&self, window: WindowId) -> impl Future<Output = gpui::WindowHandover> + Send + use<> {
        let (tx, rx) = futures::channel::oneshot::channel();
        if let (Some(app), Some(handle)) = (self.async_app(), self.window_handle(window)) {
            app.spawn(async move |cx| {
                if let Ok(handover) = handle.update(cx, |_, window, _| window.hand_over()) {
                    let _ = tx.send(handover.await);
                }
            })
            .detach();
        }
        async move { rx.await.unwrap_or_default() }
    }

    /// Schedules the host's pump, which delivers the events nodes queued, from outside a GPUI
    /// update (a browser engine's callback).
    pub fn wake(&self) {
        let (app, wake) = {
            let state = self.state.borrow();
            (state.app.clone(), state.wake.clone())
        };
        if let (Some(app), Some(wake)) = (app, wake) {
            app.spawn(async move |cx| cx.update(|cx| wake(cx))).detach();
        }
    }

    /// GPUI's app, for presenters that run tasks of their own (a browser engine's message
    /// loop). `None` until the host has started.
    pub fn async_app(&self) -> Option<AsyncApp> {
        self.state.borrow().app.clone()
    }

    /// The work waiting for the host's next pump, for a test with no host to run it.
    #[doc(hidden)]
    pub fn take_deferred(&self) -> Vec<Deferred> {
        std::mem::take(&mut *self.deferred.borrow_mut())
    }

    pub(crate) fn attach_app(&self, app: AsyncApp, wake: Wake) {
        let mut state = self.state.borrow_mut();
        state.app = Some(app);
        state.wake = Some(wake);
    }

    /// Also accepts a choice made during startup, before GPUI attaches to the backend.
    #[cfg(target_os = "linux")]
    pub fn set_font_smoothing(&self, mode: gpui::FontSmoothing) {
        if let Some(app) = self.async_app() {
            app.spawn(async move |cx| cx.update(|cx| cx.set_font_smoothing(mode))).detach();
        } else {
            self.state.borrow_mut().initial_smoothing = Some(mode);
        }
    }

    /// The theme registry the windows paint from. Every window redraws.
    pub fn set_theme(&self, registry: ThemeRegistry) {
        let mut state = self.state.borrow_mut();
        state.theme = registry;
        self.fades.settle();
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
    }

    /// Whether windows in the Adwaita look take the desktop's symbolic icons, and with them the
    /// icons that go over into each other. On from the start; off, they have Lucide's.
    pub fn set_symbolic_icons(&self, on: bool) {
        let mut state = self.state.borrow_mut();
        state.symbolic_icons = on;
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
    }

    /// The platform's light or dark setting, as GPUI reports it.
    pub fn platform_scheme(&self) -> Option<Scheme> {
        self.state.borrow().platform_scheme
    }

    /// Called after the backend has applied the new desktop settings.
    pub fn on_platform_theme(&self, f: impl Fn(&mut App, OsTheme) + 'static) {
        self.state.borrow_mut().theme_listener = Some(Rc::new(f));
    }

    /// Sets the one listener for files dropped onto any app window (`nd` routes them to
    /// `nd-system`'s events).
    pub fn on_file_drop(&self, f: impl Fn(WindowId, Vec<std::path::PathBuf>, (f32, f32)) + 'static) {
        self.state.borrow_mut().file_drop_listener = Some(Rc::new(f));
    }

    /// Sets the one listener for the app becoming active or inactive: some app window is the
    /// platform's active window, or none is.
    pub fn on_activation(&self, f: impl Fn(bool) + 'static) {
        self.state.borrow_mut().activation_listener = Some(Rc::new(f));
    }

    pub fn platform_theme(&self) -> OsTheme {
        self.state.borrow().theme.os().clone()
    }

    pub fn platform_reduce_motion(&self) -> Option<bool> {
        self.state.borrow().theme.os().metrics.reduce_motion
    }

    fn set_os(&self, state: &mut State, os: OsTheme) {
        if state.theme.os() != &os {
            state.theme.set_os(os);
            self.fades.settle();
        }
    }

    pub(crate) fn set_os_theme(&self, mut os: OsTheme, fallback: Scheme) -> bool {
        os.metrics.reduce_motion = nd_theme::reduce_motion_or_env(os.metrics.reduce_motion);
        let mut state = self.state.borrow_mut();
        os.scheme = os.scheme.or(Some(fallback));
        // Linux also reports icon theme and button layout changes through this callback.
        if !cfg!(target_os = "linux") && state.theme.os() == &os {
            return false;
        }
        self.gestures.set_reduce_motion(os.metrics.reduce_motion == Some(true));
        state.platform_scheme = os.scheme;
        self.set_os(&mut state, os);
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
        true
    }

    /// Records the platform's scheme; true when it changed.
    pub(crate) fn set_platform_scheme(&self, scheme: Scheme) -> bool {
        let mut state = self.state.borrow_mut();
        if state.platform_scheme == Some(scheme) {
            return false;
        }
        state.platform_scheme = Some(scheme);
        let os = OsTheme { scheme: Some(scheme), ..state.theme.os().clone() };
        self.set_os(&mut state, os);
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
        true
    }

    pub(crate) fn set_window_handle(&self, window: WindowId, handle: AnyWindowHandle) {
        let before = self.state.borrow_mut().windows.entry(window).or_default().handle.replace(handle);
        self.apply_privacy(handle);
        if let Some(before) = before.filter(|b| *b != handle) {
            self.apply_privacy(before);
        }
    }

    pub(crate) fn add_window_privacy(&self, handle: AnyWindowHandle, set: SetPrivate) {
        self.state.borrow_mut().set_private.insert(handle, (set, false));
    }

    /// Hides a GPUI window from captures while any app window it shows is private: a group window
    /// has its tabs' titles in its bar.
    fn apply_privacy(&self, handle: AnyWindowHandle) -> CapturePrivacy {
        let (set, private) = {
            let mut state = self.state.borrow_mut();
            let private = state.windows.values().any(|w| w.handle == Some(handle) && w.private);
            let Some((set, hidden)) = state.set_private.get_mut(&handle) else { return CapturePrivacy::Unsupported };
            if !private && !*hidden {
                return CapturePrivacy::Shown;
            }
            *hidden = private;
            (set.clone(), private)
        };
        set(private)
    }

    pub(crate) fn set_window_state(&self, window: WindowId, window_state: WindowState) {
        if let Some(record) = self.state.borrow_mut().windows.get_mut(&window) {
            record.state = window_state;
        }
    }

    pub(crate) fn forget_window(&self, window: WindowId) {
        self.gestures.forget_window(window);
        self.forget_dialogs(window);
        self.forget_picker(window);
        self.closing_menus.borrow_mut().remove(&window);
        self.header_rows.borrow_mut().remove(&window);
        self.into_view.borrow_mut().retain(|(w, _)| *w != window);
        let mut state = self.state.borrow_mut();
        let handle = state.windows.remove(&window).and_then(|w| w.handle);
        state.dirty.remove(&window);
        state.paints.remove(&window);
        let Some(handle) = handle else { return };
        if state.windows.values().any(|w| w.handle == Some(handle)) {
            drop(state);
            self.apply_privacy(handle);
        } else {
            state.set_private.remove(&handle);
            state.moves_files.remove(&handle);
        }
    }

    /// Whether nothing waits for the next pump to run it.
    pub(crate) fn nothing_deferred(&self) -> bool {
        self.deferred.borrow().is_empty()
    }

    /// Puts back input for the next pump, ahead of what came since.
    pub(crate) fn put_back(&self, mut events: Vec<(WindowId, gpui::PlatformInput)>) {
        let mut state = self.state.borrow_mut();
        events.append(&mut state.pending);
        state.pending = events;
    }

    pub(crate) fn take_pending(&self) -> Vec<(WindowId, gpui::PlatformInput)> {
        std::mem::take(&mut self.state.borrow_mut().pending)
    }

    pub(crate) fn wake_fn(&self) -> Option<Wake> {
        self.state.borrow().wake.clone()
    }

    /// Windows committed since they were last drawn; clears the set.
    pub(crate) fn take_dirty(&self) -> BTreeSet<WindowId> {
        std::mem::take(&mut self.state.borrow_mut().dirty)
    }

    pub fn window_handle(&self, window: WindowId) -> Option<AnyWindowHandle> {
        self.state.borrow().windows.get(&window)?.handle
    }

    /// The nd window a GPUI window shows.
    pub fn window_for(&self, handle: AnyWindowHandle) -> Option<WindowId> {
        // One GPUI window shows several app windows on a single canvas (the web); the newest
        // is on top and takes the keys. A group window shows its selected tab only.
        let hidden = &self.tab_seam.borrow().hidden;
        self.state
            .borrow()
            .windows
            .iter()
            .filter(|(id, r)| r.handle == Some(handle) && !hidden.contains(id))
            .map(|(id, _)| *id)
            .max()
    }

    /// Where a drawn tab strip's tabs, close buttons and `+` were painted, in window coordinates.
    pub fn tab_strip_layout(&self, node: NodeId) -> Option<crate::tab_bar::BarLayout> {
        Some(self.tab_seam.borrow().strips.get(&node)?.borrow().clone())
    }

    /// A tab group window's hidden tabs are neither visible nor key.
    fn tab_state(&self, window: WindowId, mut state: WindowState) -> WindowState {
        if self.tab_seam.borrow().hidden.contains(&window) {
            state.visible = false;
            state.key = false;
            state.main = false;
        }
        state
    }

    /// The `nd-virtual` lists drawn so far, by node.
    pub fn lists(&self) -> Vec<NodeId> {
        let mut lists: Vec<NodeId> = self.lists.borrow().keys().copied().collect();
        lists.sort();
        lists
    }

    /// The rows the list painted in its last frame, in order, with their bounds in window
    /// coordinates as GPUI laid them out; and the list's viewport (below a table's header).
    pub fn painted_rows(&self, list: NodeId) -> Option<(Rect, Vec<(nd_virtual::RowId, Rect)>)> {
        let lists = self.lists.borrow();
        let p = lists.get(&list)?;
        let bounds = self.bounds.borrow();
        let rows =
            p.painted.iter().map(|(row, node, placed)| (*row, bounds.get(node).copied().unwrap_or(*placed))).collect();
        Some((p.viewport, rows))
    }

    /// The node's bounds in window coordinates, as GPUI last laid it out.
    pub fn bounds(&self, node: NodeId) -> Option<Rect> {
        self.bounds.borrow().get(&node).copied()
    }

    pub fn is_live(&self, node: NodeId) -> bool {
        self.state.borrow().nodes.contains_key(&node)
    }

    /// Live nodes, for tests asserting the backend's copy matches the reconciler.
    pub fn live_count(&self) -> usize {
        self.state.borrow().nodes.len()
    }

    pub fn children(&self, node: NodeId) -> Vec<NodeId> {
        self.state.borrow().nodes.get(&node).map_or_else(Vec::new, |n| n.children.clone())
    }

    pub(crate) fn window_of(&self, node: NodeId) -> Option<WindowId> {
        let state = self.state.borrow();
        let mut at = node;
        loop {
            let n = state.nodes.get(&at)?;
            match n.parent {
                Some(p) => at = p,
                None => return state.windows.iter().find(|(_, r)| r.root == Some(at)).map(|(id, _)| *id),
            }
        }
    }

    /// Runs `f` on the GPUI window when GPUI's app is free (not drawing, not dispatching).
    fn with_window<R>(
        &self,
        window: WindowId,
        f: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> R,
    ) -> Result<R, ActionError> {
        let (app, handle) = {
            let state = self.state.borrow();
            let handle = state.windows.get(&window).and_then(|r| r.handle).ok_or(ActionError::WindowGone)?;
            (state.app.clone().ok_or_else(|| not_actionable("no GPUI app"))?, handle)
        };
        let mut app = app;
        gpui::AppContext::update_window(&mut app, handle, |_, window, cx| f(window, cx))
            .map_err(|e| not_actionable(format!("GPUI window busy or gone: {e}")))
    }

    /// The bounds of `node` if its window's last draw had it.
    pub(crate) fn drawn_bounds(&self, node: NodeId) -> Option<Rect> {
        self.bounds(node).filter(|_| self.laid.borrow().drawn(node))
    }

    fn center(&self, node: NodeId) -> Result<(WindowId, Point), ActionError> {
        let window = self.window_of(node).ok_or_else(|| not_actionable(format!("{node:?} is not in a window")))?;
        let b = self.bounds(node).ok_or_else(|| not_actionable(format!("{node:?} has not been laid out")))?;
        Ok((window, Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. }))
    }
}

impl Backend for GpuiBackend {
    fn set_event_queue(&mut self, events: EventQueue) {
        self.state.borrow_mut().events = events;
    }

    fn begin(&mut self, window: WindowId) {
        let mut state = self.state.borrow_mut();
        assert!(state.open.is_none(), "transactions do not nest");
        state.open = Some(window);
        state.windows.entry(window).or_default();
    }

    fn create(&mut self, node: NodeId, kind: NodeKind, props: &Props) {
        let mut state = self.state.borrow_mut();
        if kind == NodeKind::Root {
            let window = state.open.expect("seam ops arrive inside begin/commit");
            state.windows.entry(window).or_default().root = Some(node);
        }
        state.nodes.insert(node, Node { kind, props: props.clone(), parent: None, children: Vec::new() });
    }

    fn insert(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        let mut state = self.state.borrow_mut();
        let siblings = &mut state.nodes.get_mut(&parent).expect("live parent").children;
        let at = before.and_then(|b| siblings.iter().position(|c| *c == b)).unwrap_or(siblings.len());
        siblings.insert(at, node);
        state.nodes.get_mut(&node).expect("live node").parent = Some(parent);
        // A subtree another window let go of keeps its per-node state (bounds, drawn controls,
        // lists); its scroll and swipe physics move to this window's gesture router.
        let from = self.tab_seam.borrow_mut().detached.remove(&node);
        if let (Some(from), Some(to)) = (from, state.open)
            && from != to
        {
            let mut subtree = vec![node];
            let mut i = 0;
            while let Some(at) = subtree.get(i).copied() {
                subtree.extend(state.nodes.get(&at).map_or(&[][..], |n| &n.children[..]).iter().copied());
                i += 1;
            }
            state.dirty.insert(from);
            drop(state);
            self.gestures.hand_over(from, to, &subtree);
        }
    }

    fn move_node(&mut self, node: NodeId, parent: NodeId, before: Option<NodeId>) {
        self.remove(node);
        self.insert(parent, node, before);
    }

    fn remove(&mut self, node: NodeId) {
        let window = self.window_of(node);
        let mut state = self.state.borrow_mut();
        let Some(parent) = state.nodes.get_mut(&node).and_then(|n| n.parent.take()) else { return };
        if let Some(p) = state.nodes.get_mut(&parent) {
            p.children.retain(|c| *c != node);
        }
        // A view moving to another window is detached in either window's transaction; the one
        // it left redraws without it.
        if let Some(window) = window {
            state.dirty.insert(window);
            self.tab_seam.borrow_mut().detached.insert(node, window);
        }
    }

    fn update(&mut self, node: NodeId, patch: &PropsPatch) {
        let mut state = self.state.borrow_mut();
        if let Some(new) = patch.new.downcast_ref::<nd_components::PaneProps>()
            && new.role == nd_components::PaneRole::Sidebar
            && patch.old.downcast_ref::<nd_components::PaneProps>().is_some_and(|old| old.collapsed != new.collapsed)
            && let Some(scaffold) = state.nodes.get(&node).and_then(|n| n.parent)
        {
            if let Some(fold) = self.narrow_sidebars.borrow_mut().get_mut(&scaffold)
                && !(new.collapsed && fold.awaiting_feedback && fold.restore == Some(node))
            {
                fold.restore = None;
            }
            // Fluent retains the toggle's rail when the app accepts a collapse. An app-only
            // collapse (for example to show a compact page) has no rail.
            if !new.collapsed || state.theme.app_theme().preset != nd_theme::Preset::Fluent {
                self.hidden_sidebars.borrow_mut().remove(&scaffold);
            }
        }
        state.nodes.get_mut(&node).expect("live node").props = patch.new.clone();
        use nd_components::{FormRowProps, RowAction};
        let opens = |props: &Props, open| {
            props.downcast_ref::<FormRowProps>().is_some_and(|p| p.action == RowAction::Expand(open))
        };
        if opens(&patch.old, false) && opens(&patch.new, true) {
            let window = state.open;
            drop(state);
            if let Some(window) = window {
                self.reveal_in_form(window, node);
            }
        }
    }

    /// Drawn controls show their props every frame; the window repaints so a refused change
    /// (props unchanged) replaces what the control showed during the gesture.
    fn reaffirm(&mut self, node: NodeId) {
        let mut state = self.state.borrow_mut();
        let mut at = node;
        while let Some(parent) = state.nodes.get(&at).and_then(|n| n.parent) {
            at = parent;
        }
        let window = state.windows.iter().find(|(_, r)| r.root == Some(at)).map(|(id, _)| *id);
        if let Some(window) = window {
            state.dirty.insert(window);
        }
    }

    fn set_frame(&mut self, _node: NodeId, _frame: Rect) {}

    fn surface(&mut self, _node: NodeId, _op: &SurfaceOp) {}

    /// nd owns focus (3.12). Drawn forms controls follow it with GPUI focus, which is where text
    /// input and their keys arrive; the window's next draw applies it.
    fn focus(&mut self, node: Option<NodeId>) {
        let Some(window) = self.state.borrow().open else { return };
        self.focus_requests.borrow_mut().insert(window, node);
        if let Some(node) = node {
            self.reveal_in_form(window, node);
        }
    }

    fn release(&mut self, node: NodeId) {
        let drawn = self.form_drawn.borrow_mut().remove(&node);
        if let Some(drawn) = drawn {
            crate::media::video_released(&drawn.state);
        }
        self.reported_sizes.borrow_mut().remove(&node);
        self.presses.borrow_mut().remove(&node);
        self.hidden_sidebars.borrow_mut().remove(&node);
        self.narrow_sidebars.borrow_mut().remove(&node);
        self.overlaid_sidebars.borrow_mut().remove(&node);
        self.search_bars.borrow_mut().remove(&node);
        self.reveals.borrow_mut().remove(&node);
        self.splits.borrow_mut().remove(&node);
        self.pane_slides.borrow_mut().remove(&node);
        self.pages.borrow_mut().remove(&node);
        self.pane_resizes.borrow_mut().forget(node);
        self.gestures.forget(node);
        self.scrollbars.forget(node);
        let custom = match self.state.borrow().nodes.get(&node).map(|n| n.kind) {
            Some(NodeKind::Widget(w)) => crate::custom::lookup(w.type_id),
            _ => None,
        };
        if let Some(custom) = custom {
            custom.released(node);
        }
        // A closing overlay keeps drawing its last subtree while it animates out.
        if let Some(window) = self.overlay_exits.leave(node, self.platform_reduce_motion() == Some(true)) {
            self.state.borrow_mut().dirty.insert(window);
        }
        let mut state = self.state.borrow_mut();
        if let Some(n) = state.nodes.remove(&node) {
            if let Some(p) = n.parent.and_then(|p| state.nodes.get_mut(&p)) {
                p.children.retain(|c| *c != node);
            }
            for c in n.children {
                if let Some(child) = state.nodes.get_mut(&c) {
                    child.parent = None;
                }
            }
        }
        drop(state);
        self.bounds.borrow_mut().remove(&node);
        self.laid.borrow_mut().forget(node);
        self.fades.forget(node);
        self.surface_counts.borrow_mut().remove(&node);
        self.drawn.borrow_mut().remove(&node);
        let mut tabs = self.tab_seam.borrow_mut();
        tabs.strips.remove(&node);
        tabs.scrolls.remove(&node);
        tabs.drop_on.remove(&node);
        tabs.drop_shown.remove(&node);
        tabs.rests.remove(&node);
        tabs.detached.remove(&node);
    }

    fn commit(&mut self, window: WindowId) {
        let mut state = self.state.borrow_mut();
        assert_eq!(state.open, Some(window), "commit closes the open transaction");
        state.open = None;
        state.dirty.insert(window);
        drop(state);
        self.laid.borrow_mut().unpainted.insert(window);
        self.close_untied(window);
    }

    /// Never asked: GPUI lays out with its own Taffy (`retains_frames` is false).
    fn measure(&mut self, _node: NodeId, _constraint: Constraint) -> Size {
        Size::default()
    }

    fn boundary_size(&self, _node: NodeId) -> Option<Size> {
        None
    }

    fn retains_frames(&self) -> bool {
        false
    }

    fn layout_frame(&self, node: NodeId) -> Option<Rect> {
        self.laid.borrow().frame(node)
    }

    fn drag_preview(&mut self, window: WindowId, node: NodeId, preview: nd_ui::DragPreview, reduce: bool) {
        self.drag_pictures.update(window, node, preview, reduce, || {
            let state = self.state.borrow();
            let mut out = HashMap::new();
            let mut stack = vec![node];
            while let Some(n) = stack.pop() {
                if let Some(node) = state.nodes.get(&n) {
                    stack.extend(node.children.iter().copied());
                    out.insert(n, node.clone());
                }
            }
            out
        });
        self.state.borrow_mut().dirty.insert(window);
    }

    fn agreed_action(&self, window: WindowId, modifiers: nd_ui::KeyModifiers) -> Option<nd_ui::DropAction> {
        // GPUI has the keys say what was agreed, and on macOS it agrees to nothing but a copy.
        let state = self.state.borrow();
        let handle = state.windows.get(&window).and_then(|w| w.handle);
        let moves = cfg!(not(target_os = "macos")) && handle.is_some_and(|h| state.moves_files.contains(&h));
        Some(if moves && !modifiers.control { nd_ui::DropAction::Move } else { nd_ui::DropAction::Copy })
    }

    fn settle_file_drop(&mut self, window: WindowId, taken: bool) {
        self.settled_drops.borrow_mut().push((window, taken));
    }

    fn drop_action(&mut self, action: Option<(WindowId, nd_ui::DropAction)>) {
        self.drop_action.set(action);
    }

    fn drop_target(&mut self, node: NodeId, target: Option<Rc<DropTarget>>) {
        let targets = &mut self.laid.borrow_mut().targets;
        match target {
            Some(target) => targets.insert(node, target),
            None => targets.remove(&node),
        };
    }

    fn drop_outline(&mut self, node: Option<NodeId>) {
        let changed = self.laid.borrow().outlined != node;
        self.laid.borrow_mut().outlined = node;
        if changed {
            let mut state = self.state.borrow_mut();
            let windows: Vec<WindowId> = state.windows.keys().copied().collect();
            state.dirty.extend(windows);
        }
    }

    fn drop_slot(
        &mut self,
        node: NodeId,
        at: Option<nd_core::Point>,
        _item: &nd_ui::DragItem,
    ) -> Option<nd_ui::DropSlot> {
        if let Some(slot) = self.list_drop_slot(node, at) {
            return slot;
        }
        if let Some(slot) = self.tab_drop_slot(node, at) {
            return slot;
        }
        let drawn = self.drawn_of(node)?;
        let mut state = self.state.borrow_mut();
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
        let props = state.nodes.get(&node)?.props.downcast_ref::<nd_components::SourceTreeProps>()?;
        let mut drawn = drawn.borrow_mut();
        let crate::nav::Drawn::Tree(tree) = &mut *drawn else { return None };
        tree.drag_over(props, at)
    }

    fn drop_topmost(&self, _: WindowId, at: nd_core::Point, nodes: &[NodeId]) -> Option<Option<NodeId>> {
        let laid = self.laid.borrow();
        let reached = nodes.iter().filter_map(|node| Some((laid.reached(*node, at)?, *node)));
        Some(reached.max_by_key(|(order, _)| *order).map(|(_, node)| node))
    }

    fn drop_layer(&self, window: WindowId, at: nd_core::Point) -> bool {
        let root = self.state.borrow().windows.get(&window).and_then(|w| w.root);
        let laid = self.laid.borrow();
        root.and_then(|root| laid.spots.get(&root))
            .is_some_and(|s| s.under_layer(gpui::point(gpui::px(at.x), gpui::px(at.y))))
    }

    fn take_drop_release(&mut self) -> Option<DropRelease> {
        let released = self.laid.borrow_mut().release.take()?;
        Some(DropRelease {
            seen: released.seen.into_iter().filter_map(|place| self.drop_place(place)).collect(),
            marked: released.marked.and_then(|place| self.drop_place(place)),
            painted: released.painted,
        })
    }

    fn take_drag_stale(&mut self) -> bool {
        std::mem::take(&mut self.laid.borrow_mut().drag_stale)
    }

    fn drag_scroll(&mut self, window: WindowId, at: nd_core::Point, seconds: f64) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(root) = state.windows.get(&window).and_then(|w| w.root) else { return false };
        let mut under: Vec<(NodeId, Rect)> = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = state.nodes.get(&id).filter(|n| !crate::gestures::hidden(n)) else { continue };
            stack.extend(node.children.iter().copied());
            if crate::gestures::scrolls_itself(node)
                && let Some(bounds) = self.bounds(id)
                && crate::tab_bar::contains(&bounds, at.x, at.y)
                && self.laid.borrow().reached(id, at).is_some()
            {
                under.push((id, bounds));
            }
        }
        under.sort_by(|a, b| (a.1.size.width * a.1.size.height).total_cmp(&(b.1.size.width * b.1.size.height)));
        let scrolls = self.gestures.scroll_at_edges(window, &under, at, seconds);
        let any = !scrolls.is_empty();
        if any && seconds > 0. {
            state.dirty.insert(window);
        }
        if !any || seconds > 0. {
            self.laid.borrow_mut().drag_scrolls = scrolls.into_iter().map(|frame| (window, frame)).collect();
        }
        any
    }

    fn spring_load_delay(&self) -> f64 {
        // The `HOVER_TIMEOUT` of Files' views, sidebar and path bar.
        const ADWAITA: f64 = 0.5;
        match self.state.borrow().theme.app_theme().preset {
            nd_theme::Preset::Adwaita => ADWAITA,
            _ => nd_ui::SPRING_LOAD_DELAY,
        }
    }

    fn overlays(&self, window: WindowId, root: NodeId) -> Vec<nd_core::semantic::SemanticNode> {
        self.dialog_node(window, root)
            .into_iter()
            .chain(self.menu_node(window))
            .chain(self.picker_node(window, root))
            .collect()
    }

    fn probe(&self, node: NodeId) -> Probe {
        let mut probe = Probe { bounds: self.bounds(node), ..Probe::default() };
        if let Ok(state) = self.state.try_borrow()
            && let Some(n) = state.nodes.get(&node)
            && is_button(n.kind)
        {
            let props = n.props.downcast_ref::<ButtonProps>();
            probe.name = props.map(|p| p.label.to_string());
            probe.enabled = Some(props.is_none_or(|p| p.enabled));
        }
        if let Ok(state) = self.state.try_borrow()
            && let Some(p) = state.nodes.get(&node).and_then(|n| n.props.downcast_ref::<SurfaceProps>())
            && p.count_input
        {
            probe.value = Some(self.surface_counts.borrow().get(&node).copied().unwrap_or_default().to_string());
        }
        if let Some(scaffold) = self.toggle_scaffold(node) {
            probe.expanded = Some(self.sidebar_expanded(scaffold));
        }
        self.probe_nav(node, &mut probe);
        self.probe_media(node, &mut probe);
        probe
    }

    fn window_state(&self, window: WindowId) -> Option<WindowState> {
        if let Ok(fresh) = self.with_window(window, |w, _| crate::host::window_state(w)) {
            return Some(self.tab_state(window, fresh));
        }
        let state = self.state.try_borrow().ok()?.windows.get(&window)?.state.clone();
        Some(self.tab_state(window, state))
    }

    /// The host gives it to the OS window on its next pump.
    fn set_window_title(&mut self, window: WindowId, title: &str) {
        {
            let mut state = self.state.borrow_mut();
            let shown = &mut state.windows.entry(window).or_default().title;
            if shown.as_ref() == title {
                return;
            }
            *shown = title.to_owned().into();
            state.dirty.insert(window);
        }
        self.wake();
    }

    fn set_window_private(&mut self, window: WindowId, private: bool) -> CapturePrivacy {
        let handle = {
            let mut state = self.state.borrow_mut();
            let record = state.windows.entry(window).or_default();
            record.private = private;
            record.handle
        };
        match handle {
            Some(handle) => self.apply_privacy(handle),
            // The host opens it with this.
            None if !nd_core::platform::has(Feature::PrivateWindows) => CapturePrivacy::Unsupported,
            None if private => CapturePrivacy::Hidden,
            None => CapturePrivacy::Shown,
        }
    }

    fn set_quit_when_windows_close(&mut self, quit: bool) {
        self.state.borrow_mut().outlive_windows = !quit;
    }

    /// Recorded for the host, which quits on its next pump.
    fn quit(&mut self) {
        self.state.borrow_mut().quit = true;
        self.wake();
    }

    /// Recorded for the host, which carries it out on its next pump with the app free.
    fn window_command(&mut self, window: WindowId, command: nd_ui::backend::WindowCommand) {
        if command == nd_ui::backend::WindowCommand::ToggleSidebar {
            self.toggle_sidebar(window);
            return;
        }
        self.tab_seam.borrow_mut().commands.push((window, command));
        self.wake();
    }

    /// A button's click is the same `ClickEvent` its pointer handler emits, without moving a
    /// pointer: the drawn equivalent of an accessibility press. Pointer-shaped actions go through
    /// [`Backend::synthesize`] at the node's center. The host drains the events after the job.
    fn perform(&mut self, node: NodeId, action: &SemanticAction) -> Result<(), ActionError> {
        let kind = {
            let state = self.state.borrow();
            state.nodes.get(&node).map(|n| n.kind).ok_or_else(|| not_actionable(format!("{node:?} is not live")))?
        };
        // A drawn control takes GPUI focus on its window's next draw, as a click would give it.
        if *action == SemanticAction::Focus {
            let takes = {
                let state = self.state.borrow();
                state.nodes.get(&node).is_some_and(|n| crate::forms::takes_focus(n.kind, &n.props))
            };
            if takes {
                let window =
                    self.window_of(node).ok_or_else(|| not_actionable(format!("{node:?} is not in a window")))?;
                self.focus_requests.borrow_mut().insert(window, Some(node));
                self.state.borrow_mut().dirty.insert(window);
                let _ = self.with_window(window, |w, _| w.refresh());
                return Ok(());
            }
        }
        // A forms control answers the way its props say the drawn control would.
        if !matches!(action, SemanticAction::RightClick | SemanticAction::Hover | SemanticAction::Focus) {
            let state = self.state.borrow();
            let n = state.nodes.get(&node).expect("checked live above");
            if let NodeKind::Widget(w) = n.kind
                && let Some(response) = w.respond(&*n.props, action)
            {
                state.events.emitter(node).emit_boxed(response?);
                return Ok(());
            }
        }
        let press = |times: usize| {
            if let Some(window) = self.window_of(node) {
                self.invoker.borrow_mut().insert(window, node);
            }
            let events = self.state.borrow().events.clone();
            for _ in 0..times {
                events.emitter(node).emit(ClickEvent);
            }
        };
        let refused = {
            let state = self.state.borrow();
            state.nodes.get(&node).and_then(|n| n.props.downcast_ref::<ButtonProps>()).is_some_and(|p| !p.enabled)
        };
        if refused && matches!(action, SemanticAction::Click | SemanticAction::DoubleClick) {
            return Err(not_actionable(format!("{node:?} is disabled")));
        }
        match action {
            SemanticAction::Click if let Some(scaffold) = self.toggle_scaffold(node) => {
                self.toggle_pane(scaffold);
                if let Some(window) = self.window_of(node) {
                    self.state.borrow_mut().dirty.insert(window);
                }
            }
            SemanticAction::Click if is_button(kind) => press(1),
            SemanticAction::DoubleClick if is_button(kind) => press(2),
            SemanticAction::RightClick | SemanticAction::Hover => {
                use nd_ui::semantics::{MouseButton, PointerPhase};
                let (window, at) = self.center(node)?;
                let phases: &[PointerPhase] = match action {
                    SemanticAction::Hover => &[PointerPhase::Move],
                    _ => &[PointerPhase::Down, PointerPhase::Up],
                };
                for phase in phases {
                    let input =
                        SyntheticInput::Pointer { phase: *phase, at, button: MouseButton::Right, click_count: 1 };
                    self.synthesize(window, &input)?;
                }
            }
            SemanticAction::ScrollIntoView => self.scroll_into_view(node)?,
            // A wheel over the node's centre, through the window's own input path: nd scrolls
            // what is under the pointer, as it would for the user.
            SemanticAction::Scroll { dx, dy } => {
                let (window, at) = self.center(node)?;
                let mut state = self.state.borrow_mut();
                if state.windows.get(&window).and_then(|r| r.handle).is_none() {
                    return Err(ActionError::WindowGone);
                }
                let notched = cfg!(target_os = "linux") && state.theme.window_theme(window).preset == Preset::Adwaita;
                state.pending.push((window, crate::input::wheel(at, *dx, *dy, notched)));
            }
            _ => return Err(ActionError::Unsupported(format!("{action:?} on {kind:?}"))),
        }
        Ok(())
    }

    /// Queues the input for the GPUI window's own event path, as the platform would deliver it.
    /// The host dispatches it on its next pump, after the job that posted it returned (the input
    /// reaches nd dispatch, which needs the app the job holds).
    fn synthesize(&mut self, window: WindowId, input: &SyntheticInput) -> Result<(), ActionError> {
        let mut state = self.state.borrow_mut();
        if state.windows.get(&window).and_then(|r| r.handle).is_none() {
            return Err(ActionError::WindowGone);
        }
        state.pending.extend(crate::input::platform_inputs(input).into_iter().map(|e| (window, e)));
        Ok(())
    }

    /// The scene GPUI last drew, rendered offscreen. Needs the `capture` feature (GPUI's
    /// `render_to_image`); Linux windows other than headless ones have no readback yet.
    fn capture(&mut self, window: WindowId) -> Result<Capture, ActionError> {
        #[cfg(feature = "capture")]
        {
            let image = self
                .with_window(window, |w, _| w.render_to_image())?
                .map_err(|e| ActionError::Unsupported(format!("capture: {e}")))?;
            crate::input::png(&image).map_err(|e| not_actionable(format!("PNG encoding: {e}")))
        }
        #[cfg(not(feature = "capture"))]
        {
            let _ = window;
            Err(ActionError::Unsupported("capture needs nd-backend-gpui's `capture` feature".into()))
        }
    }

    fn paints(&self, window: WindowId) -> Result<Vec<Paint>, ActionError> {
        self.paints_of(window)
    }
}

fn list_props(node: &Node) -> Option<&nd_virtual::ListProps> {
    node.props.downcast_ref()
}

fn source_props(node: &Node) -> Option<&nd_components::SourceTreeProps> {
    node.props.downcast_ref()
}

fn tab_ids(node: &Node) -> Option<Vec<nd_gpui::gpui::SharedString>> {
    Some(node.props.downcast_ref::<nd_components::TabStripProps>()?.tabs.iter().map(|t| t.id.clone()).collect())
}

impl GpuiBackend {
    /// How many drop targets are kept from the last paints of all windows. For tests.
    pub fn drop_targets_held(&self) -> usize {
        crate::occlusion::targets_held()
    }

    /// What is outlined under a drag: an element or a list as a whole, or a list's row, a strip's tab
    /// or a source list's row by its index in there. For tests.
    pub fn drop_mark(&self) -> Option<(NodeId, Option<usize>)> {
        let laid = self.laid.borrow();
        if let Some((node, _)) = laid.outline_shown.filter(|(_, shown)| laid.on_screen(*shown)) {
            return Some((node, None));
        }
        let state = self.state.borrow();
        let row = self.lists.borrow().iter().find_map(|(node, p)| {
            let (row, _) =
                p.drop_shown.as_ref().filter(|(drop, shown)| drop.outlined && laid.on_screen(*shown))?.0.row?;
            Some((*node, list_props(state.nodes.get(node)?)?.handle.0.borrow().index_of(row)))
        });
        let tab = || {
            let seam = self.tab_seam.borrow();
            seam.drop_shown
                .iter()
                .filter(|(_, (_, shown))| laid.on_screen(*shown))
                .find_map(|(node, (drop, _))| drop.slot.on.as_ref().map(|_| (*node, Some(drop.slot.index))))
        };
        let source = || {
            self.drawn.borrow().iter().find_map(|(node, drawn)| {
                let crate::nav::Drawn::Tree(tree) = &*drawn.borrow() else { return None };
                let on =
                    tree.drop_shown.as_ref().filter(|(_, shown)| laid.on_screen(*shown))?.0.mark.slot.on.clone()?;
                let props = source_props(state.nodes.get(node)?)?;
                Some((*node, props.nodes.iter().position(|n| n.id == on)))
            })
        };
        row.or_else(tab).or_else(source)
    }

    /// Where a drag over an `nd-virtual` list would drop ([`ListDrop::at`]). `None` when `node` is no
    /// list.
    fn list_drop_slot(&mut self, node: NodeId, at: Option<nd_core::Point>) -> Option<Option<nd_ui::DropSlot>> {
        let mut state = self.state.borrow_mut();
        let props = state.nodes.get(&node)?.props.downcast_ref::<nd_virtual::ListProps>()?.clone();
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
        drop(state);
        let mut lists = self.lists.borrow_mut();
        let p = lists.entry(node).or_default();
        p.drop = at.map(|at| ListDrop::at(&props, &p.painted, at));
        Some(p.drop.as_ref().map(|drop| drop.mark.slot.clone()))
    }

    /// Where a drag over a drawn tab strip would drop: on the tab under `at`, outlined. `None`
    /// when `node` is no tab strip.
    fn tab_drop_slot(&mut self, node: NodeId, at: Option<nd_core::Point>) -> Option<Option<nd_ui::DropSlot>> {
        let mut state = self.state.borrow_mut();
        let ids = tab_ids(state.nodes.get(&node)?)?;
        let windows: Vec<WindowId> = state.windows.keys().copied().collect();
        state.dirty.extend(windows);
        drop(state);
        let mut seam = self.tab_seam.borrow_mut();
        let mark = at.map(|at| seam.drop_at(node, &ids, at));
        let slot = mark.as_ref().map(|mark| mark.slot.clone());
        match mark {
            Some(mark) => seam.drop_on.insert(node, mark),
            None => seam.drop_on.remove(&node),
        };
        Some(slot)
    }

    /// The button of a drag went up at `at` in `window`: what the screen shows there is what the drop
    /// is on, however late nd hears of it.
    pub(crate) fn drop_released(&self, window: WindowId, at: nd_core::Point) {
        let released = self.shown_at(window, at);
        self.laid.borrow_mut().release = Some(released);
        self.wake();
    }

    /// The marks of a drag that is over, should it have left some.
    pub(crate) fn clear_drop_marks(&self) {
        let mut laid = self.laid.borrow_mut();
        laid.outline_shown = None;
        laid.drag_scrolls.clear();
        drop(laid);
        self.tab_seam.borrow_mut().drop_shown.clear();
        self.lists.borrow_mut().values_mut().for_each(|p| p.drop_shown = None);
        for drawn in self.drawn.borrow().values() {
            if let crate::nav::Drawn::Tree(tree) = &mut *drawn.borrow_mut() {
                tree.drop_shown = None;
            }
        }
    }

    fn shown_at(&self, window: WindowId, at: nd_core::Point) -> Released {
        let origin = |w| nd_ui::backend::Backend::window_state(self, w).and_then(|s| s.frame).map(|f| f.origin);
        let (state, laid) = (self.state.borrow(), self.laid.borrow());
        // In the coordinates of the window that `node` is in, and whether its tree is as painted.
        let points: Vec<(WindowId, nd_core::Point, bool)> = state
            .windows
            .keys()
            .filter_map(|w| {
                let painted = !laid.unpainted.contains(w);
                if *w == window {
                    return Some((*w, at, painted));
                }
                let (from, to) = (origin(window)?, origin(*w)?);
                Some((*w, nd_core::Point { x: at.x + from.x - to.x, y: at.y + from.y - to.y }, painted))
            })
            .collect();
        let place = |node: NodeId| {
            let w = self.window_of(node)?;
            points.iter().find(|(window, ..)| *window == w).map(|(_, at, painted)| (*at, *painted))
        };
        // Lists tell their rows apart by height alone, so one beside another has to be ruled out.
        let inside = |node: NodeId, at: nd_core::Point| {
            self.bounds(node).is_some_and(|b| crate::tab_bar::contains(&b, at.x, at.y))
                && laid.reached(node, at).is_some()
        };
        let mut seen = Vec::new();
        // The topmost under the pointer, else the topmost it strayed from.
        let mut marked: Option<((bool, u64), Place)> = None;
        let mut mark = |inside: bool, shown: crate::render::Shown, place: Place| {
            if marked.as_ref().is_none_or(|(best, _)| (inside, shown.order) > *best) {
                marked = Some(((inside, shown.order), place));
            }
        };
        let outline = laid.outline_shown.filter(|(_, shown)| laid.on_screen(*shown));
        let handle = |w: &WindowId| state.windows.get(w).and_then(|w| w.handle).map(|h| h.window_id());
        let target = |node: NodeId| {
            let window = self.window_of(node)?;
            Some((window, crate::occlusion::target_shown(handle(&window)?, node)?))
        };
        // In a window about to change, a drop goes only where a name says that it is still the same.
        let named = |node: NodeId| target(node).is_some_and(|(_, target)| target.name.is_some());
        let scrolls = laid.drag_scrolls.iter().any(|(w, frame)| {
            points.iter().any(|(window, at, _)| window == w && crate::tab_bar::contains(frame, at.x, at.y))
        });
        let rests = |node: NodeId, painted: bool| painted && !scrolls && !laid.moved && laid.node_still(node);

        let lists = self.lists.borrow();
        for (node, p) in lists.iter() {
            let Some((at, painted)) = place(*node) else { continue };
            let Some(props) = state.nodes.get(node).and_then(list_props) else { continue };
            let now = inside(*node, at).then(|| ListDrop::at(props, &p.painted, at));
            let row = |drop: &ListDrop| match drop.whole {
                true => Place::Whole(*node),
                false => {
                    Place::Row { node: *node, slot: drop.mark.slot.clone(), row: drop.row, generation: drop.generation }
                }
            };
            if let Some(now) = &now
                && rests(*node, painted)
                && p.rest.is_some_and(|(rest, generation)| generation == now.generation && laid.still(rest))
            {
                seen.push(row(now));
            }
            if let Some((drop, shown)) = &p.drop_shown
                && laid.on_screen(*shown)
                && (painted || drop.row.is_some() || drop.whole && named(*node))
                && !laid.covered(*node, at)
                && drop.mark.holds(at, now.as_ref().map(|now| &now.mark))
            {
                mark(now.is_some(), *shown, row(drop));
            }
        }
        for (node, drawn) in self.drawn.borrow().iter() {
            let crate::nav::Drawn::Tree(tree) = &*drawn.borrow() else { continue };
            let Some((at, painted)) = place(*node) else { continue };
            let Some(props) = state.nodes.get(node).and_then(source_props) else { continue };
            let now = inside(*node, at).then(|| tree.drop_at(props, at).mark);
            let source = |slot: &nd_ui::DropSlot| {
                let ids = props.nodes.iter().map(|n| n.id.clone()).collect();
                Place::Source { node: *node, slot: slot.clone(), ids }
            };
            if let Some(now) = &now
                && rests(*node, painted)
                && !tree.scrolls
                && tree.rest.is_some_and(|rest| laid.still(rest))
            {
                seen.push(source(&now.slot));
            }
            if let Some((drop, shown)) = &tree.drop_shown
                && laid.on_screen(*shown)
                && (painted || drop.mark.slot.on.is_some())
                && !laid.covered(*node, at)
                && drop.mark.holds(at, now.as_ref())
            {
                mark(now.is_some(), *shown, source(&drop.mark.slot));
            }
        }
        let seam = self.tab_seam.borrow();
        for (node, (_, rest)) in &seam.rests {
            let Some((at, painted)) = place(*node) else { continue };
            let Some(ids) = state.nodes.get(node).and_then(tab_ids) else { continue };
            let now = inside(*node, at).then(|| seam.drop_at(*node, &ids, at));
            if let Some(now) = &now
                && rests(*node, painted)
                && laid.still(*rest)
            {
                seen.push(Place::Tab { node: *node, slot: now.slot.clone() });
            }
            if let Some((drop, shown)) = seam.drop_shown.get(node)
                && laid.on_screen(*shown)
                && (painted || drop.slot.on.is_some())
                && !laid.covered(*node, at)
                && drop.holds(at, now.as_ref())
            {
                mark(now.is_some(), *shown, Place::Tab { node: *node, slot: drop.slot.clone() });
            }
        }
        // An element takes a drop as a whole. The widgets above say where in them.
        let widget = |node: &NodeId| {
            state.nodes.get(node).is_none_or(|n| {
                list_props(n).is_some()
                    || source_props(n).is_some()
                    || n.props.downcast_ref::<nd_components::TabStripProps>().is_some()
            })
        };
        seen.extend(self.bounds.borrow().iter().filter_map(|(node, b)| {
            let hit = points.iter().any(|(_, at, _)| crate::tab_bar::contains(b, at.x, at.y));
            let (at, painted) = place(*node).filter(|_| hit && !widget(node))?;
            (inside(*node, at) && rests(*node, painted)).then_some(Place::Whole(*node))
        }));
        if let Some((node, shown)) = outline
            && !lists.contains_key(&node)
            && let Some((at, painted)) = place(node)
            && (painted || named(node))
            && inside(node, at)
        {
            mark(true, shown, Place::Whole(node));
        }
        let marked = marked.map(|(_, place)| place);
        let mut painted: Vec<PaintedTarget> = Vec::new();
        for (window, at, _) in &points {
            let Some(handle) = handle(window) else { continue };
            let targets = crate::occlusion::targets_at(handle, gpui::point(gpui::px(at.x), gpui::px(at.y)));
            painted.extend(targets.into_iter().map(|(node, target)| PaintedTarget { window: *window, node, target }));
        }
        if let Some(node) = marked.as_ref().map(Place::node)
            && painted.iter().all(|p| p.node != node)
            && let Some((window, target)) = target(node)
        {
            painted.push(PaintedTarget { window, node, target });
        }
        Released { seen, marked, painted }
    }

    /// A place among the rows, tabs or items there are now. One that has gone, or a slot between ones
    /// that changed, takes nothing.
    fn drop_place(&self, place: Place) -> Option<(NodeId, Option<nd_ui::DropSlot>)> {
        let state = self.state.borrow();
        match place {
            Place::Whole(node) => {
                let list = state.nodes.get(&node).is_some_and(|n| list_props(n).is_some());
                Some((node, list.then(nd_ui::DropSlot::default)))
            }
            Place::Row { node, slot, row, generation } => {
                let props = list_props(state.nodes.get(&node)?)?;
                let core = props.handle.0.borrow();
                let index = match row {
                    Some((row, was)) => core.index_of(row)? + slot.index - was,
                    None if core.generation() == generation => slot.index,
                    None => return None,
                };
                Some((node, Some(nd_ui::DropSlot { index, ..slot })))
            }
            Place::Source { node, slot, ids } => {
                let props = source_props(state.nodes.get(&node)?)?;
                let same = props.nodes.iter().map(|n| &n.id).eq(ids.iter());
                let there = slot.on.as_ref().is_some_and(|on| props.nodes.iter().any(|n| n.id == *on));
                let slot = if same { slot } else { crate::nav::onto(props, slot.on.as_ref().filter(|_| there)?)? };
                Some((node, Some(slot)))
            }
            Place::Tab { node, slot } => {
                let ids = tab_ids(state.nodes.get(&node)?)?;
                let index = match &slot.on {
                    Some(on) => ids.iter().position(|id| id == on)?,
                    None => ids.len(),
                };
                Some((node, Some(nd_ui::DropSlot { index, ..slot })))
            }
        }
    }

    /// Runs one input through the window's gesture router with the current tree and the bounds
    /// of the last paint, then queues the events it produced and redraws for moved scroll views.
    pub(crate) fn gesture_input(
        &self,
        id: WindowId,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
        wake: &Wake,
        f: impl FnOnce(&crate::gestures::Gestures, crate::gestures::Tree<'_>) -> Vec<nd_gesture::Output>,
    ) {
        if self.palette_covers(id) || self.picker_open(id) {
            return;
        }
        let outputs = {
            let state = self.state.borrow();
            // An open context menu's or palette's backdrop takes every press.
            if state.menus.contains_key(&id) {
                return;
            }
            let Some(root) = state.windows.get(&id).and_then(|w| w.root) else { return };
            f(&self.gestures, (&state.nodes, &|n| self.drawn_bounds(n), root))
        };
        let (queued, scrolled) = crate::gestures::deliver(self, outputs);
        if queued {
            wake(cx);
        }
        if scrolled || self.gestures.needs_frame(id) {
            window.refresh();
        }
    }

    /// Whether a node inside `header` listens for the window's current press.
    pub(crate) fn press_in(&self, id: WindowId, header: NodeId) -> bool {
        self.gestures.pressed_nodes(id).into_iter().any(|node| node != header && self.contains(header, node))
    }

    fn contains(&self, ancestor: NodeId, node: NodeId) -> bool {
        let nodes = &self.state.borrow().nodes;
        std::iter::successors(Some(node), |at| nodes.get(at)?.parent).any(|at| at == ancestor)
    }

    /// Whether a draggable node inside `header` won the window's current press.
    pub(crate) fn drag_in(&self, id: WindowId, header: NodeId) -> bool {
        self.gestures.pointer_drag(id).is_some_and(|dragged| self.contains(header, dragged))
    }

    /// Brings `node` into view: its list scrolls to its row, and in the window's next draw every
    /// scroll view around it scrolls along its axes until the node shows whole, its leading edge
    /// where it is larger than the view (see [`crate::into_view`]).
    fn scroll_into_view(&self, node: NodeId) -> Result<(), ActionError> {
        let listed = self.scroll_row_into_view(node).is_ok();
        let window = self.window_of(node).ok_or_else(|| not_actionable(format!("{node:?} is not in a window")))?;
        if !self.scrollers_around(node).is_empty() {
            self.into_view.borrow_mut().push((window, node));
        } else if !listed {
            return Err(ActionError::Unsupported(format!("ScrollIntoView: {node:?} is in no list or scroll view")));
        }
        self.state.borrow_mut().dirty.insert(window);
        let _ = self.with_window(window, |w, _| w.refresh());
        Ok(())
    }

    /// The nodes `window` was asked to scroll into view, oldest first.
    pub(crate) fn take_into_view(&self, window: WindowId) -> Vec<NodeId> {
        let mut asked = self.into_view.borrow_mut();
        let (now, later) = std::mem::take(&mut *asked).into_iter().partition(|(w, _)| *w == window);
        *asked = later;
        let now: Vec<(WindowId, NodeId)> = now;
        now.into_iter().map(|(_, n)| n).collect()
    }

    /// Whether [`Self::take_into_view`] has any for `window`.
    pub(crate) fn wants_into_view(&self, window: WindowId) -> bool {
        self.into_view.borrow().iter().any(|(w, _)| *w == window)
    }

    /// `node` and what it is in, innermost first.
    pub(crate) fn ancestors(&self, node: NodeId) -> Vec<NodeId> {
        let state = self.state.borrow();
        std::iter::successors(state.nodes.contains_key(&node).then_some(node), |n| state.nodes.get(n)?.parent).collect()
    }

    /// The scroll views around `node`, innermost first.
    pub(crate) fn scrollers_around(&self, node: NodeId) -> Vec<(NodeId, crate::into_view::Scroller)> {
        use crate::into_view::Scroller;
        let around = self.ancestors(node);
        let state = self.state.borrow();
        let scrolls = |id: &NodeId| {
            let props = &state.nodes.get(id)?.props;
            if let Some(form) = props.downcast_ref::<nd_components::FormProps>() {
                let fade = if form.fade_edges { nd_adwaita::scroll::PAGE_FADE.as_f32() } else { 0. };
                return Some((*id, Scroller::Form(fade)));
            }
            let props = props.downcast_ref::<nd_ui::DivProps>()?;
            props.gestures.scroll.any().then_some((*id, Scroller::Gestures(props.gestures)))
        };
        around.iter().skip(1).filter_map(scrolls).collect()
    }

    /// The room round a form's sections.
    pub(crate) fn form_padding(&self, window: WindowId) -> f32 {
        self.state.borrow().theme.window_theme(window).spacing.md.as_f32()
    }

    /// The first row under `header` when that heads an open expander.
    pub(crate) fn first_expanded(&self, header: NodeId) -> Option<NodeId> {
        let state = self.state.borrow();
        let node = state.nodes.get(&header)?;
        let row = node.props.downcast_ref::<nd_components::FormRowProps>()?;
        let open = row.action == nd_components::RowAction::Expand(true);
        state.nodes.get(&node.parent?)?.children.get(1).copied().filter(|_| open)
    }

    /// The keyboard went to `node`, or the row opened: a form scrolls until its row shows.
    fn reveal_in_form(&self, window: WindowId, node: NodeId) {
        let row = {
            let around = self.ancestors(node);
            let state = self.state.borrow();
            let holds = |id: &NodeId, form: bool| {
                state.nodes.get(id).is_some_and(|n| {
                    if form {
                        n.props.downcast_ref::<nd_components::FormProps>().is_some()
                    } else {
                        n.props.downcast_ref::<nd_components::FormRowProps>().is_some()
                    }
                })
            };
            if !around.iter().any(|id| holds(id, true)) {
                return;
            }
            around.iter().copied().find(|id| holds(id, false)).unwrap_or(node)
        };
        self.into_view.borrow_mut().push((window, row));
        self.state.borrow_mut().dirty.insert(window);
    }

    /// Whether `node` is in a row of a virtual list, which the list itself brings into view.
    pub(crate) fn in_list_row(&self, node: NodeId) -> bool {
        self.list_row(node).is_ok()
    }

    /// Scrolls the virtual list `node` sits in until the row holding it shows, the nearest edge
    /// first. A node in no list has nothing to scroll here.
    fn scroll_row_into_view(&self, node: NodeId) -> Result<(), ActionError> {
        let (handle, row) = self.list_row(node)?;
        handle.0.borrow_mut().scroll_to(row, nd_virtual::Align::Nearest, 0., false);
        let window = self.window_of(node).ok_or_else(|| not_actionable(format!("{node:?} is not in a window")))?;
        self.state.borrow_mut().dirty.insert(window);
        let _ = self.with_window(window, |w, _| w.refresh());
        Ok(())
    }

    /// The virtual list `node` sits in and the row holding it.
    fn list_row(&self, node: NodeId) -> Result<(nd_virtual::ListHandle, nd_virtual::RowId), ActionError> {
        let state = self.state.borrow();
        let mut row = None;
        let mut at = Some(node);
        let mut found = None;
        while let Some(id) = at {
            let Some(n) = state.nodes.get(&id) else { break };
            if let Some(tag) = n
                .props
                .downcast_ref::<nd_ui::DivProps>()
                .and_then(|p| p.scope.as_ref())
                .and_then(|s| s.get::<nd_virtual::RowTag>())
            {
                row = Some(tag.row);
            }
            if let Some(list) = n.props.downcast_ref::<nd_virtual::ListProps>() {
                found = Some(list.handle.clone());
                break;
            }
            at = n.parent;
        }
        match (found, row) {
            (Some(handle), Some(row)) => Ok((handle, row)),
            _ => Err(ActionError::Unsupported(format!("ScrollIntoView: {node:?} is in no list row"))),
        }
    }

    pub(crate) fn paints_of(&self, window: WindowId) -> Result<Vec<Paint>, ActionError> {
        let state = self.state.try_borrow().map_err(|_| not_actionable("the backend is busy"))?;
        if !state.windows.contains_key(&window) {
            return Err(ActionError::WindowGone);
        }
        state.paints.get(&window).cloned().ok_or_else(|| not_actionable("the window has not drawn yet"))
    }

    /// The props of a live node, for the element builder.
    pub(crate) fn button_label(props: &Props) -> &ButtonProps {
        self::props(props, "Button")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_linux_refreshes_for_identical_desktop_snapshots() {
        let backend = GpuiBackend::new();
        assert!(backend.set_os_theme(OsTheme::default(), Scheme::Light));
        assert_eq!(backend.set_os_theme(OsTheme::default(), Scheme::Light), cfg!(target_os = "linux"));
        assert!(backend.set_os_theme(OsTheme::default(), Scheme::Dark));
    }
}
