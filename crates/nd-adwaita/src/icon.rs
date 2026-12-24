//! Icons as one alpha mask each: the icon theme's symbolic ones on Linux, Lucide's elsewhere, and
//! the arcs of spinners.

use std::f32::consts::PI;

use nd_gpui::gpui::{
    self, AnyElement, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, SharedString, Styled,
    TransformationMatrix, canvas, point, radians,
};
use nd_icons::{Icon, Seg, Shape};

/// An icon drawn as one alpha mask: Lucide's strokes (round caps and joins), tinted by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph(Icon, Option<&'static str>);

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

    /// `icon`, by `symbolic` in the icon theme.
    pub const fn symbolic(icon: Icon, symbolic: &'static str) -> Self {
        Glyph(icon, Some(symbolic))
    }

    pub fn icon(self) -> Icon {
        self.0
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn symbol(self, _: Pixels, _: f32) -> Option<(std::sync::Arc<str>, std::sync::Arc<[u8]>)> {
        None
    }

    /// The icon as the desktop's icon theme has it, with a key of its name and content.
    #[cfg(target_os = "linux")]
    pub(crate) fn symbol(self, size: Pixels, scale: f32) -> Option<(std::sync::Arc<str>, std::sync::Arc<[u8]>)> {
        if !ADWAITA.get() {
            return None;
        }
        nd_icons::symbolic(self.0, self.1, size.as_f32().round().max(1.) as u32, scale.ceil() as u32)
    }

    /// The mark inside a circled icon, for a button that is the circle itself.
    pub fn bare_mark(self, _size: Pixels, _scale: f32) -> Option<Self> {
        let fallback = self.0.fallback();
        let mark = Self::named(fallback.lucide().strip_prefix("circle-")?)?;
        #[cfg(target_os = "linux")]
        if self.0 != fallback && self.symbol(_size, _scale).is_some() {
            return None;
        }
        Some(mark)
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
pub fn paint_glyph(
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
    while let Some((key, bytes)) = glyph.symbol(bounds.size.width, window.scale_factor()) {
        if window.paint_svg_with_fit(bounds, key.clone().into(), Some(&bytes), transformation, color, true, cx).is_ok()
        {
            return;
        }
        // An atlas error can be transient. Only reject a symbol the SVG parser cannot read.
        if cx.svg_renderer().parse_svg(&bytes).is_ok() || !nd_icons::reject_symbol(&key) {
            break;
        }
    }
    let bounds = if glyph.1.is_some() {
        bounds.inset((bounds.size.width - gpui::px(12.)).max(Pixels::ZERO) / 2.)
    } else {
        bounds
    };
    let Some(shape) = glyph.0.shape() else { return };
    // Rounded so every frame of a box this size names the same atlas tile.
    let units = (width / bounds.size.width * shape.size * 100.).round() / 100.;
    let key = SharedString::from(format!("nd-glyph/{}/{units}", glyph.0.lucide()));
    let _ = window.paint_svg(bounds, key, Some(svg(&shape, units).as_bytes()), transformation, color, cx);
}

/// `glyph` in a `size` square.
pub fn glyph(glyph: Glyph, size: Pixels, color: Hsla, width: Pixels) -> AnyElement {
    turned_glyph(glyph, 0., size, color, width)
}

/// [`glyph`] turned `turn` radians clockwise about its centre: a disclosure chevron mid-turn.
pub fn turned_glyph(glyph: Glyph, turn: f32, size: Pixels, color: Hsla, width: Pixels) -> AnyElement {
    canvas(|_, _, _| (), move |bounds, _, window, cx| paint_glyph(glyph, bounds, color, width, turn, window, cx))
        .size(size)
        .flex_none()
        .into_any_element()
}

#[cfg(target_os = "linux")]
thread_local! {
    static ADWAITA: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Whether what this thread draws next takes the icon theme's symbolic icons, and with them the icons
/// that go over into each other. It does from the start; a program that draws another platform's look
/// with this crate turns it off for those windows.
pub fn use_symbolic(_on: bool) {
    #[cfg(target_os = "linux")]
    ADWAITA.set(_on);
}

/// An arc from `start` (radians, clockwise from three o'clock) through `sweep`, inset by half
/// the stroke so it stays inside a `size` square.
pub fn arc(size: Pixels, start: f32, sweep: f32, color: Hsla, width: Pixels) -> impl IntoElement {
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

    use nd_gpui::gpui::SvgRenderer;
    use nd_icons::Icon;

    use super::{Glyph, svg};

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_sets_nothing_up_has_the_desktops_icons() {
        use nd_gpui::gpui::px;
        nd_icons::set_desktop_theme("Adwaita");
        // On a thread of its own, as the switch is per thread.
        let icon = || Glyph::of(Icon::Folder).symbol(px(16.), 1.).is_some();
        std::thread::spawn(move || {
            assert!(icon());
            super::use_symbolic(false);
            assert!(!icon());
        })
        .join()
        .unwrap();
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
    fn symbolic_masks_fit_and_centre_non_square_view_boxes() {
        use nd_gpui::gpui::{DevicePixels, SvgSize, size};

        let renderer = SvgRenderer::new(Arc::new(()));
        let square = include_str!("../../nd-icons/lucide/icons/square.svg");
        for (width, height, expected) in
            [("24", "48", (14, 2, 33, 21)), ("48", "24", (2, 14, 21, 33)), ("24.03125", "24", (4, 4, 43, 43))]
        {
            let input = square
                .replace("0 0 24 24", &format!("0 0 {width} {height}"))
                .replace(r#"width="24""#, &format!(r#"width="{width}""#))
                .replace(r#"height="24""#, &format!(r#"height="{height}""#));
            let svg = renderer.parse_svg(input.as_bytes()).unwrap();
            let bounds = size(DevicePixels(48), DevicePixels(48));
            let image = renderer.render_parsed(&svg, SvgSize::Fit(bounds)).unwrap();
            assert_eq!(image.size(0), bounds);
            let ink = image.as_bytes(0).unwrap().as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] >= 128);
            let extent = ink.fold((48, 48, 0, 0), |(l, t, r, b), (i, _)| {
                let (x, y) = (i % 48, i / 48);
                (l.min(x), t.min(y), r.max(x), b.max(y))
            });
            assert_eq!(extent, expected, "{width} by {height}");
        }
    }

    #[test]
    fn symbolic_button_names_keep_their_fallback() {
        let icon = Icon::symbolic("view-grid-symbolic", Icon::Image);
        assert_eq!(Glyph::named(icon.lucide()), Some(Glyph::of(icon)));
        assert_eq!(icon.shape(), Icon::Image.shape());
        assert_eq!(icon.sf_symbols(), Icon::Image.sf_symbols());
        #[cfg(not(target_os = "linux"))]
        assert_eq!(icon, Icon::Image);
    }

    #[test]
    fn a_name_resolves_to_a_glyph() {
        assert!(Glyph::named("trash").is_some());
        assert!(Glyph::named("no-such-icon").is_none());
    }
}
