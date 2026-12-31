use std::rc::Rc;

use nd_core::{FrameTime, Rect, Size, WindowId};
use nd_gpui::gpui::{self, Pixels, SharedString};

/// A window of another app, by the handle that app exported for it: an xdg-foreign v2 handle on
/// Wayland, a window id on X11. [`ForeignParent::from_portal`] reads the `parent_window` string
/// xdg-desktop-portal hands its backends.
pub use nd_gpui::gpui::ForeignParent;

use crate::app::{App, Entity};

/// How the window's title bar is drawn (ARCHITECTURE.md 5.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Titlebar {
    /// The OS title bar, or the toolbar a `scaffold()` puts in it.
    #[default]
    Native,
    /// Content runs under a transparent title bar; the app draws its own row with
    /// `titlebar()`. The OS window controls stay the OS's.
    Custom,
}

/// What kind of window this is, which decides how the platform presents it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WindowKind {
    #[default]
    Normal,
    /// A sheet attached to `parent`: a window-modal sheet on macOS, a dialog with a scrim
    /// elsewhere.
    Sheet { parent: WindowId },
    /// A secondary window over `parent`, as a preview or an inspector is: it opens centred over
    /// it, stays above it and closes with it, and the parent still takes input. It has no
    /// minimize button. Over a parent that has already closed it closes at once, never shown.
    Floating { parent: WindowId },
    /// The app's settings window (`cmd-,` on macOS), at a fixed size.
    Settings,
    /// A flyout from a tray or menu-bar icon: above other windows, without a title row, window
    /// controls or taskbar entry, at a fixed size. Place it with `origin`.
    Popup,
}

/// What to open. Window frames persist by `id` (5.3).
#[derive(Clone)]
pub struct WindowOptions {
    pub id: SharedString,
    pub title: Option<SharedString>,
    pub size: Option<gpui::Size<Pixels>>,
    pub min_size: Option<gpui::Size<Pixels>>,
    pub titlebar: Titlebar,
    pub kind: WindowKind,
    /// Windows naming the same group show as tabs of one window (ARCHITECTURE.md 5.5): native
    /// window tabs on macOS, a drawn tab bar elsewhere. Read when the window opens; groups with
    /// different names never merge.
    pub tab_group: Option<SharedString>,
    /// Opening it makes it key and activates the app. Off (`.background()`), it opens behind
    /// whatever has focus: a launch from a script or a test that must not steal it.
    pub activate: bool,
    /// Where the window's top-left corner opens, in global points from the primary screen's
    /// top-left. Centred when unset.
    pub origin: Option<nd_core::Point>,
    /// Another app's window this one opens over as its child, as a file chooser opens over the
    /// app that asked for it: the compositor places it over the parent and keeps it there.
    /// Read on Linux; elsewhere the window opens on its own.
    pub parent: Option<ForeignParent>,
    /// The token the app that asked for this window got for it from the display server
    /// (xdg-activation), which lets it open with the focus. Read under Wayland.
    pub activation_token: Option<String>,
    /// With a `parent`, the parent takes no input until this window closes.
    pub modal: bool,
    /// Files dropped from other apps may be moved, not only copied, and the drop's modifiers say
    /// which was asked for; a target says itself what it does with [`Div::drop_action`](crate::Div::drop_action).
    /// Without it the other app is told that its files are copied. Read on Linux and
    /// Windows.
    pub takes_file_moves: bool,
    /// Kept out of screen shares and recordings, where the system can;
    /// [`App::set_window_private`] says whether it does.
    pub private: bool,
}

impl std::fmt::Debug for WindowOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            id,
            title,
            size,
            min_size,
            titlebar,
            kind,
            tab_group,
            activate,
            origin,
            parent,
            activation_token,
            modal,
            takes_file_moves,
            private,
        } = self;
        f.debug_struct("WindowOptions")
            .field("id", id)
            .field("title", title)
            .field("size", size)
            .field("min_size", min_size)
            .field("titlebar", titlebar)
            .field("kind", kind)
            .field("tab_group", tab_group)
            .field("activate", activate)
            .field("origin", origin)
            .field("parent", parent)
            // Who has the token can take the focus.
            .field("activation_token", &activation_token.as_ref().map(|_| ".."))
            .field("modal", modal)
            .field("takes_file_moves", takes_file_moves)
            .field("private", private)
            .finish()
    }
}

/// What a window looks like to a screen share or a recording, from [`App::set_window_private`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CapturePrivacy {
    /// The system leaves the window out of every capture, the user's own screenshots included.
    Hidden,
    /// Captures show the window.
    Shown,
    /// Captures show the window, and this system has nothing against it.
    Unsupported,
}

impl WindowOptions {
    /// The app's main window.
    pub fn main(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: None,
            size: None,
            min_size: None,
            titlebar: Titlebar::Native,
            kind: WindowKind::Normal,
            tab_group: None,
            activate: true,
            origin: None,
            parent: None,
            activation_token: None,
            modal: false,
            takes_file_moves: false,
            private: false,
        }
    }

    /// Opens as the child of `parent`, a window of another app; see [`WindowOptions::parent`].
    pub fn child_of(mut self, parent: ForeignParent) -> Self {
        self.parent = Some(parent);
        self
    }

    /// Opens with the focus `token` gives; see [`WindowOptions::activation_token`].
    pub fn activated_by(mut self, token: impl Into<String>) -> Self {
        self.activation_token = Some(token.into());
        self
    }

    /// Blocks the parent's input while open; see [`WindowOptions::modal`].
    pub fn modal(mut self) -> Self {
        self.modal = true;
        self
    }

    /// Takes files dropped from other apps to move them; see [`WindowOptions::takes_file_moves`].
    pub fn takes_file_moves(mut self) -> Self {
        self.takes_file_moves = true;
        self
    }

    /// Keeps the window out of screen shares and recordings from its first frame, where the system
    /// can; see [`App::set_window_private`].
    pub fn private(mut self) -> Self {
        self.private = true;
        self
    }

    /// Opens with the window's top-left corner at `at` (global points), as a tab dragged out of
    /// a window opens where it was dropped.
    pub fn origin(mut self, at: nd_core::Point) -> Self {
        self.origin = Some(at);
        self
    }

    /// Opens without taking focus or activating the app.
    pub fn background(mut self) -> Self {
        self.activate = false;
        self
    }

    /// Opens the window as a tab of `group`, next to the group's key window when one is open.
    pub fn tab_group(mut self, group: impl Into<SharedString>) -> Self {
        self.tab_group = Some(group.into());
        self
    }

    pub fn titlebar(mut self, titlebar: Titlebar) -> Self {
        self.titlebar = titlebar;
        self
    }

    pub fn kind(mut self, kind: WindowKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn size(mut self, size: gpui::Size<Pixels>) -> Self {
        self.size = Some(size);
        self
    }

    pub fn min_size(mut self, size: gpui::Size<Pixels>) -> Self {
        self.min_size = Some(size);
        self
    }
}

/// The room the OS window controls take in the window's top row, in logical points (5.4):
/// traffic lights leading on macOS, caption buttons trailing on Windows, either side under a
/// client-decorated Linux window, nothing under server decorations (Hyprland). The backend
/// reports them; [`Div::titlebar_insets`](crate::Div::titlebar_insets) pads by them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TitlebarInsets {
    pub leading: f32,
    pub trailing: f32,
    /// The height of the controls' row; a padded element is at least this tall.
    pub height: f32,
}

/// Where a window of `size` opens centred over `parent`, moved to fit the display (each its
/// usable area, as for [`title_bar_on_a_display`]) that holds the parent's centre.
pub fn centred_over(parent: Rect, size: Size, displays: &[Rect]) -> nd_core::Point {
    let (cx, cy) = (parent.origin.x + parent.size.width / 2., parent.origin.y + parent.size.height / 2.);
    let mut at = nd_core::Point { x: cx - size.width / 2., y: cy - size.height / 2. };
    let holds = |d: &&Rect| {
        (d.origin.x..d.origin.x + d.size.width).contains(&cx) && (d.origin.y..d.origin.y + d.size.height).contains(&cy)
    };
    if let Some(d) = displays.iter().find(holds) {
        at.x = at.x.min(d.origin.x + d.size.width - size.width).max(d.origin.x);
        at.y = at.y.min(d.origin.y + d.size.height - size.height).max(d.origin.y);
    }
    at
}

/// How much of a window's title bar must show on a display for the user to grab it.
const GRAB: f32 = 40.;

/// Whether enough of `window`'s top edge to grab lies on one of `displays` (each in global
/// points, top-left origin, the display's usable area). A window restored where this fails sat
/// on a display that is gone, or was dragged almost off every one; the backend centres it.
pub fn title_bar_on_a_display(window: Rect, displays: &[Rect]) -> bool {
    let (left, top, right) = (window.origin.x, window.origin.y, window.origin.x + window.size.width);
    displays.iter().any(|d| {
        let width = right.min(d.origin.x + d.size.width) - left.max(d.origin.x);
        let height = (top + GRAB).min(d.origin.y + d.size.height) - top.max(d.origin.y);
        width >= GRAB && height >= GRAB / 2.
    })
}

pub(crate) type ShouldClose = Rc<dyn Fn(&mut Window, &mut App) -> bool>;
pub(crate) type NewTab = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type Activated = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type FrameChanged = Rc<dyn Fn(&mut Window, &mut App)>;

/// Per-window state handed to `render` and to handlers.
pub struct Window {
    id: WindowId,
    title: SharedString,
    viewport: Size,
    clock: FrameTime,
    options: WindowOptions,
    insets: TitlebarInsets,
    scale: f32,
    /// nd draws a header over the window's content, with the window's title in it.
    title_shown: bool,
    sheet_titled: bool,
    origin: Option<nd_core::Point>,
    /// An element id to focus once the frame has rendered; see [`Window::focus`].
    pub(crate) focus_request: Option<SharedString>,
    /// Whether that request stands only when nothing mounted holds focus; see
    /// [`Window::focus_if_lost`].
    pub(crate) focus_if_lost: bool,
    pub(crate) should_close: Option<ShouldClose>,
    pub(crate) new_tab: Option<NewTab>,
    pub(crate) activated: Option<Activated>,
    pub(crate) frame_changed: Option<FrameChanged>,
}

impl Window {
    pub(crate) fn new(id: WindowId, options: &WindowOptions) -> Self {
        let viewport = options
            .size
            .map(|s| Size { width: s.width.as_f32(), height: s.height.as_f32() })
            .unwrap_or(Size { width: 800., height: 600. });
        Self {
            id,
            title: options.title.clone().unwrap_or_default(),
            viewport,
            clock: FrameTime::default(),
            options: options.clone(),
            insets: TitlebarInsets::default(),
            scale: 1.,
            title_shown: false,
            sheet_titled: false,
            origin: options.origin,
            focus_request: None,
            focus_if_lost: false,
            should_close: None,
            new_tab: None,
            activated: None,
            frame_changed: None,
        }
    }

    /// Decides what the user's close does (the close button, `cmd-w` on a native tab, a drawn
    /// tab's close). Returning false holds the close: the window stays until the app calls
    /// [`App::close_window`], which is how a tab whose view the app still has to drop waits.
    /// Without a handler a close request closes the window. Replaces an earlier handler.
    pub fn on_should_close(&mut self, handler: impl Fn(&mut Window, &mut App) -> bool + 'static) {
        self.should_close = Some(Rc::new(handler));
    }

    /// The user asked this window's tab group for a new tab (the `+` of the tab bar). The app
    /// opens another window with the same [`WindowOptions::tab_group`]. Replaces an earlier
    /// handler.
    pub fn on_new_tab(&mut self, handler: impl Fn(&mut Window, &mut App) + 'static) {
        self.new_tab = Some(Rc::new(handler));
    }

    /// The window became the key window, the one the menu bar and the keyboard act on. An app
    /// whose menus show per-window state rebuilds them here. Replaces an earlier handler.
    pub fn on_activate(&mut self, handler: impl Fn(&mut Window, &mut App) + 'static) {
        self.activated = Some(Rc::new(handler));
    }

    /// The window moved or its content was resized; [`Window::origin`] and
    /// [`Window::viewport_size`] hold the new frame. An app that restores window frames saves
    /// them here. Replaces an earlier handler.
    pub fn on_frame_changed(&mut self, handler: impl Fn(&mut Window, &mut App) + 'static) {
        self.frame_changed = Some(Rc::new(handler));
    }

    /// Where the window's top-left corner sits, in global points from the top-left of the
    /// primary display, as the backend last reported it; the requested
    /// [`WindowOptions::origin`] until then.
    pub fn origin(&self) -> Option<nd_core::Point> {
        self.origin
    }

    pub(crate) fn set_origin(&mut self, origin: nd_core::Point) {
        self.origin = Some(origin);
    }

    /// Whether the window answers a new tab request, so a drawn tab bar shows its `+`.
    pub fn handles_new_tab(&self) -> bool {
        self.new_tab.is_some()
    }

    /// What the window was opened with.
    pub fn options(&self) -> &WindowOptions {
        &self.options
    }

    pub fn id(&self) -> WindowId {
        self.id
    }

    /// Focuses the element given `.id(id)` in this window; see [`App::focus_id`].
    pub fn focus_id(&self, cx: &mut App, id: &str) -> bool {
        cx.focus_id(self.id, id)
    }

    /// Scrolls the element given `.id(id)` in this window into view; see
    /// [`App::scroll_into_view`].
    pub fn scroll_into_view(&self, cx: &mut App, id: &str) {
        cx.scroll_into_view(self.id, id);
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub(crate) fn set_title(&mut self, title: SharedString) {
        self.title = title;
    }

    /// Names a sheet from its content, and answers whether a header over the content shows the
    /// name, so that the content leaves it out. Outside a sheet it does nothing.
    pub fn set_sheet_title(&mut self, title: &SharedString, cx: &mut App) -> bool {
        if !matches!(self.options.kind, WindowKind::Sheet { .. }) {
            return false;
        }
        self.sheet_titled = true;
        if self.title != *title {
            cx.set_window_title(self.id, title.clone());
        }
        self.title_shown
    }

    /// Whether the content names the sheet with [`Window::set_sheet_title`].
    pub fn sheet_titled(&self) -> bool {
        self.sheet_titled
    }

    pub(crate) fn title_shown(&self) -> bool {
        self.title_shown
    }

    pub(crate) fn set_title_shown(&mut self, shown: bool) {
        self.title_shown = shown;
    }

    /// Content size in logical points.
    pub fn viewport_size(&self) -> Size {
        self.viewport
    }

    pub(crate) fn set_viewport_size(&mut self, size: Size) {
        self.viewport = size;
    }

    /// Where the OS window controls sit, as the backend last reported them.
    pub fn titlebar_insets(&self) -> TitlebarInsets {
        self.insets
    }

    pub(crate) fn set_titlebar_insets(&mut self, insets: TitlebarInsets) {
        self.insets = insets;
    }

    /// Device pixels per point on the window's display, as the backend last reported it; 1
    /// until it does. A line `1. / scale_factor()` thick is one device pixel.
    pub fn scale_factor(&self) -> f32 {
        self.scale
    }

    pub(crate) fn set_scale_factor(&mut self, scale: f32) {
        self.scale = scale;
    }

    /// The window's frame clock: its display's refresh on a real host, the test clock in tests.
    pub fn frame_time(&self) -> FrameTime {
        self.clock
    }

    /// When the frame being prepared will be presented, in seconds. Animations sample here.
    pub fn now(&self) -> f64 {
        self.clock.target
    }

    /// Focuses the element keyed `id` (`.id(..)`, or the id a widget constructor takes) once
    /// this frame has rendered, so an element the same handler mounts can take it. When the
    /// element is not focusable itself, its first focusable descendant in tree order does. A
    /// later request in the same frame replaces this one; an id nothing carries is dropped.
    pub fn focus(&mut self, id: impl Into<SharedString>) {
        self.focus_request = Some(id.into());
        self.focus_if_lost = false;
    }

    /// Like [`Window::focus`], but only when, once this frame has rendered, no mounted node
    /// holds focus: for an element put in place of the one that had the keys, which leaves
    /// them where they are when something else, a text field say, has them.
    pub fn focus_if_lost(&mut self, id: impl Into<SharedString>) {
        self.focus_request = Some(id.into());
        self.focus_if_lost = true;
    }

    pub(crate) fn set_frame_time(&mut self, time: FrameTime) {
        self.clock = time;
    }
}

pub struct WindowHandle<V> {
    id: WindowId,
    root: Entity<V>,
}

impl<V: 'static> WindowHandle<V> {
    pub(crate) fn new(id: WindowId, root: Entity<V>) -> Self {
        Self { id, root }
    }

    pub fn id(&self) -> WindowId {
        self.id
    }

    pub fn root(&self) -> &Entity<V> {
        &self.root
    }
}

impl<V> Clone for WindowHandle<V> {
    fn clone(&self) -> Self {
        Self { id: self.id, root: self.root.clone() }
    }
}
