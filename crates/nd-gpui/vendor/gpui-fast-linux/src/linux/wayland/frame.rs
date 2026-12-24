//! The shadow and resize edges of a client-decorated toplevel ([`gpui::ClientFrame`]), on
//! subsurfaces below and around the window's own surface. The window's surface stays exactly its
//! window geometry, so nothing the window lays out, hit-tests or anchors has to know of a margin.
//! Each piece is drawn once and the compositor stretches the edges, so a resize only moves them.

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;

use gpui::{BoxShadow, ClientFrame, Bounds, Pixels, Point, ResizeEdge, Rgba, Size, Tiling, point, px, size};
use wayland_backend::client::ObjectId;
use wayland_client::Proxy;
use wayland_client::protocol::{wl_buffer, wl_shm, wl_subsurface, wl_surface};
use wayland_protocols::wp::viewporter::client::wp_viewport;

use crate::linux::Globals;

/// How far each piece reaches under the window, so the two surfaces leave no seam between them.
const UNDERLAP: i32 = 2;

/// Which end of the window an axis of a piece sits at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    Start,
    Middle,
    End,
}

/// The eight pieces, as the spans of their two axes.
const PIECES: [(Span, Span); 8] = [
    (Span::Start, Span::Start),
    (Span::Middle, Span::Start),
    (Span::End, Span::Start),
    (Span::Start, Span::Middle),
    (Span::End, Span::Middle),
    (Span::Start, Span::End),
    (Span::Middle, Span::End),
    (Span::End, Span::End),
];

/// How far the frame's drawing reaches, in whole logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reach {
    /// Outside the window.
    out: i32,
    /// Along an edge from a corner, past which the edge looks the same all the way.
    along: i32,
}

impl Reach {
    fn of(frame: &ClientFrame) -> Self {
        let shadow = frame.shadow.iter().fold(0f32, |most, s| {
            let offset = f32::from(s.offset.x).abs().max(f32::from(s.offset.y).abs());
            most.max(f32::from(s.spread_radius) + f32::from(s.blur_radius) + offset)
        });
        // Even offsets keep both ends on device pixels at 1.5x, including the underlap.
        let even = |v: f32| (v / 2.).ceil() as i32 * 2;
        Self {
            out: even(shadow.max(f32::from(frame.resize_edge))),
            along: even(shadow + f32::from(frame.corner_radius)) + UNDERLAP,
        }
    }
}

/// Where a piece goes, in the window's coordinates, and what part of its buffer it shows. `None`
/// where the window is too small to leave an edge between its corners.
fn place(piece: (Span, Span), window: Size<i32>, reach: Reach) -> Option<(Bounds<i32>, Bounds<i32>)> {
    // Origin and length on the window, then in the buffer.
    let axis = |span: Span, across: Span, length: i32| {
        // A corner narrower than its buffer keeps the outer part.
        let along = reach.along.min(length / 2);
        let corner = across != Span::Middle;
        match span {
            Span::Start if corner => (-reach.out, reach.out + along, 0),
            Span::Start => (-reach.out, reach.out + UNDERLAP, 0),
            Span::Middle => (along, length - 2 * along, 1),
            Span::End if corner => (length - along, reach.out + along, reach.along - along),
            Span::End => (length - UNDERLAP, reach.out + UNDERLAP, 0),
        }
    };
    let (x, width, from_x) = axis(piece.0, piece.1, window.width);
    let (y, height, from_y) = axis(piece.1, piece.0, window.height);
    if width <= 0 || height <= 0 {
        return None;
    }
    let source = |span: Span, length: i32| if span == Span::Middle { 1 } else { length };
    Some((
        Bounds::new(point(x, y), size(width, height)),
        Bounds::new(point(from_x, from_y), size(source(piece.0, width), source(piece.1, height))),
    ))
}

/// A piece's buffer size: corners in full, edges three pixels along (the middle one is stretched,
/// so filtering finds the same on both sides of it).
fn buffer_size(piece: (Span, Span), reach: Reach) -> Size<i32> {
    let corner = piece.0 != Span::Middle && piece.1 != Span::Middle;
    let axis = |span: Span| match span {
        Span::Middle => 3,
        _ if corner => reach.out + reach.along,
        _ => reach.out + UNDERLAP,
    };
    size(axis(piece.0), axis(piece.1))
}

/// The edge a press at `at` (window coordinates, outside the window) resizes.
fn edge_at(at: Point<f32>, window: Size<f32>, frame: &ClientFrame, tiling: Tiling) -> Option<ResizeEdge> {
    let (edge, corner) = (f32::from(frame.resize_edge), f32::from(frame.resize_corner));
    let (x, y) = (at.x, at.y);
    if x < -edge || y < -edge || x >= window.width + edge || y >= window.height + edge {
        return None;
    }
    // The side pressed, and within the corner's length the side next to it too.
    let beyond_x = x < 0. || x >= window.width;
    let beyond_y = y < 0. || y >= window.height;
    let left = (x < 0. || (beyond_y && x < corner)) && !tiling.left;
    let right = !left && (x >= window.width || (beyond_y && x >= window.width - corner)) && !tiling.right;
    let top = (y < 0. || (beyond_x && y < corner)) && !tiling.top;
    let bottom = !top && (y >= window.height || (beyond_x && y >= window.height - corner)) && !tiling.bottom;
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (true, _, _, true) => ResizeEdge::BottomLeft,
        (_, true, true, _) => ResizeEdge::TopRight,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (true, ..) => ResizeEdge::Left,
        (_, true, ..) => ResizeEdge::Right,
        (_, _, true, _) => ResizeEdge::Top,
        (_, _, _, true) => ResizeEdge::Bottom,
        _ => return None,
    })
}

/// The part of `area` a press resizes the window from: within `resize_edge` of its sides that are
/// not tiled.
fn resizes(area: Bounds<i32>, window: Size<i32>, frame: &ClientFrame, tiling: Tiling) -> Bounds<i32> {
    let edge = f32::from(frame.resize_edge) as i32;
    let side = |tiled: bool| if tiled { 0 } else { edge };
    let (left, top) = (-side(tiling.left), -side(tiling.top));
    let (right, bottom) = (window.width + side(tiling.right), window.height + side(tiling.bottom));
    let band = Bounds::new(point(left, top), size(right - left, bottom - top));
    let shared = area.intersect(&band);
    if edge == 0 { Bounds::default() } else { shared }
}

/// `erf`, to within 5e-4.
fn erf(x: f32) -> f32 {
    let a = x.abs();
    let d = 1. + (0.278393 + (0.230389 + 0.078108 * a * a) * a) * a;
    let d = d * d;
    (1. - 1. / (d * d)).copysign(x)
}

/// How far `at` lies outside a rounded rectangle centred on the origin, negative inside.
fn outside(at: Point<f32>, half: Size<f32>, radius: f32) -> f32 {
    let (x, y) = (at.x.abs() - half.width + radius, at.y.abs() - half.height + radius);
    x.max(0.).hypot(y.max(0.)) + x.max(y).min(0.) - radius
}

/// The coverage at `at` of a rounded rectangle centred on the origin, blurred by `sigma`.
fn blurred(at: Point<f32>, half: Size<f32>, radius: f32, sigma: f32, scale: f32) -> f32 {
    if sigma <= 0. {
        return (0.5 - outside(at, half, radius) * scale).clamp(0., 1.);
    }
    // Each row of the rectangle blurs along x in closed form; the rows are then summed along y.
    // Put the nearer edge on the analytic axis so straight edges have no sampling bands.
    let (at, half) = if at.y.abs() - half.height > at.x.abs() - half.width {
        (point(at.y, at.x), size(half.height, half.width))
    } else {
        (at, half)
    };
    const ROWS: usize = 16;
    let step = 6. * sigma / ROWS as f32;
    let (mut sum, mut weights) = (0., 0.);
    for row in 0..ROWS {
        let dy = (row as f32 + 0.5) * step - 3. * sigma;
        let weight = (-dy * dy / (2. * sigma * sigma)).exp();
        weights += weight;
        let y = (at.y + dy).abs();
        if y > half.height {
            continue;
        }
        let into_corner = (y - (half.height - radius)).max(0.);
        let reach = half.width - radius + (radius * radius - into_corner * into_corner).max(0.).sqrt();
        let scale = std::f32::consts::FRAC_1_SQRT_2 / sigma;
        sum += weight * 0.5 * (erf((at.x + reach) * scale) - erf((at.x - reach) * scale));
    }
    sum / weights
}

/// The frame's colour at `at`, from the centre of a window of `half` size: its shadows composed,
/// cut out under the window. Premultiplied.
fn shade(at: Point<f32>, half: Size<f32>, radius: f32, shadows: &[(BoxShadow, Rgba)], scale: f32) -> Rgba {
    let mut out = Rgba { r: 0., g: 0., b: 0., a: 0. };
    let under = UNDERLAP as f32;
    let inner = size(half.width - under, half.height - under);
    let kept = 1. - blurred(at, inner, (radius - under).max(0.), 0., scale);
    if kept <= 0. {
        return out;
    }
    for (shadow, color) in shadows {
        let spread = f32::from(shadow.spread_radius);
        let at = point(at.x - f32::from(shadow.offset.x), at.y - f32::from(shadow.offset.y));
        let half = size(half.width + spread, half.height + spread);
        // CSS leaves a square corner square however far the shadow spreads.
        let radius = if radius > 0. { (radius + spread).max(0.) } else { 0. };
        let alpha = color.a * kept * blurred(at, half, radius, f32::from(shadow.blur_radius) / 2., scale);
        let behind = (1. - out.a) * alpha;
        out.r += color.r * behind;
        out.g += color.g * behind;
        out.b += color.b * behind;
        out.a += behind;
    }
    out
}

fn raster_size(piece: (Span, Span), reach: Reach, scale: f32) -> Size<i32> {
    // The fractional viewport source must fit entirely inside the buffer.
    buffer_size(piece, reach).map(|v| (v as f32 * scale).ceil() as i32)
}

/// A piece's pixels, premultiplied little-endian ARGB8888.
fn pixels(piece: (Span, Span), frame: &ClientFrame, reach: Reach, scale: f32) -> Vec<u8> {
    let shadows: Vec<(BoxShadow, Rgba)> =
        frame.shadow.iter().map(|s| (s.clone(), Rgba::from(s.color))).collect();
    // A window just large enough for its corners not to reach each other's.
    let window = 2 * reach.along + 3;
    let half = window as f32 / 2.;
    let area = raster_size(piece, reach, scale);
    let corner = piece.0 != Span::Middle && piece.1 != Span::Middle;
    let start = |span: Span| match span {
        Span::Start => -reach.out,
        Span::Middle => reach.along,
        Span::End if corner => window - reach.along,
        Span::End => window - UNDERLAP,
    };
    let (left, top) = (start(piece.0), start(piece.1));
    let mut out = Vec::with_capacity((area.width * area.height * 4) as usize);
    for y in 0..area.height {
        for x in 0..area.width {
            let at = point(
                left as f32 + (x as f32 + 0.5) / scale - half,
                top as f32 + (y as f32 + 0.5) / scale - half,
            );
            let c = shade(at, size(half, half), f32::from(frame.corner_radius), &shadows, scale);
            let byte = |v: f32| (v * 255.).round() as u8;
            out.extend([byte(c.b), byte(c.g), byte(c.r), byte(c.a)]);
        }
    }
    out
}

/// The eight pieces' buffers for one look of the frame.
struct Drawing {
    frame: ClientFrame,
    scale: f32,
    reach: Reach,
    buffers: Vec<wl_buffer::WlBuffer>,
}

impl Drawing {
    fn new(frame: &ClientFrame, scale: f32, globals: &Globals) -> std::io::Result<Self> {
        let reach = Reach::of(frame);
        let mut bytes = Vec::new();
        let mut offsets = Vec::new();
        for piece in PIECES {
            offsets.push(bytes.len() as i32);
            bytes.extend(pixels(piece, frame, reach, scale));
        }
        let fd = unsafe { libc::memfd_create(c"gpui-client-frame".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        file.write_all_at(&bytes, 0)?;
        let pool = globals.shm.create_pool(file.as_fd(), bytes.len() as i32, &globals.qh, ());
        let buffers = PIECES
            .iter()
            .zip(offsets)
            .map(|(piece, offset)| {
                let area = raster_size(*piece, reach, scale);
                pool.create_buffer(
                    offset,
                    area.width,
                    area.height,
                    area.width * 4,
                    wl_shm::Format::Argb8888,
                    &globals.qh,
                    (),
                )
            })
            .collect();
        pool.destroy();
        Ok(Self { frame: frame.clone(), scale, reach, buffers })
    }
}

impl Drop for Drawing {
    fn drop(&mut self) {
        for buffer in &self.buffers {
            buffer.destroy();
        }
    }
}

struct Piece {
    surface: wl_surface::WlSurface,
    subsurface: wl_subsurface::WlSubsurface,
    viewport: wp_viewport::WpViewport,
    /// In the window's coordinates; `None` while unmapped.
    area: Option<Bounds<i32>>,
}

impl Drop for Piece {
    fn drop(&mut self) {
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
    }
}

/// What the pieces last showed.
#[derive(Clone, PartialEq)]
struct Shown {
    frame: ClientFrame,
    scale: f32,
    window: Size<i32>,
    tiling: Tiling,
}

/// The frame's surfaces around one window. Every change waits for the window surface's next
/// commit, so the frame and the window change size in the same compositor frame.
#[derive(Default)]
pub(crate) struct ClientFrameSurfaces {
    pieces: Vec<Piece>,
    /// Focused and unfocused windows draw differently, and maximizing takes a third look away
    /// and back: the last few stay drawn.
    drawings: Vec<Drawing>,
    shown: Option<Shown>,
}

/// Looks of the frame kept drawn.
const DRAWINGS: usize = 4;

impl ClientFrameSurfaces {
    pub(crate) fn show(
        &mut self,
        frame: Option<&ClientFrame>,
        window: Size<Pixels>,
        scale: f32,
        tiling: Tiling,
        parent: &wl_surface::WlSurface,
        globals: &Globals,
    ) {
        let shown = frame.map(|frame| Shown {
            frame: frame.clone(),
            scale,
            window: window.map(|v| f32::from(v) as i32),
            tiling,
        });
        if shown == self.shown {
            return;
        }
        let redrawn = shown.as_ref().map(|s| (&s.frame, s.scale))
            != self.shown.as_ref().map(|s| (&s.frame, s.scale));
        self.shown = shown;
        let Some(Shown { frame, window, .. }) = &self.shown else {
            for piece in &mut self.pieces {
                if piece.area.take().is_some() {
                    piece.surface.attach(None, 0, 0);
                    piece.surface.commit();
                }
            }
            return;
        };
        if self.pieces.is_empty() {
            let (Some(subcompositor), Some(viewporter)) = (&globals.subcompositor, &globals.viewporter) else {
                return;
            };
            self.pieces = PIECES
                .iter()
                .map(|_| {
                    let surface = globals.compositor.create_surface(&globals.qh, ());
                    let subsurface = subcompositor.get_subsurface(&surface, parent, &globals.qh, ());
                    subsurface.place_below(parent);
                    let viewport = viewporter.get_viewport(&surface, &globals.qh, ());
                    Piece { surface, subsurface, viewport, area: None }
                })
                .collect();
        }
        match self.drawings.iter().position(|d| d.frame == *frame && d.scale == scale) {
            // The one in use goes last, so the first is the one to let go.
            Some(at) => {
                let drawing = self.drawings.remove(at);
                self.drawings.push(drawing);
            }
            None => match Drawing::new(frame, scale, globals) {
                Ok(drawing) => {
                    self.drawings.push(drawing);
                    if self.drawings.len() > DRAWINGS {
                        self.drawings.remove(0);
                    }
                }
                Err(error) => {
                    log::error!("no window shadow: {error}");
                    return;
                }
            },
        }
        let Some(drawing) = self.drawings.last() else { return };
        for ((piece, spans), buffer) in self.pieces.iter_mut().zip(PIECES).zip(&drawing.buffers) {
            let Some((area, source)) = place(spans, *window, drawing.reach) else {
                if piece.area.take().is_some() {
                    piece.surface.attach(None, 0, 0);
                    piece.surface.commit();
                }
                continue;
            };
            if redrawn || piece.area.is_none() {
                piece.surface.attach(Some(buffer), 0, 0);
                piece.surface.damage(0, 0, i32::MAX, i32::MAX);
            }
            piece.subsurface.set_position(area.origin.x, area.origin.y);
            let source = source.map(|v| f64::from(v) * f64::from(scale));
            piece.viewport.set_source(
                source.origin.x,
                source.origin.y,
                source.size.width,
                source.size.height,
            );
            piece.viewport.set_destination(area.size.width, area.size.height);
            let region = globals.compositor.create_region(&globals.qh, ());
            let input = resizes(area, *window, frame, tiling);
            if input.size.width > 0 && input.size.height > 0 {
                region.add(
                    input.origin.x - area.origin.x,
                    input.origin.y - area.origin.y,
                    input.size.width,
                    input.size.height,
                );
            }
            piece.surface.set_input_region(Some(&region));
            region.destroy();
            piece.area = Some(area);
            piece.surface.commit();
        }
    }

    /// Where the piece shown by `surface` starts, in the window's coordinates.
    pub(crate) fn origin(&self, surface: &ObjectId) -> Option<Point<Pixels>> {
        let piece = self.pieces.iter().find(|p| p.surface.id() == *surface)?;
        Some(piece.area?.origin.map(|v| px(v as f32)))
    }

    /// The window edge under `at` on the piece shown by `surface`; `None` when that surface is
    /// not one of the frame's.
    pub(crate) fn edge(&self, surface: &ObjectId, at: Point<Pixels>) -> Option<Option<ResizeEdge>> {
        let piece = self.pieces.iter().find(|p| p.surface.id() == *surface)?;
        let (Some(area), Some(shown)) = (piece.area, &self.shown) else { return Some(None) };
        let at = point(area.origin.x as f32 + f32::from(at.x), area.origin.y as f32 + f32::from(at.y));
        Some(edge_at(at, shown.window.map(|v| v as f32), &shown.frame, shown.tiling))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::hsla;

    fn frame() -> ClientFrame {
        let shadow = |y: f32, blur: f32, spread: f32, alpha: f32| BoxShadow {
            color: hsla(0., 0., 0., alpha),
            offset: point(px(0.), px(y)),
            blur_radius: px(blur),
            spread_radius: px(spread),
            inset: false,
        };
        ClientFrame {
            corner_radius: px(15.),
            shadow: vec![shadow(1., 3., 3., 0.2), shadow(6., 20., 8., 0.1)],
            resize_edge: px(12.),
            resize_corner: px(24.),
        }
    }

    #[test]
    fn the_pieces_surround_a_window_of_any_size_without_gaps_or_overlap() {
        let reach = Reach::of(&frame());
        for (w, h) in [(1120, 760), (90, 700), (80, 41), (7, 7)] {
            let areas: Vec<_> = PIECES.iter().filter_map(|p| place(*p, size(w, h), reach)).collect();
            for y in -reach.out..h + reach.out {
                for x in -reach.out..w + reach.out {
                    let inside = (0..w).contains(&x) && (0..h).contains(&y);
                    let covers = areas.iter().filter(|(a, _)| {
                        (a.origin.x..a.origin.x + a.size.width).contains(&x)
                            && (a.origin.y..a.origin.y + a.size.height).contains(&y)
                    });
                    let covers = covers.count();
                    assert!(covers == 1 || (inside && covers < 2), "{covers} pieces at {x},{y} of {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn a_corner_shows_the_part_of_its_buffer_the_window_has_room_for() {
        let reach = Reach::of(&frame());
        for (w, h) in [(1120, 760), (40, 30)] {
            for piece in PIECES {
                let Some((_, source)) = place(piece, size(w, h), reach) else { continue };
                let buffer = buffer_size(piece, reach);
                assert!(source.origin.x >= 0 && source.origin.x + source.size.width <= buffer.width, "{piece:?}");
                assert!(source.origin.y >= 0 && source.origin.y + source.size.height <= buffer.height, "{piece:?}");
            }
        }
    }

    #[test]
    fn the_tiled_line_covers_one_logical_pixel_at_each_scale() {
        let mut frame = frame();
        frame.corner_radius = px(0.);
        frame.shadow = vec![BoxShadow {
            color: hsla(0., 0., 0., 1.),
            offset: point(px(0.), px(0.)),
            spread_radius: px(1.),
            blur_radius: px(0.),
            inset: false,
        }];
        let reach = Reach::of(&frame);
        for (scale, expected) in [(1., [255, 0, 0]), (1.5, [255, 128, 0]), (2., [255, 255, 0])] {
            for span in [Span::Start, Span::End] {
                let edge = (Span::Middle, span);
                let buffer = pixels(edge, &frame, reach, scale);
                let stride = raster_size(edge, reach, scale).width;
                let alpha = [0, 1, 2].map(|d| {
                    let y = if span == Span::Start {
                        (reach.out as f32 * scale) as i32 - 1 - d
                    } else {
                        (UNDERLAP as f32 * scale) as i32 + d
                    };
                    buffer[((y * stride + 1) * 4 + 3) as usize]
                });
                for (a, e) in alpha.into_iter().zip(expected) {
                    assert!(a.abs_diff(e) <= 1, "{scale}x {span:?}: {alpha:?}");
                }
            }
        }
    }

    #[test]
    fn corners_meet_edges_at_the_same_shade_and_fade_out() {
        let (frame, reach) = (frame(), Reach::of(&frame()));
        let alpha = |piece: (Span, Span), x: i32, y: i32| {
            let area = buffer_size(piece, reach);
            pixels(piece, &frame, reach, 1.)[((y * area.width + x) * 4 + 3) as usize]
        };
        let corner = (Span::Start, Span::Start);
        let last = reach.out + reach.along - 1;
        for d in 0..reach.out {
            let (top, left) = ((Span::Middle, Span::Start), (Span::Start, Span::Middle));
            assert!(alpha(corner, last, d).abs_diff(alpha(top, 1, d)) <= 1, "top, {d} in");
            assert!(alpha(corner, d, last).abs_diff(alpha(left, d, 1)) <= 1, "left, {d} in");
        }
        assert_eq!(alpha(corner, 0, 0), 0);
        assert!(alpha((Span::Middle, Span::End), 1, 1) > 20, "darkest against the window");
        assert_eq!(alpha(corner, last, last), 0, "nothing under the window");
    }

    #[test]
    fn a_press_outside_an_edge_resizes_it_and_near_a_corner_both() {
        let window = size(400., 300.);
        let at = |x: f32, y: f32| edge_at(point(x, y), window, &frame(), Tiling::default());
        assert_eq!(at(-5., 150.), Some(ResizeEdge::Left));
        assert_eq!(at(404., 150.), Some(ResizeEdge::Right));
        assert_eq!(at(200., -5.), Some(ResizeEdge::Top));
        assert_eq!(at(200., 304.), Some(ResizeEdge::Bottom));
        assert_eq!(at(-5., 10.), Some(ResizeEdge::TopLeft));
        assert_eq!(at(390., -2.), Some(ResizeEdge::TopRight));
        assert_eq!(at(-2., 290.), Some(ResizeEdge::BottomLeft));
        assert_eq!(at(405., 305.), Some(ResizeEdge::BottomRight));
        assert_eq!(at(-20., 150.), None);
    }

    #[test]
    fn a_tiled_side_does_not_resize() {
        let window = size(400, 300);
        let tiling = Tiling { left: true, top: true, bottom: true, right: false };
        let edge = |x: f32, y: f32| edge_at(point(x, y), size(400., 300.), &frame(), tiling);
        assert_eq!(edge(404., 5.), Some(ResizeEdge::Right));
        assert_eq!(edge(200., -5.), None);
        let everything = Bounds::new(point(-50, -50), size(500, 400));
        let input = resizes(everything, window, &frame(), tiling);
        assert_eq!(input, Bounds::new(point(0, 0), size(412, 300)));
        let fixed = ClientFrame { resize_edge: px(0.), ..frame() };
        assert_eq!(resizes(everything, window, &fixed, Tiling::default()).size, size(0, 0));
    }
}
