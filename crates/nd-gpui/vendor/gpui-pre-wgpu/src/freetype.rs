//! Glyph masks from the system's FreeType, loaded and rendered as cairo does it for GTK 4. The
//! same library on the same outline gives the same pixels, so it is opened at run time and never
//! bundled. A library older than `MIN_VERSION` is refused.

use anyhow::{Context as _, Result};
use collections::HashMap;
use cosmic_text::{Font, fontdb};
use gpui::{FontHinting, FontRendering};
use libloading::Library;
use smallvec::SmallVec;
use std::{
    ffi::{c_int, c_long, c_uint, c_void},
    ptr,
    sync::{Arc, OnceLock},
};
use swash::{
    scale::image::{Content, Image},
    zeno::Placement,
};

/// The first version whose auto-hinter keeps a dot or an accent apart from the letter under it.
const MIN_VERSION: (c_int, c_int) = (2, 14);

/// A face for every weight and optical size on screen, with room for a few windows' worth.
const MAX_FACES: usize = 32;

/// A face's axes in the order of its `fvar` table, in design units.
pub(crate) type DesignCoords = SmallVec<[f32; 4]>;

#[derive(Default)]
pub(crate) struct FreeType {
    library: Option<(&'static Api, FtLibrary)>,
    faces: HashMap<FaceKey, Face>,
    /// Counts glyphs, to tell which face went unused longest.
    clock: u64,
}

/// The auto-hinter measures a face anew whenever its axes move, so every instance has its own.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FaceKey {
    font: fontdb::ID,
    /// 16.16 fixed point.
    coords: SmallVec<[c_long; 4]>,
}

struct Face {
    face: *mut FaceRec,
    size: c_long,
    used: u64,
    /// `face` reads the font's bytes for as long as it lives.
    _font: Arc<Font>,
}

// SAFETY: a FreeType library and its faces may move between threads and need one user at a time.
// Every method that touches them takes `&mut self`.
unsafe impl Send for FreeType {}
unsafe impl Sync for FreeType {}

impl Drop for FreeType {
    fn drop(&mut self) {
        if let Some((api, library)) = self.library {
            // SAFETY: the library is live, and its faces go with it before their bytes do.
            unsafe { (api.done_library)(library) };
        }
    }
}

impl FreeType {
    /// The mask of `glyph_id` at `size` device pixels, moved right and down by `offset` 64ths of a
    /// pixel. `None` where the system has no FreeType to draw it as GTK does.
    pub(crate) fn render(
        &mut self,
        font: &Arc<Font>,
        face_index: u32,
        coords: &DesignCoords,
        size: f32,
        glyph_id: u16,
        offset: (c_long, c_long),
        rendering: FontRendering,
    ) -> Result<Option<Image>> {
        let Some(api) = Api::get() else {
            return Ok(None);
        };
        let face = self.face(api, font, face_index, coords, size)?;
        let (load_flags, render_mode) = modes(rendering);
        // SAFETY: `face` is live, its slot holds the glyph loaded last, and the bitmap is read
        // before the next load replaces it.
        unsafe {
            check(
                (api.load_glyph)(face, glyph_id.into(), load_flags),
                "load a glyph",
            )?;
            let slot = (*face).glyph;
            (api.outline_translate)(&raw mut (*slot).outline, offset.0, -offset.1);
            check((api.render_glyph)(slot, render_mode), "render a glyph")?;
            let slot = &*slot;
            let bitmap = &slot.bitmap;
            let (width, height) = (bitmap.width as usize, bitmap.rows as usize);
            let mut data = Vec::with_capacity(width * height);
            for row in 0..height {
                let row = bitmap.buffer.offset(row as isize * bitmap.pitch as isize);
                data.extend((0..width).map(|x| {
                    if render_mode == RENDER_MODE_MONO {
                        if *row.add(x / 8) & (0x80 >> (x % 8)) == 0 {
                            0
                        } else {
                            255
                        }
                    } else {
                        *row.add(x)
                    }
                }));
            }
            let mut image = Image::new();
            image.content = Content::Mask;
            image.placement = Placement {
                left: slot.bitmap_left,
                top: slot.bitmap_top,
                width: width as u32,
                height: height as u32,
            };
            image.data = data;
            Ok(Some(image))
        }
    }

    fn face(
        &mut self,
        api: &'static Api,
        font: &Arc<Font>,
        face_index: u32,
        coords: &DesignCoords,
        size: f32,
    ) -> Result<*mut FaceRec> {
        let library = match self.library {
            Some((_, library)) => library,
            None => self.library.insert((api, api.start()?)).1,
        };
        self.clock += 1;
        let key = FaceKey {
            font: font.id(),
            coords: coords
                .iter()
                .map(|value| (value * 65536.).round() as c_long)
                .collect(),
        };
        if !self.faces.contains_key(&key) {
            if self.faces.len() >= MAX_FACES
                && let Some(oldest) = self
                    .faces
                    .iter()
                    .min_by_key(|(_, face)| face.used)
                    .map(|(key, _)| key.clone())
                && let Some(oldest) = self.faces.remove(&oldest)
            {
                // SAFETY: the face is live, and nothing refers to it once it is out of the map.
                unsafe { (api.done_face)(oldest.face) };
            }
            let face = open(api, library, font, face_index, &key.coords)?;
            self.faces.insert(key.clone(), face);
        }
        let face = self.faces.get_mut(&key).context("no face")?;
        face.used = self.clock;
        let size = (size * 64.).round() as c_long;
        if face.size != size {
            // SAFETY: `face` is live.
            check(
                unsafe { (api.set_char_size)(face.face, size, size, 0, 0) },
                "set the size",
            )?;
            face.size = size;
        }
        Ok(face.face)
    }
}

fn open(
    api: &Api,
    library: FtLibrary,
    font: &Arc<Font>,
    face_index: u32,
    coords: &[c_long],
) -> Result<Face> {
    let data = font.data();
    let mut face = ptr::null_mut();
    // SAFETY: the bytes outlive the face, which is kept next to the font that owns them.
    let error = unsafe {
        (api.new_memory_face)(
            library,
            data.as_ptr(),
            data.len() as c_long,
            face_index as c_long,
            &mut face,
        )
    };
    check(error, "open the font")?;
    if !coords.is_empty() {
        // SAFETY: `face` is live and `coords` holds as many values as it says.
        let error = unsafe {
            (api.set_var_design_coordinates)(face, coords.len() as c_uint, coords.as_ptr())
        };
        if let Err(error) = check(error, "set the axes") {
            // SAFETY: `face` is live and goes no further.
            unsafe { (api.done_face)(face) };
            return Err(error);
        }
    }
    Ok(Face {
        face,
        size: 0,
        used: 0,
        _font: Arc::clone(font),
    })
}

/// cairo's flags for a grayscale or an unsmoothed glyph (`_cairo_ft_options_merge`).
fn modes(rendering: FontRendering) -> (i32, c_int) {
    let hinting = match (rendering.hinting, rendering.antialias) {
        (FontHinting::None, _) => LOAD_NO_HINTING,
        (_, false) => LOAD_TARGET_MONO,
        (FontHinting::Slight, true) => LOAD_TARGET_LIGHT,
        (FontHinting::Full, true) => LOAD_TARGET_NORMAL,
    };
    let flags = hinting | LOAD_NO_BITMAP | LOAD_IGNORE_GLOBAL_ADVANCE_WIDTH;
    if rendering.antialias {
        (flags, RENDER_MODE_NORMAL)
    } else {
        (flags | LOAD_MONOCHROME, RENDER_MODE_MONO)
    }
}

fn check(error: c_int, what: &str) -> Result<()> {
    anyhow::ensure!(error == 0, "FreeType could not {what}: error {error}");
    Ok(())
}

const LOAD_NO_HINTING: i32 = 0x2;
const LOAD_NO_BITMAP: i32 = 0x8;
const LOAD_IGNORE_GLOBAL_ADVANCE_WIDTH: i32 = 0x200;
const LOAD_MONOCHROME: i32 = 0x1000;
const LOAD_TARGET_NORMAL: i32 = 0;
const LOAD_TARGET_LIGHT: i32 = 1 << 16;
const LOAD_TARGET_MONO: i32 = 2 << 16;
const RENDER_MODE_NORMAL: c_int = 0;
const RENDER_MODE_MONO: c_int = 2;

type FtLibrary = *mut c_void;

/// `FT_FaceRec` up to its glyph slot.
#[repr(C)]
struct FaceRec {
    _counts_and_flags: [c_long; 5],
    _names: [*mut c_void; 2],
    _num_fixed_sizes: c_int,
    _available_sizes: *mut c_void,
    _num_charmaps: c_int,
    _charmaps: *mut c_void,
    _generic: [*mut c_void; 2],
    _bbox: [c_long; 4],
    _metrics: [i16; 8],
    glyph: *mut GlyphSlotRec,
}

/// `FT_GlyphSlotRec` up to its outline.
#[repr(C)]
struct GlyphSlotRec {
    _owners: [*mut c_void; 3],
    _glyph_index: c_uint,
    _generic: [*mut c_void; 2],
    _metrics: [c_long; 8],
    _linear_advances: [c_long; 2],
    _advance: [c_long; 2],
    _format: c_uint,
    bitmap: Bitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
    outline: Outline,
}

#[repr(C)]
struct Bitmap {
    rows: c_uint,
    width: c_uint,
    pitch: c_int,
    buffer: *mut u8,
    _num_grays: u16,
    _pixel_mode: u8,
    _palette_mode: u8,
    _palette: *mut c_void,
}

#[repr(C)]
struct Outline {
    _counts: [u16; 2],
    _arrays: [*mut c_void; 3],
    _flags: c_int,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(FaceRec, glyph) == 152);
    assert!(offset_of!(GlyphSlotRec, bitmap) == 152 && offset_of!(GlyphSlotRec, outline) == 200);
};

struct Api {
    init_library: unsafe extern "C" fn(*mut FtLibrary) -> c_int,
    done_library: unsafe extern "C" fn(FtLibrary) -> c_int,
    library_version: unsafe extern "C" fn(FtLibrary, *mut c_int, *mut c_int, *mut c_int),
    new_memory_face:
        unsafe extern "C" fn(FtLibrary, *const u8, c_long, c_long, *mut *mut FaceRec) -> c_int,
    done_face: unsafe extern "C" fn(*mut FaceRec) -> c_int,
    set_var_design_coordinates: unsafe extern "C" fn(*mut FaceRec, c_uint, *const c_long) -> c_int,
    set_char_size: unsafe extern "C" fn(*mut FaceRec, c_long, c_long, c_uint, c_uint) -> c_int,
    load_glyph: unsafe extern "C" fn(*mut FaceRec, c_uint, i32) -> c_int,
    outline_translate: unsafe extern "C" fn(*const Outline, c_long, c_long),
    render_glyph: unsafe extern "C" fn(*mut GlyphSlotRec, c_int) -> c_int,
    _library: Library,
}

impl Api {
    /// The system's FreeType, or `None` with one warning where it is missing or too old.
    fn get() -> Option<&'static Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            Self::load()
                .inspect_err(|error| log::warn!("text is not drawn as GTK draws it: {error:#}"))
                .ok()
        })
        .as_ref()
    }

    fn load() -> Result<Self> {
        // SAFETY: FreeType's initialisers have no preconditions. fontconfig links the same
        // library, so this is mostly a second reference to a loaded one.
        let library = unsafe { Library::new("libfreetype.so.6") }?;
        fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T> {
            // SAFETY: each field's type is the C signature of the symbol it is loaded from.
            Ok(*unsafe { library.get::<T>(name.as_bytes()) }?)
        }
        let api = Self {
            init_library: symbol(&library, "FT_Init_FreeType")?,
            done_library: symbol(&library, "FT_Done_FreeType")?,
            library_version: symbol(&library, "FT_Library_Version")?,
            new_memory_face: symbol(&library, "FT_New_Memory_Face")?,
            done_face: symbol(&library, "FT_Done_Face")?,
            set_var_design_coordinates: symbol(&library, "FT_Set_Var_Design_Coordinates")?,
            set_char_size: symbol(&library, "FT_Set_Char_Size")?,
            load_glyph: symbol(&library, "FT_Load_Glyph")?,
            outline_translate: symbol(&library, "FT_Outline_Translate")?,
            render_glyph: symbol(&library, "FT_Render_Glyph")?,
            _library: library,
        };
        let library = api.start()?;
        let (mut major, mut minor, mut patch) = (0, 0, 0);
        // SAFETY: `library` is live until the second call.
        unsafe {
            (api.library_version)(library, &mut major, &mut minor, &mut patch);
            (api.done_library)(library);
        }
        anyhow::ensure!(
            (major, minor) >= MIN_VERSION,
            "FreeType {major}.{minor}.{patch} is older than {}.{}",
            MIN_VERSION.0,
            MIN_VERSION.1
        );
        Ok(api)
    }

    fn start(&self) -> Result<FtLibrary> {
        let mut library = ptr::null_mut();
        // SAFETY: `library` is a valid place for the handle.
        check(unsafe { (self.init_library)(&mut library) }, "start")?;
        Ok(library)
    }
}

#[cfg(test)]
mod tests {
    use crate::CosmicTextSystem;
    use gpui::{
        FontWeight, PlatformTextSystem as _, Point, RenderGlyphParams, TextRenderingMode, px,
    };
    use std::borrow::Cow;

    const IBM_PLEX: &[u8] =
        include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

    /// IBM Plex Sans has a 7.6 px x-height here, which FreeType scales to 8, and with it the
    /// 10.2 px capitals to 11 rows.
    #[test]
    fn capitals_fill_whole_pixel_rows() -> anyhow::Result<()> {
        let text_system = CosmicTextSystem::new_without_system_fonts("IBM Plex Sans");
        text_system.add_fonts(vec![Cow::Borrowed(IBM_PLEX)])?;
        let mut font = gpui::font("IBM Plex Sans");
        font.weight = FontWeight::NORMAL;
        let font_id = text_system.font_id(&font)?;
        assert_eq!(
            text_system.recommended_rendering_mode(font_id, px(14.6667)),
            TextRenderingMode::Grayscale
        );
        for subpixel_x in 0..4 {
            let params = RenderGlyphParams {
                font_id,
                glyph_id: text_system.glyph_for_char(font_id, 'H').unwrap(),
                font_size: px(14.6667),
                subpixel_variant: Point::new(subpixel_x, 0),
                scale_factor: 1.,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: 0,
            };
            let bounds = text_system.glyph_raster_bounds(&params)?;
            assert_eq!((bounds.origin.y.0, bounds.size.height.0), (-11, 11));
            let (size, mask) = text_system.rasterize_glyph(&params, bounds)?;
            let rows: Vec<_> = mask.chunks_exact(size.width.0 as usize).collect();
            assert_eq!(rows[0], rows[1]);
            assert_eq!(rows[0], rows[rows.len() - 1]);
        }
        Ok(())
    }
}
