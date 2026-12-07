//! The activity's one window: the `ANativeWindow` android-activity hands over, the
//! `WgpuRenderer` drawing into it, and the touches, keys and insets reaching GPUI from it.
//!
//! Android takes the surface away whenever the app leaves the screen and hands a new one back
//! (`TerminateWindow`, `InitWindow`). The renderer outlives the surface: `term_window` only
//! unconfigures it, so the atlas and every texture id GPUI cached stay valid, and `init_window`
//! gives it the new surface.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use android_activity::input::{MotionAction, MotionEvent};
use anyhow::Context as _;
use futures::channel::oneshot;
use gpui::{
    Autocapitalize, Bounds, Capslock, Corners, DevicePixels, DispatchEventResult, Edges, GpuSpecs, KeyDownEvent,
    KeyUpEvent, Modifiers, ModifiersChangedEvent, Pixels, PlatformAtlas, PlatformDisplay, PlatformInput,
    PlatformInputHandler, PlatformWindow, Point, PromptButton, PromptLevel, RequestFrameOptions, Scene, Size,
    TextInputAction, TextInputConfiguration, TextInputStateChange, TouchEvent, TouchId, TouchPhase, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowInsets, WindowVisibility, point, px, size,
};
use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig, wgpu};
use ndk::native_window::NativeWindow;
use raw_window_handle::{
    AndroidDisplayHandle, AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle,
    RawDisplayHandle, WindowHandle,
};

use crate::{CallbackSlot, display::AndroidDisplay, frame_source, java, keyboard, text_input};

/// An `ANativeWindow` as the `Clone + Send + Sync` handle `WgpuRenderer` wants.
#[derive(Debug, Clone, Copy)]
struct RawWindow(NonNull<c_void>);

// SAFETY: only a pointer handed to wgpu, which owns the surface's thread rules; the native window
// stays acquired by `WindowState::native_window` while the surface lives.
unsafe impl Send for RawWindow {}
unsafe impl Sync for RawWindow {}

impl RawWindow {
    fn new(window: &NativeWindow) -> Self {
        Self(window.ptr().cast())
    }
}

impl HasWindowHandle for RawWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: see the `Send` impl.
        Ok(unsafe { WindowHandle::borrow_raw(AndroidNdkWindowHandle::new(self.0).into()) })
    }
}

impl HasDisplayHandle for RawWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: Android's display handle carries nothing.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Android(AndroidDisplayHandle::new())) })
    }
}

fn surface_config(window: &NativeWindow) -> WgpuSurfaceConfig {
    WgpuSurfaceConfig {
        size: size(DevicePixels(window.width()), DevicePixels(window.height())),
        transparent: false,
        // Fifo blocks in `get_current_texture` while Android tears the surface down, which
        // stalls the lifecycle callbacks waiting on this thread.
        preferred_present_mode: Some(wgpu::PresentMode::Mailbox),
    }
}

type SetFrameRate = unsafe extern "C" fn(*mut ndk_sys::ANativeWindow, f32, i8) -> i32;
type SetFrameRateWithChangeStrategy = unsafe extern "C" fn(*mut ndk_sys::ANativeWindow, f32, i8, i8) -> i32;

/// Looks up a libandroid symbol newer than the minimum API level. Linking it would keep the
/// library from loading on older devices before any of its code runs.
fn libandroid_symbol<T: Copy>(slot: &'static OnceLock<Option<T>>, name: &'static std::ffi::CStr) -> Option<T> {
    *slot.get_or_init(|| {
        // SAFETY: dlsym with a NUL-terminated name.
        let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        // SAFETY: `T` is the symbol's C signature.
        (!symbol.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&symbol) })
    })
}

/// Asks for the display's highest refresh rate (up to 120 Hz) where switching is seamless.
fn request_high_frame_rate(window: &NativeWindow) {
    static SET: OnceLock<Option<SetFrameRate>> = OnceLock::new();
    static SET_WITH_STRATEGY: OnceLock<Option<SetFrameRateWithChangeStrategy>> = OnceLock::new();
    const RATE: f32 = 120.;
    const COMPATIBILITY_DEFAULT: i8 = 0;
    const ONLY_IF_SEAMLESS: i8 = 0;
    let window = window.ptr().as_ptr();
    // SAFETY: plain query.
    let api_level = unsafe { ndk_sys::android_get_device_api_level() };
    // SAFETY: the window is acquired for the duration of the call.
    let status = unsafe {
        if api_level >= 31 {
            libandroid_symbol(&SET_WITH_STRATEGY, c"ANativeWindow_setFrameRateWithChangeStrategy")
                .map(|set| set(window, RATE, COMPATIBILITY_DEFAULT, ONLY_IF_SEAMLESS))
        } else if api_level >= 30 {
            libandroid_symbol(&SET, c"ANativeWindow_setFrameRate").map(|set| set(window, RATE, COMPATIBILITY_DEFAULT))
        } else {
            None
        }
    };
    if let Some(status) = status.filter(|status| *status != 0) {
        log::warn!("ANativeWindow_setFrameRate: {status}");
    }
}

/// `EditorInfo` constants for the IME's configuration.
mod ime {
    pub(super) const TYPE_CLASS_TEXT: i32 = 0x1;
    pub(super) const TYPE_TEXT_FLAG_CAP_CHARACTERS: i32 = 0x1000;
    pub(super) const TYPE_TEXT_FLAG_CAP_WORDS: i32 = 0x2000;
    pub(super) const TYPE_TEXT_FLAG_CAP_SENTENCES: i32 = 0x4000;
    pub(super) const TYPE_TEXT_FLAG_AUTO_CORRECT: i32 = 0x8000;
    pub(super) const TYPE_TEXT_FLAG_MULTI_LINE: i32 = 0x20000;
    pub(super) const TYPE_TEXT_FLAG_NO_SUGGESTIONS: i32 = 0x80000;
    pub(super) const IME_ACTION_UNSPECIFIED: i32 = 0;
    pub(super) const IME_ACTION_GO: i32 = 2;
    pub(super) const IME_ACTION_SEARCH: i32 = 3;
    pub(super) const IME_ACTION_SEND: i32 = 4;
    pub(super) const IME_ACTION_NEXT: i32 = 5;
    pub(super) const IME_ACTION_DONE: i32 = 6;
    pub(super) const IME_ACTION_PREVIOUS: i32 = 7;
    pub(super) const IME_FLAG_NO_ENTER_ACTION: i32 = 0x40000000;
    pub(super) const IME_FLAG_NO_EXTRACT_UI: i32 = 0x10000000;
}

/// `(inputType, imeOptions)` for a text input configuration.
fn editor_info(configuration: &TextInputConfiguration) -> (i32, i32) {
    use ime::*;
    let mut input_type = TYPE_CLASS_TEXT;
    input_type |= match configuration.autocapitalize {
        Autocapitalize::None => 0,
        Autocapitalize::Words => TYPE_TEXT_FLAG_CAP_WORDS,
        Autocapitalize::Sentences => TYPE_TEXT_FLAG_CAP_SENTENCES,
        Autocapitalize::Characters => TYPE_TEXT_FLAG_CAP_CHARACTERS,
    };
    if configuration.autocorrect {
        input_type |= TYPE_TEXT_FLAG_AUTO_CORRECT;
    }
    if !configuration.suggestions {
        input_type |= TYPE_TEXT_FLAG_NO_SUGGESTIONS;
    }
    let action = match configuration.input_action {
        TextInputAction::Unspecified => IME_ACTION_UNSPECIFIED,
        TextInputAction::Enter => {
            input_type |= TYPE_TEXT_FLAG_MULTI_LINE;
            IME_FLAG_NO_ENTER_ACTION
        }
        TextInputAction::Done => IME_ACTION_DONE,
        TextInputAction::Go => IME_ACTION_GO,
        TextInputAction::Next => IME_ACTION_NEXT,
        TextInputAction::Previous => IME_ACTION_PREVIOUS,
        TextInputAction::Search => IME_ACTION_SEARCH,
        TextInputAction::Send => IME_ACTION_SEND,
    };
    (input_type, action | IME_FLAG_NO_EXTRACT_UI)
}

pub(crate) struct WindowState {
    gpu_context: GpuContext,
    renderer: RefCell<WgpuRenderer>,
    atlas: Arc<dyn PlatformAtlas>,
    /// `None` between `TerminateWindow` and the next `InitWindow`.
    native_window: RefCell<Option<NativeWindow>>,
    /// The `ANativeWindow` the renderer's surface was made from. Vulkan allows one surface per
    /// native window, and Android sometimes hands a recreated surface view the same one back.
    surface_window: Cell<usize>,
    display: Cell<AndroidDisplay>,
    appearance: Cell<WindowAppearance>,
    active: Cell<bool>,
    /// A new surface starts with an empty swapchain, and GPUI only repaints what it thinks is
    /// dirty, so the first frame on it repaints everything.
    force_render: Cell<bool>,
    insets: RefCell<WindowInsets>,
    mouse_position: Cell<Point<Pixels>>,
    modifiers: Cell<Modifiers>,
    capslock: Cell<Capslock>,
    /// Android reuses pointer ids; GPUI's touch ids must not repeat.
    touches: RefCell<HashMap<i32, TouchId>>,
    next_touch: Cell<u64>,
    text_input: RefCell<TextInputConfiguration>,
    keyboard_shown: Cell<bool>,
    back_enabled: Cell<bool>,
    /// The Back press in flight went to GPUI on its way down, so its release does too.
    back_down_consumed: Cell<bool>,
    handed_out: Cell<bool>,

    input_handler: CallbackSlot<PlatformInputHandler>,
    request_frame: CallbackSlot<Box<dyn FnMut(RequestFrameOptions)>>,
    input: CallbackSlot<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    active_status: CallbackSlot<Box<dyn FnMut(bool)>>,
    visibility: CallbackSlot<Box<dyn FnMut(WindowVisibility)>>,
    resize: CallbackSlot<Box<dyn FnMut(Size<Pixels>, f32)>>,
    appearance_changed: CallbackSlot<Box<dyn FnMut()>>,
    insets_changed: CallbackSlot<Box<dyn FnMut(WindowInsets)>>,
    back: CallbackSlot<Box<dyn FnMut()>>,
    close: CallbackSlot<Box<dyn FnOnce()>>,
}

impl WindowState {
    pub(crate) fn new(
        native_window: NativeWindow,
        display: AndroidDisplay,
        appearance: WindowAppearance,
    ) -> anyhow::Result<Rc<Self>> {
        request_high_frame_rate(&native_window);
        let gpu_context = GpuContext::default();
        let renderer = WgpuRenderer::new(
            gpu_context.clone(),
            &RawWindow::new(&native_window),
            surface_config(&native_window),
            None,
        )
        .context("creating the wgpu renderer")?;
        let atlas: Arc<dyn PlatformAtlas> = renderer.sprite_atlas().clone();
        Ok(Rc::new(Self {
            gpu_context,
            renderer: RefCell::new(renderer),
            atlas,
            surface_window: Cell::new(native_window.ptr().as_ptr() as usize),
            native_window: RefCell::new(Some(native_window)),
            display: Cell::new(display),
            appearance: Cell::new(appearance),
            active: Cell::new(false),
            force_render: Cell::new(true),
            insets: RefCell::default(),
            mouse_position: Cell::default(),
            modifiers: Cell::default(),
            capslock: Cell::default(),
            touches: RefCell::default(),
            next_touch: Cell::new(0),
            text_input: RefCell::default(),
            keyboard_shown: Cell::new(false),
            back_enabled: Cell::new(false),
            back_down_consumed: Cell::new(false),
            handed_out: Cell::new(false),
            input_handler: CallbackSlot::default(),
            request_frame: CallbackSlot::default(),
            input: CallbackSlot::default(),
            active_status: CallbackSlot::default(),
            visibility: CallbackSlot::default(),
            resize: CallbackSlot::default(),
            appearance_changed: CallbackSlot::default(),
            insets_changed: CallbackSlot::default(),
            back: CallbackSlot::default(),
            close: CallbackSlot::default(),
        }))
    }

    /// The `PlatformWindow` GPUI gets; there is only one to give.
    pub(crate) fn hand_out(self: &Rc<Self>) -> anyhow::Result<AndroidWindow> {
        anyhow::ensure!(!self.handed_out.replace(true), "an Android activity has one window");
        Ok(AndroidWindow(self.clone()))
    }

    pub(crate) fn display(&self) -> AndroidDisplay {
        self.display.get()
    }

    /// A surface for this window again, after `term_window` or on first use.
    pub(crate) fn init_window(&self, native_window: NativeWindow, display: AndroidDisplay) -> anyhow::Result<()> {
        request_high_frame_rate(&native_window);
        let raw = RawWindow::new(&native_window);
        let address = native_window.ptr().as_ptr() as usize;
        {
            let mut renderer = self.renderer.borrow_mut();
            if self.surface_window.get() == address {
                // `replace_surface` makes the new surface before dropping the old one, which
                // Vulkan refuses on the same native window (an uncatchable
                // ERROR_NATIVE_WINDOW_IN_USE_KHR inside wgpu-hal). `recover` rebuilds after
                // `destroy` released it, and keeps the atlas GPUI holds.
                renderer.destroy();
                renderer.recover(&raw).context("rebuilding the surface on the same native window")?;
                renderer.update_drawable_size(surface_config(&native_window).size);
            } else {
                let instance = self
                    .gpu_context
                    .borrow()
                    .as_ref()
                    .map(|context| context.instance.clone())
                    .context("the GPU context is gone")?;
                renderer.replace_surface(&raw, surface_config(&native_window), &instance)?;
                self.surface_window.set(address);
            }
        }
        *self.native_window.borrow_mut() = Some(native_window);
        self.force_render.set(true);
        self.set_display(display);
        frame_source::resume();
        Ok(())
    }

    pub(crate) fn term_window(&self) {
        self.renderer.borrow_mut().unconfigure_surface();
        *self.native_window.borrow_mut() = None;
    }

    pub(crate) fn has_surface(&self) -> bool {
        self.native_window.borrow().is_some()
    }

    /// Takes the native window's current size, and the configuration's density, as GPUI's.
    pub(crate) fn set_display(&self, display: AndroidDisplay) {
        let previous = self.display.replace(display);
        if previous.size == display.size && previous.scale_factor == display.scale_factor {
            return;
        }
        self.renderer.borrow_mut().update_drawable_size(display.size);
        let logical = display.logical_size();
        self.resize.with(|callback| callback(logical, display.scale_factor));
    }

    pub(crate) fn native_size(&self) -> Option<Size<DevicePixels>> {
        let window = self.native_window.borrow();
        window.as_ref().map(|window| size(DevicePixels(window.width()), DevicePixels(window.height())))
    }

    pub(crate) fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        self.active_status.with(|callback| callback(active));
        let visibility = if active { WindowVisibility::Visible } else { WindowVisibility::Hidden };
        self.visibility.with(|callback| callback(visibility));
        if active {
            frame_source::resume();
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.get()
    }

    pub(crate) fn set_appearance(&self, appearance: WindowAppearance) {
        if self.appearance.replace(appearance) != appearance {
            self.appearance_changed.with(|callback| callback());
        }
    }

    pub(crate) fn request_frame(&self) {
        let force_render = self.force_render.replace(false);
        self.request_frame.with(|callback| callback(RequestFrameOptions { force_render, ..Default::default() }));
    }

    /// Re-reads the insets, from `NdActivity`'s listener or, without it, from the content rect
    /// android-activity reports (`(left, top, right, bottom)` in device pixels).
    pub(crate) fn refresh_insets(&self, content_rect: (i32, i32, i32, i32)) {
        let scale = self.display.get().scale_factor;
        let logical = |value: i32| px(value.max(0) as f32 / scale);
        let insets = match java::insets() {
            Some([left, top, right, bottom, ime_left, ime_top, ime_right, ime_bottom, tl, tr, br, bl]) => {
                WindowInsets {
                    safe_area: Edges {
                        top: logical(top),
                        right: logical(right),
                        bottom: logical(bottom),
                        left: logical(left),
                    },
                    ime: Edges {
                        top: logical(ime_top),
                        right: logical(ime_right),
                        bottom: logical(ime_bottom),
                        left: logical(ime_left),
                    },
                    corner_radii: Corners {
                        top_left: logical(tl),
                        top_right: logical(tr),
                        bottom_right: logical(br),
                        bottom_left: logical(bl),
                    },
                }
            }
            None => {
                let device = self.display.get().size;
                let (left, top, right, bottom) = content_rect;
                WindowInsets {
                    safe_area: Edges {
                        top: logical(top),
                        right: logical(device.width.0 - right),
                        bottom: logical(device.height.0 - bottom),
                        left: logical(left),
                    },
                    ..Default::default()
                }
            }
        };
        if *self.insets.borrow() == insets {
            return;
        }
        *self.insets.borrow_mut() = insets.clone();
        self.insets_changed.with(|callback| callback(insets));
    }

    fn dispatch(&self, input: PlatformInput) -> DispatchEventResult {
        self.input
            .with(|callback| callback(input))
            .unwrap_or(DispatchEventResult { propagate: true, default_prevented: false })
    }

    /// Applies the IME's queued edits.
    pub(crate) fn drain_text_input(&self) {
        text_input::drain(&self.input_handler, |input| {
            self.dispatch(input);
        });
    }

    /// Returns whether GPUI took the event; the rest goes back to the activity.
    pub(crate) fn handle_motion(&self, event: &MotionEvent) -> bool {
        let (phase, pointers) = match event.action() {
            MotionAction::Down | MotionAction::PointerDown => (TouchPhase::Started, Some(event.pointer_index())),
            MotionAction::Up | MotionAction::PointerUp => (TouchPhase::Ended, Some(event.pointer_index())),
            MotionAction::Move => (TouchPhase::Moved, None),
            MotionAction::Cancel => (TouchPhase::Cancelled, None),
            _ => return false,
        };
        if phase == TouchPhase::Started {
            // The IME's last edit belongs to the field focused now, before the tap can move focus.
            self.drain_text_input();
            text_input::finish_composition(&self.input_handler);
        }
        let scale = self.display.get().scale_factor;
        let indices = match pointers {
            Some(index) => index..index + 1,
            None => 0..event.pointer_count(),
        };
        for index in indices {
            let pointer = event.pointer_at_index(index);
            let pointer_id = pointer.pointer_id();
            let id = if phase == TouchPhase::Started {
                let id = TouchId(self.next_touch.get());
                self.next_touch.set(id.0 + 1);
                self.touches.borrow_mut().insert(pointer_id, id);
                id
            } else {
                let id = self.touches.borrow().get(&pointer_id).copied();
                let Some(id) = id else { continue };
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    self.touches.borrow_mut().remove(&pointer_id);
                }
                id
            };
            let position = point(px(pointer.x() / scale), px(pointer.y() / scale));
            self.mouse_position.set(position);
            self.dispatch(PlatformInput::Touch(TouchEvent {
                id,
                phase,
                position,
                predicted_position: None,
                force: None,
            }));
        }
        true
    }

    /// Returns whether GPUI took the key. Back that nothing in the app wanted goes back to the
    /// activity, which finishes it as Android expects; the activity acts only on both halves of a
    /// press, so a release follows its press.
    pub(crate) fn handle_key(&self, key_code: u32, meta_state: u32, down: bool, repeat: bool, unicode: u32) -> bool {
        let modifiers = keyboard::modifiers(meta_state);
        let capslock = Capslock { on: keyboard::caps_lock(meta_state) };
        if self.modifiers.replace(modifiers) != modifiers || self.capslock.replace(capslock) != capslock {
            self.dispatch(PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, capslock }));
        }
        let Some(keystroke) = keyboard::keystroke(key_code, meta_state, unicode) else { return false };

        if key_code == keyboard::AKEYCODE_BACK {
            let handler_wants_back = self.back_enabled.get();
            if down {
                let consumed = handler_wants_back
                    || !self
                        .dispatch(PlatformInput::KeyDown(KeyDownEvent {
                            keystroke,
                            is_held: repeat,
                            prefer_character_input: false,
                        }))
                        .propagate;
                self.back_down_consumed.set(consumed);
                return consumed;
            }
            let consumed = self.back_down_consumed.replace(false);
            if consumed && handler_wants_back {
                self.back.with(|callback| callback());
            } else if consumed {
                self.dispatch(PlatformInput::KeyUp(KeyUpEvent { keystroke }));
            }
            return consumed;
        }

        if !down {
            return !self.dispatch(PlatformInput::KeyUp(KeyUpEvent { keystroke })).propagate;
        }
        let key_char = keystroke.key_char.clone();
        let result = self.dispatch(PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: repeat,
            prefer_character_input: unicode != 0,
        }));
        if result.propagate
            && modifiers.is_subset_of(&Modifiers::shift())
            && let Some(key_char) = key_char
        {
            self.input_handler.with(|handler| handler.replace_text_in_range(None, &key_char));
        }
        true
    }

    fn show_keyboard(&self) {
        let (input_type, ime_options) = editor_info(&self.text_input.borrow());
        self.keyboard_shown.set(true);
        java::show_keyboard(input_type, ime_options);
    }

    fn hide_keyboard(&self) {
        text_input::finish_composition(&self.input_handler);
        self.keyboard_shown.set(false);
        java::hide_keyboard();
    }

    /// The activity is finishing.
    pub(crate) fn close(&self) {
        if let Some(callback) = self.close.take() {
            callback();
        }
    }
}

pub(crate) struct AndroidWindow(Rc<WindowState>);

impl HasWindowHandle for AndroidWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let window = self.0.native_window.borrow();
        let window = window.as_ref().ok_or(HandleError::Unavailable)?;
        // SAFETY: valid while the surface is; GPUI asks only to hand it to graphics APIs.
        Ok(unsafe { WindowHandle::borrow_raw(AndroidNdkWindowHandle::new(window.ptr().cast()).into()) })
    }
}

impl HasDisplayHandle for AndroidWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: Android's display handle carries nothing.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Android(AndroidDisplayHandle::new())) })
    }
}

impl PlatformWindow for AndroidWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds { origin: Point::default(), size: self.0.display.get().logical_size() }
    }

    fn is_maximized(&self) -> bool {
        true
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Fullscreen(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        self.0.display.get().logical_size()
    }

    fn resize(&mut self, _size: Size<Pixels>) {}

    fn scale_factor(&self) -> f32 {
        self.0.display.get().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        self.0.appearance.get()
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(self.0.display.get()))
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.0.mouse_position.get()
    }

    fn modifiers(&self) -> Modifiers {
        self.0.modifiers.get()
    }

    fn capslock(&self) -> Capslock {
        self.0.capslock.get()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.0.input_handler.set(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.input_handler.take()
    }

    fn set_text_input_configuration(&mut self, configuration: TextInputConfiguration) {
        let changed = *self.0.text_input.borrow() != configuration;
        *self.0.text_input.borrow_mut() = configuration;
        if changed && self.0.keyboard_shown.get() {
            self.0.show_keyboard();
        }
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {}

    fn is_active(&self) -> bool {
        self.0.active.get()
    }

    fn visibility(&self) -> WindowVisibility {
        if self.0.active.get() { WindowVisibility::Visible } else { WindowVisibility::Hidden }
    }

    fn is_hovered(&self) -> bool {
        false
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn set_title(&mut self, _title: &str) {}

    fn set_background_appearance(&self, _background_appearance: WindowBackgroundAppearance) {}

    fn minimize(&self) {}

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        true
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        Some(Rc::new(frame_source::schedule_frame))
    }

    fn schedule_frame(&self) {
        frame_source::schedule_frame();
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.0.request_frame.set(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.0.input.set(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.active_status.set(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.0.visibility.set(callback);
    }

    fn on_hover_status_change(&self, _callback: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.resize.set(callback);
    }

    fn on_moved(&self, _callback: Box<dyn FnMut()>) {}

    fn on_display_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn on_should_close(&self, _callback: Box<dyn FnMut() -> bool>) {}

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {}

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.close.set(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.appearance_changed.set(callback);
    }

    fn draw(&self, scene: &Scene) {
        if self.0.has_surface() {
            self.0.renderer.borrow_mut().draw(scene);
        }
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.0.atlas.clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.0.renderer.borrow().gpu_specs()
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {}

    fn insets(&self) -> WindowInsets {
        self.0.insets.borrow().clone()
    }

    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        self.0.insets_changed.set(callback);
    }

    fn set_back_handler(&self, callback: Box<dyn FnMut()>) {
        self.0.back.set(callback);
    }

    fn set_back_enabled(&self, enabled: bool) {
        self.0.back_enabled.set(enabled);
    }

    fn show_soft_keyboard(&self) {
        self.0.show_keyboard();
    }

    fn hide_soft_keyboard(&self) {
        self.0.hide_keyboard();
    }

    fn text_input_state_changed(&self, change: TextInputStateChange) {
        match change {
            TextInputStateChange::FocusGained => self.0.show_keyboard(),
            TextInputStateChange::FocusLost => self.0.hide_keyboard(),
            // The IME's own buffer only holds a composition; an edit the app made under it ends it.
            TextInputStateChange::ContentChanged | TextInputStateChange::SelectionChanged => {
                text_input::finish_composition(&self.0.input_handler)
            }
        }
    }
}
