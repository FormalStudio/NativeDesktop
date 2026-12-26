//! The GPUI backend (ARCHITECTURE.md 3.7, 3.8): Linux, Windows and web, and macOS behind
//! `ND_BACKEND=gpui` for testing. [`GpuiBackend`] implements the backend seam (3.15) over a
//! retained copy of each window's tree; [`GpuiHost`] runs an `nd-ui` app on GPUI with one GPUI
//! window per app window, nd-owned key dispatch (3.12), a display clock per window (5.3) and the
//! automation and diagnostics hooks. OS crates plug in through [`OsHooks`].

mod a11y;
mod access_keys;
mod adwaita_menu;
mod backend;
mod budget;
mod canvas;
mod clock;
pub mod custom;
pub mod dialogs;
mod drag_picture;
mod drawn;
mod fluent_icons;
mod forms;
mod gestures;
mod held_keys;
mod host;
mod input;
mod into_view;
mod media;
mod menu_keys;
mod menu_pictures;
pub mod nav;
pub mod occlusion;
pub mod os;
mod overlay;
#[cfg(target_os = "linux")]
mod overshoot;
mod pane_resize;
mod picker;
pub mod render;
mod reveal;
mod rich;
mod row_picture;
mod row_swipe;
mod scrollbar;
mod split;
pub mod status;
mod strip_keys;
pub mod tab_bar;
mod ties;
mod tree_motion;
mod virtual_list;
mod window_handle;
mod window_tabs;

pub use backend::{ActivationListener, FileDropListener, GpuiBackend};
pub use clock::{DisplayClock, Pacing};
pub use forms::ClipboardFiles;
pub use forms::glyph::icon_glyph;
#[cfg(target_os = "linux")]
pub use host::on_x11;
pub use host::{AppJob, AppSender, GpuiHost, HostBuilder, NdView, prefer_x11, run, run_with};
pub use os::{ChromeContext, FrameRequest, NoOsHooks, OsHooks};
pub use overlay::{GpuiChrome, MenuResponse, MenuRow};
pub use render::Look;
pub use window_handle::window_handle;
pub use window_tabs::{TabGroup, user_close};
