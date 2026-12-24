#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{current_platform, linux_platform};
#[cfg(feature = "wayland")]
pub use linux::{SurfaceRoleContext, SurfaceRoleEvents, SurfaceRoleObject, set_toplevel_tag, surface_role};
