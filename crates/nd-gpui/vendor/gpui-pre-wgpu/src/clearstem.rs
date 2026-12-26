//! Linux outline masks. Curve adapted from clearstem 0.1.0, darken.rs
//! (aurora-silicon/clearstem fb0ed29b), MIT, see LICENSE-CLEARSTEM.

use gpui::{RenderGlyphParams, SUBPIXEL_VARIANTS_X};
use swash::{
    scale::{
        Source,
        image::{Content, Image},
        outline::Outline,
    },
    zeno::{Format, Mask, Origin, Placement, Vector, Verb},
};

/// Total expansion in device pixels. The scaled stem is in thousandths of a pixel.
fn darkening(ppem: f32, weight: f32, contours: usize) -> f32 {
    if !ppem.is_finite() || ppem < 4.0 {
        return 0.0;
    }
    let w = weight.clamp(100.0, 900.0);
    let stem = if w <= 400.0 {
        48.0 + (w - 100.0) * 27.0 / 300.0
    } else if w <= 700.0 {
        75.0 + (w - 400.0) * 26.0 / 300.0
    } else {
        101.0 + (w - 700.0) * 17.0 / 200.0
    };
    let x = stem * ppem;
    let expansion = if x < 500.0 {
        325.0
    } else if x < 1000.0 {
        325.0 - 75.0 * (x - 500.0) / 500.0
    } else if x < 1667.0 {
        250.0 - 50.0 * (x - 1000.0) / 667.0
    } else if x < 2333.0 {
        200.0 - 200.0 * (x - 1667.0) / 666.0
    } else {
        return 0.0;
    };
    expansion / 1000.0 * (6.0 / contours.max(6) as f32)
}

pub(crate) fn render(mut outline: Outline, params: &RenderGlyphParams, weight: u16) -> Image {
    if outline.points().is_empty() {
        return Image::new();
    }
    let ppem = f32::from(params.font_size) * params.scale_factor;
    let half = expand(&mut outline, ppem, weight);
    // GPUI already quantized in device pixels. Positive y goes down on screen.
    let variant = params.subpixel_variant;
    let offset = Vector::new(variant.x as f32, -(variant.y as f32)) / SUBPIXEL_VARIANTS_X as f32 - half;
    raster(&outline, offset, params.subpixel_rendering, 0)
}

fn expand(outline: &mut Outline, ppem: f32, weight: u16) -> Vector {
    let contours = outline.verbs().iter().filter(|v| **v == Verb::MoveTo).count();
    let expansion = darkening(ppem, f32::from(weight), contours);
    // Swash adds the strength on each side and shifts by it. Keep the centre
    // fixed, with two thirds as much expansion on the vertical axis.
    let half = Vector::new(expansion * 0.5, expansion / 3.0);
    if expansion > 0.0 {
        outline.embolden(half.x, half.y);
    }
    half
}

/// Enclose the expanded control points and both outer LCD samples. The test
/// draws the same path with an extra margin and checks every pixel outside.
fn raster(outline: &Outline, offset: Vector, lcd: bool, margin: i32) -> Image {
    let (format, content, fringe) =
        if lcd { (Format::subpixel_bgra(), Content::SubpixelMask, 0.3) } else { (Format::Alpha, Content::Mask, 0.0) };
    let bounds = outline.bounds();
    let left = (bounds.min.x + offset.x - fringe).floor() as i32 - margin;
    let bottom = (bounds.min.y + offset.y).floor() as i32 - margin;
    let right = (bounds.max.x + offset.x + fringe).ceil() as i32 + margin;
    let top = (bounds.max.y + offset.y).ceil() as i32 + margin;
    let width = (right - left) as u32;
    let height = (top - bottom) as u32;
    let (data, _) = Mask::new(outline.path())
        .format(format)
        .origin(Origin::BottomLeft)
        .size(width, height)
        .offset(offset - Vector::new(left as f32, bottom as f32))
        .render();
    Image { source: Source::Outline, content, placement: Placement { left, top, width, height }, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearstem_curve_follows_size_weight_and_contours() {
        let regular = darkening(14., 400., 2);
        assert!((regular - 0.246252).abs() < 0.000001);
        assert!((darkening(14., 200., 2) - 0.2803).abs() < 0.000001);
        assert!(regular > darkening(14., 800., 2));
        assert_eq!(darkening(48., 400., 2), 0.);
        assert!((darkening(14., 400., 14) - regular * 6. / 14.).abs() < 0.000001);
        assert_eq!(darkening(14., 400., 6), regular);
    }

    #[test]
    fn clearstem_keeps_the_whole_mask_at_ui_sizes() {
        use swash::{FontRef, scale::ScaleContext};
        let font = FontRef::from_index(PLEX, 0).unwrap();
        let mut context = ScaleContext::new();
        for ppem in 8..=48 {
            let mut scaler = context.builder(font).size(ppem as f32).hint(false).build();
            for c in "ÁfgyjW8".chars() {
                let mut outline = scaler.scale_outline(font.charmap().map(c)).unwrap();
                let half = expand(&mut outline, ppem as f32, 400);
                for lcd in [false, true] {
                    for phase in [0., 0.25, 0.5, 0.75] {
                        let shift = Vector::new(phase, -phase) - half;
                        let tight = raster(&outline, shift, lcd, 0);
                        let padded = raster(&outline, shift, lcd, 2);
                        let p = tight.placement;
                        let channels = if lcd { 4 } else { 1 };
                        let stride = padded.placement.width as usize * channels;
                        assert_eq!(tight.data.len(), (p.width * p.height) as usize * channels);
                        for (y, row) in padded.data.chunks_exact(stride).enumerate() {
                            if y < 2 || y >= p.height as usize + 2 {
                                assert!(row.iter().all(|&a| a == 0), "{c} {ppem}");
                            } else {
                                assert!(
                                    row[..2 * channels].iter().chain(&row[stride - 2 * channels..]).all(|&a| a == 0),
                                    "{c} {ppem}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    use gpui::{FontHinting, FontRendering, FontSmoothing, FontSmoothing::*, PlatformTextSystem, px};

    const PLEX: &[u8] = include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

    fn sample(font: &[u8], antialias: bool) -> anyhow::Result<(crate::CosmicTextSystem, RenderGlyphParams)> {
        let text = crate::CosmicTextSystem::new_without_system_fonts("IBM Plex Sans");
        text.add_fonts(vec![font.to_vec().into()])?;
        text.set_font_rendering(FontRendering { antialias, hinting: FontHinting::None, ..Default::default() });
        let font_id = text.font_id(&gpui::font("IBM Plex Sans"))?;
        let params = RenderGlyphParams {
            font_id,
            glyph_id: text.glyph_for_char(font_id, 'g').unwrap(),
            font_size: px(14.),
            scale_factor: 1.5,
            subpixel_rendering: false,
            subpixel_variant: Default::default(),
            is_emoji: false,
            dilation: 0,
        };
        Ok((text, params))
    }

    fn rasterized(
        text: &crate::CosmicTextSystem,
        params: &RenderGlyphParams,
        mode: FontSmoothing,
    ) -> anyhow::Result<(gpui::Bounds<gpui::DevicePixels>, FontSmoothing, Vec<u8>)> {
        text.set_font_smoothing(mode);
        let (bounds, curve) = text.glyph_raster_info(params)?;
        Ok((bounds, curve, text.rasterize_glyph(params, bounds)?.1))
    }

    #[test]
    fn clearstem_respects_disabled_antialiasing() -> anyhow::Result<()> {
        let (text, params) = sample(PLEX, false)?;
        let standard = rasterized(&text, &params, Standard)?;
        assert_eq!(standard.1, Standard);
        assert!(standard.2.iter().all(|&a| a == 0 || a == 255));
        for mode in [Natural, Oled] {
            assert_eq!(rasterized(&text, &params, mode)?, standard);
        }
        Ok(())
    }

    #[test]
    fn clearstem_preserves_exact_bitmap_and_its_coverage() -> anyhow::Result<()> {
        // Add a 2 by 2 grey strike for just 'g' at 21 ppem. Reuse the first two
        // directory slots (DSIG and GDEF) to keep table tags sorted.
        let mut font = PLEX.to_vec();
        let id = swash::FontRef::from_index(&font, 0).unwrap().charmap().map('g').to_be_bytes();
        let mut eblc = [0u8; 80];
        eblc[..20].copy_from_slice(&[0, 2, 0, 0, 0, 0, 0, 1, 0, 0, 0, 56, 0, 0, 0, 24, 0, 0, 0, 1]);
        for offset in [48, 50, 56, 58] {
            eblc[offset..offset + 2].copy_from_slice(&id);
        }
        eblc[52..56].copy_from_slice(&[21, 21, 8, 1]);
        // Index format 1, image format 1, small metrics and four alpha bytes.
        eblc[60..].copy_from_slice(&[0, 0, 0, 8, 0, 1, 0, 1, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 9]);
        let ebdt = [0, 2, 0, 0, 2, 2, 0, 2, 2, 0, 85, 170, 255];
        for (slot, tag, data) in [(12, b"EBDT", &ebdt[..]), (28, b"EBLC", &eblc[..])] {
            let start = font.len() as u32;
            font[slot..slot + 4].copy_from_slice(tag);
            font[slot + 8..slot + 12].copy_from_slice(&start.to_be_bytes());
            font[slot + 12..slot + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
            font.extend_from_slice(data);
            font.resize(font.len().next_multiple_of(4), 0);
        }
        let (text, mut params) = sample(&font, true)?;
        for lcd in [false, true] {
            params.subpixel_rendering = lcd;
            let standard = rasterized(&text, &params, Standard)?;
            assert_eq!(standard.1, Standard);
            if !lcd {
                assert_eq!(standard.2, [0, 85, 170, 255]);
            }
            for mode in [Natural, Oled] {
                assert_eq!(rasterized(&text, &params, mode)?, standard);
            }
        }
        params.scale_factor = 1.;
        assert_eq!(rasterized(&text, &params, Oled)?.1, Oled);
        params.scale_factor = 1.5;
        params.glyph_id = text.glyph_for_char(params.font_id, 'h').unwrap();
        assert_eq!(rasterized(&text, &params, Natural)?.1, Natural);
        Ok(())
    }

    #[test]
    fn clearstem_empty_at_invalid_device_sizes() -> anyhow::Result<()> {
        let (text, mut params) = sample(PLEX, true)?;
        for mode in [Natural, Oled] {
            text.set_font_smoothing(mode);
            for size in [0., -1., f32::NAN, f32::INFINITY] {
                for (font_size, scale) in [(size, 1.5), (14., size)] {
                    params.font_size = px(font_size);
                    params.scale_factor = scale;
                    let bounds = text.glyph_raster_bounds(&params)?;
                    assert_eq!(bounds, gpui::Bounds::default(), "{mode:?} at {font_size} x {scale}");
                }
            }
        }
        Ok(())
    }

    fn ink_centre(
        text: &crate::CosmicTextSystem,
        params: &RenderGlyphParams,
        mode: FontSmoothing,
    ) -> anyhow::Result<Vector> {
        let (bounds, curve, pixels) = rasterized(text, params, mode)?;
        assert_eq!(curve, mode);
        let mut ink = 0.;
        let mut moment = Vector::new(0., 0.);
        for (row, line) in pixels.chunks_exact(bounds.size.width.0 as usize).enumerate() {
            for (col, &alpha) in line.iter().enumerate() {
                let x = bounds.origin.x.0 + col as i32;
                let y = bounds.origin.y.0 + row as i32;
                ink += f32::from(alpha);
                moment = moment + Vector::new(x as f32, y as f32) * f32::from(alpha);
            }
        }
        Ok(moment / ink)
    }

    #[test]
    fn clearstem_centres_darkening_on_the_unhinted_outline() -> anyhow::Result<()> {
        let (text, mut params) = sample(PLEX, true)?;
        params.scale_factor = 1.;
        // The stems of H balance around its centre on both axes at 14 ppem.
        params.glyph_id = text.glyph_for_char(params.font_id, 'H').unwrap();
        let delta = ink_centre(&text, &params, Natural)? - ink_centre(&text, &params, Standard)?;
        assert!(delta.x.abs() < 0.05 && delta.y.abs() < 0.05, "{delta:?}");
        Ok(())
    }

    #[test]
    fn clearstem_vertical_phases_follow_freetype() -> anyhow::Result<()> {
        let (text, mut params) = sample(PLEX, true)?;
        let standard = ink_centre(&text, &params, Standard)?.y;
        let natural = ink_centre(&text, &params, Natural)?.y;
        for phase in 1..=3 {
            params.subpixel_variant.y = phase;
            let ft = ink_centre(&text, &params, Standard)?.y - standard;
            let shift = ink_centre(&text, &params, Natural)?.y - natural;
            assert!((ft - f32::from(phase) / 4.).abs() < 0.05, "{phase}: {ft}");
            assert!((shift - ft).abs() < 0.05, "{phase}: {ft} {shift}");
        }
        Ok(())
    }

    #[test]
    fn clearstem_does_not_move_text_or_keep_an_old_mask() -> anyhow::Result<()> {
        let (text, params) = sample(PLEX, true)?;
        let font_id = params.font_id;
        let glyph_id = params.glyph_id;
        let metrics = || -> anyhow::Result<_> {
            let m = text.font_metrics(font_id);
            Ok((m.ascent, m.descent, m.line_gap, text.advance_at_size(font_id, glyph_id, params.font_size)?))
        };
        let mask = || -> anyhow::Result<_> {
            let bounds = text.glyph_raster_bounds(&params)?;
            Ok((bounds, text.rasterize_glyph(&params, bounds)?.1))
        };
        let reference = mask()?;
        let layout = metrics()?;
        text.set_font_smoothing(Natural);
        let natural = mask()?;
        assert_ne!(natural, reference);
        assert_eq!(metrics()?, layout);
        text.set_font_smoothing(Oled);
        assert_eq!(mask()?, natural);
        assert_eq!(metrics()?, layout);
        text.set_font_smoothing(Standard);
        assert_eq!(mask()?, reference);
        assert_eq!(metrics()?, layout);
        Ok(())
    }

    #[test]
    fn clearstem_blends_half_coverage_once() -> anyhow::Result<()> {
        use gpui::{
            AtlasKey, Bounds, ContentMask, FontId, GlyphId, MonochromeSprite, PlatformHeadlessRenderer, Quad, Scene,
            SubpixelSprite, TransformationMatrix, black, point, size, white,
        };
        let mut renderer = crate::WgpuHeadlessRenderer::new()?;
        let atlas = renderer.sprite_atlas();
        let pixels = size(8.into(), 8.into());
        let bounds = Bounds { origin: point(0.0.into(), 0.0.into()), size: size(8.0.into(), 8.0.into()) };
        let content_mask = ContentMask { bounds };
        let transformation = TransformationMatrix::unit();
        let mut scene = Scene::default();
        for lcd in [false, true] {
            if lcd && !crate::WgpuContext::new_headless()?.0.supports_dual_source_blending() {
                continue;
            }
            let key = AtlasKey::Glyph(RenderGlyphParams {
                font_id: FontId(0),
                glyph_id: GlyphId(1),
                font_size: px(12.),
                scale_factor: 1.,
                subpixel_rendering: lcd,
                subpixel_variant: Default::default(),
                is_emoji: false,
                dilation: 0,
            });
            let bytes = vec![128u8; if lcd { 256 } else { 64 }];
            let tile = atlas.get_or_insert_with(key, &mut || Ok(Some((pixels, bytes.clone().into()))))?.unwrap();
            for (mode, dark, light) in [(FontSmoothing::Natural, 161, 174), (FontSmoothing::Oled, 97, 118)] {
                let pad = mode as u32;
                for (color, background, expected) in
                    [(black(), white(), dark), (white(), black(), light), (white().opacity(0.5), black(), light / 2)]
                {
                    scene.clear();
                    scene.insert_primitive(Quad {
                        order: 0,
                        border_style: gpui::BorderStyle::Solid,
                        bounds,
                        content_mask,
                        background: background.into(),
                        border_color: background,
                        corner_radii: Default::default(),
                        border_widths: Default::default(),
                    });
                    if lcd {
                        scene.insert_primitive(SubpixelSprite {
                            order: 0,
                            pad,
                            tile,
                            bounds,
                            content_mask,
                            color,
                            transformation,
                        });
                    } else {
                        scene.insert_primitive(MonochromeSprite {
                            order: 0,
                            pad,
                            tile,
                            bounds,
                            content_mask,
                            color,
                            transformation,
                        });
                    }
                    scene.finish();
                    let image = renderer.render_scene_to_image(&scene, pixels)?;
                    let actual = image.get_pixel(4, 4).0;
                    assert!(
                        actual[..3].iter().all(|v| v.abs_diff(expected) <= 1),
                        "{mode:?} lcd={lcd}: {actual:?}, expected {expected}"
                    );
                }
            }
        }
        Ok(())
    }
}
