use std::fmt;
use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use nd_components::ImageSource;

use crate::input::{Cancel, Held};
use crate::reader::{self, Opened};
use crate::trouble::LOCKED;

/// The pages of a PDF, each drawn at the size it is shown.
#[derive(Clone)]
pub struct Pages {
    key: String,
    document: Opened,
    sizes: Arc<[(f32, f32)]>,
}

/// Pixels to a point at 100%: a PDF measures in 1/72 inch, a screen in 1/96.
const PIXELS: f32 = 96. / 72.;
const MAX_PAGES: usize = 20_000;
/// Points; the format's own limit is 14,400.
const MAX_SIDE: f32 = 20_000.;

impl Pages {
    pub(crate) fn open(held: Held, key: String, cancel: &Cancel) -> Result<Self, String> {
        let (document, sizes) = Opened::open::<Vec<(f32, f32)>>(reader::PDF, held, cancel)?;
        let sizes = sizes.into_iter().take(MAX_PAGES).map(|(w, h)| (side(w), side(h))).collect();
        Ok(Self { key, document, sizes })
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    /// Page `i`'s size at 100%, in points of the screen.
    pub fn size(&self, i: usize) -> Option<(f32, f32)> {
        self.sizes.get(i).map(|(w, h)| ((w * PIXELS).max(1.), (h * PIXELS).max(1.)))
    }

    pub fn page(&self, i: usize) -> Option<ImageSource> {
        let (w, h) = self.size(i)?;
        Some(self.document.picture(format!("pdf:{}#{i}", self.key), (w.round() as u32, h.round() as u32), i))
    }
}

fn side(points: f32) -> f32 {
    if points.is_finite() { points.clamp(1., MAX_SIDE) } else { 1. }
}

/// A PDF in the helper.
pub(crate) struct Document(Pdf);

impl Document {
    pub fn open(bytes: Vec<u8>) -> Result<(Self, Vec<(f32, f32)>), String> {
        let pdf = Pdf::new(bytes).map_err(|e| match e {
            hayro::hayro_syntax::LoadPdfError::Decryption(_) => LOCKED.to_owned(),
            _ => "not a readable PDF".to_owned(),
        })?;
        let pages = pdf.pages().iter().take(MAX_PAGES);
        let sizes: Vec<_> = pages.map(|p| p.render_dimensions()).map(|(w, h)| (side(w), side(h))).collect();
        if sizes.is_empty() {
            return Err("no pages".to_owned());
        }
        Ok((Self(pdf), sizes))
    }

    pub fn draw(&mut self, page: usize, width: u32, height: u32) -> Result<Vec<u8>, String> {
        let page = self.0.pages().get(page).ok_or("no such page")?;
        let (pw, ph) = page.render_dimensions();
        // A hair over, since the pixmap rounds its size down.
        let settings = PixmapSettings {
            x_scale: (width as f32 + 0.01) / pw.max(1e-3),
            y_scale: (height as f32 + 0.01) / ph.max(1e-3),
            bg_color: WHITE,
        };
        let (cache, interpreter) = (RenderCache::new(), InterpreterSettings::default());
        let drawn = render(page, &cache, &interpreter, &RenderSettings::default(), &settings);
        // Opaque from the white under it, so straight and premultiplied are the same.
        let (dw, dh) = (usize::from(drawn.width()), usize::from(drawn.height()));
        Ok(fitted(drawn.data_as_u8_slice(), dw, dh, width as usize, height as usize))
    }
}

/// The pixels in a canvas of `w` by `h`, a pixel's rounding cut off or left white.
fn fitted(rgba: &[u8], dw: usize, dh: usize, w: usize, h: usize) -> Vec<u8> {
    if (dw, dh) == (w, h) {
        return rgba.to_vec();
    }
    let mut out = vec![255; w * h * 4];
    for y in 0..h.min(dh) {
        let n = w.min(dw) * 4;
        out[y * w * 4..][..n].copy_from_slice(&rgba[y * dw * 4..][..n]);
    }
    out
}

impl fmt::Debug for Pages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pages({}, {})", self.key, self.len())
    }
}
