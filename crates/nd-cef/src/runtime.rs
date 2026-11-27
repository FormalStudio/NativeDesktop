//! Chromium's lifetime in the app: subprocesses, initializing on the app's main loop, request
//! contexts per profile. What differs per OS (finding the runtime, the settings that point at
//! it, the message pump) is in `platform`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use cef::*;
use nd_webview::{Engine, EngineFactory, EngineView, Page, Profile};

use crate::platform;

/// Carries the app's registered schemes to subprocesses, which must register the same set.
pub(crate) const SCHEMES_SWITCH: &str = "nd-schemes";

/// Work that waits for a named context to initialize.
type Waiter = Box<dyn FnOnce()>;

thread_local! {
    static APP_NAME: RefCell<String> = RefCell::default();
    static STARTED: Cell<Option<bool>> = const { Cell::new(None) };
    static CONTEXTS: RefCell<HashMap<Profile, RequestContext>> = RefCell::default();
    /// Private sessions' in-memory contexts, by session id, until the session ends.
    static PRIVATE: RefCell<HashMap<u64, RequestContext>> = RefCell::default();
    /// Named contexts Chromium has not initialized yet, with what waits for each.
    static PENDING: RefCell<HashMap<String, Vec<Waiter>>> = RefCell::default();
    /// Kept alive for as long as Chromium runs.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub(crate) fn register(app_name: &str) {
    if let Some(code) = subprocess_from_args() {
        std::process::exit(code);
    }
    crate::pipe::reserve();
    APP_NAME.with(|n| *n.borrow_mut() = app_name.to_owned());
    #[cfg(target_os = "linux")]
    if nd_webview::default_cef_style() == nd_webview::CefStyle::Chrome {
        nd_backend_gpui::prefer_x11();
    }
    nd_webview::register_engine(Engine::Cef, Factory);
    crate::extensions::register();
    // No OS engine embeds in a GPUI window on Linux: Chromium is the system engine there.
    #[cfg(target_os = "linux")]
    nd_webview::register_engine(Engine::System, Factory);
}

/// A dev run is its own helper: Chromium launches the app's executable with `--type=...`. Only
/// a process this same executable started is one, since another app can hand the app any
/// argument, a link that reads `--type=renderer` included. A packaged macOS app's helpers are
/// `nd-cef-helper` and never come through here.
fn subprocess_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    is_helper(&args, started_by_this_executable).then(run_helper)
}

fn is_helper(args: &[String], started_by_this_executable: impl FnOnce() -> bool) -> bool {
    args.iter().skip(1).any(|a| a.starts_with("--type=")) && started_by_this_executable()
}

fn started_by_this_executable() -> bool {
    let ours = std::env::current_exe().and_then(std::fs::canonicalize);
    match (parent_executable(), ours) {
        (Some(parent), Ok(ours)) => parent == ours,
        _ => false,
    }
}

/// Read through `/proc`, which still names a binary replaced on disk since it started, with
/// ` (deleted)` after it: an install over a running app must not stop its new subprocesses.
#[cfg(target_os = "linux")]
fn parent_executable() -> Option<PathBuf> {
    let parent = std::fs::read_link(format!("/proc/{}/exe", std::os::unix::process::parent_id())).ok()?;
    let parent = parent.to_str()?;
    Some(PathBuf::from(parent.strip_suffix(" (deleted)").unwrap_or(parent)))
}

#[cfg(target_os = "macos")]
fn parent_executable() -> Option<PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` holds the `PROC_PIDPATHINFO_MAXSIZE` bytes proc_pidpath may write.
    let n = unsafe {
        libc::proc_pidpath(std::os::unix::process::parent_id() as i32, buf.as_mut_ptr().cast(), buf.len() as u32)
    };
    buf.truncate(usize::try_from(n).ok().filter(|&n| n > 0)?);
    std::fs::canonicalize(std::str::from_utf8(&buf).ok()?).ok()
}

// shortcut: the Windows parent check has never run, run parity in the Windows guest when that lane exists.
#[cfg(target_os = "windows")]
fn parent_executable() -> Option<PathBuf> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    let me = std::process::id();
    // SAFETY: plain Win32 calls; every handle opened here is closed before returning.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut parent = None;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32ProcessID == me {
                parent = Some(entry.th32ParentProcessID);
                break;
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, parent?).ok()?;
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        let named =
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        named.ok()?;
        std::fs::canonicalize(String::from_utf16_lossy(&buf[..len as usize])).ok()
    }
}

/// Whether Chromium in a process of `process_type` (empty for the browser) sees the command line
/// the process started with. The browser's comes from whatever launched the app, a link another
/// app handed over included, and a `--` argument there would be a Chromium switch (a debugging
/// port, web security off), so only debug builds pass it on. Helpers get theirs from Chromium.
pub(crate) fn keeps_app_args(process_type: &str, debug: bool) -> bool {
    debug || !process_type.is_empty()
}

pub(crate) fn run_helper() -> i32 {
    if let Err(error) = platform::load() {
        eprintln!("nd-cef: {error}");
        return 1;
    }
    let args = cef::args::Args::new();
    let mut app = crate::client::app(schemes_from_args());
    execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut())
}

fn schemes_from_args() -> Vec<String> {
    let prefix = format!("--{SCHEMES_SWITCH}=");
    std::env::args()
        .find_map(|a| a.strip_prefix(&prefix).map(str::to_owned))
        .map(|v| v.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Starts Chromium on first use. `Err` says why it cannot run.
pub(crate) fn start() -> Result<(), String> {
    if let Some(ok) = STARTED.with(Cell::get) {
        return if ok { Ok(()) } else { Err("Chromium failed to start; see the log".into()) };
    }
    STARTED.with(|s| s.set(Some(false)));
    platform::load()?;
    platform::pump::prepare();
    let root = root_cache();
    forget_windows(&root.join("Default"));
    quiet_profile(&root.join("Default"));
    quiet_toasts(&root);
    crate::native_messaging::link_hosts(&root);
    let s = |p: &std::path::Path| CefString::from(p.to_string_lossy().as_ref());
    let settings = Settings {
        no_sandbox: 1,
        external_message_pump: 1,
        windowless_rendering_enabled: 1,
        multi_threaded_message_loop: 0,
        root_cache_path: s(&root),
        cache_path: s(&root.join("Default")),
        persist_session_cookies: 1,
        log_severity: LogSeverity::WARNING,
        background_color: 0xffff_ffff,
        ..platform::settings()?
    };
    let args = cef::args::Args::new();
    let mut app = crate::client::app(nd_webview::schemes());
    let ok =
        keep_signals(|| initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()));
    if ok != 1 {
        return Err("CefInitialize failed (another instance holding the profile, or a broken runtime)".into());
    }
    APP.with(|a| *a.borrow_mut() = Some(app));
    STARTED.with(|s| s.set(Some(true)));
    crate::pipe::start();
    platform::pump::start();
    crate::scheme::register_global();
    crate::origin::install();
    crate::extensions::started();
    Ok(())
}

/// Chrome style installs its shutdown handlers for SIGTERM, SIGINT and SIGHUP while it
/// initializes, and their exit request never reaches the app, so the process would outlive a
/// SIGTERM. The dispositions the app had (its own handler, or the default) go back afterwards.
#[cfg(unix)]
fn keep_signals<R>(f: impl FnOnce() -> R) -> R {
    const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];
    // SAFETY: a zeroed sigaction is a valid out value; each slot is filled before it is read.
    let mut saved: [libc::sigaction; 3] = unsafe { std::mem::zeroed() };
    for (signal, old) in SIGNALS.iter().zip(&mut saved) {
        // SAFETY: reads the current disposition into `old`.
        unsafe { libc::sigaction(*signal, std::ptr::null(), old) };
    }
    let result = f();
    for (signal, old) in SIGNALS.iter().zip(&saved) {
        // SAFETY: `old` came from sigaction above.
        unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
    }
    result
}

#[cfg(not(unix))]
fn keep_signals<R>(f: impl FnOnce() -> R) -> R {
    f()
}

pub(crate) fn started() -> bool {
    STARTED.with(Cell::get) == Some(true)
}

pub(crate) fn app_name() -> String {
    APP_NAME.with(|n| n.borrow().clone())
}

/// Chrome records a Chrome-style page as a tab of a window of its own and, after a run that did
/// not shut down cleanly, reopens those windows on the next start, outside the app's. Nothing
/// of nd reads that record, so it goes before the profile loads.
fn forget_windows(profile: &std::path::Path) {
    match std::fs::remove_dir_all(profile.join("Sessions")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => tracing::debug!("nd-cef: Sessions: {e}"),
        _ => {}
    }
}

pub(crate) fn root_cache() -> PathBuf {
    if let Some(dir) = std::env::var_os("ND_CEF_CACHE") {
        return PathBuf::from(dir);
    }
    let name = app_name();
    let name = if name.is_empty() { "nd-app".to_owned() } else { name };
    let root = nd_core::paths::app_data_dir(&name).join("cef");
    let _ = std::fs::create_dir_all(&root);
    // Chromium resolves symlinks in the root (/var is /private/var on macOS) but not in a cache
    // path, then finds the cache outside the root and keeps that profile in memory.
    resolve(&root).unwrap_or(root)
}

/// `path` with `..` and symlinks resolved. On Windows without the `\\?\` prefix `canonicalize`
/// adds there: Chromium fails to lock its databases under such a root and interrupts downloads
/// to such a path.
pub(crate) fn resolve(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    return std::path::absolute(path);
    #[cfg(not(windows))]
    return std::fs::canonicalize(path);
}

/// The request context a profile's pages share: the global one for `Default`, an in-memory one
/// per private session, and a persistent one per name under the root.
pub(crate) fn context(profile: &Profile) -> Option<RequestContext> {
    match profile {
        Profile::Default => request_context_get_global_context(),
        Profile::Private(session) => PRIVATE.with(|p| {
            if let Some(ctx) = p.borrow().get(&session.id()) {
                return Some(ctx.clone());
            }
            // No cache path: Chromium keeps the context's cookies and storage in memory.
            let ctx = request_context_create_context(Some(&RequestContextSettings::default()), None)?;
            crate::scheme::register_on(&ctx);
            p.borrow_mut().insert(session.id(), ctx.clone());
            let id = session.id();
            session.on_end(move || {
                PRIVATE.with(|p| p.borrow_mut().remove(&id));
            });
            Some(ctx)
        }),
        Profile::Named(name) => CONTEXTS.with(|c| {
            if let Some(ctx) = c.borrow().get(profile) {
                return Some(ctx.clone());
            }
            let safe: String =
                name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
            let path = root_cache().join(format!("profile-{safe}"));
            forget_windows(&path);
            quiet_profile(&path);
            let settings = RequestContextSettings {
                cache_path: CefString::from(path.to_string_lossy().as_ref()),
                persist_session_cookies: 1,
                ..RequestContextSettings::default()
            };
            PENDING.with(|p| p.borrow_mut().insert(name.clone(), Vec::new()));
            let mut handler = ContextReady::new(name.clone());
            let ctx = request_context_create_context(Some(&settings), Some(&mut handler))?;
            crate::scheme::register_on(&ctx);
            c.borrow_mut().insert(profile.clone(), ctx.clone());
            Some(ctx)
        }),
    }
}

/// Browser process switches for Chrome style, harmless to off-screen pages: no first-run or
/// default-browser prompts, no crash-restore bubble, and none of the Chrome features whose UI
/// lives in the hidden toolbar.
pub(crate) fn chrome_switches(line: &mut CommandLine) {
    for switch in ["no-first-run", "no-default-browser-check", "hide-crash-restore-bubble"] {
        line.append_switch(Some(&CefString::from(switch)));
    }
    // Printing goes to the OS dialog: the print panel on macOS, the portal's on Linux
    // (`linux/print.rs`). Chromium's print preview is browser UI.
    line.append_switch(Some(&CefString::from("disable-print-preview")));
    // Glic's actor UI looks up every attached WebContents as a tab, and a Chrome-style page's
    // is attached before it is one: Chromium crashes in `TabInterface::GetFromContents`.
    let mut features =
        "MediaRouter,OptimizationHints,AutofillServerCommunication,Translate,DownloadBubble,Glic,GlicActor,GlicActorUi"
            .to_owned();
    // The print service renders jobs for a CUPS printer by name, and the portal's is none: the
    // job has to stay in the browser process, where the print handler gets its PDF.
    if cfg!(target_os = "linux") {
        features.push_str(",EnableOopPrintDrivers");
    }
    line.append_switch_with_value(
        Some(&CefString::from("disable-features")),
        Some(&CefString::from(features.as_str())),
    );
    // A drive reads where things are in a page over DevTools, then clicks them with the real
    // pointer; nothing opens the port unless it names one.
    if let Some(port) = std::env::var("ND_CEF_DEBUG_PORT").ok().filter(|p| p.parse::<u16>().is_ok()) {
        line.append_switch_with_value(
            Some(&CefString::from("remote-debugging-port")),
            Some(&CefString::from(port.as_str())),
        );
    }
}

/// The preferences behind Chrome's bubbles (the download bubble, save password, autofill save,
/// translate), which Chrome style anchors to a toolbar nobody sees.
const QUIET: [&str; 6] = [
    "download_bubble.partial_view_enabled",
    "credentials_enable_service",
    "credentials_enable_autosignin",
    "autofill.profile_enabled",
    "autofill.credit_card_enabled",
    "translate.enabled",
];

/// Turns the bubbles' preferences off in a profile's Preferences before Chromium loads it. The
/// global context refuses them through `set_preference` (it returns false with no error), so a
/// persistent profile gets them on disk.
fn quiet_profile(profile: &std::path::Path) {
    let prefs: Vec<_> = QUIET.iter().map(|name| (*name, serde_json::Value::Bool(false))).collect();
    write_prefs(&profile.join("Preferences"), &prefs);
}

/// Chrome anchors its toasts to the hidden toolbar's bottom edge, the page's top, so they would
/// hang half above the page. Its "actionable only" alert level (`toasts::ToastAlertLevel`) drops
/// every toast without a button or menu before it is built; the copies among them reach the app
/// as [`nd_webview::ChromeToast`]. The level lives in local state, which refuses
/// `set_preference` as the global context does.
fn quiet_toasts(root: &std::path::Path) {
    const ACTIONABLE: i32 = 1;
    write_prefs(&root.join("Local State"), &[("settings.toast.alert_level", ACTIONABLE.into())]);
}

/// Sets dotted preference `names` in the JSON file Chromium keeps them in. A file Chromium
/// could not read either is left alone.
fn write_prefs(path: &std::path::Path, names: &[(&str, serde_json::Value)]) {
    let mut prefs = match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(prefs) if prefs.is_object() => prefs,
            _ => return,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return tracing::debug!("nd-cef: {}: {e}", path.display()),
    };
    let mut changed = false;
    for (name, value) in names {
        let mut at = &mut prefs;
        let mut keys = name.split('.').peekable();
        while let Some(key) = keys.next() {
            let Some(object) = at.as_object_mut() else { break };
            if keys.peek().is_none() {
                if object.get(key) != Some(value) {
                    object.insert(key.to_owned(), value.clone());
                    changed = true;
                }
                break;
            }
            at = object.entry(key).or_insert_with(|| serde_json::json!({}));
        }
    }
    let (Some(dir), true) = (path.parent(), changed) else { return };
    let staged = path.with_extension("nd");
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&staged, prefs.to_string()))
        .and_then(|()| std::fs::rename(&staged, path));
    if let Err(e) = written {
        tracing::debug!("nd-cef: {}: {e}", path.display());
    }
}

/// The same preferences on a context Chromium already loaded, for an in-memory one.
pub(crate) fn quiet_chrome(context: &RequestContext) {
    for name in QUIET {
        let Some(mut value) = value_create() else { return };
        value.set_bool(0);
        let name = CefString::from(name);
        if context.can_set_preference(Some(&name)) != 0 {
            let mut error = CefString::default();
            if context.set_preference(Some(&name), Some(&mut value), Some(&mut error)) == 0 {
                tracing::debug!("nd-cef: {name}: {error}");
            }
        }
    }
}

/// Runs `f` on the main thread after `delay`, through Chromium's task runner (so only once
/// Chromium has started).
pub(crate) fn later(delay: std::time::Duration, f: impl FnOnce() + 'static) {
    thread_local! {
        static DUE: RefCell<HashMap<u64, Box<dyn FnOnce()>>> = RefCell::default();
        static NEXT: Cell<u64> = const { Cell::new(0) };
    }
    wrap_task! {
        struct Due {
            id: u64,
        }

        impl Task {
            fn execute(&self) {
                if let Some(f) = DUE.with(|d| d.borrow_mut().remove(&self.id)) {
                    f();
                }
            }
        }
    }
    let id = NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    DUE.with(|d| d.borrow_mut().insert(id, Box::new(f)));
    let ms = i64::try_from(delay.as_millis()).unwrap_or(i64::MAX);
    if post_delayed_task(ThreadId::UI, Some(&mut Due::new(id)), ms) == 0 {
        DUE.with(|d| d.borrow_mut().remove(&id));
    }
}

struct Factory;

impl EngineFactory for Factory {
    fn create(&self, page: Page) -> Result<Rc<dyn EngineView>, String> {
        start()?;
        crate::page::CefPage::create(page)
    }
}

/// Converts what CEF hands out as `CefStringUserfree` into a Rust string.
pub(crate) fn text(s: &CefStringUserfree) -> String {
    CefString::from(s).to_string()
}

/// Whether `profile`'s context, made by [`context`], can take a browser now. A context with a
/// cache path initializes after `CreateContext` returns, and Chromium refuses a browser for it
/// until then (`CefRequestContextImpl::VerifyBrowserContext`).
pub(crate) fn ready(profile: &Profile) -> bool {
    match profile {
        Profile::Named(name) => PENDING.with(|p| !p.borrow().contains_key(name)),
        _ => true,
    }
}

/// Runs `f` once `profile`'s context is initialized, at once when it already is.
pub(crate) fn when_ready(profile: &Profile, f: impl FnOnce() + 'static) {
    let mut f = Some(f);
    if let Profile::Named(name) = profile {
        PENDING.with(|p| {
            if let Some(waiting) = p.borrow_mut().get_mut(name) {
                waiting.extend(f.take().map(|f| Box::new(f) as Waiter));
            }
        });
    }
    if let Some(f) = f {
        f();
    }
}

wrap_request_context_handler! {
    struct ContextReady {
        name: String,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _context: Option<&mut RequestContext>) {
            let waiting = PENDING.with(|p| p.borrow_mut().remove(&self.name)).unwrap_or_default();
            for f in waiting {
                f();
            }
        }
    }
}

/// Writes every profile's cookies to disk, running Chromium's loop until each store says it is
/// done or `limit` passes. Chromium commits cookies on a 30 s timer and otherwise only when its
/// profiles are torn down, which a shutdown cut short under load never reaches: a cookie set
/// moments before quitting was gone at the next launch.
pub(crate) fn flush_cookies(limit: std::time::Duration) {
    let pending = Pending::default();
    let named: Vec<RequestContext> = CONTEXTS.with(|c| c.borrow().values().cloned().collect());
    for context in request_context_get_global_context().into_iter().chain(named) {
        let Some(manager) = context.cookie_manager(None) else { continue };
        pending.0.set(pending.0.get() + 1);
        let mut done = CookiesFlushed::new(pending.clone());
        if manager.flush_store(Some(&mut done)) == 0 {
            pending.0.set(pending.0.get() - 1);
        }
    }
    let deadline = std::time::Instant::now() + limit;
    while pending.0.get() > 0 && std::time::Instant::now() < deadline {
        do_message_loop_work();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Cookie stores still writing, shared with each store's completion callback (UI thread).
#[derive(Clone, Default)]
struct Pending(Rc<Cell<usize>>);

wrap_completion_callback! {
    struct CookiesFlushed {
        pending: Pending,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            let left = self.pending.0.get().saturating_sub(1);
            self.pending.0.set(left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_helper, keeps_app_args};

    #[test]
    fn a_type_switch_makes_a_helper_only_when_this_executable_started_the_process() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_helper(&args(&["lynk", "--type=renderer"]), || true));
        assert!(!is_helper(&args(&["lynk", "--type=renderer"]), || false));
        assert!(!is_helper(&args(&["lynk", "https://a.test/"]), || true));
        assert!(!is_helper(&args(&["--type=renderer"]), || true));
    }

    #[test]
    fn only_a_debug_browser_or_a_helper_passes_its_command_line_to_chromium() {
        assert!(!keeps_app_args("", false));
        assert!(keeps_app_args("", true));
        assert!(keeps_app_args("renderer", false));
    }
}
