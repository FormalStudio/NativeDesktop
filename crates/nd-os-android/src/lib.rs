//! Android for the GPUI backend (ARCHITECTURE.md 12). nd-gpui-android owns the activity, Vulkan,
//! touches, the IME and the insets, and the backend draws every app window into its one
//! full-screen window inside the safe area. What is left here is the system bars' icon colour,
//! which follows the window's light or dark appearance, and the `android_main` the activity
//! loads the app through. The `nd` facade installs it on Android; elsewhere this crate is empty.

#![cfg(target_os = "android")]

/// The backend an Android app runs on, for `nd`, which reaches it only through this crate.
pub use nd_backend_gpui;
#[doc(hidden)]
pub use nd_gpui_android::AndroidApp;

use nd_backend_gpui::OsHooks;
use nd_core::WindowId;
use nd_gpui::gpui;

/// Android's [`OsHooks`].
pub struct AndroidHooks;

impl OsHooks for AndroidHooks {
    fn window_opened(&self, _window: WindowId, gpui_window: &mut gpui::Window, _cx: &mut gpui::App) {
        system_bars(gpui_window.appearance());
        gpui_window.observe_window_appearance(|window, _| system_bars(window.appearance())).detach();
    }
}

fn system_bars(appearance: gpui::WindowAppearance) {
    nd_gpui_android::set_dark_system_bar_icons(matches!(
        appearance,
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
    ));
}

#[doc(hidden)]
pub fn start(app: AndroidApp) {
    nd_gpui_android::init(app);
}

#[doc(hidden)]
pub fn exited<E: std::fmt::Display>(result: Result<(), E>) {
    if let Err(err) = result {
        log::error!("{err}");
    }
}

/// Exports the `android_main` the activity starts the app with, running `$main` (a
/// `fn() -> nd::Result`, the same body as the app's desktop `main`) on android-activity's native
/// thread. Put it in the app's library, which builds as a `cdylib` for Android.
#[macro_export]
macro_rules! android_main {
    ($main:expr) => {
        #[unsafe(no_mangle)]
        fn android_main(app: $crate::AndroidApp) {
            $crate::start(app);
            $crate::exited(($main)());
        }
    };
}
