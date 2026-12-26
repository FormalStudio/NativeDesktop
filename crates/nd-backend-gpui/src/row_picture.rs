//! The card rows dragged out of a list carry: the pressed row as the window last drew it, on
//! sheets when there are more. The window draws it while the pointer is inside, and the platform
//! gets the same pixels when the drag leaves. And the picture of any other element dragged out.

use std::sync::Arc;

use nd_gpui::gpui::{self, Bounds, DevicePixels, Pixels, Point, RenderImage, Rgba, Size, Window, px, size};

const RADIUS: f32 = 6.;
/// How far each sheet below the card shows, right and down.
const STEP: f32 = 4.;
const SHEETS: usize = 2;
const OPACITY: f32 = 0.9;

pub(crate) struct RowPicture {
    pub image: Arc<RenderImage>,
    pub size: Size<Pixels>,
    rgba: Arc<[u8]>,
    pixels: Size<DevicePixels>,
}

impl RowPicture {
    /// Of the part `row` of `window`, for `count` rows. `None` where the platform cannot read a
    /// window's pixels.
    pub fn take(row: Bounds<Pixels>, count: usize, look: &CardLook, window: &Window) -> Option<Self> {
        let (card, rgba) = window.read_pixels(row).ok()?;
        let scale = window.scale_factor();
        let sheets = count.saturating_sub(1).min(SHEETS);
        let (pixels, rgba) = compose(card, &rgba, sheets, scale, look);
        let [width, height] = [pixels.width, pixels.height].map(u32::from);
        let mut bgra = rgba.clone();
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = RenderImage::new(vec![image::Frame::new(image::RgbaImage::from_raw(width, height, bgra)?)]);
        Some(Self {
            image: Arc::new(image),
            size: size(px(width as f32 / scale), px(height as f32 / scale)),
            rgba: rgba.into(),
            pixels,
        })
    }

    /// For the platform's drag, held at `grab`.
    pub fn outside(&self, grab: Point<Pixels>) -> gpui::DragPicture {
        gpui::DragPicture { rgba: self.rgba.clone(), pixels: self.pixels, size: self.size, grab }
    }
}

/// The longest side of the picture of one thing dragged out of the window.
const LONGEST: f32 = 192.;

/// The part `of` of `window` made small, for the platform's drag, held where `grab` was in it.
pub(crate) fn small(of: Bounds<Pixels>, grab: Point<Pixels>, window: &Window) -> Option<gpui::DragPicture> {
    let of = of.intersect(&Bounds::new(Point::default(), window.viewport_size()));
    let (pixels, rgba) = window.read_pixels(of).ok()?;
    let [width, height] = [pixels.width, pixels.height].map(u32::from);
    let read = image::RgbaImage::from_raw(width, height, rgba)?;
    let longest = of.size.width.max(of.size.height).as_f32();
    let part = (LONGEST / longest).min(1.);
    let scaled = |side: u32| ((side as f32 * part).round() as u32).max(1);
    let small = image::imageops::thumbnail(&read, scaled(width), scaled(height));
    Some(gpui::DragPicture {
        pixels: size(DevicePixels::from(small.width()), DevicePixels::from(small.height())),
        rgba: small.into_raw().into(),
        size: size(of.size.width * part, of.size.height * part),
        grab: gpui::point(grab.x * part, grab.y * part),
    })
}

/// The colours of the card.
#[derive(Clone, Copy)]
pub(crate) struct CardLook {
    /// Under a row that is not opaque, and the sheets'.
    pub fill: Rgba,
    pub border: Rgba,
}

/// How much of the pixel at (`x`, `y`) a rounded rectangle of `size` at the origin covers.
fn coverage(x: f32, y: f32, size: (f32, f32), radius: f32) -> f32 {
    let half = (size.0 / 2., size.1 / 2.);
    let (dx, dy) = ((x - half.0).abs() - half.0 + radius, (y - half.1).abs() - half.1 + radius);
    let outside = dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - radius;
    (0.5 - outside).clamp(0., 1.)
}

fn over(top: [f32; 4], under: [f32; 4]) -> [f32; 4] {
    let alpha = top[3] + under[3] * (1. - top[3]);
    if alpha <= 0. {
        return [0.; 4];
    }
    let channel = |i: usize| (top[i] * top[3] + under[i] * under[3] * (1. - top[3])) / alpha;
    [channel(0), channel(1), channel(2), alpha]
}

fn compose(
    card: Size<DevicePixels>,
    row: &[u8],
    sheets: usize,
    scale: f32,
    look: &CardLook,
) -> (Size<DevicePixels>, Vec<u8>) {
    let (width, height) = (u32::from(card.width) as usize, u32::from(card.height) as usize);
    let step = (STEP * scale).round() as usize;
    let (full_width, full_height) = (width + step * sheets, height + step * sheets);
    let (radius, line) = (RADIUS * scale, scale.round().max(1.));
    let fill = [look.fill.r, look.fill.g, look.fill.b, 1.];
    let border = [look.border.r, look.border.g, look.border.b, look.border.a];
    let mut out = Vec::with_capacity(full_width * full_height * 4);
    for y in 0..full_height {
        for x in 0..full_width {
            let mut pixel = [0.; 4];
            for sheet in (0..=sheets).rev() {
                let (Some(cx), Some(cy)) = (x.checked_sub(step * sheet), y.checked_sub(step * sheet)) else {
                    continue;
                };
                if cx >= width || cy >= height {
                    continue;
                }
                let (px, py) = (cx as f32 + 0.5, cy as f32 + 0.5);
                let shape = coverage(px, py, (width as f32, height as f32), radius);
                let inner = coverage(
                    px - line,
                    py - line,
                    (width as f32 - 2. * line, height as f32 - 2. * line),
                    (radius - line).max(0.),
                );
                let mut color = fill;
                if sheet == 0 {
                    let at = (cy * width + cx) * 4;
                    let [r, g, b, a] = [0, 1, 2, 3].map(|i| f32::from(row[at + i]) / 255.);
                    color = over([r, g, b, a], fill);
                }
                color = over([border[0], border[1], border[2], border[3] * (1. - inner)], color);
                color[3] *= shape;
                pixel = over(color, pixel);
            }
            pixel[3] *= OPACITY;
            out.extend(pixel.map(|v| (v * 255.).round() as u8));
        }
    }
    (size(DevicePixels::from(full_width as u32), DevicePixels::from(full_height as u32)), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: CardLook =
        CardLook { fill: Rgba { r: 0., g: 0., b: 1., a: 1. }, border: Rgba { r: 1., g: 0., b: 0., a: 1. } };

    fn at(pixels: &(Size<DevicePixels>, Vec<u8>), x: usize, y: usize) -> [u8; 4] {
        let at = (y * u32::from(pixels.0.width) as usize + x) * 4;
        [0, 1, 2, 3].map(|i| pixels.1[at + i])
    }

    #[test]
    fn the_card_shows_the_row_inside_a_rounded_border() {
        let card = size(DevicePixels::from(40), DevicePixels::from(20));
        let out = compose(card, &[0, 255, 0, 255].repeat(800), 0, 1., &LOOK);
        assert_eq!(out.0, card);
        assert_eq!(at(&out, 20, 10), [0, 255, 0, 230], "the row");
        assert_eq!(at(&out, 20, 0), [255, 0, 0, 230], "the border");
        assert_eq!(at(&out, 0, 0)[3], 0, "nothing past the corner");
    }

    #[test]
    fn more_rows_show_as_sheets_below() {
        let card = size(DevicePixels::from(40), DevicePixels::from(20));
        let out = compose(card, &[0, 255, 0, 255].repeat(800), 2, 2., &LOOK);
        assert_eq!(out.0, size(DevicePixels::from(56), DevicePixels::from(36)));
        assert_eq!(at(&out, 28, 10), [0, 255, 0, 230], "the row is on top");
        assert_eq!(at(&out, 28, 23), [0, 0, 255, 230], "a sheet shows below it");
    }
}
