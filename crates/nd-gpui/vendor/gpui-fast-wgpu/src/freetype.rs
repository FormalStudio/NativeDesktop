//! Glyph masks from the system's FreeType, loaded and rendered as cairo does it for GTK 4. The
//! same library on the same outline gives the same pixels, whatever its version does to them.

use anyhow::{Context as _, Result};
use collections::HashMap;
use cosmic_text::{Font, fontdb};
use freetype_sys::*;
use gpui::{FontHinting, FontRendering};
use smallvec::SmallVec;
use std::{ptr, sync::Arc};
use swash::{
    scale::image::{Content, Image},
    zeno::Placement,
};

/// A face's axes in the order of its `fvar` table, in design units.
pub(crate) type DesignCoords = SmallVec<[f32; 4]>;

#[derive(Default)]
pub(crate) struct FreeType {
    library: Option<FT_Library>,
    faces: HashMap<fontdb::ID, Face>,
}

struct Face {
    face: FT_Face,
    size: FT_F26Dot6,
    coords: DesignCoords,
    /// `face` reads the font's bytes for as long as it lives.
    _font: Arc<Font>,
}

// SAFETY: a FreeType library and its faces may move between threads and need one user at a time.
// Every method that touches them takes `&mut self`.
unsafe impl Send for FreeType {}
unsafe impl Sync for FreeType {}

impl Drop for FreeType {
    fn drop(&mut self) {
        if let Some(library) = self.library {
            // SAFETY: the library is live, and its faces go with it before their bytes do.
            unsafe { FT_Done_FreeType(library) };
        }
    }
}

impl FreeType {
    /// The mask of `glyph_id` at `size` device pixels, moved right and down by `offset` 64ths of a
    /// pixel.
    pub(crate) fn render(
        &mut self,
        font: &Arc<Font>,
        face_index: u32,
        coords: &DesignCoords,
        size: f32,
        glyph_id: u16,
        offset: (FT_Pos, FT_Pos),
        rendering: FontRendering,
    ) -> Result<Image> {
        let face = self.face(font, face_index, coords, size)?;
        let (load_flags, render_mode) = modes(rendering);
        // SAFETY: `face` is live, its slot holds the glyph loaded last, and the bitmap is read
        // before the next load replaces it.
        unsafe {
            check(FT_Load_Glyph(face, glyph_id.into(), load_flags), "load")?;
            let slot = &mut *(*face).glyph;
            FT_Outline_Translate(&slot.outline, offset.0, -offset.1);
            check(FT_Render_Glyph(slot, render_mode), "render")?;
            let bitmap = &slot.bitmap;
            let (width, height) = (bitmap.width as usize, bitmap.rows as usize);
            let mut data = Vec::with_capacity(width * height);
            for row in 0..height {
                let row = bitmap.buffer.offset(row as isize * bitmap.pitch as isize);
                data.extend((0..width).map(|x| {
                    if render_mode == FT_RENDER_MODE_MONO {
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
            Ok(image)
        }
    }

    fn face(
        &mut self,
        font: &Arc<Font>,
        face_index: u32,
        coords: &DesignCoords,
        size: f32,
    ) -> Result<FT_Face> {
        let library = match self.library {
            Some(library) => library,
            None => {
                let mut library = ptr::null_mut();
                // SAFETY: `library` is a valid place for the handle.
                check(unsafe { FT_Init_FreeType(&mut library) }, "start")?;
                *self.library.insert(library)
            }
        };
        if !self.faces.contains_key(&font.id()) {
            let data = font.data();
            let mut face = ptr::null_mut();
            // SAFETY: the bytes outlive the face, which is kept next to the font that owns them.
            let error = unsafe {
                FT_New_Memory_Face(
                    library,
                    data.as_ptr(),
                    data.len() as FT_Long,
                    face_index as FT_Long,
                    &mut face,
                )
            };
            check(error, "open the font")?;
            let face = Face {
                face,
                size: 0,
                coords: DesignCoords::new(),
                _font: Arc::clone(font),
            };
            self.faces.insert(font.id(), face);
        }
        let face = self.faces.get_mut(&font.id()).context("no face")?;
        if face.coords != *coords {
            let mut fixed: SmallVec<[FT_Fixed; 4]> = coords
                .iter()
                .map(|value| (value * 65536.).round() as FT_Fixed)
                .collect();
            // SAFETY: `face` is live and `fixed` holds as many values as it says.
            let error = unsafe {
                FT_Set_Var_Design_Coordinates(face.face, fixed.len() as FT_UInt, fixed.as_mut_ptr())
            };
            check(error, "set the axes")?;
            face.coords = coords.clone();
        }
        let size = (size * 64.).round() as FT_F26Dot6;
        if face.size != size {
            // SAFETY: `face` is live.
            check(
                unsafe { FT_Set_Char_Size(face.face, size, size, 0, 0) },
                "set the size",
            )?;
            face.size = size;
        }
        Ok(face.face)
    }
}

/// cairo's flags for a grayscale or an unsmoothed glyph (`_cairo_ft_options_merge`).
fn modes(rendering: FontRendering) -> (FT_Int32, FT_Render_Mode) {
    let hinting = match (rendering.hinting, rendering.antialias) {
        (FontHinting::None, _) => FT_LOAD_NO_HINTING,
        (_, false) => FT_LOAD_TARGET_MONO,
        (FontHinting::Slight, true) => FT_LOAD_TARGET_LIGHT,
        (FontHinting::Full, true) => FT_LOAD_TARGET_NORMAL,
    };
    let flags = hinting | FT_LOAD_NO_BITMAP | FT_LOAD_IGNORE_GLOBAL_ADVANCE_WIDTH;
    if rendering.antialias {
        (flags, FT_RENDER_MODE_NORMAL)
    } else {
        (flags | FT_LOAD_MONOCHROME, FT_RENDER_MODE_MONO)
    }
}

fn check(error: FT_Error, what: &str) -> Result<()> {
    anyhow::ensure!(error == 0, "FreeType could not {what}: error {error}");
    Ok(())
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
