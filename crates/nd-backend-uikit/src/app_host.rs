//! Runs an `nd-ui` [`App`] on UIKit: the app is built before `UIApplicationMain`, and each app
//! window gets a [`WindowHost`] once a window scene can show it (its own scene, or a sheet over
//! another window). Frames run inside UIKit's layout pass, the display clock wakes layout while
//! the app has work, and native events drain on the run loop turn after they were queued.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use nd_core::{FrameTime, WindowId};
use nd_diag::FrameRecord;
use nd_ui::{App, WindowKind};
use objc2::Message;
use objc2::rc::Retained;
use objc2_foundation::MainThreadMarker;
use objc2_ui_kit::{UIScene, UIViewController, UIWindowScene};

use crate::UiKitBackend;
use crate::host::{Place, WindowHost};

/// A [`Place`] the host holds while it opens the window.
enum Spot {
    Scene(Retained<UIWindowScene>),
    Over(Retained<UIViewController>),
}

struct Host {
    app: RefCell<App>,
    windows: RefCell<BTreeMap<WindowId, WindowHost>>,
    /// Connected window scenes, oldest first.
    scenes: RefCell<Vec<Retained<UIWindowScene>>>,
    backend: UiKitBackend,
    first_frame: Cell<bool>,
}

fn record_frame(app: &App, id: WindowId, time: FrameTime, started: Instant) {
    let Some(diag) = nd_diag::global() else { return };
    let work_ms = started.elapsed().as_secs_f64() * 1000.;
    let interval_ms = time.interval() * 1000.;
    let frame =
        FrameRecord { frame: time.frame, target: time.target, interval_ms, work_ms, missed: work_ms > interval_ms };
    diag.record_frame(id.0, frame, app.semantic_window(id).as_ref());
}

impl Host {
    /// Where a new window shows: a sheet over its parent, else a scene no window holds, else a
    /// sheet over the first window. `None` until a scene has connected.
    fn place_for(&self, kind: WindowKind, windows: &BTreeMap<WindowId, WindowHost>) -> Option<Spot> {
        if let WindowKind::Sheet { parent } = kind
            && let Some(parent) = windows.get(&parent)
        {
            return Some(Spot::Over(parent.top_controller()));
        }
        let taken: Vec<Retained<UIWindowScene>> =
            windows.values().filter(|w| w.has_own_window()).filter_map(WindowHost::scene).collect();
        let free = self.scenes.borrow().iter().find(|s| !taken.iter().any(|t| std::ptr::eq(&**t, &***s))).cloned();
        if let Some(scene) = free {
            return Some(Spot::Scene(scene));
        }
        windows.values().next().map(|w| Spot::Over(w.top_controller()))
    }

    /// Opens a host for every app window that has none and can show, and drops hosts of
    /// closed ones.
    fn sync_windows(self: &Rc<Self>) {
        let Ok(app) = self.app.try_borrow() else { return };
        let ids: Vec<WindowId> = app.window_ids().collect();
        let mut windows = self.windows.borrow_mut();
        let gone: Vec<WindowId> = windows.keys().filter(|id| !ids.contains(id)).copied().collect();
        let mut closed = Vec::new();
        for id in gone {
            if let Some(diag) = nd_diag::global() {
                diag.close_window(id.0);
            }
            closed.extend(windows.remove(&id));
        }
        // A closed window frees its scene for the next.
        drop(windows);
        drop(closed);
        let mut windows = self.windows.borrow_mut();
        for id in ids {
            if windows.contains_key(&id) {
                continue;
            }
            let Some(window) = app.window(id) else { continue };
            let Some(spot) = self.place_for(window.options().kind, &windows) else { continue };
            let place = match &spot {
                Spot::Scene(scene) => Place::Scene(scene),
                Spot::Over(over) => Place::Over(over),
            };
            let host = WindowHost::new(&self.backend, id, window.title(), place);
            let this = Rc::downgrade(self);
            let clock = host.clock().clone();
            let scale = host.scale();
            host.on_layout(move |size| {
                let Some(this) = this.upgrade() else { return };
                let Ok(mut app) = this.app.try_borrow_mut() else { return };
                app.resize_window(id, size);
                app.set_window_scale(id, scale);
                let time = clock.next_frame_time();
                app.tick_window(id, time);
                let started = Instant::now();
                app.frame();
                record_frame(&app, id, time, started);
                drop(app);
                if !this.first_frame.replace(true)
                    && let Some(diag) = nd_diag::global()
                {
                    diag.clean_up_later();
                }
                this.after_frame();
            });
            let this = Rc::downgrade(self);
            host.clock().on_frame(move |_| tick(&this));
            // Showing the window may have run a layout pass before the hook was set.
            host.request_layout();
            windows.insert(id, host);
        }
    }

    fn after_frame(self: &Rc<Self>) {
        let opened = self.app.borrow().window_ids().count() != self.windows.borrow().len();
        if opened {
            let this = self.clone();
            // A frame can open or close windows; hosts follow on the next turn, outside layout.
            crate::events::defer(move || this.sync_windows());
        }
        self.kick();
    }

    /// Starts the display clocks while the app has a frame to draw.
    fn kick(&self) {
        if self.app.try_borrow().is_ok_and(|app| app.needs_frame()) {
            for host in self.windows.borrow().values() {
                host.clock().set_animating(true);
            }
        }
    }

    fn window_on(&self, scene: &UIScene) -> Option<WindowId> {
        self.windows
            .borrow()
            .iter()
            .find(|(_, w)| w.has_own_window() && w.scene().is_some_and(|s| std::ptr::eq::<UIScene>(&**s, scene)))
            .map(|(id, _)| *id)
    }
}

/// On each display refresh: a layout pass (where the frame runs) while there is work, else the
/// clock pauses.
fn tick(host: &Weak<Host>) {
    let Some(host) = host.upgrade() else { return };
    let busy = host.app.try_borrow().map_or(true, |app| app.needs_frame());
    for window in host.windows.borrow().values() {
        if busy {
            window.request_layout();
        } else {
            window.clock().set_animating(false);
        }
    }
}

fn host() -> Option<Rc<Host>> {
    HOST.with(|h| h.borrow().upgrade())
}

pub(crate) fn scene_connected(scene: &UIWindowScene) {
    let Some(host) = host() else { return };
    host.scenes.borrow_mut().push(scene.retain());
    host.sync_windows();
    host.kick();
}

/// The scene's windows lose their hosts; they show again when a scene connects.
pub(crate) fn scene_disconnected(scene: &UIScene) {
    let Some(host) = host() else { return };
    let window = host.window_on(scene);
    host.scenes.borrow_mut().retain(|s| !std::ptr::eq::<UIScene>(&***s, scene));
    let closed = window.and_then(|id| host.windows.borrow_mut().remove(&id));
    drop(closed);
}

/// A scene came to the foreground and took input, or gave it up: the window on it activates,
/// or the app deactivates, as a Mac app's key window and activation report.
pub(crate) fn scene_activated(scene: &UIScene, active: bool) {
    let Some(host) = host() else { return };
    match (active, host.window_on(scene)) {
        (true, Some(id)) => crate::defer_with_app(move |app| app.window_activated(id)),
        (true, None) => {}
        (false, _) => crate::defer_with_app(|app| app.app_deactivated()),
    }
}

/// Delivers queued events now, inside the native callback that queued them: for a callback
/// that must hand UIKit the app's answer before it returns (a context menu's items). Does
/// nothing while the app is busy.
pub(crate) fn drain_now() {
    let Some(host) = host() else { return };
    if let Ok(mut app) = host.app.try_borrow_mut() {
        app.drain_events();
    }
    host.sync_windows();
    host.kick();
}

/// A key command's stroke, routed as the AppKit backend routes a key-down: through the
/// window's focused node, then what it queued runs and the window draws now. `false` when the
/// app is busy or nothing took the key.
pub(crate) fn key_down(window: WindowId, keystroke: &nd_ui::Keystroke) -> bool {
    let Some(host) = host() else { return false };
    let Ok(mut app) = host.app.try_borrow_mut() else { return false };
    let result = app.dispatch_keystroke(window, keystroke);
    app.drain_events();
    drop(app);
    host.sync_windows();
    host.after_frame();
    result != nd_ui::dispatch::KeyDispatch::Unhandled
}

/// The app's key bindings as key commands; none while the app is busy.
pub(crate) fn key_commands(
    mtm: MainThreadMarker,
) -> Option<Retained<objc2_foundation::NSArray<objc2_ui_kit::UIKeyCommand>>> {
    let host = host()?;
    let app = host.app.try_borrow().ok()?;
    Some(crate::keys::commands(mtm, app.key_bindings()))
}

/// Builds the main menu from the app's menus and key bindings.
pub(crate) fn build_menu(builder: &objc2::runtime::ProtocolObject<dyn objc2_ui_kit::UIMenuBuilder>) {
    let Some(host) = host() else { return };
    let Ok(app) = host.app.try_borrow() else { return };
    crate::keys::build(builder, app.key_bindings());
}

/// Work for the main thread that needs the app, sent from any thread.
pub type AppJob = Box<dyn FnOnce(&mut App) + Send>;

type Jobs = Arc<Mutex<VecDeque<AppJob>>>;

thread_local! {
    static HOST: RefCell<Weak<Host>> = const { RefCell::new(Weak::new()) };
}

/// Runs [`AppJob`]s on the main thread, between frames and outside every entity lease. Cheap to
/// clone and `Send`; the automation server holds one.
#[derive(Clone)]
pub struct AppSender {
    jobs: Jobs,
}

impl AppSender {
    pub fn send(&self, job: AppJob) {
        self.jobs.lock().expect("job queue").push_back(job);
        let jobs = self.jobs.clone();
        dispatch2::DispatchQueue::main().exec_async(move || run_jobs(&jobs));
    }
}

fn run_jobs(jobs: &Jobs) {
    let Some(host) = host() else { return };
    loop {
        let Some(job) = jobs.lock().expect("job queue").pop_front() else { break };
        let Ok(mut app) = host.app.try_borrow_mut() else {
            // A frame or a handler holds the app; try again next turn.
            jobs.lock().expect("job queue").push_front(job);
            let jobs = jobs.clone();
            crate::events::defer(move || run_jobs(&jobs));
            return;
        };
        job(&mut app);
        app.flush_effects();
    }
    host.after_frame();
}

/// Runs the app's quit handlers now. A handler holding the app at the moment of quitting means
/// they do not run.
pub(crate) fn app_will_quit() {
    let Some(host) = host() else { return };
    match host.app.try_borrow_mut() {
        Ok(mut app) => app.app_will_quit(),
        Err(_) => eprintln!("nd: the app was busy as it quit; its quit handlers did not run"),
    };
}

type AppTask = Box<dyn FnOnce(&mut App)>;

/// Runs `f` with the app on a later main run loop turn: outside the native callback that asks
/// for it, outside every entity lease (3.13). Menus, alerts and sheets report through here.
/// Dropped when no app is running.
pub fn defer_with_app(f: impl FnOnce(&mut App) + 'static) {
    defer_task(Box::new(f));
}

fn defer_task(task: AppTask) {
    crate::events::defer(move || {
        let Some(host) = host() else { return };
        let Ok(mut app) = host.app.try_borrow_mut() else {
            defer_task(task);
            return;
        };
        task(&mut app);
        app.flush_effects();
        drop(app);
        host.sync_windows();
        host.after_frame();
    });
}

/// An app on UIKit before its run loop runs. [`run`] is the usual entry.
pub struct AppHost(Rc<Host>);

impl AppHost {
    /// Builds the app with `init` (which opens its windows); they show once scenes connect.
    pub fn new(init: impl FnOnce(&mut App)) -> Self {
        let mtm = MainThreadMarker::new().expect("nd apps run on the main thread");
        let backend = UiKitBackend::new(mtm);
        let mut app = App::with_backend(Box::new(backend.clone()));
        init(&mut app);
        let host = Rc::new(Host {
            app: RefCell::new(app),
            windows: RefCell::new(BTreeMap::new()),
            scenes: RefCell::new(Vec::new()),
            backend,
            first_frame: Cell::new(false),
        });
        let weak = Rc::downgrade(&host);
        host.backend.on_wake(move || {
            let Some(host) = weak.upgrade() else { return };
            if let Ok(mut app) = host.app.try_borrow_mut() {
                app.drain_events();
            }
            host.sync_windows();
            host.kick();
        });
        HOST.with(|h| *h.borrow_mut() = Rc::downgrade(&host));
        Self(host)
    }

    /// A handle for running jobs on the app from other threads.
    pub fn sender(&self) -> AppSender {
        AppSender { jobs: Jobs::default() }
    }

    pub fn backend(&self) -> &UiKitBackend {
        &self.0.backend
    }

    /// Runs UIKit's application main. Never returns; iOS ends the process.
    pub fn run(self) -> ! {
        let mtm = MainThreadMarker::new().expect("nd apps run on the main thread");
        let _keep = self;
        crate::platform::main(mtm)
    }
}

/// Builds the app with `init` (which opens its windows) and runs UIKit. Never returns.
pub fn run(init: impl FnOnce(&mut App)) -> ! {
    run_with(init, |_| {})
}

/// As [`run`], handing `started` an [`AppSender`] once the app is built and before UIKit
/// starts.
pub fn run_with(init: impl FnOnce(&mut App), started: impl FnOnce(AppSender)) -> ! {
    let host = AppHost::new(init);
    started(host.sender());
    host.run()
}
