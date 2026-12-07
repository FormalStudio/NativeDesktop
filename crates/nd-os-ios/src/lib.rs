//! iOS for the GPUI backend (ARCHITECTURE.md 12). GPUI's iOS platform owns UIKit, the scene,
//! Metal, touches and text input, and the backend draws every app window into its one
//! full-screen window inside the safe area. What is left for this crate is what UIKit asks the
//! app itself: the status bar's content colour, which follows the window's light or dark
//! appearance. The `nd` facade installs it on iOS; elsewhere this crate is empty.

#![cfg(target_os = "ios")]

/// The backend an iOS app runs on, for `nd`, which reaches it only through this crate.
pub use nd_backend_gpui;

use nd_backend_gpui::OsHooks;
use nd_core::WindowId;
use nd_gpui::gpui;
use nd_gpui::gpui_ios::StatusBarContentStyle;
use nd_gpui::gpui_ios::ios::set_status_bar_style;

/// iOS's [`OsHooks`].
pub struct IosHooks;

impl OsHooks for IosHooks {
    fn window_opened(&self, _window: WindowId, gpui_window: &mut gpui::Window, _cx: &mut gpui::App) {
        status_bar(gpui_window.appearance());
        gpui_window.observe_window_appearance(|window, _| status_bar(window.appearance())).detach();
    }
}

fn status_bar(appearance: gpui::WindowAppearance) {
    set_status_bar_style(match appearance {
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => StatusBarContentStyle::Light,
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => StatusBarContentStyle::Dark,
    });
}
