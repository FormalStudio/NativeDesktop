//! [`WindowsHooks`]: nd-os-windows behind the GPUI backend's seam (`nd_backend_gpui::OsHooks`).
//!
//! - Every window draws its own title row over Mica: GPUI's title bar is hidden, the root paints
//!   no surface, and DWM's Mica shows wherever the app does not fill (WinUI's default).
//! - The caption buttons are drawn by the app on every window, flush with the top-right corner
//!   at Fluent metrics, and [`Chrome`] answers `WM_NCHITTEST` for them, so they behave as the
//!   system's: Snap Layouts on the maximize button, the system's move and size loops. A
//!   `window_controls()` node therefore draws nothing on Windows: the buttons have one place.
//! - The title row reserves the buttons' width as its trailing inset.
//! - A `WindowKind::Popup` window is a flyout: Acrylic with rounded corners, and no title row,
//!   caption buttons or resize band.
//!
//! `ND_DEBUG_EXPOSE=1` keeps the root opaque, so the resize gate's magenta stays covered.
//! `ND_DIAG_WINDOW=1` prints `nd: pen <phase> pressure=<p>` for pen contacts from `WM_POINTER`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use nd_backend_gpui::os::SetPrivate;
use nd_backend_gpui::{ChromeContext, Look, OsHooks};
use nd_core::WindowId;
use nd_gpui::gpui::{
    self, AnyElement, IntoElement, ParentElement, Styled, WindowAppearance, WindowBackgroundAppearance, canvas, div, px,
};
use nd_ui::{CapturePrivacy, TitlebarInsets};

use crate::backdrop::{self, Backdrop};
use crate::caption::{
    CLOSE_HOVER_RGB, CaptionButton, CaptionLayout, CaptionState, FLUENT_BUTTON_WIDTH, FLUENT_TITLE_HEIGHT, Rect,
};
use crate::chrome::{Chrome, ChromeEvent};
use crate::pointer::PointerPhase;

type ColorsChanged = Rc<dyn Fn(&mut gpui::App)>;

pub struct WindowsHooks {
    expose: bool,
    diag: bool,
    chrome: RefCell<HashMap<WindowId, Rc<Chrome>>>,
    /// Whether each window's frame and Mica are set dark.
    dark: RefCell<HashMap<WindowId, bool>>,
    popups: RefCell<HashSet<WindowId>>,
    colors_changed: RefCell<Option<ColorsChanged>>,
}

impl Default for WindowsHooks {
    fn default() -> Self {
        let flag = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
        Self {
            expose: flag("ND_DEBUG_EXPOSE"),
            diag: flag("ND_DIAG_WINDOW"),
            chrome: RefCell::default(),
            dark: RefCell::default(),
            popups: RefCell::default(),
            colors_changed: RefCell::default(),
        }
    }
}

impl WindowsHooks {
    pub fn new() -> Self {
        Self::default()
    }

    fn chrome(&self, window: WindowId) -> Option<Rc<Chrome>> {
        self.chrome.borrow().get(&window).cloned()
    }

    /// Sets Mica and the frame's scheme when `dark` changed for `window`.
    fn set_dark(&self, window: WindowId, hwnd: windows::Win32::Foundation::HWND, dark: bool) {
        if self.dark.borrow().get(&window) == Some(&dark) {
            return;
        }
        let popup = self.popups.borrow().contains(&window);
        if popup && let Err(e) = backdrop::round_corners(hwnd) {
            eprintln!("nd: rounded corners unavailable: {e}");
        }
        let material = if popup { Backdrop::Acrylic } else { Backdrop::Mica };
        if let Err(e) = backdrop::apply(hwnd, material, dark) {
            eprintln!("nd: Mica unavailable: {e}");
        }
        self.dark.borrow_mut().insert(window, dark);
    }

    /// The title row for the window's current size, its buttons as tall as the app's title rows
    /// (never below the Fluent 32); empty in full screen, where the app gets the whole window.
    fn layout(&self, window: WindowId, gpui_window: &gpui::Window, title_height: f32) -> CaptionLayout {
        if gpui_window.is_fullscreen() || self.popups.borrow().contains(&window) {
            return CaptionLayout::default();
        }
        let height = title_height.max(FLUENT_TITLE_HEIGHT);
        let mut layout = CaptionLayout::fluent(gpui_window.viewport_size().width.as_f32(), height);
        layout.title_drags = false;
        layout
    }
}

fn dark(gpui_window: &gpui::Window) -> bool {
    matches!(gpui_window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

impl OsHooks for WindowsHooks {
    fn window_options(&self, window: WindowId, options: &mut gpui::WindowOptions) {
        if options.kind == gpui::WindowKind::PopUp {
            self.popups.borrow_mut().insert(window);
        }
        let titlebar = options.titlebar.get_or_insert_with(Default::default);
        titlebar.appears_transparent = true;
        // Non-opaque makes GPUI clear to transparent; `window_opened` sets the material itself.
        options.window_background = WindowBackgroundAppearance::MicaBackdrop;
    }

    fn window_opened(&self, window: WindowId, gpui_window: &mut gpui::Window, cx: &mut gpui::App) {
        let chrome = match Chrome::install(gpui_window, self.layout(window, gpui_window, 0.)) {
            Ok(chrome) => chrome,
            Err(e) => {
                eprintln!("nd: window {} has no Windows chrome: {e}", window.0);
                return;
            }
        };
        self.set_dark(window, chrome.hwnd(), dark(gpui_window));
        let handle = gpui_window.window_handle();
        let async_cx = cx.to_async();
        let diag = self.diag;
        let colors_changed = self.colors_changed.borrow().clone();
        chrome.on_event(move |event| {
            if let ChromeEvent::Colors = event {
                if let Some(changed) = colors_changed.clone() {
                    async_cx.spawn(async move |cx| cx.update(|cx| changed(cx))).detach();
                }
                return;
            }
            if let ChromeEvent::Pointer(p) = event {
                if diag
                    && let Some(pen) = p.pen
                    && p.phase != PointerPhase::Update
                {
                    eprintln!("nd: pen {:?} pressure={:.2}", p.phase, pen.pressure.unwrap_or(-1.));
                }
                return;
            }
            // The window procedure may run inside one of GPUI's own calls: redraw on its next turn.
            async_cx
                .spawn(async move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.refresh());
                })
                .detach();
        });
        self.chrome.borrow_mut().insert(window, Rc::new(chrome));
    }

    fn capture_privacy(&self, gpui_window: &gpui::Window) -> Option<SetPrivate> {
        let hwnd = crate::chrome::hwnd_of(gpui_window).ok()?;
        Some(Rc::new(move |private| match crate::set_capture_excluded(hwnd, private) {
            Ok(()) if private => CapturePrivacy::Hidden,
            Ok(()) => CapturePrivacy::Shown,
            Err(e) => {
                eprintln!("nd: the window's display affinity: {e}");
                CapturePrivacy::Unsupported
            }
        }))
    }

    fn titlebar_insets(&self, window: WindowId, gpui_window: &gpui::Window) -> Option<TitlebarInsets> {
        let chrome = self.chrome(window);
        let measured = chrome.as_ref().map_or(0., |c| c.layout().title_height);
        let layout = self.layout(window, gpui_window, measured);
        let insets = TitlebarInsets { leading: 0., trailing: layout.trailing_inset(), height: FLUENT_TITLE_HEIGHT };
        if let Some(chrome) = chrome {
            chrome.set_layout(layout);
        }
        Some(insets)
    }

    fn window_controls(&self, _cx: &ChromeContext, _gpui_window: &mut gpui::Window) -> Option<AnyElement> {
        Some(div().absolute().into_any_element())
    }

    fn window_overlay(
        &self,
        window: WindowId,
        look: Look,
        title_height: f32,
        gpui_window: &mut gpui::Window,
    ) -> Option<AnyElement> {
        let chrome = self.chrome(window)?;
        // The app's theme can override the system appearance, so the frame and Mica follow the
        // background the window draws with, not the system setting.
        self.set_dark(window, chrome.hwnd(), look.background.l < 0.5);
        if gpui_window.is_fullscreen() || self.popups.borrow().contains(&window) {
            return None;
        }
        let layout = self.layout(window, gpui_window, title_height);
        let height = layout.title_height;
        chrome.set_layout(layout);
        let state = chrome.caption_state();
        let maximized = gpui_window.is_maximized();
        // Overlays record where they take the pointer as they prepaint, which GPUI does for the
        // deferred layer before this row paints.
        // The row is an occluder itself, so a page's window cuts it out instead of covering it;
        // it is left out of what covers the row.
        let own = Rc::new(Cell::new(None));
        let at = own.clone();
        let row_bounds = canvas(move |bounds, _, _| at.set(Some(bounds)), |_, _, _, _| ()).absolute().size_full();
        let covering = chrome.clone();
        let covered = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let covered = nd_backend_gpui::occlusion::occluders(window)
                    .into_iter()
                    .filter(|o| o.blocks_input && Some(o.bounds) != own.get())
                    .map(|o| {
                        let b = o.bounds;
                        Rect::new(
                            b.origin.x.as_f32(),
                            b.origin.y.as_f32(),
                            b.size.width.as_f32(),
                            b.size.height.as_f32(),
                        )
                    })
                    .collect();
                covering.set_covered(covered);
            },
        )
        .absolute()
        .size_0();
        let row = div()
            .absolute()
            .top_0()
            .right_0()
            .h(px(height))
            .flex()
            .flex_row()
            .child(row_bounds)
            .child(covered)
            .child(caption_button(CaptionButton::Minimize, state, look, maximized))
            .child(caption_button(CaptionButton::Maximize, state, look, maximized))
            .child(caption_button(CaptionButton::Close, state, look, maximized));
        Some(nd_backend_gpui::occlusion::Occluding::chrome(row).into_any_element())
    }

    fn backdrop(&self, _window: WindowId) -> bool {
        !self.expose
    }

    fn os_palettes(&self) -> nd_theme::SchemePalettes {
        crate::colors::os_palettes()
    }

    fn on_os_settings_changed(&self, _cx: &mut gpui::App, changed: Rc<dyn Fn(&mut gpui::App)>) {
        *self.colors_changed.borrow_mut() = Some(changed);
    }

    fn reduce_motion(&self) -> Option<bool> {
        Some(!crate::client_area_animation())
    }

    fn smooth_wheel(&self) -> Option<bool> {
        Some(crate::list_smooth_scrolling())
    }

    fn window_closed(&self, window: WindowId) {
        self.chrome.borrow_mut().remove(&window);
        self.dark.borrow_mut().remove(&window);
        self.popups.borrow_mut().remove(&window);
    }
}

/// One Fluent caption button: Segoe Fluent Icons glyph, subtle fill on hover and press, the
/// system's red behind close whatever the theme.
fn caption_button(which: CaptionButton, state: CaptionState, look: Look, maximized: bool) -> impl IntoElement {
    let hovered = state.hovered == Some(which);
    let pressed = state.pressed == Some(which);
    let close = which == CaptionButton::Close;
    let red: gpui::Hsla = gpui::rgb(CLOSE_HOVER_RGB).into();
    let (bg, fg) = match (close, pressed, hovered) {
        (true, true, _) => (red.opacity(0.9), gpui::white()),
        (true, false, true) => (red, gpui::white()),
        // Lighter than hover, as Explorer's caption buttons press.
        (false, true, _) => (look.subtle_active, look.text),
        (false, false, true) => (look.subtle_hover, look.text),
        _ => (gpui::transparent_black(), look.text),
    };
    let glyph = match which {
        CaptionButton::Minimize => "\u{E921}",
        CaptionButton::Maximize if maximized => "\u{E923}",
        CaptionButton::Maximize => "\u{E922}",
        CaptionButton::Close => "\u{E8BB}",
    };
    div()
        .w(px(FLUENT_BUTTON_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .font_family("Segoe Fluent Icons")
        .text_size(px(10.))
        .child(glyph)
}
