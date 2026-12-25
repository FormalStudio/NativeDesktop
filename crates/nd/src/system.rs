//! OS services for the app (`nd-system`): dialogs, clipboard, notifications, live activities,
//! recent documents, credentials, shell helpers, directories, the tray, the media session, audio,
//! and the OS's events (activation, open URL and file, file drops with the window they landed on).
//!
//! `nd` wires it into the run: the app is named from its manifest, the window hosts report
//! file drops and (on Linux and Windows) activation, and a launch's command line becomes open
//! requests. Calls return futures; [`spawn`] runs one and hands its output back to the app on
//! the main thread, and [`on_event`] delivers OS events there. A window's own alerts and pickers (a sheet on macOS) are in [`window`].

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub use nd_system::*;
use nd_ui::App;

type Job = Box<dyn FnOnce(&mut App) + Send>;
type JobSender = Box<dyn Fn(Job) + Send + Sync>;

/// Where jobs go once a host runs; until then they wait in `EARLY`.
static JOBS: OnceLock<JobSender> = OnceLock::new();
static EARLY: Mutex<Vec<Job>> = Mutex::new(Vec::new());

fn post(job: Job) {
    match JOBS.get() {
        Some(send) => send(job),
        None => EARLY.lock().expect("early jobs").push(job),
    }
}

type Done = Box<dyn FnOnce(Box<dyn Any + Send>, &mut App)>;
type Handler = Rc<RefCell<dyn FnMut(&SystemEvent, &mut App)>>;

thread_local! {
    /// Main-thread continuations of [`spawn`], by key; they may hold entities, which are not
    /// `Send`, so only the key and the output cross threads.
    static PENDING: RefCell<HashMap<u64, Done>> = RefCell::new(HashMap::new());
    static HANDLERS: RefCell<Vec<Handler>> = const { RefCell::new(Vec::new()) };
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// The app's OS services.
pub fn system() -> System {
    System::native()
}

/// Runs `future` off the main thread, then `done` with its output and the app on the main
/// thread. Call it on the main thread (from a handler); `done` may hold entities. Nothing runs
/// `done` while no host runs (a tier 1 test without one).
pub fn spawn<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
    done: impl FnOnce(T, &mut App) + 'static,
) {
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let done: Done = Box::new(move |value, app| {
        if let Ok(value) = value.downcast::<T>() {
            done(*value, app);
        }
    });
    PENDING.with(|p| p.borrow_mut().insert(key, done));
    spawn_detached(async move {
        let value: Box<dyn Any + Send> = Box::new(future.await);
        post(Box::new(move |app| {
            if let Some(done) = PENDING.with(|p| p.borrow_mut().remove(&key)) {
                done(value, app);
            }
        }));
    });
}

/// Calls `done` on the main thread once `delay` has passed: a notice that goes away, a hover
/// that waits. A thread of its own sleeps out the delay, so [`spawn`]'s two task threads stay
/// free. Nothing runs `done` while no host runs.
pub fn after(delay: std::time::Duration, done: impl FnOnce(&mut App) + 'static) {
    let (tx, rx) = futures_channel::oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("nd-after".into())
        .spawn(move || {
            std::thread::sleep(delay);
            let _ = tx.send(());
        })
        .expect("a timer thread");
    spawn(
        async move {
            let _ = rx.await;
        },
        move |(), app| done(app),
    );
}

/// Calls `handler` on the main thread with every event `system` reports from now on (open
/// requests from the launch included, when this is the first subscription). Call it on the
/// main thread; every handler sees the events of the first subscription's system.
pub fn on_event(system: &System, handler: impl FnMut(&SystemEvent, &mut App) + 'static) {
    let first = HANDLERS.with(|h| {
        let mut handlers = h.borrow_mut();
        handlers.push(Rc::new(RefCell::new(handler)));
        handlers.len() == 1
    });
    if !first {
        return;
    }
    let mut events = system.events();
    spawn_detached(async move {
        while let Some(event) = events.next().await {
            post(Box::new(move |app| {
                let handlers = HANDLERS.with(|h| h.borrow().clone());
                for handler in handlers {
                    (handler.borrow_mut())(&event, app);
                }
            }));
        }
    });
}

/// Runs the [`spawn`] continuations and event deliveries that are waiting for a host, now, on
/// this thread. For tier 1 tests, which have no host; a running app never needs it.
pub fn run_pending(app: &mut App) {
    let jobs = std::mem::take(&mut *EARLY.lock().expect("early jobs"));
    for job in jobs {
        job(app);
    }
}

/// Opens `url` in the default browser or the app registered for its scheme.
pub fn open_url(url: &str) -> Result<()> {
    system().shell().open_url(url)
}

/// A file [`quick_look`] shows, and the element (by id) it zooms out of.
#[derive(Clone, Debug)]
pub struct PreviewItem {
    pub path: std::path::PathBuf,
    pub source: Option<nd_ui::prelude::SharedString>,
}

/// Shows `items` in the system's preview panel, at `index`: Quick Look on macOS, the panel
/// Finder opens with Space, each item zooming out of its source element; the arrow keys step,
/// Space and Esc close it. Returns `false` on a platform without one, where the app shows its
/// own preview.
pub fn quick_look(window: nd_ui::WindowId, items: Vec<PreviewItem>, index: usize, cx: &mut nd_ui::App) -> bool {
    #[cfg(target_os = "macos")]
    {
        let ns_window = cx.backend_as::<nd_backend_appkit::AppKitBackend>().and_then(|b| b.ns_window(window));
        let tree = cx.semantic_window(window);
        let frame = |id: &nd_ui::prelude::SharedString| {
            let node = tree.as_ref()?.root.iter().find(|n| n.test_id.as_deref() == Some(id.as_ref()))?;
            nd_backend_appkit::quick_look::screen_rect(ns_window.as_deref()?, node.bounds?)
        };
        let items = items
            .into_iter()
            .map(|i| {
                let f = i.source.as_ref().and_then(frame);
                (i.path, f)
            })
            .collect();
        nd_backend_appkit::quick_look::show(items, index);
        true
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, items, index, cx);
        false
    }
}

/// Closes the preview panel [`quick_look`] opened.
pub fn close_quick_look() {
    #[cfg(target_os = "macos")]
    nd_backend_appkit::quick_look::close();
}

/// Whether the preview panel is open.
pub fn quick_look_open() -> bool {
    #[cfg(target_os = "macos")]
    return nd_backend_appkit::quick_look::is_open();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Opens `path` in its default app.
#[nd_macros::unavailable(web)]
pub fn open_path(path: impl AsRef<Path>) -> Result<()> {
    system().shell().open_path(path)
}

/// Shows `path` selected in Finder or the file manager.
#[nd_macros::unavailable(web)]
pub fn reveal_path(path: impl AsRef<Path>) -> Result<()> {
    system().shell().reveal_path(path)
}

/// The app's data, config, cache and logs directories, named after its package.
pub fn app_dirs() -> AppDirs {
    AppDirs(app_identity().name.clone())
}

pub struct AppDirs(String);

impl AppDirs {
    pub fn data(&self) -> std::path::PathBuf {
        dirs::data_dir(&self.0)
    }

    pub fn config(&self) -> std::path::PathBuf {
        dirs::config_dir(&self.0)
    }

    pub fn cache(&self) -> std::path::PathBuf {
        dirs::cache_dir(&self.0)
    }

    pub fn logs(&self) -> std::path::PathBuf {
        dirs::logs_dir(&self.0)
    }

    /// [`AppDirs::data`], created if missing.
    #[nd_macros::unavailable(web)]
    pub fn ensure_data(&self) -> std::io::Result<std::path::PathBuf> {
        dirs::ensure_data_dir(&self.0)
    }

    /// [`AppDirs::cache`], created if missing.
    #[nd_macros::unavailable(web)]
    pub fn ensure_cache(&self) -> std::io::Result<std::path::PathBuf> {
        dirs::ensure_cache_dir(&self.0)
    }
}

/// Names the app before anything asks for the native system.
pub(crate) fn identify(manifest: &crate::Manifest) {
    set_app_identity(AppIdentity {
        id: manifest.id.map_or_else(|| format!("dev.nd.{}", manifest.name), str::to_owned),
        name: manifest.name.to_owned(),
        display_name: manifest.display_name.unwrap_or(manifest.name).to_owned(),
    });
}

/// Connects the running host: jobs for [`spawn`] and [`on_event`], and the opens only a
/// command line carries.
pub(crate) fn connect(send: impl Fn(Job) + Send + Sync + 'static) {
    let _ = JOBS.set(Box::new(send));
    for job in std::mem::take(&mut *EARLY.lock().expect("early jobs")) {
        post(job);
    }
    let system = system();
    // macOS delivers opens as Apple events; elsewhere they arrive on the command line.
    if !cfg!(target_os = "macos") {
        system.open_from_args(std::env::args_os().skip(1));
    }
}

/// Reports file drops from the window host with the window they landed on.
pub(crate) fn file_dropped(window: WindowId, paths: Vec<std::path::PathBuf>, at: (f32, f32)) {
    system().emit(SystemEvent::FileDrop { window, paths, position: Some(at) });
}

/// The system's small on-device text model, for short jobs such as naming or sorting a few
/// items: Apple's (Foundation Models) on macOS 26 and later with Apple Intelligence on and its
/// model downloaded. No other platform has one yet. Nothing sent to it leaves the machine.
pub mod text_model {
    use std::future::Future;

    /// Whether [`respond`] can answer now. Check it each time: the model can finish
    /// downloading, or Apple Intelligence be turned off, while the app runs.
    pub fn available() -> bool {
        #[cfg(target_os = "macos")]
        return nd_backend_appkit::text_model::available();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// The model's answer to `prompt` in a fresh session told `instructions`, or why there is
    /// none. Run it with [`super::spawn`]; an answer takes seconds.
    pub fn respond(instructions: &str, prompt: &str) -> impl Future<Output = Result<String, String>> + Send + 'static {
        let (tx, rx) = futures_channel::oneshot::channel();
        #[cfg(target_os = "macos")]
        nd_backend_appkit::text_model::respond(
            instructions,
            prompt,
            Box::new(move |answer| {
                let _ = tx.send(answer);
            }),
        );
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (instructions, prompt);
            let _ = tx.send(Err("this platform has no on-device text model".to_owned()));
        }
        async move { rx.await.unwrap_or_else(|_| Err("the model never answered".to_owned())) }
    }
}

/// A window's own alerts and file pickers, as futures: a sheet on the window on macOS, the
/// platform's dialog parented to it elsewhere, drawn sheets on the web. One per window at a
/// time, as the platforms allow.
pub mod window {
    use std::future::Future;
    use std::path::PathBuf;

    use futures_channel::oneshot;
    use nd_components::{Alert, AlertResponse, OpenDialog, SaveDialog};
    use nd_core::WindowId;
    use nd_ui::App;

    type Callback<T> = Box<dyn FnOnce(T, &mut App)>;

    /// A callback for the chrome services and the future it resolves; `cancelled` when the
    /// service drops the callback unanswered.
    fn bridge<T: Send + 'static>(cancelled: T) -> (Callback<T>, impl Future<Output = T> + Send + 'static) {
        let (tx, rx) = oneshot::channel();
        let done: Callback<T> = Box::new(move |value, _app| {
            let _ = tx.send(value);
        });
        (done, async move { rx.await.unwrap_or(cancelled) })
    }

    pub fn alert(cx: &mut App, window: WindowId, alert: Alert) -> impl Future<Output = AlertResponse> + Send + 'static {
        let (done, answer) = bridge(AlertResponse::Dismissed);
        nd_components::services::alert(cx, window, alert, done);
        answer
    }

    pub fn open(
        cx: &mut App,
        window: WindowId,
        dialog: OpenDialog,
    ) -> impl Future<Output = Option<Vec<PathBuf>>> + Send + 'static {
        let (done, answer) = bridge(None);
        nd_components::services::open_dialog(cx, window, dialog, done);
        answer
    }

    pub fn save(
        cx: &mut App,
        window: WindowId,
        dialog: SaveDialog,
    ) -> impl Future<Output = Option<PathBuf>> + Send + 'static {
        let (done, answer) = bridge(None);
        nd_components::services::save_dialog(cx, window, dialog, done);
        answer
    }
}

/// The drawn chrome's file pickers: GPUI has none of its own, so they are the platform's (the
/// portal on Linux, `IFileDialog` on Windows) through [`Dialogs`], and the rest is the chrome's.
#[cfg(all(not(target_arch = "wasm32"), any(not(target_os = "macos"), feature = "gpui")))]
pub(crate) struct PlatformFileDialogs(pub Rc<dyn nd_components::services::ChromeServices>);

#[cfg(all(not(target_arch = "wasm32"), any(not(target_os = "macos"), feature = "gpui")))]
impl nd_components::services::ChromeServices for PlatformFileDialogs {
    fn set_menus(&self, cx: &mut App, menus: Vec<nd_components::Menu>) {
        self.0.set_menus(cx, menus);
    }

    fn show_context_menu(
        &self,
        cx: &mut App,
        window: nd_core::WindowId,
        node: nd_core::NodeId,
        x: f32,
        y: f32,
        menu: nd_components::ContextMenu,
    ) {
        self.0.show_context_menu(cx, window, node, x, y, menu);
    }

    fn emoji_picker(
        &self,
        cx: &mut App,
        window: nd_core::WindowId,
        picker: nd_components::EmojiPicker,
        done: nd_components::emoji::EmojiCallback,
    ) {
        self.0.emoji_picker(cx, window, picker, done);
    }

    fn dismiss_menus(&self, cx: &mut App, window: nd_core::WindowId) {
        self.0.dismiss_menus(cx, window);
    }

    fn alert(
        &self,
        cx: &mut App,
        window: nd_core::WindowId,
        alert: nd_components::Alert,
        done: nd_components::services::AlertCallback,
    ) {
        self.0.alert(cx, window, alert, done);
    }

    fn about(&self, cx: &mut App, window: Option<nd_core::WindowId>, about: nd_components::AboutPanel) {
        self.0.about(cx, window, about);
    }

    fn open_dialog(
        &self,
        _cx: &mut App,
        _window: nd_core::WindowId,
        dialog: nd_components::OpenDialog,
        done: nd_components::services::OpenCallback,
    ) {
        let mut options = if dialog.directories && !dialog.files { OpenOptions::folder() } else { OpenOptions::file() };
        options.title = dialog.title.map(|t| t.to_string());
        options.directory = dialog.directory;
        options.multiple = dialog.multiple;
        if !dialog.extensions.is_empty() {
            let extensions: Vec<&str> = dialog.extensions.iter().map(|e| e.as_ref()).collect();
            options = options.filter("Files", &extensions);
        }
        spawn(system().dialogs().open(options), move |picked, cx| {
            done(picked.unwrap_or_else(|e| dialog_failed("open", e)), cx)
        });
    }

    fn save_dialog(
        &self,
        _cx: &mut App,
        _window: nd_core::WindowId,
        dialog: nd_components::SaveDialog,
        done: nd_components::services::SaveCallback,
    ) {
        let mut options = SaveOptions::new();
        options.title = dialog.title.map(|t| t.to_string());
        options.directory = dialog.directory;
        options.file_name = dialog.file_name.map(|n| n.to_string());
        if !dialog.extensions.is_empty() {
            let extensions: Vec<&str> = dialog.extensions.iter().map(|e| e.as_ref()).collect();
            options = options.filter("Files", &extensions);
        }
        spawn(system().dialogs().save(options), move |picked, cx| {
            done(picked.unwrap_or_else(|e| dialog_failed("save", e)), cx)
        });
    }
}

/// A picker that could not show answers as a cancel; the reason goes to stderr.
#[cfg(all(not(target_arch = "wasm32"), any(not(target_os = "macos"), feature = "gpui")))]
fn dialog_failed<T>(which: &str, error: Error) -> Option<T> {
    eprintln!("nd: the {which} dialog failed: {error}");
    None
}
