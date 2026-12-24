//! libheif and libjxl as image decoders, for AVIF, HEIF and JPEG XL. Both are opened at run
//! time: without the one a file needs, its picture fails like a broken file. gdk-pixbuf would
//! take more formats, but from 2.44 it starts a process for each file, and this runs in a helper
//! that may not.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::LazyLock;

use libloading::Library;

use crate::DecodedImage;

const TOO_LARGE: &str = "too large to show";
const NO_PICTURE: &str = "not a picture";
/// Longer than any colour profile.
const LONGEST_ICC: usize = 16 << 20;

type Object = *mut c_void;

/// Decodes a picture of at most `most` pixels. No bytes at all have the libraries loaded.
pub fn decode(bytes: &[u8], most: u64) -> Result<DecodedImage, String> {
    if bytes.is_empty() {
        LazyLock::force(&HEIF);
        LazyLock::force(&JXL);
        return Err(NO_PICTURE.to_owned());
    }
    if bytes.starts_with(b"\xff\x0a") || bytes.starts_with(b"\0\0\0\x0cJXL ") {
        return JXL.as_ref().ok_or(NO_PICTURE)?.decode(bytes, most);
    }
    if bytes.get(4..8) == Some(b"ftyp") {
        return HEIF.as_ref().ok_or(NO_PICTURE)?.decode(bytes, most);
    }
    Err(NO_PICTURE.to_owned())
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

impl HeifError {
    fn check(self) -> Result<(), String> {
        if self.code == 0 {
            return Ok(());
        }
        // SAFETY: the library gives a static string or none.
        let text = (!self.message.is_null()).then(|| unsafe { CStr::from_ptr(self.message) }.to_string_lossy());
        Err(text.map_or_else(|| NO_PICTURE.to_owned(), |text| text.into_owned()))
    }
}

/// `heif_colorspace_RGB`, `heif_chroma_interleaved_RGBA` and `heif_channel_interleaved`.
const RGB: c_int = 1;
const RGBA: c_int = 11;
const INTERLEAVED: c_int = 10;

struct Heif {
    _lib: Library,
    context: unsafe extern "C" fn() -> Object,
    free: unsafe extern "C" fn(Object),
    limit: unsafe extern "C" fn(Object, c_int),
    read: unsafe extern "C" fn(Object, *const c_void, usize, *const c_void) -> HeifError,
    primary: unsafe extern "C" fn(Object, *mut Object) -> HeifError,
    handle_width: unsafe extern "C" fn(Object) -> c_int,
    handle_height: unsafe extern "C" fn(Object) -> c_int,
    handle_release: unsafe extern "C" fn(Object),
    icc_size: unsafe extern "C" fn(Object) -> usize,
    icc: unsafe extern "C" fn(Object, *mut c_void) -> HeifError,
    decode: unsafe extern "C" fn(Object, *mut Object, c_int, c_int, *const c_void) -> HeifError,
    width: unsafe extern "C" fn(Object, c_int) -> c_int,
    height: unsafe extern "C" fn(Object, c_int) -> c_int,
    plane: unsafe extern "C" fn(Object, c_int, *mut c_int) -> *const u8,
    release: unsafe extern "C" fn(Object),
}

static HEIF: LazyLock<Option<Heif>> = LazyLock::new(|| unsafe {
    let lib = Library::new("libheif.so.1").ok()?;
    // Loads the codecs that come as plugins.
    if let Ok(init) = lib.get::<unsafe extern "C" fn(*const c_void) -> HeifError>(b"heif_init\0") {
        init(null());
    }
    Some(Heif {
        context: *lib.get(b"heif_context_alloc\0").ok()?,
        free: *lib.get(b"heif_context_free\0").ok()?,
        limit: *lib.get(b"heif_context_set_maximum_image_size_limit\0").ok()?,
        read: *lib.get(b"heif_context_read_from_memory_without_copy\0").ok()?,
        primary: *lib.get(b"heif_context_get_primary_image_handle\0").ok()?,
        handle_width: *lib.get(b"heif_image_handle_get_width\0").ok()?,
        handle_height: *lib.get(b"heif_image_handle_get_height\0").ok()?,
        handle_release: *lib.get(b"heif_image_handle_release\0").ok()?,
        icc_size: *lib.get(b"heif_image_handle_get_raw_color_profile_size\0").ok()?,
        icc: *lib.get(b"heif_image_handle_get_raw_color_profile\0").ok()?,
        decode: *lib.get(b"heif_decode_image\0").ok()?,
        width: *lib.get(b"heif_image_get_width\0").ok()?,
        height: *lib.get(b"heif_image_get_height\0").ok()?,
        plane: *lib.get(b"heif_image_get_plane_readonly\0").ok()?,
        release: *lib.get(b"heif_image_release\0").ok()?,
        _lib: lib,
    })
});

/// An object of a library, let go of by its own function.
struct Owned(Object, unsafe extern "C" fn(Object));

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.1)(self.0) };
        }
    }
}

/// `width` by `height` in no more than `most` pixels.
fn sides(width: c_int, height: c_int, most: u64) -> Result<(usize, usize), String> {
    match (u32::try_from(width), u32::try_from(height)) {
        (Ok(w), Ok(h)) if w > 0 && h > 0 => {
            if u64::from(w) * u64::from(h) > most {
                Err(TOO_LARGE.to_owned())
            } else {
                Ok((w as usize, h as usize))
            }
        }
        _ => Err(NO_PICTURE.to_owned()),
    }
}

impl Heif {
    fn decode(&self, bytes: &[u8], most: u64) -> Result<DecodedImage, String> {
        // SAFETY: `bytes` outlives the context, each object is used before its owner is dropped,
        // and the plane is read within the size and stride the library gives for it.
        unsafe {
            let context = Owned((self.context)(), self.free);
            (self.limit)(context.0, most.isqrt().min(c_int::MAX as u64) as c_int);
            (self.read)(context.0, bytes.as_ptr().cast(), bytes.len(), null()).check()?;
            let mut handle = Owned(null_mut(), self.handle_release);
            (self.primary)(context.0, &mut handle.0).check()?;
            sides((self.handle_width)(handle.0), (self.handle_height)(handle.0), most)?;
            let mut icc = vec![0u8; (self.icc_size)(handle.0).min(LONGEST_ICC + 1)];
            let has_icc = !icc.is_empty()
                && icc.len() <= LONGEST_ICC
                && (self.icc)(handle.0, icc.as_mut_ptr().cast()).check().is_ok();
            let mut image = Owned(null_mut(), self.release);
            (self.decode)(handle.0, &mut image.0, RGB, RGBA, null()).check()?;
            // What was decoded may differ from what was claimed.
            let (w, h) = sides((self.width)(image.0, INTERLEAVED), (self.height)(image.0, INTERLEAVED), most)?;
            let mut stride = 0;
            let plane = (self.plane)(image.0, INTERLEAVED, &mut stride);
            let stride = usize::try_from(stride).unwrap_or(0);
            if plane.is_null() || stride < w * 4 {
                return Err("no pixels".to_owned());
            }
            let mut rgba = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                rgba.extend_from_slice(std::slice::from_raw_parts(plane.add(y * stride), w * 4));
            }
            Ok(DecodedImage { width: w as u32, height: h as u32, rgba, icc: has_icc.then_some(icc) })
        }
    }
}

#[repr(C)]
struct JxlPixelFormat {
    channels: u32,
    data: c_int,
    endianness: c_int,
    align: usize,
}

/// Four channels of `JXL_TYPE_UINT8`, rows without padding.
const PIXELS: JxlPixelFormat = JxlPixelFormat { channels: 4, data: 2, endianness: 0, align: 0 };
const JXL_SUCCESS: c_int = 0;
const JXL_NEED_OUT_BUFFER: c_int = 5;
const JXL_BASIC_INFO: c_int = 0x40;
const JXL_COLOR_ENCODING: c_int = 0x100;
const JXL_FULL_IMAGE: c_int = 0x1000;
/// `JXL_COLOR_PROFILE_TARGET_DATA`, the colours the pixels are given in.
const JXL_OF_PIXELS: c_int = 1;

/// The versions whose functions are the ones here; each has a name of its own.
const JXL_NAMES: [&str; 5] = ["libjxl.so.0.13", "libjxl.so.0.12", "libjxl.so.0.11", "libjxl.so.0.10", "libjxl.so.0.9"];

struct Jxl {
    _lib: Library,
    create: unsafe extern "C" fn(*const c_void) -> Object,
    destroy: unsafe extern "C" fn(Object),
    subscribe: unsafe extern "C" fn(Object, c_int) -> c_int,
    straight_alpha: unsafe extern "C" fn(Object, c_int) -> c_int,
    input: unsafe extern "C" fn(Object, *const u8, usize) -> c_int,
    close: unsafe extern "C" fn(Object),
    process: unsafe extern "C" fn(Object) -> c_int,
    basic_info: unsafe extern "C" fn(Object, *mut JxlBasicInfo) -> c_int,
    icc_size: unsafe extern "C" fn(Object, c_int, *mut usize) -> c_int,
    icc: unsafe extern "C" fn(Object, c_int, *mut u8, usize) -> c_int,
    out_size: unsafe extern "C" fn(Object, *const JxlPixelFormat, *mut usize) -> c_int,
    out: unsafe extern "C" fn(Object, *const JxlPixelFormat, *mut c_void, usize) -> c_int,
}

/// `JxlBasicInfo` as far as it is read here, in more room than the whole takes.
#[repr(C)]
struct JxlBasicInfo {
    has_container: c_int,
    width: u32,
    height: u32,
    /// Bits, their exponent, four numbers of brightness and three flags.
    skipped: [u32; 9],
    orientation: c_int,
    rest: [u64; 64],
}

static JXL: LazyLock<Option<Jxl>> = LazyLock::new(|| unsafe {
    let lib = JXL_NAMES.iter().find_map(|name| Library::new(name).ok())?;
    Some(Jxl {
        create: *lib.get(b"JxlDecoderCreate\0").ok()?,
        destroy: *lib.get(b"JxlDecoderDestroy\0").ok()?,
        subscribe: *lib.get(b"JxlDecoderSubscribeEvents\0").ok()?,
        straight_alpha: *lib.get(b"JxlDecoderSetUnpremultiplyAlpha\0").ok()?,
        input: *lib.get(b"JxlDecoderSetInput\0").ok()?,
        close: *lib.get(b"JxlDecoderCloseInput\0").ok()?,
        process: *lib.get(b"JxlDecoderProcessInput\0").ok()?,
        basic_info: *lib.get(b"JxlDecoderGetBasicInfo\0").ok()?,
        icc_size: *lib.get(b"JxlDecoderGetICCProfileSize\0").ok()?,
        icc: *lib.get(b"JxlDecoderGetColorAsICCProfile\0").ok()?,
        out_size: *lib.get(b"JxlDecoderImageOutBufferSize\0").ok()?,
        out: *lib.get(b"JxlDecoderSetImageOutBuffer\0").ok()?,
        _lib: lib,
    })
});

impl Jxl {
    fn decode(&self, bytes: &[u8], most: u64) -> Result<DecodedImage, String> {
        // SAFETY: `bytes` and `rgba` outlive the decoder that is told of them, and the buffer is
        // as long as the decoder says it has to be.
        unsafe {
            let (mut size, mut icc, mut rgba) = (None, None, Vec::<u8>::new());
            let decoder = Owned((self.create)(null()), self.destroy);
            let decoder = if decoder.0.is_null() { return Err(NO_PICTURE.to_owned()) } else { &decoder };
            (self.subscribe)(decoder.0, JXL_BASIC_INFO | JXL_COLOR_ENCODING | JXL_FULL_IMAGE);
            (self.straight_alpha)(decoder.0, 1);
            (self.input)(decoder.0, bytes.as_ptr(), bytes.len());
            (self.close)(decoder.0);
            loop {
                match (self.process)(decoder.0) {
                    JXL_BASIC_INFO => {
                        let mut about: JxlBasicInfo = std::mem::zeroed();
                        if (self.basic_info)(decoder.0, &mut about) != JXL_SUCCESS {
                            return Err(NO_PICTURE.to_owned());
                        }
                        let side = |v: u32| c_int::try_from(v).unwrap_or(c_int::MAX);
                        let (w, h) = sides(side(about.width), side(about.height), most)?;
                        // Turned upright by the decoder.
                        size = Some(if about.orientation > 4 { (h, w) } else { (w, h) });
                    }
                    JXL_COLOR_ENCODING => icc = self.profile(decoder.0),
                    JXL_NEED_OUT_BUFFER => {
                        let (w, h) = size.ok_or(NO_PICTURE)?;
                        let mut needed = 0;
                        let known = (self.out_size)(decoder.0, &PIXELS, &mut needed);
                        if known != JXL_SUCCESS || needed != w * h * 4 {
                            return Err("no pixels".to_owned());
                        }
                        rgba.resize(needed, 0);
                        if (self.out)(decoder.0, &PIXELS, rgba.as_mut_ptr().cast(), needed) != JXL_SUCCESS {
                            return Err("no pixels".to_owned());
                        }
                    }
                    JXL_FULL_IMAGE => {
                        let (w, h) = size.ok_or(NO_PICTURE)?;
                        return Ok(DecodedImage { width: w as u32, height: h as u32, rgba, icc });
                    }
                    _ => return Err(NO_PICTURE.to_owned()),
                }
            }
        }
    }

    unsafe fn profile(&self, decoder: Object) -> Option<Vec<u8>> {
        unsafe {
            let mut size = 0;
            let known = (self.icc_size)(decoder, JXL_OF_PIXELS, &mut size) == JXL_SUCCESS;
            if !known || size > LONGEST_ICC {
                return None;
            }
            let mut icc = vec![0; size];
            ((self.icc)(decoder, JXL_OF_PIXELS, icc.as_mut_ptr(), size) == JXL_SUCCESS).then_some(icc)
        }
    }
}
