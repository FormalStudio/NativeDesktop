//! GtkScrolledWindow paints the excess adjustment over the stationary viewport.

use std::sync::{Arc, OnceLock};

use nd_core::Point;
use nd_gpui::gpui::{self, Bounds, Corners, Pixels, RenderImage, Window, point, px, size};

fn alpha(across: f32, depth: f32, ink: f32) -> f32 {
    // libadwaita's overshoot mixin layers two farthest-side ellipses over currentColor.
    let radius = |length| across.hypot(depth / length);
    let rim = ink * 0.12 * ((1. - radius(0.03)) / 0.15).clamp(0., 1.);
    let halo = ink * 0.05 * (1. - radius(0.5)).max(0.);
    rim + halo * (1. - rim)
}

fn texture(horizontal: bool, end: bool, dark: bool) -> Arc<RenderImage> {
    static IMAGES: [OnceLock<Arc<RenderImage>>; 8] = [const { OnceLock::new() }; 8];
    let key = horizontal as usize * 4 + end as usize * 2 + dark as usize;
    IMAGES[key]
        .get_or_init(|| {
            const WIDTH: u32 = 512;
            const DEPTH: u32 = 200;
            let (w, h) = if horizontal { (DEPTH, WIDTH) } else { (WIDTH, DEPTH) };
            let pixels = image::RgbaImage::from_fn(w, h, |x, y| {
                let (a, d) = if horizontal { (y, x) } else { (x, y) };
                let across = (a as f32 + 0.5) * 2. / WIDTH as f32 - 1.;
                let depth = ((if end { DEPTH - 1 - d } else { d }) as f32 + 0.5) * 0.5 / DEPTH as f32;
                let opacity = alpha(across, depth, if dark { 1. } else { 0.8 });
                let a = (opacity * 255.).round() as u8;
                image::Rgba(if dark { [255, 255, 255, a] } else { [6, 0, 0, a] })
            });
            Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
        })
        .clone()
}

pub(crate) fn paint(window: &mut Window, view: Bounds<Pixels>, radii: Corners<Pixels>, dark: bool, pull: Point) {
    for (horizontal, delta) in [(true, pull.x), (false, pull.y)] {
        if delta == 0. {
            continue;
        }
        let end = delta > 0.;
        let depth = px(delta.abs() * 0.5);
        let mut band = view;
        if horizontal {
            band.size.width = depth;
            if end {
                band.origin.x = view.right() - depth;
            }
        } else {
            band.size.height = depth;
            if end {
                band.origin.y = view.bottom() - depth;
            }
        }
        let image = texture(horizontal, end, dark);
        let corners = radii.clamp_radii_for_quad_size(view.size);
        let (near, far) = match (horizontal, end) {
            (false, false) => (corners.top_left, corners.top_right),
            (false, true) => (corners.bottom_left, corners.bottom_right),
            (true, false) => (corners.top_left, corners.bottom_left),
            (true, true) => (corners.top_right, corners.bottom_right),
        };
        // GPUI clamps a sprite's radii to half its own depth. Clip to the viewport's arc instead.
        let step = px(1. / window.scale_factor());
        let mut d = px(0.);
        while d < near.max(far).min(depth) {
            let inset = |r: Pixels| {
                let y = (r - d - step / 2.).max(px(0.)).as_f32();
                r - px((r.as_f32().powi(2) - y * y).max(0.).sqrt())
            };
            let (a, b) = (inset(near), inset(far));
            let pos = if end { depth - d - step } else { d };
            let slice = if horizontal {
                Bounds::new(band.origin + point(pos, a), size(step, band.size.height - a - b))
            } else {
                Bounds::new(band.origin + point(a, pos), size(band.size.width - a - b, step))
            };
            let _ = window.paint_image(slice.intersect(&view), band, Default::default(), image.clone(), 0, false);
            d += step;
        }
        if d < depth {
            let mut rest = band;
            if horizontal {
                if !end {
                    rest.origin.x += d;
                }
                rest.size.width -= d;
            } else {
                if !end {
                    rest.origin.y += d;
                }
                rest.size.height -= d;
            }
            let _ = window.paint_image(rest.intersect(&view), band, Default::default(), image, 0, false);
        }
    }
}

pub(crate) fn radii(style: &gpui::StyleRefinement, window: &Window) -> Corners<Pixels> {
    use gpui::Refineable;
    let mut corners = Corners::<gpui::AbsoluteLength>::default();
    corners.refine(&style.corner_radii);
    corners.to_pixels(window.rem_size())
}

impl crate::render::Build<'_> {
    pub(crate) fn overshoot(
        &self,
        id: nd_core::NodeId,
        style: &gpui::StyleRefinement,
        window: &Window,
    ) -> Option<gpui::AnyElement> {
        use gpui::{IntoElement, Styled};
        let win = self.window_id;
        if self.backend.gestures.overshoot(win, id) == Point::default() {
            return None;
        }
        let gestures = self.backend.gestures.clone();
        let dark = self.theme().is_dark();
        let corners = radii(style, window);
        Some(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    // Binding the laid-out extent earlier in this paint can clear a held pull.
                    paint(window, bounds, corners, dark, gestures.overshoot(win, id));
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rim_stays_solid_to_85_percent_and_the_halo_fills_half_the_pull() {
        for (x, y, ink, want) in [
            (0., 0., 1., 0.164),
            (0., 0., 0.8, 0.13216),
            (0., 0.03, 1., 0.047),
            (0., 0.25, 1., 0.025),
            (0., 0.5, 1., 0.),
            (0.85, 0., 1., 0.1266),
            (1., 0., 1., 0.),
        ] {
            assert!((alpha(x, y, ink) - want).abs() < 0.0001);
        }
    }
}
