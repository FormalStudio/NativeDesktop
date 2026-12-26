//! Runs an `nd-ui` [`App`] on GPUI: one GPUI window per app window, each showing an [`NdView`]
//! that builds elements from the backend's retained copy of the window's tree.
//!
//! When frames run: a native event (a click, a key, an automation job) queues work and the host
//! pumps on the next turn, outside any GPUI draw: native events drain to app handlers, windows
//! open and close to match the app, and if a view is dirty the app renders and commits there and
//! then. Committed windows are notified, so GPUI draws them at their own display's next frame.
//! Resizes and animation run the app's frame inside the window's draw instead, so the frame GPUI
//! presents is the frame laid out at that size (5.2) and animations tick at the display's rate.
//!
//! Keys reach nd dispatch first (3.12): a keystroke interceptor runs before GPUI's own dispatch,
//! and stops it when an nd binding took the key.
//!
//! The resize gate's switches, as on AppKit: `ND_DEBUG_EXPOSE=1` paints magenta behind the app's
//! tree, so area no node covers shows; `ND_DEBUG_DEFER_LIVE_LAYOUT=1` lays a resized window out
//! at most every 300 ms, the late layout the gate must catch; `ND_DIAG_WINDOW=1` prints
//! `nd: viewport WxH` per layout size, `nd: key <keystroke>` per key and `nd: window move` per
//! drag-region move on stderr.

use nd_core::time::{Duration, Instant};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::{Rc, Weak};

use futures::StreamExt;
use futures::channel::mpsc;
use nd_core::{FrameTime, Point, Rect, Size, WindowId};
use nd_diag::{FrameRecord, InputRecord, Watchdog};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, AnyElement, AnyWindowHandle, AppContext, Bounds, Context, Decorations, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, TitlebarOptions, WindowBounds, div, px,
};
use nd_theme::Scheme;
use nd_ui::dispatch::KeyDispatch;
use nd_ui::semantics::{MouseButton, PointerPhase, SyntheticInput, WindowState};
use nd_ui::{App, TitlebarInsets};

use crate::backend::{GpuiBackend, Wake, is_button};
use crate::budget::Budget;
use crate::clock::{DisplayClock, Pacing};
use crate::into_view::IntoView;
use crate::os::{FrameRequest, NoOsHooks, OsHooks};
use crate::render::{Build, CONTROL_HEIGHT, CONTROL_WIDTH};
use crate::window_tabs::{CloseHook, Groups, Request, SurfaceId, TabGroup};

pub(crate) fn point_of(p: gpui::Point<gpui::Pixels>) -> Point {
    Point { x: p.x.as_f32(), y: p.y.as_f32() }
}

/// Work for the main thread that needs the app, sent from any thread.
pub type AppJob = Box<dyn FnOnce(&mut App) + Send>;

enum Msg {
    Job(AppJob),
    Main(Box<dyn FnOnce() + Send>),
}

/// Runs [`AppJob`]s on the main thread between frames, outside every entity lease and outside
/// GPUI's own update. Cheap to clone and `Send`; the automation server holds one.
#[derive(Clone)]
pub struct AppSender(mpsc::UnboundedSender<Msg>);

impl AppSender {
    pub fn send(&self, job: AppJob) {
        let _ = self.0.unbounded_send(Msg::Job(job));
    }

    fn post(&self, f: Box<dyn FnOnce() + Send>) {
        let _ = self.0.unbounded_send(Msg::Main(f));
    }
}

/// A window's GPUI root view: one app window, or a group window showing a tab group's tabs.
pub struct NdView {
    host: Weak<Inner>,
    window: WindowId,
    surface: Option<SurfaceId>,
}

impl Render for NdView {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::occlusion::begin_frame(window, cx);
        match self.host.upgrade() {
            Some(host) => {
                let content = match self.surface {
                    _ if host.single_canvas => host.render_canvas(window, cx),
                    Some(surface) => host.render_group(surface, window, cx),
                    None => host.render_window(self.window, window, cx),
                };
                let id = self.surface.and_then(|s| host.selected_tab(s)).unwrap_or(self.window);
                if !crate::window_handle::applies(host.backend.state.borrow().theme.window_theme(id).preset) {
                    return content;
                }
                let listener = crate::window_handle::listen(&host, id);
                div().size_full().child(listener).child(content).into_any_element()
            }
            None => div().into_any_element(),
        }
    }
}

pub(crate) struct HostWindow {
    /// Shared by every tab of a group window, and by every window of a single canvas.
    pub(crate) view: Option<gpui::Entity<NdView>>,
    pub(crate) handle: Option<AnyWindowHandle>,
    pub(crate) clock: DisplayClock,
    /// When the window last printed its pacing line.
    reported: Option<Instant>,
    /// When the app last laid the window out at a new size.
    resized: Option<Instant>,
    /// The size the app asked for, which an in-canvas window keeps while the canvas has room.
    requested: Size,
    /// The title the OS window last took.
    title: SharedString,
    /// The drawn header above the content, part of the OS window's size.
    pub(crate) header: f32,
    pub(crate) needs_title_bar: bool,
}

/// The resize gate's environment switches (module docs).
#[derive(Clone, Copy)]
struct DebugFlags {
    expose: bool,
    defer_layout: bool,
    diag: bool,
}

impl DebugFlags {
    fn from_env() -> Self {
        let flag = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
        Self {
            expose: flag("ND_DEBUG_EXPOSE"),
            defer_layout: flag("ND_DEBUG_DEFER_LIVE_LAYOUT"),
            diag: flag("ND_DIAG_WINDOW"),
        }
    }
}

pub(crate) struct Inner {
    pub(crate) app: RefCell<App>,
    pub(crate) backend: GpuiBackend,
    pub(crate) windows: RefCell<BTreeMap<WindowId, HostWindow>>,
    pub(crate) hooks: Rc<dyn OsHooks>,
    origin: Instant,
    first_frame: Cell<bool>,
    had_windows: Cell<bool>,
    quit_when_empty: bool,
    sender: AppSender,
    budget: RefCell<Budget>,
    pacing: bool,
    debug: DebugFlags,
    subscriptions: RefCell<Vec<gpui::Subscription>>,
    /// App windows the platform reports active; the app is active while one is.
    active: RefCell<BTreeSet<WindowId>>,
    tasks: RefCell<Vec<gpui::Task<()>>>,
    watchdog: RefCell<Option<Watchdog>>,
    /// Every app window draws into the first GPUI window (see [`HostBuilder::single_canvas`]).
    pub(crate) single_canvas: bool,
    /// The tab groups and the group windows showing them.
    pub(crate) groups: RefCell<Groups>,
}

/// Builds a [`GpuiHost`].
pub struct HostBuilder {
    hooks: Rc<dyn OsHooks>,
    quit_when_empty: bool,
    single_canvas: bool,
}

impl HostBuilder {
    /// The OS crate's hooks (`nd-os-linux`, `nd-os-windows`).
    pub fn hooks(mut self, hooks: impl OsHooks) -> Self {
        self.hooks = Rc::new(hooks);
        self
    }

    /// Quit GPUI's app when the last window closes (on by default, as on AppKit).
    pub fn quit_when_empty(mut self, quit: bool) -> Self {
        self.quit_when_empty = quit;
        self
    }

    /// Draw every app window into one GPUI window: the first window fills it, later ones float
    /// above it as in-canvas windows and sheets as dialogs with a scrim. On by default on the
    /// web, where GPUI has one canvas and no second window.
    pub fn single_canvas(mut self, single: bool) -> Self {
        self.single_canvas = single;
        self
    }

    /// Builds the app with `init` (which opens its windows) inside GPUI's app `cx` and opens
    /// them.
    pub fn start(self, cx: &mut gpui::App, init: impl FnOnce(&mut App)) -> GpuiHost {
        // GPUI quits on Linux and Windows once its last window closes; the host decides instead,
        // so an app with a tray item can outlive its windows.
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        self.hooks.app_started(cx);
        let backend = GpuiBackend::new();
        backend.set_os_theme(self.hooks.os_theme(), scheme_of(cx.window_appearance()));
        backend.gestures.set_smooth_wheel(self.hooks.smooth_wheel());
        let mut app = App::with_backend(Box::new(backend.clone()));
        init(&mut app);
        let (tx, rx) = mpsc::unbounded();
        let inner = Rc::new(Inner {
            app: RefCell::new(app),
            backend,
            windows: RefCell::new(BTreeMap::new()),
            hooks: self.hooks,
            origin: Instant::now(),
            first_frame: Cell::new(false),
            had_windows: Cell::new(false),
            quit_when_empty: self.quit_when_empty,
            sender: AppSender(tx),
            budget: RefCell::new(Budget::from_env()),
            pacing: std::env::var_os("ND_PACING").is_some_and(|v| v == "1"),
            debug: DebugFlags::from_env(),
            subscriptions: RefCell::default(),
            active: RefCell::default(),
            tasks: RefCell::default(),
            watchdog: RefCell::default(),
            single_canvas: self.single_canvas,
            groups: RefCell::default(),
        });
        let weak = Rc::downgrade(&inner);
        let wake: Wake = Rc::new(move |cx: &mut gpui::App| {
            let weak = weak.clone();
            cx.defer(move |cx| {
                if let Some(inner) = weak.upgrade() {
                    inner.pump(cx);
                }
            });
        });
        inner.backend.attach_app(cx.to_async(), wake);
        if inner.debug.diag {
            let os = cx.platform_info().os;
            let keys = cx.observe_keystrokes(move |event, _, _| eprintln!("nd: key {}", event.keystroke.unparse(os)));
            inner.subscriptions.borrow_mut().push(keys);
        }
        inner.listen(cx, rx);
        let weak = Rc::downgrade(&inner);
        inner.hooks.on_os_settings_changed(
            cx,
            Rc::new(move |cx| {
                if let Some(inner) = weak.upgrade() {
                    inner.os_settings(cx);
                }
            }),
        );
        let weak = Rc::downgrade(&inner);
        cx.set_global(CloseHook(Rc::new(move |handle, cx| {
            if let Some(inner) = weak.upgrade() {
                inner.os_close(handle, cx);
            }
        })));
        if let Some(diag) = nd_diag::global() {
            let sender = inner.sender.clone();
            *inner.watchdog.borrow_mut() = Some(diag.start_watchdog(Box::new(move |f| sender.post(f))));
        }
        inner.sync_windows(cx);
        GpuiHost(inner)
    }
}

/// An `nd-ui` app on GPUI. [`run`] is the usual entry; tests start one inside a headless GPUI
/// app with [`GpuiHost::builder`].
#[derive(Clone)]
pub struct GpuiHost(Rc<Inner>);

impl GpuiHost {
    pub fn builder() -> HostBuilder {
        HostBuilder { hooks: Rc::new(NoOsHooks), quit_when_empty: true, single_canvas: cfg!(target_arch = "wasm32") }
    }

    pub fn backend(&self) -> &GpuiBackend {
        &self.0.backend
    }

    /// A handle for running jobs on the app from other threads.
    pub fn sender(&self) -> AppSender {
        self.0.sender.clone()
    }

    /// Runs `f` on the app, then pumps: events drain, windows open or close, dirty views render.
    /// Panics when called from inside the app (a handler or a frame).
    pub fn update<R>(&self, cx: &mut gpui::App, f: impl FnOnce(&mut App) -> R) -> R {
        let result = {
            let mut app = self.0.app.borrow_mut();
            let result = f(&mut app);
            app.flush_effects();
            result
        };
        self.0.pump(cx);
        result
    }

    /// Runs `f` on the app as an automation job does: outside GPUI's own update, so backend
    /// queries that reach the GPUI window (capture, window state) can. Pump afterwards.
    pub fn job<R>(&self, f: impl FnOnce(&mut App) -> R) -> R {
        let mut app = self.0.app.borrow_mut();
        let result = f(&mut app);
        app.flush_effects();
        result
    }

    /// Reads the app. Panics when called from inside it.
    pub fn read<R>(&self, f: impl FnOnce(&App) -> R) -> R {
        f(&self.0.app.borrow())
    }

    /// Delivers queued input and native events, opens and closes windows, runs a frame when a
    /// view is dirty. Hosts pump by themselves; headless tests call it after posting input.
    pub fn pump(&self, cx: &mut gpui::App) {
        self.0.pump(cx);
    }

    /// The GPUI window showing the app window.
    pub fn window_handle(&self, window: WindowId) -> Option<AnyWindowHandle> {
        self.0.windows.borrow().get(&window)?.handle
    }

    /// Each open window's display rate and the rate it last drew at.
    pub fn pacing(&self) -> BTreeMap<WindowId, Pacing> {
        self.0.windows.borrow().iter().map(|(id, w)| (*id, w.clock.pacing())).collect()
    }

    /// Draws every window now, as GPUI does on its next frame. For headless tests, whose
    /// windows draw only when asked.
    pub fn draw(&self, cx: &mut gpui::App) {
        let mut handles: Vec<AnyWindowHandle> = Vec::new();
        for handle in self.0.windows.borrow().values().filter_map(|w| w.handle) {
            if !handles.contains(&handle) {
                handles.push(handle);
            }
        }
        for handle in handles {
            let _ = handle.update(cx, |_, window, cx| {
                // Headless windows have no frame loop to run what animations left for this frame,
                // and gpui-fast draws a view again only once that has notified it.
                #[cfg(feature = "capture")]
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx)
            });
        }
    }
}

impl GpuiHost {
    /// The tab group `window` is a tab of, as the host shows it; `None` for a window outside
    /// every group.
    pub fn tab_group(&self, window: WindowId) -> Option<TabGroup> {
        self.0.groups.borrow().info(window)
    }

    /// What the OS close button of the GPUI window showing `window` does: asks the app to close
    /// it, or every tab of its group window, on the next pump.
    pub fn request_window_close(&self, cx: &mut gpui::App, window: WindowId) {
        let handle = self.window_handle(window);
        if let Some(handle) = handle {
            self.0.os_close(handle, cx);
        }
    }
}

/// A window's state as GPUI has it, in global logical points.
pub(crate) fn window_state(window: &gpui::Window) -> WindowState {
    let b = window.bounds();
    WindowState {
        key: window.is_window_active(),
        main: window.is_window_active(),
        visible: window.is_visible(),
        frame: Some(Rect::new(b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(), b.size.height.as_f32())),
        fullscreen: window.is_fullscreen(),
        entering_fullscreen: false,
    }
}

fn scheme_of(appearance: gpui::WindowAppearance) -> Scheme {
    match appearance {
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => Scheme::Dark,
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => Scheme::Light,
    }
}

/// Where the OS controls sit when no OS crate says otherwise.
pub(crate) fn default_insets(window: &gpui::Window) -> TitlebarInsets {
    if cfg!(target_os = "macos") {
        // The window keeps AppKit's titlebar on the GPUI path, so content starts below it.
        return TitlebarInsets::default();
    }
    match window.window_decorations() {
        Decorations::Server => TitlebarInsets::default(),
        Decorations::Client { .. } => {
            let offered = window.window_controls();
            let buttons = 1 + usize::from(offered.minimize) + usize::from(offered.maximize);
            TitlebarInsets { leading: 0., trailing: buttons as f32 * CONTROL_WIDTH, height: CONTROL_HEIGHT }
        }
    }
}

fn record_frame(app: &App, id: WindowId, time: FrameTime, work_ms: f64) {
    let Some(diag) = nd_diag::global() else { return };
    let interval_ms = time.interval() * 1000.;
    let frame =
        FrameRecord { frame: time.frame, target: time.target, interval_ms, work_ms, missed: work_ms > interval_ms };
    diag.record_frame(id.0, frame, app.semantic_window(id).as_ref());
}

impl Inner {
    pub(crate) fn wake(&self) -> Wake {
        self.backend.wake_fn().expect("host attached its wake")
    }

    /// The job queue, the keystroke interceptor and window close tracking.
    fn listen(self: &Rc<Self>, cx: &mut gpui::App, mut rx: mpsc::UnboundedReceiver<Msg>) {
        let weak = Rc::downgrade(self);
        let task = cx.spawn(async move |cx| {
            while let Some(msg) = rx.next().await {
                let Some(inner) = weak.upgrade() else { break };
                match msg {
                    Msg::Main(f) => f(),
                    Msg::Job(job) => {
                        if let Ok(mut app) = inner.app.try_borrow_mut() {
                            job(&mut app);
                            app.flush_effects();
                        }
                        cx.update(|cx| inner.pump(cx));
                    }
                }
            }
        });
        self.tasks.borrow_mut().push(task);

        let weak = Rc::downgrade(self);
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(inner) = weak.upgrade() else { return };
            let Some(id) = inner.backend.window_for(window.window_handle()) else { return };
            inner.backend.forget_due_menu(id);
            if let Some(diag) = nd_diag::global() {
                diag.record_input(InputRecord {
                    t: inner.origin.elapsed().as_secs_f64(),
                    window: id.0 as i64,
                    kind: "key_down".into(),
                    text: event.keystroke.key_char.clone(),
                    ..InputRecord::default()
                });
            }
            // GPUI reports a modifier tapped on its own as a key too.
            let modifier =
                matches!(event.keystroke.key.as_str(), "shift" | "control" | "alt" | "platform" | "function");
            if !event.is_held && !modifier {
                // Before the menu takes the key: a menu it closes is remembered for its action.
                inner.backend.invoker.borrow_mut().remove(&id);
                inner.backend.forget_menu(id);
            }
            // Before anything open in the window: Escape during a drag means the drag.
            if event.keystroke.key == "escape"
                && let Ok(mut app) = inner.app.try_borrow_mut()
                && app.is_dragging()
            {
                app.dispatch_keystroke(id, &event.keystroke);
                drop(app);
                cx.stop_propagation();
                (inner.wake())(cx);
                return;
            }
            if inner.backend.holds_key(id, &event.keystroke.key, event.is_held) {
                cx.stop_propagation();
                return;
            }
            let m = event.keystroke.modifiers;
            let plain = !gpui::Modifiers { shift: false, ..m }.modified();
            if plain && inner.backend.menu_key(id, &event.keystroke.key, m.shift) {
                cx.stop_propagation();
                (inner.wake())(cx);
                return;
            }
            if inner.backend.picker_key(id, &event.keystroke) {
                cx.stop_propagation();
                window.refresh();
                (inner.wake())(cx);
                return;
            }
            if inner.backend.access_key_input(id, &event.keystroke) {
                cx.stop_propagation();
                window.refresh();
                (inner.wake())(cx);
                return;
            }
            if inner.tab_key_first(id, &event.keystroke) {
                cx.stop_propagation();
                window.refresh();
                return;
            }
            if inner.backend.drawn_claims_key(&event.keystroke, window) {
                return;
            }
            let Ok(mut app) = inner.app.try_borrow_mut() else { return };
            let escape = event.keystroke.key == "escape"
                && !event.keystroke.modifiers.modified()
                && app.open_overlays(id).is_empty();
            let result = app.dispatch_keystroke(id, &event.keystroke);
            drop(app);
            if escape && result == KeyDispatch::Handled {
                inner.backend.dismiss_search(id, true, window, cx);
            }
            if result != KeyDispatch::Unhandled {
                cx.stop_propagation();
            } else if inner.tab_key_last(id, &event.keystroke) {
                cx.stop_propagation();
                window.refresh();
            }
            (inner.wake())(cx);
        });
        let weak = Rc::downgrade(self);
        // GPUI observes a key once the focused view and what holds it have let it through.
        let unhandled = cx.observe_keystrokes(move |event, window, cx| {
            let Some(inner) = weak.upgrade().filter(|_| event.action.is_none()) else { return };
            let Some(id) = inner.backend.window_for(window.window_handle()) else { return };
            // nd's focus stays in the content under a palette or a dialog GPUI draws.
            if inner.backend.palette_covers(id) {
                return;
            }
            let focused = inner.app.try_borrow().ok().and_then(|app| app.focused(id));
            if focused.is_some_and(|node| {
                inner.backend.strip_key(id, node, &event.keystroke)
                    || inner.backend.context_menu_key(id, node, &event.keystroke)
            }) {
                cx.stop_propagation();
                window.refresh();
                (inner.wake())(cx);
            }
        });
        let weak = Rc::downgrade(self);
        let closed = cx.on_window_closed(move |cx, closed| {
            crate::occlusion::forget(closed);
            let Some(inner) = weak.upgrade() else { return };
            let ids: Vec<WindowId> = inner
                .windows
                .borrow()
                .iter()
                .filter(|(_, w)| w.handle.is_some_and(|h| h.window_id() == closed))
                .map(|(id, _)| *id)
                .collect();
            if ids.is_empty() {
                return;
            }
            inner.groups.borrow_mut().surfaces.retain(|_, s| s.handle.is_none_or(|h| h.window_id() != closed));
            for id in ids {
                inner.windows.borrow_mut().remove(&id);
                inner.closed(id);
                if let Ok(mut app) = inner.app.try_borrow_mut() {
                    app.close_window(id);
                }
            }
            inner.refresh_hidden();
            inner.pump(cx);
        });
        self.subscriptions.borrow_mut().extend([keys, unhandled, closed]);
    }

    fn os_settings(self: &Rc<Self>, cx: &mut gpui::App) {
        if self.backend.set_os_theme(self.hooks.os_theme(), scheme_of(cx.window_appearance())) {
            self.refresh_theme(cx);
        }
    }

    fn platform_appearance(self: &Rc<Self>, cx: &mut gpui::App) {
        let scheme = scheme_of(cx.window_appearance());
        if self.backend.set_platform_scheme(scheme) {
            self.refresh_theme(cx);
        }
    }

    fn refresh_theme(self: &Rc<Self>, cx: &mut gpui::App) {
        let listener = self.backend.state.borrow().theme_listener.clone();
        if let Some(listener) = listener
            && let Ok(mut app) = self.app.try_borrow_mut()
        {
            listener(&mut app, self.backend.platform_theme());
            app.refresh_windows();
            app.flush_effects();
        }
        let all: Vec<WindowId> = self.windows.borrow().keys().copied().collect();
        self.notify(cx, all.into_iter());
        self.pump(cx);
    }

    /// The OS close of a GPUI window, which never closes it there and then: the app is asked on
    /// the next pump, for every tab of a group window, and closes what it lets go (3.13, 5.5).
    pub(crate) fn os_close(&self, handle: AnyWindowHandle, cx: &mut gpui::App) {
        let Some(id) = self.backend.window_for(handle) else { return };
        let request = match self.groups.borrow().surface_of(id) {
            Some(surface) => Request::CloseAll(surface),
            None => Request::Close(id),
        };
        self.groups.borrow_mut().requests.push(request);
        (self.wake())(cx);
    }

    fn closed(&self, id: WindowId) {
        self.backend.forget_window(id);
        self.hooks.window_closed(id);
        if let Some(diag) = nd_diag::global() {
            diag.close_window(id.0);
        }
    }

    fn pump(self: &Rc<Self>, cx: &mut gpui::App) {
        if let Ok(app) = self.app.try_borrow() {
            self.backend.open_due_menus(|window| app.focused(window));
        }
        let actions = self.backend.take_actions();
        if !actions.is_empty()
            && let Ok(mut app) = self.app.try_borrow_mut()
        {
            for (window, action) in actions {
                app.dispatch_action(window, &*action);
            }
        }
        let deferred = self.backend.take_deferred();
        if !deferred.is_empty()
            && let Ok(mut app) = self.app.try_borrow_mut()
        {
            for job in deferred {
                job(&mut app);
                app.flush_effects();
            }
        }
        self.tab_requests(cx);
        let mut pending = self.backend.take_pending().into_iter();
        let (mut carried, mut draws) = (false, false);
        while let Some((id, event)) = pending.next() {
            // A drag lands on what the screen shows, which has to be drawn once the pointer is there.
            let lets_go = matches!(&event, gpui::PlatformInput::MouseUp(up) if up.button == gpui::MouseButton::Left);
            if lets_go && carried {
                self.backend.put_back(std::iter::once((id, event)).chain(pending).collect());
                draws = true;
                break;
            }
            carried |= matches!(event, gpui::PlatformInput::MouseMove(_));
            if let Some(handle) = self.backend.window_handle(id) {
                self.budget.borrow_mut().input(Instant::now());
                let _ = handle.update(cx, |_, window, cx| match event {
                    // As the platform does: the key goes through dispatch, and text no binding or
                    // key listener took goes to the focused input handler.
                    gpui::PlatformInput::KeyDown(down) => {
                        window.dispatch_keystroke(down.keystroke, cx);
                    }
                    event => {
                        window.dispatch_event(event, cx);
                    }
                });
            }
        }
        let (needs_frame, feedback) = {
            let Ok(mut app) = self.app.try_borrow_mut() else { return };
            // A drawn control the app did not make focusable still takes nd focus off the
            // node that had it, so bindings stop matching in that node's contexts.
            for (window, node) in std::mem::take(&mut *self.backend.platform_focus.borrow_mut()) {
                if !app.platform_focused(window, node) {
                    app.platform_focused(window, None);
                }
            }
            app.flush_effects();
            // sync_windows can draw a new window and fold its sidebar after this drain.
            // The app cannot commit that fold's reply until the next pump.
            let feedback: Vec<_> = self
                .backend
                .narrow_sidebars
                .borrow()
                .iter()
                .filter_map(|(&id, fold)| fold.awaiting_feedback.then_some(id))
                .collect();
            app.drain_events();
            // A release nothing dragged was a click.
            if self.backend.nothing_deferred() {
                self.backend.laid.borrow_mut().release = None;
            }
            if !app.is_dragging() {
                self.backend.clear_drop_marks();
                self.backend.end_row_drags(None, cx);
            }
            (app.needs_frame(), feedback)
        };
        for (id, taken) in self.backend.settled_drops.take() {
            if let Some(handle) = self.backend.window_handle(id) {
                let _ = handle.update(cx, |_, window, _| window.settle_file_drop(taken));
            }
        }
        self.tell_drop_action(cx);
        self.follow_drag_keys(cx);
        self.sync_windows(cx);
        // Those sent to the windows it just opened.
        self.window_commands(cx);
        if needs_frame {
            self.frame_now(cx);
        } else {
            // A context menu opened or closed without a frame.
            let dirty = self.backend.take_dirty();
            self.notify(cx, dirty.into_iter());
        }
        let mut folds = self.backend.narrow_sidebars.borrow_mut();
        for id in feedback {
            if let Some(fold) = folds.get_mut(&id) {
                fold.awaiting_feedback = false;
            }
        }
        drop(folds);
        if draws {
            self.draw(cx);
            self.pump(cx);
        }
    }

    /// Draws every window now. What it drew reaches the screen with the frame it asks for.
    fn draw(&self, cx: &mut gpui::App) {
        let mut handles: Vec<AnyWindowHandle> = Vec::new();
        for handle in self.windows.borrow().values().filter_map(|w| w.handle) {
            if !handles.contains(&handle) {
                handles.push(handle);
            }
        }
        for handle in handles {
            let _ = handle.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                window.refresh();
            });
        }
    }

    /// Runs the app's frame outside any draw and asks GPUI to draw the windows it committed.
    fn frame_now(&self, cx: &mut gpui::App) {
        let committed = {
            let Ok(mut app) = self.app.try_borrow_mut() else { return };
            let now = Instant::now();
            let mut times = Vec::new();
            for (id, w) in self.windows.borrow_mut().iter_mut() {
                let time = w.clock.tick(now);
                app.tick_window(*id, time);
                times.push((*id, time));
            }
            app.frame();
            let work_ms = now.elapsed().as_secs_f64() * 1000.;
            let committed = self.backend.take_dirty();
            for (id, time) in times {
                if committed.contains(&id) {
                    record_frame(&app, id, time, work_ms);
                }
            }
            committed
        };
        self.notify(cx, committed.into_iter());
    }

    fn notify(&self, cx: &mut gpui::App, windows: impl Iterator<Item = WindowId>) {
        let views: Vec<gpui::Entity<NdView>> = {
            let open = self.windows.borrow();
            windows.filter_map(|id| open.get(&id).and_then(|w| w.view.clone())).collect()
        };
        for view in views {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Opens a GPUI window for every app window that has none and closes those of closed ones.
    fn sync_windows(self: &Rc<Self>, cx: &mut gpui::App) {
        type Wanted = (WindowId, SharedString, Size, Option<SharedString>);
        let wanted: Vec<Wanted> = {
            let Ok(app) = self.app.try_borrow() else { return };
            app.window_ids()
                .filter_map(|id| {
                    let w = app.window(id)?;
                    Some((id, w.title().clone(), w.viewport_size(), w.options().tab_group.clone()))
                })
                .collect()
        };
        let gone: Vec<(WindowId, Option<AnyWindowHandle>)> = self
            .windows
            .borrow()
            .iter()
            .filter(|(id, _)| !wanted.iter().any(|(w, ..)| w == *id))
            .map(|(id, w)| (*id, w.handle))
            .collect();
        // The newest first: Windows destroys a floating window with the one that owns it.
        for (id, handle) in gone.into_iter().rev() {
            // Notifying a group window below can pump again and close it there first.
            if self.windows.borrow_mut().remove(&id).is_none() {
                continue;
            }
            self.closed(id);
            let tab = self.groups.borrow_mut().detach(id);
            match tab {
                Some((surface, true)) => {
                    self.groups.borrow_mut().surfaces.remove(&surface);
                }
                Some((surface, false)) => {
                    self.refresh_hidden();
                    self.notify_surface(surface, cx);
                    continue;
                }
                None => {}
            }
            // The canvas outlives the app windows drawn into it, as a group window does its tabs.
            let shared = |h: &AnyWindowHandle| self.windows.borrow().values().any(|w| w.handle == Some(*h));
            if let Some(handle) = handle.filter(|h| !self.single_canvas && !shared(h)) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
        let sizes: HashMap<WindowId, Size> = self
            .backend
            .tab_seam
            .borrow()
            .commands
            .iter()
            .filter_map(|(id, command)| match command {
                nd_ui::backend::WindowCommand::Resize(size) => Some((*id, *size)),
                _ => None,
            })
            .collect();
        for (id, title, size, group) in wanted {
            self.backend.state.borrow_mut().windows.entry(id).or_default().title = title.clone();
            if self.windows.borrow().contains_key(&id) {
                self.retitle(cx, id, title);
                continue;
            }
            // Resized before it opened: it opens at that size, centred for it.
            let size = sizes.get(&id).copied().unwrap_or(size);
            self.open_window(cx, id, title, size, group);
        }
        let (outlive, quit) = {
            let state = self.backend.state.borrow();
            (state.outlive_windows, state.quit)
        };
        if quit || (self.quit_when_empty && !outlive && self.had_windows.get() && self.windows.borrow().is_empty()) {
            cx.quit();
        }
    }

    /// Gives an open OS window its app window's new title. A group window shows its selected
    /// tab's and a single canvas its first window's.
    fn retitle(&self, cx: &mut gpui::App, id: WindowId, title: SharedString) {
        if self.groups.borrow().surface_of(id).is_some() {
            return;
        }
        let handle = {
            let windows = self.windows.borrow();
            if self.single_canvas && windows.keys().next() != Some(&id) {
                return;
            }
            windows.get(&id).filter(|w| w.title != title).and_then(|w| w.handle)
        };
        let Some(handle) = handle else { return };
        // A window that is drawing now is not lent out and takes the title on the next pump.
        if handle.update(cx, |_, window, _| window.set_window_title(&title)).is_ok()
            && let Some(w) = self.windows.borrow_mut().get_mut(&id)
        {
            w.title = title;
        }
    }

    /// Sizes the window's content to `size`; the header nd draws above it comes on top. The OS
    /// keeps the size of a window it maximized or made fullscreen, and Wayland that of a tiled one.
    pub(crate) fn resize_content(&self, id: WindowId, size: Size, cx: &mut gpui::App) {
        let Some((handle, header)) = self.windows.borrow_mut().get_mut(&id).and_then(|w| {
            w.requested = size;
            Some((w.handle?, w.header))
        }) else {
            return;
        };
        // Tabs share their window's header, drawn for the selected one.
        let header = {
            let groups = self.groups.borrow();
            groups.surface_of(id).and_then(|s| groups.surfaces.get(&s)).map_or(header, |s| s.header_height)
        };
        let _ = handle.update(cx, |_, window, _| {
            if self.single_canvas {
                window.refresh();
            } else if !window.is_fullscreen() && !window.is_maximized() {
                window.resize(gpui::size(px(size.width), px(size.height + header)));
            }
        });
    }

    /// The GPUI window a floating window opens over.
    fn floats_over(&self, id: WindowId) -> Option<(WindowId, AnyWindowHandle)> {
        let kind = self.app.try_borrow().ok()?.window(id)?.options().kind;
        let nd_ui::WindowKind::Floating { parent } = kind else { return None };
        Some((parent, self.windows.borrow().get(&parent)?.handle?))
    }

    /// Where a floating window opens: centred over its parent. A parent that is drawing now, which
    /// GPUI does not lend out, is where it last drew.
    fn origin_over(&self, id: WindowId, size: Size, displays: &[Rect], cx: &mut gpui::App) -> Option<Point> {
        let (parent, handle) = self.floats_over(id)?;
        let state = handle.update(cx, |_, window, _| window_state(window)).ok();
        let state = state.or_else(|| Some(self.backend.state.borrow().windows.get(&parent)?.state.clone()))?;
        Some(nd_ui::centred_over(state.frame?, size, displays))
    }

    fn open_window(
        self: &Rc<Self>,
        cx: &mut gpui::App,
        id: WindowId,
        title: SharedString,
        size: Size,
        group: Option<SharedString>,
    ) {
        // A tab joins the group window of its group the user used last, selected.
        let joined = group.as_ref().and_then(|g| {
            let mut groups = self.groups.borrow_mut();
            let surface = groups.active(g)?;
            let s = groups.surfaces.get(&surface)?;
            let (handle, view) = (s.handle?, s.view.clone()?);
            let end = s.tabs.len();
            groups.attach(surface, id, end);
            Some((surface, handle, view))
        });
        if let Some((surface, handle, view)) = joined {
            self.windows.borrow_mut().insert(id, self.host_window(Some(handle), Some(view), size));
            self.backend.set_window_handle(id, handle);
            self.set_origins(handle, cx);
            self.had_windows.set(true);
            self.refresh_hidden();
            self.notify_surface(surface, cx);
            return;
        }
        let surface = group.map(|g| self.groups.borrow_mut().create(g, id));
        let canvas = self
            .single_canvas
            .then(|| self.windows.borrow().values().find_map(|w| Some((w.handle?, w.view.clone()?))))
            .flatten();
        let (handle, view) = canvas.map_or((None, None), |(h, v)| (Some(h), Some(v)));
        self.windows.borrow_mut().insert(id, self.host_window(handle, view.clone(), size));
        if let Some(w) = self.windows.borrow_mut().get_mut(&id) {
            w.title = title.clone();
        }
        if let Some(handle) = handle {
            if let Some(s) = surface
                && let Some(s) = self.groups.borrow_mut().surfaces.get_mut(&s)
            {
                s.handle = Some(handle);
                s.view = view;
            }
            self.backend.set_window_handle(id, handle);
            self.had_windows.set(true);
            let all: Vec<WindowId> = self.windows.borrow().keys().copied().collect();
            self.notify(cx, all.into_iter());
            return;
        }
        let origin = self.app.try_borrow().ok().and_then(|app| app.window(id)?.options().origin);
        let extent = gpui::size(px(size.width), px(size.height));
        let displays: Vec<_> = cx
            .displays()
            .iter()
            .map(|d| {
                let b = d.visible_bounds();
                nd_ui::Rect::new(
                    b.origin.x.as_f32(),
                    b.origin.y.as_f32(),
                    b.size.width.as_f32(),
                    b.size.height.as_f32(),
                )
            })
            .collect();
        let origin = origin.or_else(|| self.origin_over(id, size, &displays, cx));
        // A window kept on a display that is gone, or dragged almost off every one, is centred.
        let bounds = match origin.filter(|at| {
            nd_ui::title_bar_on_a_display(nd_ui::Rect::new(at.x, at.y, size.width, size.height), &displays)
        }) {
            Some(at) => Bounds::new(gpui::point(px(at.x), px(at.y)), extent),
            None => Bounds::centered(None, extent, cx),
        };
        if self.open_gpui_window(cx, id, title, bounds, surface).is_none() {
            self.windows.borrow_mut().remove(&id);
            if let Some(s) = surface {
                self.groups.borrow_mut().surfaces.remove(&s);
            }
            return;
        }
        self.had_windows.set(true);
    }

    fn host_window(
        &self,
        handle: Option<AnyWindowHandle>,
        view: Option<gpui::Entity<NdView>>,
        size: Size,
    ) -> HostWindow {
        HostWindow {
            view,
            handle,
            clock: DisplayClock::new(self.origin),
            reported: None,
            resized: None,
            requested: size,
            title: SharedString::default(),
            header: 0.,
            needs_title_bar: false,
        }
    }

    /// Opens a GPUI window for the app window `id`, or for the group window `surface` showing
    /// it, and points both at it.
    pub(crate) fn open_gpui_window(
        self: &Rc<Self>,
        cx: &mut gpui::App,
        id: WindowId,
        title: SharedString,
        bounds: Bounds<gpui::Pixels>,
        surface: Option<SurfaceId>,
    ) -> Option<AnyWindowHandle> {
        let mut options = gpui::WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some(title), ..Default::default() }),
            // Only hidden windows are throttled (5.3): a visible unfocused window keeps its
            // display's rate while it animates.
            inactive_frame_interval: None,
            ..Default::default()
        };
        let opened = self.app.try_borrow().ok().and_then(|app| app.window(id).map(|w| w.options().clone()));
        options.focus = opened.as_ref().is_none_or(|o| o.activate);
        options.activation_token = opened.as_ref().and_then(|o| o.activation_token.clone());
        let takes_file_moves = opened.as_ref().is_some_and(|o| o.takes_file_moves);
        options.window_min_size = opened.as_ref().and_then(|o| o.min_size);
        if opened.as_ref().is_some_and(|o| o.kind == nd_ui::WindowKind::Popup) {
            options.kind = gpui::WindowKind::PopUp;
            options.is_resizable = false;
            options.is_minimizable = false;
        }
        if opened.as_ref().is_some_and(|o| o.kind == nd_ui::WindowKind::Settings) {
            // Fixed size: GPUI's Wayland window then sends min == max, and the floating kind
            // parents it to the focused window (xdg set_parent, WM_TRANSIENT_FOR on X11). Tiling
            // compositors float either, instead of tiling it next to the main window.
            options.is_resizable = false;
            options.is_minimizable = false;
            if cfg!(any(target_os = "linux", target_os = "freebsd")) {
                options.kind = gpui::WindowKind::Floating;
            }
        }
        if let Some(nd_ui::WindowKind::Floating { .. }) = opened.as_ref().map(|o| o.kind) {
            options.is_minimizable = false;
            if let Some((_, parent)) = self.floats_over(id) {
                options.kind = gpui::WindowKind::Floating;
                options.parent = Some(parent);
            }
        }
        // Only GPUI's Linux platform reads a foreign parent; elsewhere the window opens on its own.
        if cfg!(any(target_os = "linux", target_os = "freebsd"))
            && let Some(opened) = opened
            && let Some(parent) = opened.parent
        {
            options.kind = if opened.modal { gpui::WindowKind::Dialog } else { gpui::WindowKind::Floating };
            options.foreign_parent = Some(parent);
        }
        self.hooks.window_options(id, &mut options);
        let host = Rc::downgrade(self);
        let Ok(handle) = cx.open_window(options, |window, cx| {
            let view = cx.new(|_| NdView { host, window: id, surface });
            if let Some(set) = self.hooks.capture_privacy(window) {
                self.backend.add_window_privacy(window.window_handle(), set);
            }
            // The window's first draw can open further app windows, which must find this one as
            // their canvas, or their group window, before `open_window` returns.
            self.bind(id, surface, window.window_handle(), view.clone());
            view
        }) else {
            eprintln!("nd: GPUI could not open window {id:?}");
            return None;
        };
        let any: AnyWindowHandle = handle.into();
        self.backend.set_window_handle(id, any);
        if takes_file_moves {
            self.backend.state.borrow_mut().moves_files.insert(any);
        }
        let weak = Rc::downgrade(self);
        let weak_appearance = weak.clone();
        let weak_close = weak.clone();
        let view = handle.update(cx, |_, window, cx| {
            window.set_takes_file_moves(takes_file_moves);
            self.hooks.window_opened(id, window, cx);
            // Light-dismiss overlays close when the app loses activation, checked a turn later so
            // a key change between the app's own windows does not count.
            let activation = cx.observe_window_activation(window, move |_, window, cx| {
                if window.is_window_active() {
                    if let Some(inner) = weak.upgrade()
                        && let Some(surface) = surface
                    {
                        inner.groups.borrow_mut().touch(surface);
                    }
                    return;
                }
                let weak = weak.clone();
                cx.defer(move |cx| {
                    let Some(inner) = weak.upgrade() else { return };
                    let active =
                        cx.windows().iter().any(|w| w.update(cx, |_, w, _| w.is_window_active()).unwrap_or(false));
                    if !active {
                        for window in inner.windows.borrow().keys() {
                            inner.backend.close_menu(*window);
                        }
                        if let Ok(mut app) = inner.app.try_borrow_mut() {
                            app.app_deactivated();
                        }
                        inner.pump(cx);
                    }
                });
            });
            self.subscriptions.borrow_mut().push(activation);
            let weak = weak_appearance;
            let appearance = window.observe_window_appearance(move |_, cx| {
                if let Some(inner) = weak.upgrade() {
                    inner.platform_appearance(cx);
                }
            });
            self.subscriptions.borrow_mut().push(appearance);
            let weak = Rc::downgrade(self);
            let activation = cx.observe_window_activation(window, move |_, window, cx| {
                if let Some(inner) = weak.upgrade() {
                    inner.window_activation(id, window.is_window_active(), cx);
                }
            });
            self.subscriptions.borrow_mut().push(activation);
            if !self.single_canvas {
                let weak = Rc::downgrade(self);
                let moved = cx.observe_window_bounds(window, move |_, window, cx| {
                    let origin = point_of(window.bounds().origin);
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        if let Some(inner) = weak.upgrade() {
                            inner.window_moved(any, origin, cx);
                        }
                    });
                });
                self.subscriptions.borrow_mut().push(moved);
                window.on_window_should_close(cx, move |window, cx| {
                    if let Some(inner) = weak_close.upgrade() {
                        inner.os_close(window.window_handle(), cx);
                    }
                    false
                });
            }
            cx.entity()
        });
        if let Ok(view) = view {
            self.bind(id, surface, any, view);
        }
        self.set_origins(any, cx);
        Some(any)
    }

    /// Where the GPUI window `handle` is on screen. An in-canvas window has no place of its own.
    pub(crate) fn origin_of(&self, handle: AnyWindowHandle, cx: &mut gpui::App) -> Option<Point> {
        if self.single_canvas {
            return None;
        }
        handle.update(cx, |_, window, _| point_of(window.bounds().origin)).ok()
    }

    /// The app windows the GPUI window `handle` shows whose recorded origin is not `origin`, a
    /// group window's selected tab last: an app that saves one frame for all its windows keeps
    /// the last it hears of.
    fn misplaced(&self, handle: AnyWindowHandle, origin: Point, app: &App) -> Vec<WindowId> {
        let mut ids: Vec<WindowId> =
            self.windows.borrow().iter().filter(|(_, w)| w.handle == Some(handle)).map(|(id, _)| *id).collect();
        ids.retain(|id| app.window(*id).is_some_and(|w| w.origin() != Some(origin)));
        let hidden = self.groups.borrow().hidden();
        ids.sort_by_key(|id| !hidden.contains(id));
        ids
    }

    /// Records where `handle` opened for the app windows it shows.
    fn set_origins(&self, handle: AnyWindowHandle, cx: &mut gpui::App) {
        let Some(origin) = self.origin_of(handle, cx) else { return };
        let Ok(mut app) = self.app.try_borrow_mut() else { return };
        for id in self.misplaced(handle, origin, &app) {
            app.set_window_origin(id, origin);
        }
    }

    fn window_moved(self: &Rc<Self>, handle: AnyWindowHandle, origin: Point, cx: &mut gpui::App) {
        {
            let Ok(mut app) = self.app.try_borrow_mut() else { return };
            let moved = self.misplaced(handle, origin, &app);
            if moved.is_empty() {
                return;
            }
            for id in moved {
                app.window_frame_changed(id, Some(origin));
            }
        }
        self.pump(cx);
    }

    /// Points the app window and its group window at the GPUI window `handle`.
    fn bind(&self, id: WindowId, surface: Option<SurfaceId>, handle: AnyWindowHandle, view: gpui::Entity<NdView>) {
        if let Some(w) = self.windows.borrow_mut().get_mut(&id) {
            w.handle = Some(handle);
            w.view = Some(view.clone());
        }
        if let Some(s) = surface
            && let Some(s) = self.groups.borrow_mut().surfaces.get_mut(&s)
        {
            s.handle = Some(handle);
            s.view = Some(view);
        }
        self.backend.set_window_handle(id, handle);
    }

    /// Follows one window's active state. Moving focus between two app windows deactivates one
    /// before it activates the other, so the app-level answer is taken once the effects settle.
    fn window_activation(self: &Rc<Self>, id: WindowId, active: bool, cx: &mut gpui::App) {
        if active {
            let weak = Rc::downgrade(self);
            cx.defer(move |cx| {
                let Some(inner) = weak.upgrade() else { return };
                if let Ok(mut app) = inner.app.try_borrow_mut() {
                    app.window_activated(id);
                }
                inner.pump(cx);
            });
        } else if !self.backend.handed_drag.get() {
            let weak = Rc::downgrade(self);
            cx.defer(move |cx| {
                let Some(inner) = weak.upgrade() else { return };
                if let Ok(mut app) = inner.app.try_borrow_mut() {
                    app.window_deactivated(id);
                }
                inner.pump(cx);
            });
        }
        let was = !self.active.borrow().is_empty();
        if active {
            self.active.borrow_mut().insert(id);
        } else {
            self.active.borrow_mut().remove(&id);
        }
        let weak = Rc::downgrade(self);
        cx.defer(move |_| {
            let Some(inner) = weak.upgrade() else { return };
            let now = !inner.active.borrow().is_empty();
            let listener = inner.backend.state.borrow().activation_listener.clone();
            if now != was
                && let Some(listener) = listener
            {
                listener(now);
            }
        });
    }

    fn render_window(self: &Rc<Self>, id: WindowId, window: &mut gpui::Window, cx: &mut gpui::App) -> AnyElement {
        let size = window.viewport_size();
        let size = Size { width: size.width.as_f32(), height: size.height.as_f32() };
        let insets = self.hooks.titlebar_insets(id, window).unwrap_or_else(|| default_insets(window));
        self.render_titled(id, size, insets, window, cx)
    }

    /// The app window, under the title bar the OS leaves to nd when its app draws none.
    pub(crate) fn render_titled(
        self: &Rc<Self>,
        id: WindowId,
        size: Size,
        insets: TitlebarInsets,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        if self.single_canvas {
            return self.render_window_at(id, size, insets, None, window, cx);
        }
        let Some(height) = self.hooks.title_bar(id, window) else {
            self.set_header(id, 0., window);
            let size = Size { height: window.viewport_size().height.as_f32(), ..size };
            return self.render_window_at(id, size, insets, None, window, cx);
        };
        // GPUI can present the first draw before the host's first pump commits the tree.
        let first = self.backend.state.borrow().windows.get(&id).is_none_or(|w| w.root.is_none());
        if first && let Ok(mut app) = self.app.try_borrow_mut() {
            app.set_window_scale(id, window.scale_factor());
            app.set_titlebar_insets(id, insets);
            app.frame();
        }
        let drawn = self.needs_title_bar(id);
        let height = if drawn { height } else { 0. };
        self.set_header(id, height, window);
        let size = Size { height: (window.viewport_size().height.as_f32() - height).max(1.), ..size };
        let content_insets = if drawn { TitlebarInsets::default() } else { insets };
        let content = self.render_window_at(id, size, content_insets, None, window, cx);
        if self.needs_title_bar(id) != drawn {
            window.request_animation_frame();
        }
        if !drawn {
            return content;
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.title_bar(id, height, insets, window))
            .child(div().flex_1().min_h_0().w_full().child(content))
            .into_any_element()
    }

    /// Sets the height GPUI adds to the window for the header nd draws in it.
    pub(crate) fn set_header(&self, id: WindowId, height: f32, window: &mut gpui::Window) {
        window.set_client_titlebar_height(px(height));
        if let Some(w) = self.windows.borrow_mut().get_mut(&id) {
            w.header = height;
        }
        let mut groups = self.groups.borrow_mut();
        if let Some(surface) = groups.surface_of(id)
            && let Some(s) = groups.surfaces.get_mut(&surface)
        {
            s.header_height = height;
        }
    }

    /// A header bar with the window's title in the middle, which moves the window.
    fn title_bar(&self, id: WindowId, height: f32, insets: TitlebarInsets, window: &gpui::Window) -> AnyElement {
        let state = self.backend.state.borrow();
        let theme = state.theme.window_theme(id);
        let look = crate::render::Look::of(theme);
        let title = state.windows.get(&id).map(|w| w.title.clone()).unwrap_or_default();
        div()
            .id("nd-title-bar")
            .w_full()
            .h(px(height))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .px(px(insets.leading.max(insets.trailing)))
            .bg(look.background)
            .font(theme.fonts.body.clone())
            .font_weight(gpui::FontWeight::BOLD)
            .text_size(theme.text_styles[nd_theme::TextStyle::Body].size)
            .text_color(look.text)
            .window_control_area(gpui::WindowControlArea::Drag)
            .map(|bar| {
                if crate::window_handle::applies(theme.preset) {
                    bar.on_mouse_down(gpui::MouseButton::Left, crate::window_handle::press_bar)
                        .child(crate::window_handle::window_handle())
                } else {
                    bar.on_mouse_down(gpui::MouseButton::Left, crate::render::press_title_bar)
                        .on_scroll(crate::render::pan_title_bar)
                }
            })
            .child(div().min_w_0().truncate().when(!window.is_window_active(), |d| d.opacity(0.5)).child(title))
            .into_any_element()
    }

    /// The app windows of a single canvas: the oldest normal window fills it, the rest float
    /// above in the order they opened.
    fn render_canvas(self: &Rc<Self>, window: &mut gpui::Window, cx: &mut gpui::App) -> AnyElement {
        let viewport = window.viewport_size();
        let viewport = Size { width: viewport.width.as_f32(), height: viewport.height.as_f32() };
        let open: Vec<(WindowId, Size)> = self.windows.borrow().iter().map(|(id, w)| (*id, w.requested)).collect();
        let kinds: Vec<(WindowId, Size, nd_ui::WindowKind, SharedString)> = {
            let Ok(app) = self.app.try_borrow() else {
                window.request_animation_frame();
                return div().into_any_element();
            };
            open.into_iter()
                .filter_map(|(id, size)| app.window(id).map(|w| (id, size, w.options().kind, w.title().clone())))
                .collect()
        };
        // A tab group is one in-canvas window showing its selected tab, where its first tab
        // opened.
        let kinds: Vec<(WindowId, Size, nd_ui::WindowKind, SharedString)> = {
            let groups = self.groups.borrow();
            let mut seen = Vec::new();
            kinds
                .iter()
                .filter_map(|k| match groups.surface_of(k.0) {
                    None => Some(k.clone()),
                    Some(s) if seen.contains(&s) => None,
                    Some(s) => {
                        seen.push(s);
                        let shown = groups.surfaces[&s].selected;
                        kinds.iter().find(|k| k.0 == shown).cloned()
                    }
                })
                .collect()
        };
        let base = kinds.iter().find(|(_, _, kind, _)| !matches!(kind, nd_ui::WindowKind::Sheet { .. })).map(|k| k.0);
        let look = crate::render::Look::of(self.backend.state.borrow().theme.app_theme());
        let (bar, dropdown) = {
            let menus = self.backend.menu_bar.borrow();
            if menus.is_empty() {
                (None, None)
            } else {
                let toggle = {
                    let menus = self.backend.menu_bar.clone();
                    move |open: Option<usize>, window: &mut gpui::Window| {
                        menus.borrow_mut().open = open;
                        window.refresh();
                    }
                };
                let choose = {
                    let (menus, backend) = (self.backend.menu_bar.clone(), self.backend.clone());
                    move |action: Box<dyn gpui::Action>, window: &mut gpui::Window| {
                        menus.borrow_mut().open = None;
                        window.refresh();
                        let target = backend.window_for(window.window_handle());
                        backend.defer(move |app| {
                            if let Some(target) = target {
                                app.dispatch_action(target, &*action);
                            }
                        });
                    }
                };
                let (bar, dropdown) = crate::canvas::menu_bar(&menus, &look, toggle, choose);
                (Some(bar), dropdown)
            }
        };
        let viewport = match bar {
            Some(_) => {
                Size { width: viewport.width, height: (viewport.height - crate::canvas::MENU_BAR_HEIGHT).max(1.) }
            }
            None => viewport,
        };
        let mut stack = div().w(px(viewport.width)).h(px(viewport.height)).relative();
        if let Some(base) = base {
            let insets = self.hooks.titlebar_insets(base, window).unwrap_or_else(|| default_insets(window));
            stack = stack.child(self.canvas_window(base, viewport, insets, window, cx));
        }
        let mut floating = 0;
        for (id, requested, kind, title) in kinds.into_iter().filter(|k| Some(k.0) != base) {
            let sheet = matches!(kind, nd_ui::WindowKind::Sheet { .. });
            let chrome = if sheet { 0. } else { crate::canvas::TITLE_HEIGHT };
            let size = crate::canvas::fit(requested, viewport, chrome);
            let element = self.canvas_window(id, size, TitlebarInsets::default(), window, cx);
            let close = {
                let weak = Rc::downgrade(self);
                move |cx: &mut gpui::App| {
                    let Some(inner) = weak.upgrade() else { return };
                    let request = match inner.groups.borrow().surface_of(id) {
                        Some(surface) => Request::CloseAll(surface),
                        None => Request::Close(id),
                    };
                    inner.groups.borrow_mut().requests.push(request);
                    inner.pump(cx);
                }
            };
            stack = stack.child(if sheet {
                crate::canvas::sheet(size, element, &look)
            } else {
                floating += 1;
                crate::canvas::floating(floating, size, viewport, title, element, &look, close)
            });
        }
        match bar {
            Some(bar) => div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .child(bar)
                .child(stack)
                .children(dropdown)
                .into_any_element(),
            None => stack.into_any_element(),
        }
    }

    /// An in-canvas window: the app window, or the tab group it is the shown tab of.
    fn canvas_window(
        self: &Rc<Self>,
        id: WindowId,
        size: Size,
        insets: TitlebarInsets,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let surface = self.groups.borrow().surface_of(id);
        match surface {
            Some(surface) => self.group_content(surface, size, insets, window, cx),
            None => self.render_window_at(id, size, insets, None, window, cx),
        }
    }

    /// The app window's tree at `size`. `under_title` (a group window's tab bar) goes under the
    /// tree's title row, or above the tree when it draws none.
    pub(crate) fn render_window_at(
        self: &Rc<Self>,
        id: WindowId,
        size: Size,
        insets: TitlebarInsets,
        under_title: Option<crate::window_tabs::PlaceBar>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        self.backend.laid.borrow_mut().settling = false;
        let had_focus = window.focused(cx);
        let started = Instant::now();
        let animating = self.budget.borrow_mut().animating(started);
        let mut frame_time = None;
        let mut laid_out = None;
        let mut focus = None;
        let (committed, needs_more) = match self.app.try_borrow_mut() {
            Ok(mut app) => {
                if app.window(id).is_some_and(|w| w.viewport_size() != size) {
                    let deferred = self.debug.defer_layout
                        && self
                            .windows
                            .borrow()
                            .get(&id)
                            .and_then(|w| w.resized)
                            .is_some_and(|at| started.duration_since(at) < Duration::from_millis(300));
                    if deferred {
                        window.request_animation_frame();
                    } else {
                        let opened = app.window(id).is_some_and(|w| w.viewport_size().width > 0.);
                        app.resize_window(id, size);
                        if let Some(w) = self.windows.borrow_mut().get_mut(&id) {
                            w.resized = Some(started);
                        }
                        // A resize is a frame change too, and gpui's bounds observer runs before
                        // the new size reaches the tree here; the window's first size is none.
                        if opened {
                            let weak = Rc::downgrade(self);
                            cx.defer(move |cx| {
                                let Some(inner) = weak.upgrade() else { return };
                                if let Ok(mut app) = inner.app.try_borrow_mut() {
                                    app.window_frame_changed(id, None);
                                }
                                inner.pump(cx);
                            });
                        }
                        if self.debug.diag {
                            eprintln!("nd: viewport {}x{}", size.width, size.height);
                        }
                    }
                }
                laid_out = app.window(id).map(|w| w.viewport_size());
                app.set_titlebar_insets(id, insets);
                app.set_window_scale(id, window.scale_factor());
                if animating {
                    app.refresh_window(id);
                }
                let time = self.tick(id, started, window, cx);
                frame_time = Some(time.target);
                let runs = {
                    let mut laid = self.backend.laid.borrow_mut();
                    laid.dragging = app.is_dragging();
                    if std::mem::take(&mut laid.drag_stale) {
                        app.drag_stale();
                    }
                    // The flag stays for the frame that comes after the release.
                    let waits = laid.release.is_some();
                    if waits && laid.moved {
                        window.request_animation_frame();
                    }
                    !waits && (std::mem::take(&mut laid.moved) || app.needs_frame())
                };
                if runs {
                    app.tick_window(id, time);
                    app.frame();
                    record_frame(&app, id, time, started.elapsed().as_secs_f64() * 1000.);
                }
                if app.window_ids().count() != self.windows.borrow().len() {
                    (self.wake())(cx);
                }
                focus = window.is_a11y_active().then(|| {
                    let ours =
                        window.focused(cx).is_none() && !self.backend.menu_open(id) && !self.backend.picker_open(id);
                    crate::a11y::Focus {
                        at: app.focused(id).filter(|_| ours),
                        stops: app.focus_order(id).into_iter().collect(),
                    }
                });
                (self.backend.take_dirty(), app.needs_frame())
            }
            // An automation job holds the app; draw the tree as it stands and come back.
            Err(_) => (Default::default(), true),
        };
        // On a single canvas every app window is this view, which is drawing now, as are the
        // other tabs of a group window.
        if !self.single_canvas {
            let this = window.window_handle();
            let others: Vec<WindowId> = {
                let open = self.windows.borrow();
                committed.into_iter().filter(|w| open.get(w).is_some_and(|w| w.handle != Some(this))).collect()
            };
            self.notify(cx, others.into_iter());
        }
        self.backend.laid.borrow_mut().unpainted.remove(&id);
        self.backend.set_window_state(id, window_state(window));
        if needs_more || animating {
            window.request_animation_frame();
        }
        self.after_draw(id, started, window);
        self.backend.prepare_drawn(id, window, cx);

        // Flings, springs and gesture timers advance on this window's frames.
        let (outputs, more) = self.backend.gestures.step(id);
        if crate::gestures::deliver(&self.backend, outputs).0 {
            (self.wake())(cx);
        }
        if more {
            window.request_animation_frame();
        }
        let this = window.window_handle().window_id();
        if needs_more || animating || more {
            self.backend.laid.borrow_mut().running.insert(this);
        } else {
            self.backend.laid.borrow_mut().running.remove(&this);
        }

        let state = self.backend.state.borrow();
        // The frame above can close this window, whose OS window stays until the next pump.
        let root = state.windows.get(&id).and_then(|w| w.root).filter(|root| state.nodes.contains_key(root));
        let Some(root) = root else { return div().into_any_element() };
        let mut build = Build::new(&self.backend, &state.nodes, &state.theme, insets, self.wake(), &self.hooks, id);
        build.time = frame_time.unwrap_or_else(|| self.origin.elapsed().as_secs_f64());
        build.focus = focus;
        *build.under_title.borrow_mut() = under_title;
        let header_row = self.backend.header_rows.borrow_mut().remove(&id).unwrap_or_default();
        let into_view = self.backend.wants_into_view(id);
        if into_view {
            self.backend.laid.borrow_mut().ids = Some(HashMap::new());
        }
        let mut element = build.node(root, window, cx);
        if into_view {
            element = IntoView { window: id, backend: self.backend.clone(), inner: element }.into_any_element();
        }
        let (element, header_row) = match build.under_title.take() {
            Some(place) => {
                let element = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(place(true, state.theme.window_theme(id)))
                    .child(div().flex_1().min_h_0().w_full().child(element))
                    .into_any_element();
                (element, crate::tab_bar::TabLook::of(state.theme.window_theme(id)).bar_height())
            }
            None => (element, header_row),
        };
        // Overlays that closed draw their last subtree a moment longer, animating out.
        let (exit_duration, exit_ease) = crate::overlay::exit_timing(state.theme.window_theme(id));
        let mut ghosts = Vec::new();
        let mut ghost_paints = Vec::new();
        for (ghost, snapshot, elapsed) in self.backend.overlay_exits.leaving(id, exit_duration) {
            let Some(node) = snapshot.nodes.get(&ghost) else { continue };
            let t = exit_ease((elapsed / exit_duration).clamp(0., 1.) as f32);
            let mut ghost_build =
                Build::new(&self.backend, &snapshot.nodes, &state.theme, insets, self.wake(), &self.hooks, id);
            ghost_build.ghost = true;
            ghosts.push(ghost_build.overlay_with(ghost, node, Some((t, snapshot.anchor)), window, cx));
            ghost_paints.extend(ghost_build.take_paints());
            window.request_animation_frame();
        }
        let picture = self.backend.drag_pictures.element(id, window.bounds().origin, build.time, |nodes, root| {
            let mut picture_build =
                Build::new(&self.backend, nodes, &state.theme, insets, self.wake(), &self.hooks, id);
            picture_build.ghost = true;
            picture_build.picture = true;
            picture_build.time = build.time;
            let element = picture_build.node(root, window, cx);
            drop(picture_build.take_paints());
            element
        });
        if let Some((picture, more)) = picture {
            ghosts.push(picture);
            if more {
                window.request_animation_frame();
            }
        }
        let element = if ghosts.is_empty() {
            element
        } else {
            div().size_full().child(element).children(ghosts).into_any_element()
        };
        let menu = build.grounded(nd_theme::Ground::Overlay, || build.menu(state.menus.get(&id), window, cx));
        let picker = build.emoji_picker(window);
        let key_tips = self.backend.key_tip_layer(id, window.viewport_size().height.as_f32());
        let body_font = state.theme.window_theme(id).fonts.body.clone();
        // Text nothing sized is the look's body style (Adwaita and Fluent set it at 14 px), not
        // GPUI's 16 px rem. The macOS preset keeps the rem its goldens were drawn at.
        let body = {
            let theme = state.theme.window_theme(id);
            (theme.preset != nd_theme::Preset::MacOs).then(|| theme.text_styles[nd_theme::TextStyle::Body])
        };
        let look = crate::render::Look::of(state.theme.window_theme(id));
        let overlay = self.hooks.window_overlay(id, look, build.title_bottom.get(), window);
        let overlay = if self.hooks.title_bar(id, window).is_some() && !self.single_canvas {
            // The client frame spans the whole window even when a title or tab bar precedes the tree.
            let above = window.viewport_size().height.as_f32() - size.height;
            let controls = if build.placed_controls.get() {
                None
            } else {
                let (row, ends) = if above > 0. { (above, (None, None)) } else { (header_row, build.ends.get()) };
                let cx = crate::os::ChromeContext {
                    window: id,
                    at: None,
                    embedded: false,
                    look: ends.1.unwrap_or(look),
                    leading: ends.0.unwrap_or(look),
                    in_title_row: false,
                    fills_title_row: row > 0.,
                };
                self.hooks
                    .window_controls(&cx, window)
                    .map(|controls| div().absolute().top_0().left_0().right_0().h(px(row)).child(controls))
            };
            Some(
                div()
                    .absolute()
                    .top(px(-above))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .children(controls)
                    .children(overlay)
                    .into_any_element(),
            )
        } else {
            overlay
        };
        let mut paints = build.take_paints();
        let trackpad_roots = build.trackpad_roots;
        paints.extend(ghost_paints);
        drop(state);
        self.backend.state.borrow_mut().paints.insert(id, paints);
        // Building gave a drawn target GPUI focus; a request left over means nd focus is
        // somewhere no drawn control is.
        if self.backend.focus_requests.borrow_mut().remove(&id).is_some() {
            window.blur(cx);
        }
        // What was built before focus moved shows it where it was, and moving it redraws nothing
        // while a frame is being drawn.
        if window.focused(cx) != had_focus {
            window.request_animation_frame();
        }
        let origin = self.origin;
        let (down, up, moved, wheel, pinch, pressure) = (
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
        );
        let (expose, diag) = (self.debug.expose, self.debug.diag);
        let (backend, fresh) = (self.backend.clone(), self.backend.clone());
        let (drops, entering) = (self.backend.clone(), self.backend.clone());
        // GPUI drops an outside drag that leaves the window and redraws it.
        if self.backend.external_drag.borrow().active && !cx.has_active_drag() {
            *self.backend.external_drag.borrow_mut() = Default::default();
            self.backend.defer(|app| app.cancel_drag());
        }
        let (unclaimed, wake) = (self.backend.clone(), self.wake());
        let held = Rc::new(RefCell::new(None::<gpui::FocusHandle>));
        let holding = held.clone();
        div()
            .size_full()
            .font(body_font)
            // Relative, so text sized smaller below keeps the body's leading, not its 20 px.
            .when_some(body, |d, body| {
                d.text_size(body.size)
                    .natural_line_height(gpui::relative(body.line_height.as_f32() / body.size.as_f32()))
            })
            // A new press starts clean: a release owed to an earlier consumed press that never
            // arrived (the compositor dropped it) must not eat this press's release.
            .capture_any_mouse_down(move |event, window, cx| {
                if diag {
                    eprintln!("nd: press {}", press_line(event));
                }
                fresh.clear_swallow(id);
                fresh.files_handed.take();
                fresh.forget_due_menu(id);
                fresh.invoker.borrow_mut().remove(&id);
                fresh.forget_menu(id);
                if fresh.hide_key_tips(id) {
                    window.refresh();
                }
                *holding.borrow_mut() = window.focused(cx);
            })
            // Buttons, overlays and window drag areas occlude or stop their presses. One that gets
            // here, moved no focus and fell outside the focused drawn control landed on content
            // no control takes: it ends editing there, as a click outside an NSTextView does.
            .on_any_mouse_down(move |event, window, cx| {
                let Some(focused) = window.focused(cx) else { return };
                if event.button != gpui::MouseButton::Left || held.borrow_mut().take().as_ref() != Some(&focused) {
                    return;
                }
                let at = point_of(event.position);
                let inside = unclaimed
                    .form_drawn
                    .borrow()
                    .iter()
                    .any(|(node, d)| d.focus == focused && unclaimed.laid.borrow().shows(*node, at));
                if inside {
                    return;
                }
                window.blur(cx);
                unclaimed.platform_focus.borrow_mut().push((id, None));
                wake(cx);
            })
            .capture_any_mouse_up(move |_, _, cx| {
                if backend.take_swallow(id) {
                    cx.stop_propagation();
                }
            })
            .when(expose, |d| d.bg(gpui::rgb(0xff00ff)))
            .child(external_drop_listener(id, drops))
            .on_drag_move::<gpui::ExternalPaths>(move |event, _, cx| {
                if !event.bounds.contains(&event.event.position) {
                    return;
                }
                let at = point_of(event.event.position);
                let modifiers = crate::gestures::key_modifiers(&event.event.modifiers);
                let mut external = entering.external_drag.borrow_mut();
                let entered = (!std::mem::replace(&mut external.active, true)).then(|| {
                    external.paths = event.drag(cx).paths().to_vec();
                    file_item(&external.paths, entering.files_left_out.get())
                });
                external.over = Some(id);
                if external.moved.replace((id, at, modifiers)).is_some() {
                    return;
                }
                drop(external);
                let moves = entering.external_drag.clone();
                entering.defer(move |app| {
                    if let Some(item) = entered {
                        app.begin_external_drag(id, item);
                    }
                    let Some((window, at, modifiers)) = moves.borrow_mut().moved.take() else { return };
                    app.set_drag_modifiers(modifiers);
                    app.drag_moved(window, at);
                });
            })
            .capture_any_mouse_down(move |event, window, cx| {
                if let Some(diag) = nd_diag::global() {
                    diag.record_input(InputRecord {
                        t: origin.elapsed().as_secs_f64(),
                        window: id.0 as i64,
                        kind: "mouse_down".into(),
                        position: Some([event.position.x.as_f32().into(), event.position.y.as_f32().into()]),
                        ..InputRecord::default()
                    });
                }
                let Some(inner) = down.upgrade() else { return };
                let at = point_of(event.position);
                let modifiers = crate::gestures::key_modifiers(&event.modifiers);
                if let Some(button) = crate::gestures::other_button(event.button) {
                    inner.gesture_input(id, window, cx, |g, tree| {
                        g.button(id, button, nd_gesture::PointerPhase::Down, at, modifiers, tree)
                    });
                    return;
                }
                if event.button != gpui::MouseButton::Left {
                    return;
                }
                if let Ok(mut app) = inner.app.try_borrow_mut() {
                    app.pointer_down(id);
                }
                inner.gesture_input(id, window, cx, |g, tree| {
                    g.pointer(id, nd_gesture::PointerPhase::Down, at, modifiers, tree)
                });
            })
            // Window-wide, not on the root: GPUI's capture_any_mouse_up needs the root hovered, which
            // a release outside the window (an X11 grab still delivers it) or over an occluding
            // layer is not, and the press it ends would stay held.
            .child(gpui::canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let trackpad = up.clone();
                    let roots = trackpad_roots.clone();
                    window.on_mouse_event(move |event: &gpui::TrackpadEvent, phase, window, cx| {
                        if phase == gpui::DispatchPhase::Capture
                            && let Some(inner) = trackpad.upgrade()
                        {
                            if matches!(event.gesture, gpui::TrackpadGesture::Pinch { .. }) {
                                window.prevent_default();
                            }
                            let panel = roots
                                .borrow()
                                .iter()
                                .rev()
                                .find_map(|(hitbox, root)| hitbox.should_handle_scroll(window).then_some(*root));
                            inner.gesture_input(id, window, cx, |g, (nodes, bounds, root)| {
                                g.trackpad(id, event, (nodes, bounds, panel.unwrap_or(root)))
                            });
                        }
                    });
                    let missed = up.clone();
                    window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                        if phase == gpui::DispatchPhase::Capture
                            && event.button == gpui::MouseButton::Left
                            && let Some(inner) = missed.upgrade()
                        {
                            inner.release_missed(window, cx);
                        }
                    });
                    let missed = up.clone();
                    window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                        if phase == gpui::DispatchPhase::Capture
                            && event.pressed_button != Some(gpui::MouseButton::Left)
                            && let Some(inner) = missed.upgrade().filter(|inner| !inner.backend.handed_drag.get())
                        {
                            inner.release_missed(window, cx);
                        }
                    });
                    // The release of a drag that the platform took over never reaches the window.
                    let ended = up.clone();
                    window.on_mouse_event(move |event: &gpui::FileDropEvent, phase, window, cx| {
                        if phase == gpui::DispatchPhase::Capture
                            && matches!(event, gpui::FileDropEvent::Ended)
                            && let Some(inner) = ended.upgrade()
                        {
                            inner.files_landed(id, window, cx);
                        }
                    });
                    let up = up.clone();
                    window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                        if phase != gpui::DispatchPhase::Capture {
                            return;
                        }
                        let Some(inner) = up.upgrade() else { return };
                        inner.backend.files_handed.take();
                        let at = point_of(event.position);
                        let modifiers = crate::gestures::key_modifiers(&event.modifiers);
                        if let Some(button) = crate::gestures::other_button(event.button) {
                            inner.gesture_input(id, window, cx, |g, tree| {
                                g.button(id, button, nd_gesture::PointerPhase::Up, at, modifiers, tree)
                            });
                        } else if event.button == gpui::MouseButton::Left {
                            inner.gesture_input(id, window, cx, |g, tree| {
                                g.pointer(id, nd_gesture::PointerPhase::Up, at, modifiers, tree)
                            });
                            inner.backend.handed_drag.set(false);
                            inner.backend.defer(move |app| app.drag_pointer(id, at, modifiers, true));
                        }
                    });
                },
            ))
            .on_mouse_move(move |event, window, cx| {
                let Some(inner) = moved.upgrade() else { return };
                if event.pressed_button == Some(gpui::MouseButton::Left) {
                    let at = point_of(event.position);
                    let modifiers = crate::gestures::key_modifiers(&event.modifiers);
                    inner.gesture_input(id, window, cx, |g, tree| {
                        g.pointer(id, nd_gesture::PointerPhase::Move, at, modifiers, tree)
                    });
                    inner.backend.defer(move |app| app.drag_pointer(id, at, modifiers, false));
                }
            })
            .on_scroll(move |event, window, cx| {
                let Some(inner) = wheel.upgrade() else { return };
                inner.gesture_input(id, window, cx, |g, tree| g.scroll(id, event, tree));
            })
            .capture_pinch(move |event, window, cx| {
                let Some(inner) = pinch.upgrade() else { return };
                let gesture = crate::gestures::pinch_event(event);
                let at = point_of(event.position);
                inner
                    .gesture_input(id, window, cx, |g, tree| g.os_gesture(id, gesture, at, tree).into_iter().collect());
            })
            .on_mouse_pressure(move |event, window, cx| {
                let Some(inner) = pressure.upgrade() else { return };
                if inner.backend.gestures.pressure(id, event.stage) {
                    let at = point_of(event.position);
                    let gesture = crate::gestures::force_click(at);
                    inner.gesture_input(id, window, cx, |g, tree| {
                        g.os_gesture(id, gesture, at, tree).into_iter().collect()
                    });
                }
            })
            .map(|d| match laid_out {
                // The drawn tree flexes to the GPUI window, so the deferred layout's stale size
                // is applied here, where the nd layout would have put it.
                Some(size) if self.debug.defer_layout => {
                    d.child(div().w(px(size.width)).h(px(size.height)).child(element))
                }
                _ => d.child(element),
            })
            .children(overlay)
            .children(key_tips)
            .children(menu)
            .children(picker)
            .into_any_element()
    }

    /// Stamps the frame from the window's display clock, or from the OS crate's measured one.
    fn tick(&self, id: WindowId, started: Instant, window: &gpui::Window, cx: &gpui::App) -> FrameTime {
        let mut windows = self.windows.borrow_mut();
        let Some(w) = windows.get_mut(&id) else { return FrameTime::default() };
        w.clock.set_interval(window.refresh_interval(cx));
        let request = FrameRequest {
            window: id,
            now: started,
            now_seconds: w.clock.seconds(started),
            interval: w.clock.interval(),
            last: w.clock.last(),
        };
        let time = match self.hooks.frame_time(&request, window) {
            Some(measured) => {
                let t = w.clock.seconds(started);
                w.clock.accept(measured, t)
            }
            None => w.clock.tick(started),
        };
        if self.pacing && w.reported.is_none_or(|r| started.duration_since(r) >= Duration::from_secs(2)) {
            w.reported = Some(started);
            let p = w.clock.pacing();
            eprintln!(
                "nd-pacing: window={} display_hz={:.1} measured_hz={:.1} frames={} visible={}",
                id.0,
                p.display_hz,
                p.measured_hz,
                p.frames,
                window.is_visible()
            );
        }
        time
    }

    /// Runs one input through the window's gesture router with the current tree and the bounds
    /// of the last paint, then queues the events it produced and redraws for moved scroll views.
    fn gesture_input(
        &self,
        id: WindowId,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
        f: impl FnOnce(&crate::gestures::Gestures, crate::gestures::Tree<'_>) -> Vec<nd_gesture::Output>,
    ) {
        self.backend.gesture_input(id, window, cx, &self.wake(), f);
    }

    /// Starts looking at the keys held during a drag of the app's own. GPUI tells only the focused
    /// element of a key that goes down or up, and nothing has to be focused, so each frame looks.
    fn follow_drag_keys(self: &Rc<Self>, cx: &mut gpui::App) {
        let from = self.app.try_borrow().ok().and_then(|app| app.drag_pointer_window());
        let Some(id) = from.filter(|_| self.backend.drag_keys.get() != from) else { return };
        let Some(handle) = self.backend.window_handle(id) else { return };
        let _ = handle.update(cx, |_, window, _| {
            self.backend.drag_keys.set(Some(id));
            self.look_at_drag_keys(id, window.modifiers(), window);
        });
    }

    /// `seen` are the keys the app knows of.
    fn look_at_drag_keys(self: &Rc<Self>, id: WindowId, seen: gpui::Modifiers, window: &gpui::Window) {
        let weak = Rc::downgrade(self);
        window.on_next_frame(move |window, _| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.backend.drag_keys.get() != Some(id) {
                return;
            }
            if inner.app.try_borrow().ok().and_then(|app| app.drag_pointer_window()) != Some(id) {
                inner.backend.drag_keys.set(None);
                return;
            }
            let held = window.modifiers();
            // The platform reports the keys of a drag it took over.
            if held != seen && !inner.backend.handed_drag.get() {
                let modifiers = crate::gestures::key_modifiers(&held);
                inner.backend.defer(move |app| app.drag_keys_changed(modifiers));
            }
            inner.look_at_drag_keys(id, held, window);
        });
    }

    /// The left button is up, though a drag of the app's own can still run: its release went where no
    /// window saw it.
    fn release_missed(&self, window: &mut gpui::Window, cx: &mut gpui::App) {
        self.backend.handed_drag.set(false);
        self.backend.end_row_drags(Some(window), cx);
        if let Some(drag) = self.app.try_borrow().ok().and_then(|app| app.own_drag()) {
            // Behind the releases that are deferred already.
            self.backend.defer(move |app| app.end_drag(drag));
        }
    }

    /// The platform's drag of an element's files is over: the app's own drag from that press ends
    /// where the pointer left the window, and nothing in the app takes it.
    fn files_landed(&self, id: WindowId, window: &mut gpui::Window, cx: &mut gpui::App) {
        let Some((_, item)) = self.backend.files_handed.borrow_mut().take_if(|(from, _)| *from == id) else { return };
        let at = point_of(window.mouse_position());
        if let Some(source) = self.backend.gestures.pointer_drag(id) {
            let ended = nd_ui::DragSource {
                item,
                phase: nd_ui::GesturePhase::Ended,
                at: nd_ui::DragPoint::Window(at),
                native: true,
                modifiers: Default::default(),
            };
            self.backend.state.borrow().events.emitter(source).emit(ended);
        }
        self.gesture_input(id, window, cx, |g, tree| {
            g.pointer(id, nd_gesture::PointerPhase::Cancel, at, Default::default(), tree)
        });
        self.wake()(cx);
    }

    /// First-frame bookkeeping and the budget knobs, once GPUI has drawn this frame.
    fn after_draw(self: &Rc<Self>, id: WindowId, started: Instant, window: &mut gpui::Window) {
        let first = !self.first_frame.replace(true);
        if !first && !self.budget.borrow().wants_present() {
            return;
        }
        let weak = Rc::downgrade(self);
        window.on_next_frame(move |window, cx| {
            let Some(inner) = weak.upgrade() else { return };
            if first {
                if let Some(diag) = nd_diag::global() {
                    diag.clean_up_later();
                }
                inner.budget.borrow_mut().first_frame(inner.origin);
            }
            let refresh = window.refresh_interval(cx);
            let done = inner.budget.borrow_mut().presented(id, started, refresh);
            if done {
                cx.quit();
            } else if first && inner.budget.borrow().clicks > 0 {
                inner.start_clicking(cx);
            }
        });
    }

    /// `ND_BUDGET_CLICKS`: clicks the first button through the window's input path, 150 ms apart.
    fn start_clicking(self: &Rc<Self>, cx: &mut gpui::App) {
        let weak = Rc::downgrade(self);
        let task = cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let Some(inner) = weak.upgrade() else { break };
                if inner.budget.borrow().clicks == 0 {
                    break;
                }
                inner.budget.borrow_mut().clicks -= 1;
                let target = {
                    let state = inner.backend.state.borrow();
                    state.nodes.iter().filter(|(_, n)| is_button(n.kind)).map(|(id, _)| *id).min()
                };
                let Some(node) = target else { break };
                let Some(b) = inner.backend.bounds(node) else { continue };
                let Ok(mut app) = inner.app.try_borrow_mut() else { continue };
                let Some(window) = app.window_of(node) else { continue };
                let at = Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. };
                for phase in [PointerPhase::Down, PointerPhase::Up] {
                    let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                    let _ = app.synthesize(window, &input);
                }
                drop(app);
                cx.update(|cx| inner.pump(cx));
            }
        });
        self.tasks.borrow_mut().push(task);
    }
}

static PREFER_X11: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Puts the app's windows on the X server (XWayland under a Wayland compositor) when there is
/// one: a native surface that can only parent to an X11 window (a Chrome-style page) needs it.
/// Call before [`run`].
pub fn prefer_x11() {
    PREFER_X11.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the app's windows are on an X server: [`prefer_x11`] found one, or the session has
/// nothing else.
#[cfg(target_os = "linux")]
pub fn on_x11() -> bool {
    let env = gpui::GraphicalEnvironment::detect();
    let set = |v: &Option<std::ffi::OsString>| v.as_ref().is_some_and(|v| !v.is_empty());
    set(&env.x11_display) && (PREFER_X11.load(std::sync::atomic::Ordering::Relaxed) || !set(&env.wayland_display))
}

fn application() -> gpui::Application {
    let application = nd_gpui::gpui_platform::application();
    #[cfg(target_os = "linux")]
    if PREFER_X11.load(std::sync::atomic::Ordering::Relaxed) && on_x11() {
        let env = gpui::GraphicalEnvironment { wayland_display: None, ..gpui::GraphicalEnvironment::detect() };
        return application.with_windowing(gpui::WindowingRequest::Windowed(env));
    }
    application
}

/// Builds the app with `init` (which opens its windows) and runs GPUI's event loop until the last
/// window closes.
pub fn run(hooks: impl OsHooks, init: impl FnOnce(&mut App) + 'static) {
    run_with(hooks, init, |_| {})
}

/// As [`run`], handing `started` an [`AppSender`] once the windows are up.
pub fn run_with(hooks: impl OsHooks, init: impl FnOnce(&mut App) + 'static, started: impl FnOnce(AppSender) + 'static) {
    application().run(move |cx: &mut gpui::App| {
        let host = GpuiHost::builder().hooks(hooks).start(cx, init);
        started(host.sender());
        let inner = Rc::downgrade(&host.0);
        cx.on_app_quit(move |_| {
            if let Some(inner) = inner.upgrade() {
                match inner.app.try_borrow_mut() {
                    Ok(mut app) => app.app_will_quit(),
                    Err(_) => eprintln!("nd: the app was busy as it quit; its quit handlers did not run"),
                }
            }
            async {}
        })
        .detach();
        cx.activate(true);
        // GPUI's app owns the host from here, and with it the subscriptions and tasks.
        cx.set_global(HostGlobal(host));
    });
}

struct HostGlobal(#[allow(dead_code)] GpuiHost);

impl gpui::Global for HostGlobal {}

/// Files as a drag carries them, as text. A path that is not is left out, beside the `left_out` the
/// platform had no path for: made text, it could name another file.
pub(crate) fn file_item(paths: &[std::path::PathBuf], left_out: usize) -> nd_ui::DragItem {
    let item =
        nd_ui::DragItem::many(nd_ui::DragItem::FILES, paths.iter().filter_map(|p| p.to_str().map(str::to_owned)));
    nd_ui::DragItem { left_out: left_out + paths.len() - item.ids.len(), ..item }
}

impl Inner {
    /// Tells the window under a drag what a drop there does, and the one it left that the keys decide.
    fn tell_drop_action(&self, cx: &mut gpui::App) {
        let action = self.backend.drop_action.get();
        let told = self.backend.told_action.replace(action);
        if told == action {
            return;
        }
        let left = told.map(|(window, _)| window).filter(|left| action.is_none_or(|(window, _)| window != *left));
        let now = action.map(|(window, action)| {
            let action = match action {
                nd_ui::DropAction::Copy => gpui::FileDropAction::Copy,
                nd_ui::DropAction::Move => gpui::FileDropAction::Move,
            };
            (window, Some(action))
        });
        for (window, action) in left.map(|window| (window, None)).into_iter().chain(now) {
            if let Some(handle) = self.backend.window_handle(window) {
                let _ = handle.update(cx, |_, window, _| window.set_file_drop_action(action));
            }
        }
    }
}

/// Ends an outside file drag on its release, and brings the files of one released before they were
/// known. Window-wide listeners, since GPUI's own drop and release listeners on the root never fire
/// under an occluding part (the tab bar).
fn external_drop_listener(id: WindowId, backend: GpuiBackend) -> AnyElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let held = backend.clone();
            window.on_mouse_event(move |event: &gpui::FileDropEvent, phase, _, _| {
                if phase != gpui::DispatchPhase::Capture {
                    return;
                }
                match event {
                    // A list that is still drawn reports the end itself, which this comes after.
                    gpui::FileDropEvent::Ended => {
                        let handed = held.handed_drag.clone();
                        held.defer(move |app| {
                            if handed.replace(false)
                                && let Some(drag) = app.own_drag()
                            {
                                app.end_drag(drag);
                            }
                        });
                    }
                    gpui::FileDropEvent::LeftOut(count) => held.files_left_out.set(*count),
                    gpui::FileDropEvent::Awaited(None) => held.defer(|app| app.forget_awaited_drag()),
                    gpui::FileDropEvent::Awaited(Some((position, modifiers))) if bounds.contains(position) => {
                        let (at, modifiers) = (point_of(*position), crate::gestures::key_modifiers(modifiers));
                        held.held_at.set(Some((id, at)));
                        let topmost = held.held_at.clone();
                        held.defer(move |app| {
                            if topmost.get().is_none_or(|(window, _)| window == id) {
                                app.await_external_drag(id, at, modifiers);
                            }
                        });
                    }
                    // Every window's root in this canvas hears it. The last to write is the topmost.
                    gpui::FileDropEvent::Held { position, modifiers } if bounds.contains(position) => {
                        let (at, modifiers) = (point_of(*position), crate::gestures::key_modifiers(modifiers));
                        held.held_at.set(Some((id, at)));
                        held.drop_released(id, at);
                        let topmost = held.held_at.clone();
                        held.defer(move |app| {
                            if topmost.get().is_none_or(|(window, _)| window == id) {
                                app.hold_drop(id, at, modifiers);
                            }
                        });
                    }
                    gpui::FileDropEvent::Arrived(paths) => {
                        let Some((window, at)) = held.held_at.take() else { return };
                        let paths = paths.as_ref().map(|p| p.paths().to_vec());
                        let files = paths.as_deref().map(|paths| file_item(paths, held.files_left_out.get()));
                        let listener = held.state.borrow().file_drop_listener.clone();
                        held.defer(move |app| {
                            app.held_files(files, move |_| {
                                if let Some((f, paths)) = listener.zip(paths.filter(|p| !p.is_empty())) {
                                    f(window, paths, (at.x, at.y));
                                }
                            });
                        });
                    }
                    _ => {}
                }
            });
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                if phase != gpui::DispatchPhase::Capture {
                    return;
                }
                if event.button == gpui::MouseButton::Left {
                    backend.drop_released(id, point_of(event.position));
                }
                if !cx.has_active_drag() || !backend.external_drag.borrow().active {
                    return;
                }
                let external = std::mem::take(&mut *backend.external_drag.borrow_mut());
                let window = external.over.unwrap_or(id);
                // The keys can have changed since the pointer last moved.
                let modifiers = crate::gestures::key_modifiers(&event.modifiers);
                let at = point_of(event.position);
                let listener = backend.state.borrow().file_drop_listener.clone();
                let settled = backend.settled_drops.clone();
                backend.defer(move |app| {
                    app.set_drag_modifiers(modifiers);
                    if let Some((w, p, _)) = external.moved {
                        app.drag_moved(w, p);
                    }
                    if app.drag_released(window, at) || app.drag_refused() {
                        return;
                    }
                    if let Some(listener) = listener.filter(|_| !external.paths.is_empty()) {
                        listener(window, external.paths, (at.x, at.y));
                    }
                    settled.borrow_mut().push((window, false));
                });
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// A press as the diagnostics print it: the button, then the modifiers held, as
/// `middle` or `left shift-ctrl`.
fn press_line(event: &gpui::MouseDownEvent) -> String {
    let button = match event.button {
        gpui::MouseButton::Left => "left",
        gpui::MouseButton::Right => "right",
        gpui::MouseButton::Middle => "middle",
        gpui::MouseButton::Navigate(_) => "navigate",
    };
    let m = &event.modifiers;
    let held: Vec<&str> = [(m.shift, "shift"), (m.control, "ctrl"), (m.alt, "alt"), (m.platform, "super")]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
    if held.is_empty() { button.to_owned() } else { format!("{button} {}", held.join("-")) }
}
