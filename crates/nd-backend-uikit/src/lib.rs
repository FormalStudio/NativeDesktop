//! iOS backend. nd owns `UIApplicationMain` (`platform`); [`UiKitBackend`] implements the
//! backend seam (ARCHITECTURE.md 3.15) over UIViews; [`WindowHost`] gives each app window its
//! `UIWindow` (or sheet), navigation controller, content root and display clock; [`run`] drives
//! an `nd-ui` app on them.
#![cfg(target_os = "ios")]

mod app_host;
mod backend;
mod button;
mod canvas;
mod controls;
pub mod custom;
mod documents;
mod events;
mod form;
mod forms;
mod frame_clock;
mod gestures;
mod glass;
mod host;
mod icon_view;
mod icons;
mod image;
mod keys;
mod look;
mod overlay;
mod palette;
pub mod pasteboard;
mod platform;
mod rich;
mod scaffold;
mod scroll_view;
mod services;
mod source_list;
mod system_colors;
mod tabs;
mod toast;
mod toolbar;
mod views;
mod virtual_list;

pub use app_host::{AppHost, AppJob, AppSender, defer_with_app, run, run_with};
pub use backend::UiKitBackend;
pub use frame_clock::{FrameClock, FrameTick};
pub use host::{Place, WindowHost};
pub use platform::launch;
pub use services::UiKitChrome;
pub use system_colors::{AppearanceObserver, os_theme, scheme_of};

pub use objc2;
pub use objc2_core_foundation;
pub use objc2_foundation;
pub use objc2_ui_kit;
