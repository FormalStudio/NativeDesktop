//! `gpui::Platform` on Android, and the event loop `Platform::run` drives on android-activity's
//! native thread.
//!
//! The loop blocks on the thread's looper, which wakes for lifecycle commands, input, queued
//! main-thread tasks, IME edits and the vsync a wanted frame asked for. GPUI's
//! `on_finish_launching` runs once the first window exists, so the app's `open_window` finds it.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use android_activity::{
    AndroidApp, InputStatus, MainEvent, PollEvent,
    input::{InputEvent, KeyAction, KeyMapChar},
};
use anyhow::anyhow;
use futures::channel::oneshot;
use gpui::{
    Action, ActivityGuard, AnyWindowHandle, AppLifecyclePhase, BackgroundExecutor, ClipboardItem, CursorStyle,
    DummyKeyboardMapper, ForegroundExecutor, GestureTuning, Keymap, Menu, MenuItem, OperatingSystem, PathPromptOptions,
    Platform, PlatformDisplay, PlatformGestures, PlatformInfo, PlatformKeyboardLayout, PlatformKeyboardMapper,
    PlatformTarget, PlatformTextSystem, PlatformWindow, Result, ScrollPhysics, Task, ThermalState, WindowAppearance,
    WindowParams, size,
};
use gpui_wgpu::CosmicTextSystem;

use crate::{
    CallbackSlot, dispatcher::AndroidDispatcher, display::AndroidDisplay, frame_source, java,
    keyboard::AndroidKeyboardLayout, window::WindowState,
};

/// What `/system/fonts` holds on every Android release nd supports; a missing one is skipped.
const SYSTEM_FONTS: &[&str] = &[
    "Roboto-Regular.ttf",
    "Roboto-Bold.ttf",
    "Roboto-Italic.ttf",
    "Roboto-BoldItalic.ttf",
    "Roboto-Medium.ttf",
    "Roboto-Light.ttf",
    "RobotoFlex-Regular.ttf",
    "RobotoMono-Regular.ttf",
    "DroidSansMono.ttf",
    "NotoSans-Regular.ttf",
    "NotoSans-Bold.ttf",
    "NotoSansCJK-Regular.ttc",
    "NotoSansDevanagari-Regular.otf",
    "NotoSansArabic-Regular.ttf",
    "NotoSansHebrew-Regular.ttf",
    "NotoSansThai-Regular.ttf",
    "NotoColorEmojiFlags.ttf",
    "NotoSerif-Regular.ttf",
];

/// Whether a font file has a CBDT table. swash renders CBDT bitmap emoji but not the COLRv1
/// outlines Android 13 switched `NotoColorEmoji.ttf` to.
fn has_cbdt_table(data: &[u8]) -> bool {
    let Some(count) = data.get(4..6).map(|n| u16::from_be_bytes([n[0], n[1]]) as usize) else { return false };
    (0..count).any(|i| data.get(12 + i * 16..16 + i * 16) == Some(b"CBDT"))
}

fn text_system(app: &AndroidApp) -> Arc<CosmicTextSystem> {
    let text_system = Arc::new(CosmicTextSystem::new("Roboto"));
    let mut fonts: Vec<Cow<'static, [u8]>> = SYSTEM_FONTS
        .iter()
        .filter_map(|name| std::fs::read(Path::new("/system/fonts").join(name)).ok())
        .map(Cow::Owned)
        .collect();
    match std::fs::read("/system/fonts/NotoColorEmoji.ttf") {
        Ok(emoji) if has_cbdt_table(&emoji) => fonts.push(Cow::Owned(emoji)),
        // An app can ship a CBDT emoji font as an asset for newer releases.
        _ => match app
            .asset_manager()
            .open(c"fonts/NotoColorEmoji.ttf")
            .map(|mut asset| asset.buffer().map(<[u8]>::to_vec))
        {
            Some(Ok(emoji)) => fonts.push(Cow::Owned(emoji)),
            _ => log::info!("no CBDT emoji font: emoji fall back to monochrome glyphs"),
        },
    }
    if let Err(err) = text_system.add_fonts(fonts) {
        log::warn!("loading the system fonts: {err:#}");
    }
    text_system
}

fn appearance(app: &AndroidApp) -> WindowAppearance {
    match app.config().ui_mode_night() {
        ndk::configuration::UiModeNight::Yes => WindowAppearance::Dark,
        _ => WindowAppearance::Light,
    }
}

fn display(app: &AndroidApp, window_size: gpui::Size<gpui::DevicePixels>) -> AndroidDisplay {
    AndroidDisplay::new(window_size, app.config().density())
}

fn content_rect(app: &AndroidApp) -> (i32, i32, i32, i32) {
    let rect = app.content_rect();
    (rect.left, rect.top, rect.right, rect.bottom)
}

struct AndroidGestures;

impl PlatformGestures for AndroidGestures {
    fn tuning(&self) -> GestureTuning {
        // Logical pixels here are density-independent pixels, which `ScrollPhysics::android`
        // assumes. The rest of `ViewConfiguration` is close to GPUI's defaults.
        GestureTuning { scroll_physics: ScrollPhysics::android(), ..GestureTuning::default() }
    }
}

pub struct AndroidPlatform(Rc<PlatformState>);

struct PlatformState {
    app: AndroidApp,
    dispatcher: Arc<AndroidDispatcher>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<CosmicTextSystem>,
    window: RefCell<Option<Rc<WindowState>>>,
    window_handle: Cell<Option<AnyWindowHandle>>,
    /// Between `Start` and `Stop`: the window is on screen and may draw.
    visible: Cell<bool>,
    quitting: Cell<bool>,
    quit: CallbackSlot<Box<dyn FnMut() -> bool>>,
    lifecycle: CallbackSlot<Box<dyn FnMut(AppLifecyclePhase)>>,
    memory_warning: CallbackSlot<Box<dyn FnMut()>>,
    keyboard_layout_change: CallbackSlot<Box<dyn FnMut()>>,
}

/// Lifecycle commands seen during one `poll_events`, applied after it returns: android-activity
/// holds the Java thread until the callback returns, and GPUI's handlers can run long.
#[derive(Default)]
struct Pending {
    init_window: bool,
    geometry: bool,
    config: bool,
    focus: Option<bool>,
    lifecycle: Vec<AppLifecyclePhase>,
    low_memory: bool,
    redraw: bool,
}

impl AndroidPlatform {
    /// Must run on android-activity's native thread.
    pub fn new(app: AndroidApp) -> Self {
        let dispatcher = AndroidDispatcher::new();
        Self(Rc::new(PlatformState {
            background_executor: BackgroundExecutor::new(dispatcher.clone()),
            foreground_executor: ForegroundExecutor::new(dispatcher.clone()),
            dispatcher,
            text_system: text_system(&app),
            app,
            window: RefCell::default(),
            window_handle: Cell::new(None),
            visible: Cell::new(false),
            quitting: Cell::new(false),
            quit: CallbackSlot::default(),
            lifecycle: CallbackSlot::default(),
            memory_warning: CallbackSlot::default(),
            keyboard_layout_change: CallbackSlot::default(),
        }))
    }
}

impl PlatformState {
    fn window(&self) -> Option<Rc<WindowState>> {
        self.window.borrow().clone()
    }

    fn handle_main_event(&self, event: MainEvent<'_>, pending: &mut Pending) {
        match event {
            MainEvent::InitWindow { .. } => pending.init_window = true,
            // The surface goes when this callback returns, so it is released here.
            MainEvent::TerminateWindow { .. } => {
                if let Some(window) = self.window() {
                    window.term_window();
                }
            }
            MainEvent::WindowResized { .. }
            | MainEvent::ContentRectChanged { .. }
            | MainEvent::InsetsChanged { .. } => pending.geometry = true,
            MainEvent::RedrawNeeded { .. } => pending.redraw = true,
            MainEvent::ConfigChanged { .. } => pending.config = true,
            MainEvent::GainedFocus => pending.focus = Some(true),
            MainEvent::LostFocus => pending.focus = Some(false),
            MainEvent::Start => {
                self.visible.set(true);
                pending.lifecycle.push(AppLifecyclePhase::Foreground);
            }
            MainEvent::Resume { .. } => pending.lifecycle.push(AppLifecyclePhase::Active),
            MainEvent::Pause => pending.lifecycle.push(AppLifecyclePhase::Inactive),
            MainEvent::Stop => {
                self.visible.set(false);
                pending.lifecycle.push(AppLifecyclePhase::Background);
            }
            MainEvent::LowMemory => pending.low_memory = true,
            MainEvent::Destroy => self.quitting.set(true),
            _ => {}
        }
    }

    fn apply(&self, pending: Pending) {
        if pending.init_window
            && let Some(native_window) = self.app.native_window()
        {
            let display = display(&self.app, size(native_window.width().into(), native_window.height().into()));
            match self.window() {
                Some(window) => {
                    if let Err(err) = window.init_window(native_window, display) {
                        log::error!("attaching the new surface: {err:#}");
                    }
                }
                None => match WindowState::new(native_window, display, appearance(&self.app)) {
                    Ok(window) => *self.window.borrow_mut() = Some(window),
                    Err(err) => log::error!("creating the window: {err:#}"),
                },
            }
        }
        let window = self.window();
        if let Some(window) = &window {
            if pending.init_window || pending.geometry || pending.config {
                if let Some(size) = window.native_size() {
                    window.set_display(display(&self.app, size));
                }
                window.refresh_insets(content_rect(&self.app));
            }
            if pending.config {
                window.set_appearance(appearance(&self.app));
            }
            if let Some(focus) = pending.focus {
                window.set_active(focus);
            }
            if pending.redraw {
                frame_source::schedule_frame();
            }
        }
        if pending.config {
            self.keyboard_layout_change.with(|callback| callback());
        }
        for phase in pending.lifecycle {
            self.lifecycle.with(|callback| callback(phase));
        }
        if pending.low_memory {
            self.memory_warning.with(|callback| callback());
        }
    }

    fn handle_input(&self, window: &WindowState) {
        let mut events = match self.app.input_events_iter() {
            Ok(events) => events,
            Err(err) => {
                log::error!("reading input: {err:?}");
                return;
            }
        };
        while events.next(|event| {
            let handled = match event {
                InputEvent::MotionEvent(event) => window.handle_motion(event),
                InputEvent::KeyEvent(event) => {
                    let down = match event.action() {
                        KeyAction::Down => true,
                        KeyAction::Up => false,
                        _ => return InputStatus::Unhandled,
                    };
                    let key_code: u32 = event.key_code().into();
                    let meta_state = event.meta_state();
                    let unicode = match self
                        .app
                        .device_key_character_map(event.device_id())
                        .and_then(|map| map.get(event.key_code(), meta_state))
                    {
                        Ok(KeyMapChar::Unicode(c)) => c as u32,
                        _ => 0,
                    };
                    window.handle_key(key_code, meta_state.0, down, event.repeat_count() > 0, unicode)
                }
                _ => false,
            };
            if handled { InputStatus::Handled } else { InputStatus::Unhandled }
        }) {}
    }

    fn run(&self, on_finish_launching: Box<dyn FnOnce()>) {
        frame_source::install();
        let mut on_finish_launching = Some(on_finish_launching);
        while !self.quitting.get() {
            let can_draw = self.visible.get() && self.window().is_some_and(|window| window.has_surface());
            let timeout = frame_source::poll_timeout(self.dispatcher.next_delayed_due(), can_draw);
            let mut pending = Pending::default();
            self.app.poll_events(Some(timeout), |event| {
                if let PollEvent::Main(event) = event {
                    self.handle_main_event(event, &mut pending);
                }
            });
            self.apply(pending);
            self.dispatcher.release_due(Instant::now());
            self.dispatcher.flush_main_thread_tasks();

            let Some(window) = self.window() else { continue };
            if let Some(on_finish_launching) = on_finish_launching.take() {
                on_finish_launching();
                self.dispatcher.flush_main_thread_tasks();
                frame_source::schedule_frame();
            }
            self.handle_input(&window);
            window.drain_text_input();
            if java::take_insets_changed() {
                window.refresh_insets(content_rect(&self.app));
            }
            if self.visible.get() && window.has_surface() && frame_source::take_frame() {
                window.request_frame();
            }
        }
        if let Some(window) = self.window() {
            window.close();
        }
        self.quit.with(|callback| callback());
    }
}

impl Platform for AndroidPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo { os: OperatingSystem::Android, target: PlatformTarget::Native }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.0.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.0.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.0.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        self.0.run(on_finish_launching);
    }

    /// Finishes the activity; the loop ends with the `Destroy` that follows.
    fn quit(&self) {
        java::finish();
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {
        log::warn!("an Android app cannot restart itself");
    }

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.primary_display().into_iter().collect()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.0.window().map(|window| Rc::new(window.display()) as Rc<dyn PlatformDisplay>)
    }

    fn on_displays_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.0.window().filter(|window| window.is_active()).and_then(|_| self.0.window_handle.get())
    }

    fn open_window(&self, handle: AnyWindowHandle, _options: WindowParams) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let window = self.0.window().ok_or_else(|| anyhow!("the activity has no window yet"))?;
        let window = window.hand_out()?;
        self.0.window_handle.set(Some(handle));
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        appearance(&self.0.app)
    }

    fn open_url(&self, url: &str) {
        java::open_url(url);
    }

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("Android registers URL schemes in the app's manifest")))
    }

    fn prompt_for_paths(&self, _options: PathPromptOptions) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Err(anyhow!("no file picker on Android")));
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Err(anyhow!("no save dialog on Android")));
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &Path) {}

    fn open_with_system(&self, _path: &Path) {}

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.quit.set(callback);
    }

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}

    fn on_system_sleep(&self, _callback: Box<dyn FnMut()>) {}

    fn on_system_wake(&self, _callback: Box<dyn FnMut()>) {}

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        self.0.lifecycle.set(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        self.0.memory_warning.set(callback);
    }

    fn gestures(&self) -> Option<Rc<dyn PlatformGestures>> {
        Some(Rc::new(AndroidGestures))
    }

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Err(anyhow!("keeping the screen on is not wired up on Android")))
    }

    fn app_path(&self) -> Result<PathBuf> {
        Ok(std::env::current_exe()?)
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        Err(anyhow!("an Android app ships no auxiliary executable {name}"))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn hide_cursor_until_mouse_moves(&self) {}

    fn is_cursor_visible(&self) -> bool {
        false
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        java::clipboard_text().map(ClipboardItem::new_string)
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            java::set_clipboard_text(&text);
        }
    }

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("no credential store on Android")))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(AndroidKeyboardLayout(java::keyboard_locale().unwrap_or_else(|| "en-US".into())))
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.0.keyboard_layout_change.set(callback);
    }
}
