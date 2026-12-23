//! What follows the pointer during a drag that left the app: Wayland compositors draw only what
//! the source of the drag gives them.

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;

use gpui::DragPicture;
use wayland_client::Proxy;
use wayland_client::protocol::{wl_buffer, wl_shm, wl_surface};
use wayland_protocols::wp::viewporter::client::wp_viewport;

use crate::linux::Globals;

pub(crate) struct DragIcon {
    pub(crate) surface: wl_surface::WlSurface,
    viewport: Option<wp_viewport::WpViewport>,
    buffer: wl_buffer::WlBuffer,
}

impl DragIcon {
    pub(crate) fn new(picture: &DragPicture, globals: &Globals) -> anyhow::Result<Self> {
        let (width, height) = (picture.pixels.width.0, picture.pixels.height.0);
        let bytes = premultiplied_bgra(&picture.rgba);
        anyhow::ensure!(
            width > 0 && height > 0 && bytes.len() == width as usize * height as usize * 4,
            "{} bytes for a drag picture of {width}x{height}",
            bytes.len()
        );
        let fd = unsafe { libc::memfd_create(c"gpui-drag-icon".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        file.write_all_at(&bytes, 0)?;
        let pool = globals
            .shm
            .create_pool(file.as_fd(), bytes.len() as i32, &globals.qh, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Argb8888,
            &globals.qh,
            (),
        );
        pool.destroy();
        let surface = globals.compositor.create_surface(&globals.qh, ());
        let viewport = globals
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, &globals.qh, ()));
        Ok(Self {
            surface,
            viewport,
            buffer,
        })
    }

    /// Shows the picture. The surface must have its role by now, from `start_drag`.
    pub(crate) fn show(&self, picture: &DragPicture) {
        let whole = |v: gpui::Pixels| f32::from(v).round() as i32;
        let (x, y) = (-whole(picture.grab.x), -whole(picture.grab.y));
        // From version 5 on, an attach that also moves the surface is a protocol error.
        if self.surface.version() >= wl_surface::REQ_OFFSET_SINCE {
            self.surface.attach(Some(&self.buffer), 0, 0);
            self.surface.offset(x, y);
        } else {
            self.surface.attach(Some(&self.buffer), x, y);
        }
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(
                whole(picture.size.width).max(1),
                whole(picture.size.height).max(1),
            );
        }
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
    }
}

impl Drop for DragIcon {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.surface.destroy();
        self.buffer.destroy();
    }
}

/// `rgba` as `wl_shm`'s little endian ARGB8888.
fn premultiplied_bgra(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks()
        .0
        .iter()
        .flat_map(|&[r, g, b, a]| {
            let times_alpha = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
            [times_alpha(b), times_alpha(g), times_alpha(r), a]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_go_out_premultiplied_and_blue_first() {
        assert_eq!(
            premultiplied_bgra(&[255, 128, 0, 255, 255, 128, 0, 128, 9, 9, 9, 0]),
            [0, 128, 255, 255, 0, 64, 128, 128, 0, 0, 0, 0]
        );
    }
}
