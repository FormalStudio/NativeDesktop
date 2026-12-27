//! The backend [`crate::System::native`] uses on each target.

use crate::{AppIdentity, Backend};

#[cfg(not(target_arch = "wasm32"))]
mod desktop;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod notify_rust;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_images;

#[cfg(target_os = "linux")]
pub use linux::file_preview;
#[cfg(target_os = "linux")]
pub use linux::images::decode as decode_image;
#[cfg(target_os = "macos")]
pub use mac::images::decode as decode_image;
#[cfg(windows)]
pub use windows_images::decode as decode_image;

#[cfg(target_arch = "wasm32")]
pub fn decode_image(_bytes: &[u8], _most: u64) -> Result<crate::DecodedImage, String> {
    Err("a page decodes no images of its own".to_owned())
}

#[cfg(target_os = "macos")]
pub use mac::file_types::offer as offer_file_types;

/// Native state read back for tier 2 tests.
#[doc(hidden)]
#[cfg(target_os = "macos")]
pub use mac::probe;

#[cfg(target_os = "macos")]
pub fn backend(app: &AppIdentity) -> impl Backend {
    mac::MacBackend::new(app)
}

#[cfg(target_os = "linux")]
pub fn backend(app: &AppIdentity) -> impl Backend {
    linux::LinuxBackend::new(app)
}

#[cfg(windows)]
pub fn backend(app: &AppIdentity) -> impl Backend {
    windows::WindowsBackend::new(app)
}

#[cfg(target_arch = "wasm32")]
pub fn backend(_app: &AppIdentity) -> impl Backend {
    web::WebBackend
}
