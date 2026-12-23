//! Glyph masks as GTK 4 draws them: FreeType's light hinting mode, which fits outlines to the
//! pixel grid vertically and leaves widths and advances alone.

use anyhow::{Context as _, Result};
use collections::HashMap;
use cosmic_text::{
    Font, fontdb,
    skrifa::{
        FontRef, GlyphId, MetadataProvider as _,
        instance::{NormalizedCoord, Size},
        outline::{
            DrawSettings, Engine, GlyphStyles, HintingInstance, HintingOptions,
            OutlineGlyphCollection, OutlineGlyphFormat, OutlinePen, SmoothMode, Target,
        },
    },
};
use swash::{
    scale::image::{Content, Image},
    zeno::{Command, Format, Mask, Origin, PathBuilder as _, Vector},
};

/// One per font, weight and pixel size; a window shows a few dozen at most.
const MAX_INSTANCES: usize = 64;

#[derive(PartialEq, Eq, Hash)]
struct InstanceKey {
    font: fontdb::ID,
    coords: Vec<i16>,
    /// 26.6 fixed point, the precision FreeType takes sizes in.
    size: u32,
}

#[derive(Default)]
pub(crate) struct SlightHinting {
    styles: HashMap<fontdb::ID, Option<GlyphStyles>>,
    instances: HashMap<InstanceKey, Option<HintingInstance>>,
}

impl SlightHinting {
    /// The mask of `glyph_id` at `size` device pixels, `offset` device pixels right of and above
    /// the pixel grid. `None` when the font has no outline for it.
    pub(crate) fn render(
        &mut self,
        font: &Font,
        face_index: u32,
        coords: &[i16],
        size: f32,
        glyph_id: u16,
        offset: Vector,
    ) -> Result<Option<Image>> {
        let outlines = FontRef::from_index(font.data(), face_index)
            .context("unreadable font")?
            .outline_glyphs();
        let Some(glyph) = outlines.get(GlyphId::from(glyph_id)) else {
            return Ok(None);
        };

        let key = InstanceKey {
            font: font.id(),
            coords: coords.to_vec(),
            size: (size * 64.).round() as u32,
        };
        let size = Size::new(key.size as f32 / 64.);
        let location: Vec<_> = coords
            .iter()
            .map(|&coord| NormalizedCoord::from_bits(coord))
            .collect();
        if self.instances.len() >= MAX_INSTANCES && !self.instances.contains_key(&key) {
            self.instances.clear();
        }
        let styles = &mut self.styles;
        let instance = self.instances.entry(key).or_insert_with(|| {
            let styles = styles
                .entry(font.id())
                .or_insert_with(|| autohinted(&outlines).then(|| GlyphStyles::new(&outlines)));
            let options = HintingOptions {
                engine: match styles {
                    Some(styles) => Engine::Auto(Some(styles.clone())),
                    None => Engine::Interpreter,
                },
                target: Target::from(SmoothMode::Light),
            };
            HintingInstance::new(&outlines, size, location.as_slice(), options).ok()
        });

        let mut path = Path::default();
        let hinted = instance.as_ref().is_some_and(|instance| {
            glyph
                .draw(DrawSettings::hinted(instance, false), &mut path)
                .is_ok()
        });
        if !hinted {
            path.0.clear();
            glyph
                .draw(DrawSettings::unhinted(size, location.as_slice()), &mut path)
                .map_err(|error| anyhow::anyhow!("drawing glyph {glyph_id}: {error}"))?;
        }

        let (data, placement) = Mask::new(&path.0)
            .format(Format::Alpha)
            .origin(Origin::BottomLeft)
            .offset(offset)
            .render_offset(offset)
            // Sizes the mask first; without it `placement.top` leaves the height out.
            .inspect(|_, _, _| {})
            .render();
        let mut image = Image::new();
        image.content = Content::Mask;
        image.placement = placement;
        image.data = data;
        Ok(Some(image))
    }
}

/// FreeType's choice in light mode: its CFF hinter is light by itself, TrueType outlines go
/// through the auto-hinter whatever instructions they carry, except in fonts that draw wrong
/// without them.
fn autohinted(outlines: &OutlineGlyphCollection) -> bool {
    outlines.format() == Some(OutlineGlyphFormat::Glyf) && !outlines.require_interpreter()
}

#[derive(Default)]
struct Path(Vec<Command>);

impl OutlinePen for Path {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to((cx, cy), (x, y));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.curve_to((cx0, cy0), (cx1, cy1), (x, y));
    }

    fn close(&mut self) {
        self.0.close();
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
