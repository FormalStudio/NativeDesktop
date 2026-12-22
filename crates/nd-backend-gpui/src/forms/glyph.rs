//! Controls draw symbolic theme masks on Adwaita, Segoe Fluent Icons on Windows, and Lucide otherwise.

use std::f32::consts::PI;

use nd_components::Icon;
use nd_gpui::gpui::{
    self, AnyElement, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, SharedString, Styled,
    TransformationMatrix, canvas, point, radians,
};
use nd_icons::{Seg, Shape};

/// An icon drawn as one alpha mask: Lucide's strokes (round caps and joins), tinted by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Glyph(Icon, Option<&'static str>);

#[allow(non_upper_case_globals)]
impl Glyph {
    pub const Check: Glyph = Self::of(Icon::Check);
    pub const Dash: Glyph = Self::of(Icon::Minus);
    pub const Minus: Glyph = Self::of(Icon::Minus);
    pub const Plus: Glyph = Self::of(Icon::Plus);
    pub const ChevronDown: Glyph = Self::of(Icon::ChevronDown);
    pub const ChevronUp: Glyph = Self::of(Icon::ChevronUp);
    pub const ChevronLeft: Glyph = Self::of(Icon::ChevronLeft);
    pub const ChevronRight: Glyph = Self::of(Icon::ChevronRight);
    pub const Search: Glyph = Self::of(Icon::Search);
    pub const Clear: Glyph = Self::of(Icon::X);
    pub const LocateFixed: Glyph = Self::of(Icon::LocateFixed);
    pub const Person: Glyph = Self::of(Icon::User);
    pub const Reveal: Glyph = Self::of(Icon::Eye);

    pub const fn of(icon: Icon) -> Self {
        Glyph(icon, None)
    }

    /// The glyph for a Lucide icon name (what a button's `icon` carries), when nd or the app
    /// has an icon by that name.
    pub fn named(name: &str) -> Option<Self> {
        Icon::from_name(name).map(Self::of)
    }
}

fn arc_points(center: (f32, f32), radius: f32, start: f32, sweep: f32, segments: usize) -> Vec<(f32, f32)> {
    (0..=segments)
        .map(|i| {
            let a = start + sweep * i as f32 / segments as f32;
            (center.0 + radius * a.cos(), center.1 + radius * a.sin())
        })
        .collect()
}

fn stroke(bounds: Bounds<Pixels>, lines: &[Vec<(f32, f32)>], width: Pixels, color: Hsla, window: &mut gpui::Window) {
    let at = |(x, y): (f32, f32)| -> Point<Pixels> {
        point(bounds.origin.x + bounds.size.width * x, bounds.origin.y + bounds.size.height * y)
    };
    for line in lines {
        let mut path = PathBuilder::stroke(width);
        let mut points = line.iter();
        let Some(first) = points.next() else { continue };
        path.move_to(at(*first));
        for p in points {
            path.line_to(at(*p));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

/// `glyph` as an SVG on its own grid, its strokes `width` grid units thick.
fn svg(shape: &Shape, width: f32) -> String {
    use std::fmt::Write;
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {0} {0}" fill="none" stroke="black" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round">"#,
        shape.size
    );
    for piece in shape.paths {
        out.push_str(r#"<path d=""#);
        for seg in piece.segs {
            let _ = match *seg {
                Seg::Move(x, y) => write!(out, "M{x} {y}"),
                Seg::Line(x, y) => write!(out, "L{x} {y}"),
                Seg::Cubic(a, b, c, d, x, y) => write!(out, "C{a} {b} {c} {d} {x} {y}"),
                Seg::Close => write!(out, "Z"),
            };
        }
        out.push_str(if piece.filled { r#"" fill="black" stroke="none"/>"# } else { r#""/>"# });
    }
    out.push_str("</svg>");
    out
}

/// `glyph` drawn in `bounds`, its strokes `width` thick however big the box is, turned `turn`
/// radians clockwise about the box's centre. It is rasterized as one alpha mask and tinted once,
/// so where its strokes cross a translucent colour does not build up as overlapping paths do.
fn paint_glyph(
    glyph: Glyph,
    bounds: Bounds<Pixels>,
    color: Hsla,
    width: Pixels,
    turn: f32,
    window: &mut gpui::Window,
    cx: &gpui::App,
) {
    if bounds.size.width <= Pixels::ZERO {
        return;
    }
    let transformation = if turn == 0. {
        TransformationMatrix::unit()
    } else {
        let centre = bounds.center();
        let scale = window.scale_factor();
        TransformationMatrix::unit()
            .translate(centre.scale(scale))
            .rotate(radians(turn))
            .translate(centre.scale(-scale))
    };
    #[cfg(target_os = "linux")]
    if ADWAITA.get()
        && let Some((path, bytes)) = nd_icons::symbolic(
            glyph.0,
            glyph.1,
            bounds.size.width.as_f32().round().max(1.) as u32,
            window.scale_factor().ceil() as u32,
        )
    {
        if path.extension().is_some_and(|e| e == "png") {
            if let Some(image) = png_symbol(path, &bytes, color, window)
                && window.paint_image(bounds, bounds, Default::default(), image, 0, false).is_ok()
            {
                return;
            }
        } else if window
            .paint_svg(bounds, path.to_string_lossy().into_owned().into(), Some(&bytes), transformation, color, cx)
            .is_ok()
        {
            return;
        }
    }
    let Some(shape) = glyph.0.shape() else { return };
    // Rounded so every frame of a box this size names the same atlas tile.
    let units = (width / bounds.size.width * shape.size * 100.).round() / 100.;
    let key = SharedString::from(format!("nd-glyph/{}/{units}", glyph.0.lucide()));
    let _ = window.paint_svg(bounds, key, Some(svg(&shape, units).as_bytes()), transformation, color, cx);
}

#[cfg(target_os = "linux")]
fn tint_png(bytes: &[u8], color: Hsla) -> Option<image::RgbaImage> {
    let mut image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.into_rgba8();
    let [r, g, b, a] = u32::from(color.to_rgb()).to_be_bytes();
    for pixel in image.pixels_mut() {
        pixel.0 = [b, g, r, (u16::from(pixel[3]) * u16::from(a) / 255) as u8];
    }
    Some(image)
}

#[cfg(target_os = "linux")]
fn png_symbol(
    path: std::sync::Arc<std::path::Path>,
    bytes: &[u8],
    color: Hsla,
    window: &mut gpui::Window,
) -> Option<std::sync::Arc<gpui::RenderImage>> {
    use std::{cell::RefCell, collections::HashMap, path::Path, sync::Arc};
    type Cache = HashMap<(Arc<Path>, u32), Arc<gpui::RenderImage>>;
    thread_local! { static CACHE: RefCell<Cache> = RefCell::default(); }
    CACHE.with_borrow_mut(|cache| {
        let key = (path, u32::from(color.to_rgb()));
        if let Some(image) = cache.get(&key) {
            return Some(image.clone());
        }
        let image = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(tint_png(bytes, color)?)]));
        if cache.len() >= 128 {
            for (_, image) in cache.drain() {
                let _ = window.drop_image(image);
            }
        }
        cache.insert(key, image.clone());
        Some(image)
    })
}

/// [`glyph`] turned `turn` radians clockwise about its centre: a disclosure chevron mid-turn.
/// Segoe Fluent Icons' glyphs are text and do not turn: past halfway they show `then`.
pub(crate) fn turned_glyph(
    glyph: Glyph,
    then: Glyph,
    turn: f32,
    size: Pixels,
    color: Hsla,
    width: Pixels,
) -> AnyElement {
    if ICON_FONT.get() {
        return self::glyph(if turn.abs() < PI / 2. { glyph } else { then }, size, color, width);
    }
    canvas(|_, _, _| (), move |bounds, _, window, cx| paint_glyph(glyph, bounds, color, width, turn, window, cx))
        .size(size)
        .flex_none()
        .into_any_element()
}

/// `icon` drawn as [`glyph`] draws it, for chrome outside this crate (the OS hooks' window
/// controls).
pub fn icon_glyph(icon: Icon, symbolic: &'static str, size: Pixels, color: Hsla, width: Pixels) -> AnyElement {
    glyph(Glyph(icon, Some(symbolic)), size, color, width)
}

/// `glyph` in a `size` square.
pub(crate) fn glyph(glyph: Glyph, size: Pixels, color: Hsla, width: Pixels) -> AnyElement {
    if ICON_FONT.get()
        && let Some(code) = glyph.0.segoe_fluent()
    {
        return crate::fluent_icons::glyph(code, size, color).into_any_element();
    }
    canvas(|_, _, _| (), move |bounds, _, window, cx| paint_glyph(glyph, bounds, color, width, 0., window, cx))
        .size(size)
        .flex_none()
        .into_any_element()
}

thread_local! {
    #[cfg(target_os = "linux")]
    static ADWAITA: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };

    /// Whether [`glyph`] draws from Segoe Fluent Icons, for the window being built: the
    /// Fluent preset on Windows, the one OS that ships the font.
    static ICON_FONT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn set_icon_font(theme: &nd_theme::Theme) {
    #[cfg(target_os = "linux")]
    ADWAITA.set(theme.preset == nd_theme::Preset::Adwaita);
    ICON_FONT.set(cfg!(target_os = "windows") && theme.preset == nd_theme::Preset::Fluent);
}

/// An arc from `start` (radians, clockwise from three o'clock) through `sweep`, inset by half
/// the stroke so it stays inside a `size` square.
pub(crate) fn arc(size: Pixels, start: f32, sweep: f32, color: Hsla, width: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if sweep.abs() < 0.01 {
                return;
            }
            let inset = (width / bounds.size.width) / 2.;
            let segments = ((sweep.abs() / (2. * PI)) * 48.).ceil().max(4.) as usize;
            let points = arc_points((0.5, 0.5), 0.5 - inset, start, sweep, segments);
            stroke(bounds, &[points], width, color, window);
        },
    )
    .size(size)
    .flex_none()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nd_components::Icon;
    use nd_gpui::gpui::SvgRenderer;

    use super::{Glyph, svg};

    #[cfg(target_os = "linux")]
    #[test]
    fn symbolic_tint_replaces_rgb_and_multiplies_coverage() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([41, 5, 65, 128]));
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let ink = nd_gpui::gpui::rgba(0xff000080).into();
        assert_eq!(super::tint_png(bytes.get_ref(), ink).unwrap().as_raw(), &[0, 0, 255, 64]);
    }

    #[test]
    fn every_icon_parses_as_svg() {
        let renderer = SvgRenderer::new(Arc::new(()));
        for icon in Icon::ALL {
            let shape = icon.shape().unwrap_or_else(|| panic!("{} has no shape", icon.lucide()));
            if let Err(e) = renderer.parse_svg(svg(&shape, 2.).as_bytes()) {
                panic!("{}: {e}", icon.lucide());
            }
        }
    }

    #[test]
    fn a_name_resolves_to_a_glyph() {
        assert!(Glyph::named("trash").is_some());
        assert!(Glyph::named("no-such-icon").is_none());
    }
}
