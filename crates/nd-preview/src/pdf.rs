use std::fmt;
use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use nd_components::ImageSource;

use crate::data::Data;

/// The pages of a PDF, each drawn at the size it is shown.
#[derive(Clone)]
pub struct Pages {
    key: String,
    pdf: Arc<Pdf>,
    sizes: Arc<[(f32, f32)]>,
}

const MAX_BYTES: usize = 256 << 20;
/// Pixels to a point at 100%: a PDF measures in 1/72 inch, a screen in 1/96.
const PIXELS: f32 = 96. / 72.;
/// `RenderContext` counts pixels in a `u16`.
const MAX_SIDE: f32 = 16_000.;

impl Pages {
    pub(crate) fn open(data: &Data) -> Result<Self, String> {
        let pdf = Pdf::new(data.whole(MAX_BYTES)?.to_vec()).map_err(|e| match e {
            hayro::hayro_syntax::LoadPdfError::Decryption(_) => "locked with a password".to_owned(),
            _ => "not a readable PDF".to_owned(),
        })?;
        let sizes: Arc<[_]> = pdf.pages().iter().map(|p| p.render_dimensions()).collect();
        if sizes.is_empty() {
            return Err("no pages".to_owned());
        }
        Ok(Self { key: data.key(), pdf: Arc::new(pdf), sizes })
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
        let pdf = self.pdf.clone();
        let key = format!("pdf:{}#{i}", self.key);
        Some(ImageSource::drawn(key, (w.round() as u32, h.round() as u32), move |width, height| {
            let page = pdf.pages().get(i).ok_or("no such page")?;
            let (pw, ph) = page.render_dimensions();
            if width as f32 > MAX_SIDE || height as f32 > MAX_SIDE {
                return Err("too large to draw".to_owned());
            }
            // A hair over, since the pixmap rounds its size down.
            let settings = PixmapSettings {
                x_scale: (width as f32 + 0.01) / pw.max(1e-3),
                y_scale: (height as f32 + 0.01) / ph.max(1e-3),
                bg_color: WHITE,
            };
            let drawn = render(
                page,
                &RenderCache::new(),
                &InterpreterSettings::default(),
                &RenderSettings::default(),
                &settings,
            );
            // Opaque from the white under it, so straight and premultiplied are the same.
            let (dw, dh) = (usize::from(drawn.width()), usize::from(drawn.height()));
            Ok(fitted(drawn.data_as_u8_slice(), dw, dh, width as usize, height as usize))
        }))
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
