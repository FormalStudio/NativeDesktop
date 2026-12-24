//! gdk-pixbuf as an image decoder. From 2.44 it hands the file to glycin's sandboxed loaders,
//! the ones GNOME's Image Viewer uses; before that it has its own modules. It is opened at run
//! time: without it, or without a loader for the format, the picture fails like a broken file.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::LazyLock;

use libloading::Library;

use crate::DecodedImage;

type Object = *mut c_void;

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}

struct Pixbuf {
    _lib: Library,
    loader: unsafe extern "C" fn() -> Object,
    write: unsafe extern "C" fn(Object, *const u8, usize, *mut *mut GError) -> c_int,
    close: unsafe extern "C" fn(Object, *mut *mut GError) -> c_int,
    pixbuf: unsafe extern "C" fn(Object) -> Object,
    upright: unsafe extern "C" fn(Object) -> Object,
    width: unsafe extern "C" fn(Object) -> c_int,
    height: unsafe extern "C" fn(Object) -> c_int,
    stride: unsafe extern "C" fn(Object) -> c_int,
    channels: unsafe extern "C" fn(Object) -> c_int,
    pixels: unsafe extern "C" fn(Object) -> *const u8,
    unref: unsafe extern "C" fn(Object),
    error_free: unsafe extern "C" fn(*mut GError),
}

// Its GTypes and loader modules stay registered for the process.
static PIXBUF: LazyLock<Option<Pixbuf>> = LazyLock::new(|| unsafe {
    let lib = Library::new("libgdk_pixbuf-2.0.so.0").ok()?;
    Some(Pixbuf {
        loader: *lib.get(b"gdk_pixbuf_loader_new").ok()?,
        write: *lib.get(b"gdk_pixbuf_loader_write").ok()?,
        close: *lib.get(b"gdk_pixbuf_loader_close").ok()?,
        pixbuf: *lib.get(b"gdk_pixbuf_loader_get_pixbuf").ok()?,
        upright: *lib.get(b"gdk_pixbuf_apply_embedded_orientation").ok()?,
        width: *lib.get(b"gdk_pixbuf_get_width").ok()?,
        height: *lib.get(b"gdk_pixbuf_get_height").ok()?,
        stride: *lib.get(b"gdk_pixbuf_get_rowstride").ok()?,
        channels: *lib.get(b"gdk_pixbuf_get_n_channels").ok()?,
        pixels: *lib.get(b"gdk_pixbuf_read_pixels").ok()?,
        unref: *lib.get(b"g_object_unref").ok()?,
        error_free: *lib.get(b"g_error_free").ok()?,
        _lib: lib,
    })
});

impl Pixbuf {
    unsafe fn error(&self, error: *mut GError) -> String {
        if error.is_null() {
            return "not an image".to_owned();
        }
        unsafe {
            let text = CStr::from_ptr((*error).message).to_string_lossy().into_owned();
            (self.error_free)(error);
            text
        }
    }

    unsafe fn copy(&self, pixbuf: Object) -> Result<DecodedImage, String> {
        unsafe {
            let (width, height) = ((self.width)(pixbuf) as usize, (self.height)(pixbuf) as usize);
            let (stride, channels) = ((self.stride)(pixbuf) as usize, (self.channels)(pixbuf) as usize);
            let pixels = (self.pixels)(pixbuf);
            if pixels.is_null() || !matches!(channels, 3 | 4) {
                return Err("no pixels".to_owned());
            }
            let mut rgba = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                // The last row is not padded to the stride.
                let row = std::slice::from_raw_parts(pixels.add(y * stride), width * channels);
                for px in row.chunks_exact(channels) {
                    rgba.extend([px[0], px[1], px[2], px.get(3).copied().unwrap_or(255)]);
                }
            }
            Ok(DecodedImage { width: width as u32, height: height as u32, rgba })
        }
    }
}

pub fn decode(bytes: &[u8]) -> Result<DecodedImage, String> {
    let lib = PIXBUF.as_ref().ok_or("gdk-pixbuf is not installed")?;
    unsafe {
        let loader = (lib.loader)();
        let mut error = null_mut();
        let written = (lib.write)(loader, bytes.as_ptr(), bytes.len(), &mut error) != 0;
        // It has to be closed even after a failed write, and only the first error counts.
        let mut closing = null_mut();
        let closed = (lib.close)(loader, if written { &mut closing } else { null_mut() }) != 0;
        let result = if written && closed {
            let pixbuf = (lib.pixbuf)(loader);
            if pixbuf.is_null() {
                Err("not an image".to_owned())
            } else {
                let upright = (lib.upright)(pixbuf);
                let copied = lib.copy(if upright.is_null() { pixbuf } else { upright });
                if !upright.is_null() {
                    (lib.unref)(upright);
                }
                copied
            }
        } else {
            Err(lib.error(if written { closing } else { error }))
        };
        (lib.unref)(loader);
        result
    }
}
