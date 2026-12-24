use std::sync::Arc;

use nd_components::ImageSource;
use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};
use ttf_parser::{Face, OutlineBuilder, name_id};

use crate::data::Data;

/// A font shown by its letters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Specimen {
    key: String,
    bytes: Arc<[u8]>,
    pub family: String,
    pub style: String,
    pub glyphs: usize,
}

const MAX_BYTES: usize = 64 << 20;
const WIDTH: f32 = 960.;
const MARGIN: f32 = 24.;
const LETTERS: [(&str, f32); 9] = [
    ("Aa Bb Cc 123", 84.),
    ("abcdefghijklmnopqrstuvwxyz", 40.),
    ("ABCDEFGHIJKLMNOPQRSTUVWXYZ", 40.),
    ("0123456789 (!@#$%&.,?:;)", 40.),
    ("The quick brown fox jumps over the lazy dog.", 48.),
    ("The quick brown fox jumps over the lazy dog.", 32.),
    ("The quick brown fox jumps over the lazy dog.", 24.),
    ("The quick brown fox jumps over the lazy dog.", 18.),
    ("The quick brown fox jumps over the lazy dog.", 14.),
];

impl Specimen {
    pub(crate) fn open(data: &Data) -> Result<Self, String> {
        let bytes = data.whole(MAX_BYTES)?;
        let face = Face::parse(&bytes, 0).map_err(|e| e.to_string())?;
        let name = |ids: [u16; 2]| {
            let names = || face.names().into_iter().filter(|n| n.is_unicode());
            ids.iter().find_map(|id| names().find(|n| n.name_id == *id).and_then(|n| n.to_string()))
        };
        Ok(Self {
            key: data.key(),
            family: name([name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]).unwrap_or_default(),
            style: name([name_id::TYPOGRAPHIC_SUBFAMILY, name_id::SUBFAMILY]).unwrap_or_default(),
            glyphs: usize::from(face.number_of_glyphs()),
            bytes: bytes.clone(),
        })
    }

    /// The specimen in `ink`, straight sRGB, on nothing.
    pub fn picture(&self, ink: [u8; 4]) -> ImageSource {
        let bytes = self.bytes.clone();
        let size = (WIDTH as u32, height() as u32);
        ImageSource::drawn(format!("font:{}:{ink:?}", self.key), size, move |width, height| {
            draw(&bytes, ink, width, height)
        })
    }
}

fn height() -> f32 {
    MARGIN * 2. + LETTERS.iter().map(|(_, size)| size * 1.5).sum::<f32>()
}

struct Pen(PathBuilder);

impl OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn draw(bytes: &[u8], ink: [u8; 4], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let face = Face::parse(bytes, 0).map_err(|e| e.to_string())?;
    let mut pixmap = Pixmap::new(width, height).ok_or("too large to draw")?;
    let scale = width as f32 / WIDTH;
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.set_color(Color::from_rgba8(ink[0], ink[1], ink[2], ink[3]));
    let em = f32::from(face.units_per_em()).max(1.);
    let mut y = MARGIN;
    for (text, size) in LETTERS {
        // A font without these letters, one of symbols, shows the first glyphs it has.
        let mut glyphs: Vec<_> = text.chars().map(|c| face.glyph_index(c)).collect();
        if glyphs.iter().flatten().count() * 2 < text.chars().filter(|c| !c.is_whitespace()).count() {
            let last = face.number_of_glyphs().min(1 + text.len() as u16);
            glyphs = (1..last).map(|i| Some(ttf_parser::GlyphId(i))).collect();
        }
        let advance = |g: ttf_parser::GlyphId| f32::from(face.glyph_hor_advance(g).unwrap_or(0));
        let whole: f32 = glyphs.iter().flatten().map(|g| advance(*g)).sum::<f32>() / em * size;
        let k = size / em * ((WIDTH - MARGIN * 2.) / whole.max(1.)).min(1.);
        y += size * 1.5;
        let mut x = MARGIN;
        for glyph in glyphs.into_iter().flatten() {
            let mut pen = Pen(PathBuilder::new());
            if face.outline_glyph(glyph, &mut pen).is_some()
                && let Some(path) = pen.0.finish()
            {
                let at = Transform::from_row(k * scale, 0., 0., -k * scale, x * scale, (y - size * 0.4) * scale);
                pixmap.fill_path(&path, &paint, FillRule::Winding, at, None);
            }
            x += advance(glyph) * k;
        }
    }
    Ok(pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect())
}
