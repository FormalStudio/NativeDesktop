//! The seam `nd-os-linux` and `nd-os-windows` plug into (ARCHITECTURE.md 2, 5). GPUI owns the OS
//! connections, so an OS crate never opens a window or a protocol object of its own: it adjusts
//! the window GPUI opens, reports the room the OS controls take, may replace the drawn controls,
//! and may supply each frame's display time where the OS measures presentation
//! (`wp_presentation`, a per-monitor DXGI or compositor clock). Every hook has a default that is
//! right for a plain GPUI window, so [`NoOsHooks`] is a complete implementation.
//!
//! An OS crate implements [`OsHooks`] and hands it to [`crate::GpuiHost::builder`] (the `nd`
//! facade does this per target).

use std::rc::Rc;

use nd_core::time::Instant;

use nd_core::{FrameTime, Point, WindowId};
use nd_gpui::gpui::{self, AnyElement};
use nd_ui::TitlebarInsets;

use crate::render::Look;

/// What a `window_controls()` node asks for, handed to [`OsHooks::window_controls`].
pub struct ChromeContext {
    pub window: WindowId,
    /// Pinned position (`window_controls().at(..)`); `None` means the OS side.
    pub at: Option<Point>,
    /// An embedded control group occupies its own slot in the layout.
    pub embedded: bool,
    pub look: Look,
    /// The enclosing title row already dims its children when inactive.
    pub in_title_row: bool,
    /// The controls' parent has the bounds of the whole title row, so they centre in its height.
    pub fills_title_row: bool,
}

/// One frame about to be drawn, handed to [`OsHooks::frame_time`].
pub struct FrameRequest {
    pub window: WindowId,
    /// When the backend started this frame.
    pub now: Instant,
    /// `now` on the clock's scale: seconds since the app started, which `FrameTime` counts in.
    pub now_seconds: f64,
    /// The display interval GPUI reports for the window's current display, in seconds.
    pub interval: f64,
    /// The clock's previous frame.
    pub last: FrameTime,
}

/// GTK's middle-click paste preference. The primary selection itself remains available.
#[cfg(target_os = "linux")]
pub struct PrimaryPaste(pub bool);
#[cfg(target_os = "linux")]
impl gpui::Global for PrimaryPaste {}

pub trait OsHooks: 'static {
    /// GPUI's app is up and the nd app is about to be built: fonts and app-wide platform state
    /// that windows read are set up here (the web registers its bundled fonts).
    fn app_started(&self, _cx: &mut gpui::App) {}

    /// Adjusts the options of a window before GPUI opens it: decorations, backdrop, app id,
    /// titlebar. The backend has set title, size, `inactive_frame_interval: None` (5.3: only
    /// hidden windows are throttled) and a transparent titlebar where `titlebar()` draws one.
    fn window_options(&self, _window: WindowId, _options: &mut gpui::WindowOptions) {}

    /// The window is open and about to draw its first frame. Backdrops (Mica), caption hit
    /// testing and per-window pacing sources are set up here.
    fn window_opened(&self, _window: WindowId, _gpui_window: &mut gpui::Window, _cx: &mut gpui::App) {}

    /// Where the OS controls sit. `None` keeps the backend's answer: traffic lights leading on
    /// macOS, drawn controls trailing under client-side decorations, nothing under server-side
    /// decorations (Hyprland).
    fn titlebar_insets(&self, _window: WindowId, _gpui_window: &gpui::Window) -> Option<TitlebarInsets> {
        None
    }

    /// Replaces the controls a `window_controls()` node draws. `None` keeps the backend's
    /// ([`crate::render::drawn_controls`] under client-side decorations, nothing otherwise).
    fn window_controls(&self, _cx: &ChromeContext, _gpui_window: &mut gpui::Window) -> Option<AnyElement> {
        None
    }

    /// Drawn above the window's content and below its menus on every frame, whether or not the
    /// app placed a `window_controls()` node: chrome the OS expects on every window, such as the
    /// caption buttons of a window whose title bar the app draws (Windows). `title_height` is
    /// the bottom of the app's title rows as last laid out, 0 when it has none; one on a panel
    /// over the content does not count.
    fn window_overlay(
        &self,
        _window: WindowId,
        _look: Look,
        _title_height: f32,
        _gpui_window: &mut gpui::Window,
    ) -> Option<AnyElement> {
        None
    }

    /// The height of the title bar nd draws over a window whose app draws none, where the OS
    /// leaves that to the app (a compositor without server-side decorations). `None` where the
    /// OS has a title bar of its own, or the window takes none.
    fn title_bar(&self, _window: WindowId, _gpui_window: &gpui::Window) -> Option<f32> {
        None
    }

    /// Hands the held press to the OS, which moves the window until the release.
    fn start_window_move(&self, gpui_window: &mut gpui::Window) {
        gpui_window.start_window_move();
    }

    /// Opens the window manager's menu for the window at `at`, in window coordinates.
    fn show_window_menu(&self, at: gpui::Point<gpui::Pixels>, gpui_window: &mut gpui::Window) {
        gpui_window.show_window_menu(at);
    }

    /// The OS draws a material behind the window (Mica), so the window's root paints no surface
    /// of its own and the material shows wherever the app's content is not filled.
    fn backdrop(&self, _window: WindowId) -> bool {
        false
    }

    /// The time of the frame about to be drawn. `None` uses the backend's estimate: now, with
    /// the target one display interval later. An OS crate that measures presentation returns
    /// the measured previous present as `timestamp` and its prediction as `target`.
    fn frame_time(&self, _frame: &FrameRequest, _gpui_window: &gpui::Window) -> Option<FrameTime> {
        None
    }

    /// The window closed; per-window state can go.
    fn window_closed(&self, _window: WindowId) {}

    /// A single snapshot for the app and backend theme registries.
    fn os_theme(&self) -> nd_theme::OsTheme {
        nd_theme::OsTheme {
            palettes: self.os_palettes(),
            fonts: nd_theme::fonts::resolve(),
            metrics: nd_theme::SystemMetrics { reduce_motion: self.reduce_motion(), ..Default::default() },
            ..Default::default()
        }
    }

    /// The OS's own colours (the system accent) for both schemes, read at launch and again
    /// whenever the callback from [`OsHooks::on_os_settings_changed`] fires.
    fn os_palettes(&self) -> nd_theme::SchemePalettes {
        nd_theme::SchemePalettes::default()
    }

    /// Installs the one callback the OS crate calls when desktop settings change.
    fn on_os_settings_changed(&self, _cx: &mut gpui::App, _changed: Rc<dyn Fn(&mut gpui::App)>) {}

    /// The user turned animations off (Windows' "Animation effects", GNOME's "Animations"):
    /// `Some(true)` makes nd skip motion. `None` when the OS gives no answer.
    fn reduce_motion(&self) -> Option<bool> {
        None
    }

    /// Whether a notched wheel eases its steps (Windows' "Smooth-scroll list boxes"); `None`
    /// keeps the platform default.
    fn smooth_wheel(&self) -> Option<bool> {
        None
    }
}

/// Plain GPUI windows: every hook at its default.
pub struct NoOsHooks;

impl OsHooks for NoOsHooks {}
