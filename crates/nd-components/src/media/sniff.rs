//! What the app itself reads of a picture's file: from its first [`HEAD`] bytes what it is, how
//! large, and whether it moves. Every rule here looks at fixed places or walks the bytes once,
//! without recursion and without memory of its own. All else is read in the helper
//! ([`ask`](super::ask)), and what it finds corrects a file that lied here.

use image::ImageFormat;

/// Bytes read of a file to tell what it is.
pub(super) const HEAD: usize = 256 << 10;

/// What a file is, by its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Nature {
    Svg,
    Heif,
    Raw,
    /// One of `image`'s decoders reads it.
    Known(ImageFormat),
    /// For the system's decoders, if it is a picture at all.
    Other,
}

pub(super) fn nature(bytes: &[u8]) -> Nature {
    let head = &bytes[..bytes.len().min(HEAD)];
    if is_svg(head) {
        Nature::Svg
    } else if is_heif(head) {
        Nature::Heif
    } else if is_raw(head) {
        Nature::Raw
    } else {
        match image::guess_format(head) {
            Ok(format) if format.reading_enabled() => Nature::Known(format),
            _ => Nature::Other,
        }
    }
}

/// The picture's own size as it is shown. `None` where the first bytes do not say, as for a
/// camera's raw file, or for a WebP that may be turned by what follows its pixels.
pub(super) fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    let head = &bytes[..bytes.len().min(HEAD)];
    let found = match nature(head) {
        Nature::Svg => svg_size(head),
        Nature::Heif => heif_size(head),
        Nature::Known(format) => match format {
            ImageFormat::Png => png_size(head),
            ImageFormat::Jpeg => jpeg_size(head),
            ImageFormat::Gif => Some((little(head, 6, 2)?, little(head, 8, 2)?)),
            ImageFormat::WebP => webp_size(head),
            ImageFormat::Bmp if little(head, 14, 4)? >= 40 => {
                Some((little(head, 18, 4)?, (little(head, 22, 4)? as i32).unsigned_abs()))
            }
            ImageFormat::Qoi => Some((big(head, 4, 4)?, big(head, 8, 4)?)),
            ImageFormat::Dds => Some((little(head, 16, 4)?, little(head, 12, 4)?)),
            ImageFormat::Tiff => {
                let tiff = Tiff::open(head)?;
                Some(turned((tiff.tag(0x100)?, tiff.tag(0x101)?), tiff.tag(0x112)))
            }
            _ => None,
        },
        Nature::Raw | Nature::Other => None,
    };
    found.filter(|(w, h)| *w > 0 && *h > 0)
}

/// Whether the file may have more frames than one.
pub(super) fn may_move(bytes: &[u8], format: ImageFormat) -> bool {
    match format {
        ImageFormat::Gif => true,
        // The flag of an extended file, which one that moves has to be.
        ImageFormat::WebP => bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 2 != 0),
        ImageFormat::Png => chunks(bytes).any(|(name, _)| name == b"acTL"),
        _ => false,
    }
}

fn number(bytes: impl DoubleEndedIterator<Item = u8>) -> u32 {
    bytes.fold(0, |sum, b| sum << 8 | u32::from(b))
}

fn big(bytes: &[u8], at: usize, n: usize) -> Option<u32> {
    Some(number(bytes.get(at..at.checked_add(n)?)?.iter().copied()))
}

fn little(bytes: &[u8], at: usize, n: usize) -> Option<u32> {
    Some(number(bytes.get(at..at.checked_add(n)?)?.iter().rev().copied()))
}

/// The sides of a picture that EXIF says to turn a quarter are swapped.
fn turned((w, h): (u32, u32), orientation: Option<u32>) -> (u32, u32) {
    if matches!(orientation, Some(5..=8)) { (h, w) } else { (w, h) }
}

/// A PNG's chunks up to its pixels, by name and data.
fn chunks(png: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 8;
    std::iter::from_fn(move || {
        let length = big(png, at, 4)? as usize;
        let name = png.get(at + 4..at + 8)?;
        let from = at + 8;
        at = from.checked_add(length)?.checked_add(4)?;
        (name != b"IDAT").then(|| (name, &png[from..(from + length).min(png.len())]))
    })
}

fn png_size(head: &[u8]) -> Option<(u32, u32)> {
    let exif = chunks(head).find(|(name, _)| *name == b"eXIf").and_then(|(_, exif)| Tiff::open(exif)?.tag(0x112));
    Some(turned((big(head, 16, 4)?, big(head, 20, 4)?), exif))
}

fn jpeg_size(head: &[u8]) -> Option<(u32, u32)> {
    let mut exif = None;
    let frame = segments(head).find(|(marker, data)| {
        if let (0xe1, Some(tiff)) = (*marker, data.strip_prefix(b"Exif\0\0")) {
            exif = exif.or_else(|| Tiff::open(tiff)?.tag(0x112));
        }
        is_frame(*marker)
    })?;
    Some(turned((big(frame.1, 3, 2)?, big(frame.1, 1, 2)?), exif))
}

fn is_frame(marker: u8) -> bool {
    matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc)
}

/// A JPEG's segments up to its first scan, by marker and data.
fn segments(jpeg: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut at = 2;
    std::iter::from_fn(move || {
        // Any number of these may stand before a marker.
        while jpeg.get(at) == Some(&0xff) && jpeg.get(at + 1) == Some(&0xff) {
            at += 1;
        }
        let marker = *jpeg.get(at + 1).filter(|_| jpeg.get(at) == Some(&0xff))?;
        if matches!(marker, 0 | 0xd0..=0xda) {
            return None;
        }
        let length = big(jpeg, at + 2, 2)? as usize;
        let from = at + 4;
        at = from + length.checked_sub(2)?;
        Some((marker, jpeg.get(from..at.min(jpeg.len()))?))
    })
}

/// The pixels of the JPEG `bytes` start with, and whether it is kept whole while it is decoded,
/// as a progressive one is. `None` for one of raw sensor data (a lossless frame) and for bytes
/// that only look like a JPEG.
pub(super) fn jpeg_frame(bytes: &[u8]) -> Option<(u64, bool)> {
    let (marker, data) = segments(bytes).find(|(marker, _)| is_frame(*marker))?;
    let pixels = u64::from(big(data, 1, 2)?) * u64::from(big(data, 3, 2)?);
    matches!(marker, 0xc0..=0xc2).then_some((pixels, marker == 0xc2))
}

fn webp_size(head: &[u8]) -> Option<(u32, u32)> {
    match head.get(12..16)? {
        b"VP8 " => Some((little(head, 26, 2)? & 0x3fff, little(head, 28, 2)? & 0x3fff)),
        b"VP8L" => {
            let bits = little(head, 21, 4)?;
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        // Its EXIF comes after the pixels.
        b"VP8X" if head.get(20)? & 8 == 0 => Some((little(head, 24, 3)? + 1, little(head, 27, 3)? + 1)),
        _ => None,
    }
}

/// An ISO BMFF `ftyp` box naming a HEIF brand, in the major slot or among the compatible ones.
/// The brand decides, never the file name.
fn is_heif(bytes: &[u8]) -> bool {
    const BRANDS: [&[u8; 4]; 10] =
        [b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1"];
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = if size >= 16 { size.min(bytes.len()) } else { bytes.len().min(64) };
    let brand = |at: usize| bytes.get(at..at + 4).is_some_and(|b| BRANDS.iter().any(|k| &k[..] == b));
    brand(8) || (16..end.saturating_sub(3)).step_by(4).any(brand)
}

/// The largest size among the file's properties, which is the whole picture's beside its tiles'
/// and its thumbnail's, turned as the first turn says.
fn heif_size(head: &[u8]) -> Option<(u32, u32)> {
    let after =
        |name: &'static [u8]| head.windows(4).enumerate().filter(move |(_, bytes)| *bytes == name).map(|(i, _)| i + 4);
    let sizes = after(b"ispe").filter_map(|at| Some((big(head, at + 4, 4)?, big(head, at + 8, 4)?)));
    let (w, h) = sizes.max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))?;
    let quarter = after(b"irot").next().and_then(|at| head.get(at)).is_some_and(|turns| turns & 1 == 1);
    Some(if quarter { (h, w) } else { (w, h) })
}

/// SVG text, possibly after a BOM, an XML declaration or comments.
pub(super) fn is_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("<svg") || text.starts_with("<?xml") || text.starts_with("<!--")) && text.contains("<svg")
        || text.starts_with("<svg")
}

/// The size the root element gives, `None` when it takes more than plain numbers to know it.
fn svg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(64 << 10)]);
    let root = &text[text.find("<svg")?..];
    let root = &root[..root.find('>')?];
    let value = |name: &str| -> Option<&str> {
        let mut rest = root;
        loop {
            let at = rest.find(name)?;
            let (before, after) = (&rest[..at], rest[at + name.len()..].trim_start());
            rest = &rest[at + name.len()..];
            if let Some(value) = after.strip_prefix('=').filter(|_| before.ends_with(char::is_whitespace)) {
                let value = value.trim_start();
                let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
                return value[1..].split(quote).next();
            }
        }
    };
    let number = |text: &str| text.trim().trim_end_matches("px").parse::<f32>().ok().filter(|n| *n > 0.);
    let side = |name: &str| value(name).filter(|v| *v != "100%" && *v != "auto").map(number);
    let view = value("viewBox").and_then(|v| {
        let v: Result<Vec<f32>, _> = v.split([' ', ',']).filter(|p| !p.is_empty()).map(str::parse).collect();
        let v = v.ok()?;
        (v.len() == 4 && v[2] > 0. && v[3] > 0.).then(|| (v[2], v[3]))
    });
    let (w, h) = match (side("width"), side("height"), view) {
        (Some(w), Some(h), _) => (w?, h?),
        (Some(w), None, Some((vw, vh))) => (w?, w? * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h? * vw / vh, h?),
        (None, None, Some(view)) => view,
        _ => return None,
    };
    Some((w.ceil() as u32, h.ceil() as u32))
}

/// A camera's raw file: Fujifilm, Panasonic, Olympus and Canon's CR3 by their magic, the ones
/// that are TIFF inside (CR2, NEF, ARW, DNG, PEF) by the tags only they carry.
fn is_raw(bytes: &[u8]) -> bool {
    bytes.starts_with(b"FUJIFILMCCD-RAW")
        || bytes.starts_with(b"IIU\0")
        || bytes.starts_with(b"IIRO")
        || bytes.starts_with(b"IIRS")
        || bytes.get(4..12) == Some(b"ftypcrx ")
        || bytes.get(8..10) == Some(b"CR") && bytes.starts_with(b"II*\0")
        || Tiff::open(bytes).is_some_and(|tiff| {
            // DNGVersion, or a camera's file whose full picture sits in a sub-directory.
            tiff.tag(0xc612).is_some() || tiff.tag(0x14a).is_some() && tiff.tag(0x10f).is_some()
        })
}

/// The first directory of a TIFF file.
pub(super) struct Tiff<'a> {
    bytes: &'a [u8],
    big: bool,
    directory: usize,
}

impl<'a> Tiff<'a> {
    pub fn open(bytes: &'a [u8]) -> Option<Self> {
        let big = match bytes.get(..4)? {
            b"II*\0" => false,
            b"MM\0*" => true,
            _ => return None,
        };
        let mut tiff = Self { bytes, big, directory: 0 };
        tiff.directory = tiff.long(4)? as usize;
        Some(tiff)
    }

    fn short(&self, at: usize) -> Option<u32> {
        if self.big { big(self.bytes, at, 2) } else { little(self.bytes, at, 2) }
    }

    fn long(&self, at: usize) -> Option<u32> {
        if self.big { big(self.bytes, at, 4) } else { little(self.bytes, at, 4) }
    }

    /// The tag's value, or the offset it is at when it does not fit an entry.
    pub fn tag(&self, tag: u32) -> Option<u32> {
        // No more of them than there is room for, whatever it says.
        let room = self.bytes.len().checked_sub(self.directory.checked_add(2)?)? / 12;
        let count = (self.short(self.directory)? as usize).min(room);
        let entry = (0..count).map(|i| self.directory + 2 + i * 12).find(|at| self.short(*at) == Some(tag))?;
        // Type 3 is a short, held in the entry's first two bytes.
        if self.short(entry + 2)? == 3 { self.short(entry + 8) } else { self.long(entry + 8) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `walk` takes less than `millis`. A busy machine can stop any one run for longer than
    /// that, so the fastest of them counts.
    fn within(millis: u128, walk: impl Fn()) {
        let mut fastest = u128::MAX;
        for _ in 0..20 {
            let started = std::time::Instant::now();
            walk();
            fastest = fastest.min(started.elapsed().as_millis());
            if fastest < millis {
                return;
            }
        }
        panic!("{fastest} ms, allowed {millis}");
    }

    #[test]
    fn the_root_of_an_svg_gives_its_size_where_it_takes_no_layout() {
        let of = |attributes: &str| size(format!("<svg {attributes}><rect width=\"3\"/></svg>").as_bytes());
        assert_eq!(of(r#"width="10" height="20""#), Some((10, 20)));
        assert_eq!(of(r#"stroke-width="2" width='10.5px' height="20px""#), Some((11, 20)));
        assert_eq!(of(r#"viewBox="0 0 24 12""#), Some((24, 12)));
        assert_eq!(of(r#"width="100%" height="100%" viewBox="0,0,24,12""#), Some((24, 12)));
        assert_eq!(of(r#"width="48" viewBox="0 0 24 12""#), Some((48, 24)));
        assert_eq!(of(r#"width="1in" height="1in""#), None);
        assert_eq!(size(b"<svg"), None);
    }

    /// The largest cost of a file made to be walked slowly: a step for every few bytes.
    #[test]
    fn a_head_is_walked_once_whatever_it_holds() {
        let png: Vec<u8> = [b"\x89PNG\r\n\x1a\n".to_vec(), b"\0\0\0\0junkcrc!".repeat(100_000)].concat();
        let jpeg: Vec<u8> = [vec![0xff, 0xd8], [0xff, 0xe0, 0, 2].repeat(300_000)].concat();
        let filled: Vec<u8> = [vec![0xff, 0xd8], vec![0xff; 1 << 20]].concat();
        let heic: Vec<u8> = [b"\0\0\0\x18ftypheic\0\0\0\0mif1".to_vec(), b"ispe".repeat(300_000)].concat();
        let tiff: Vec<u8> = [b"II*\0\x08\0\0\0\xff\xff".to_vec(), vec![1; 1 << 20]].concat();
        let empty = [b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0".to_vec(), b"JUNK\0\0\0\0".repeat(100_000)].concat();
        let files = [png, jpeg, filled, heic, tiff, empty];
        within(1500, || {
            for file in &files {
                let _ = (nature(file), size(file), jpeg_frame(&file[..HEAD]));
            }
        });
        for n in 0..64 {
            for start in [&b"\x89PNG\r\n\x1a\n"[..], b"\xff\xd8\xff\xe1", b"RIFF1234WEBPVP8X", b"II*\0\xff\xff\xff\xff"]
            {
                let _ = size(&[start, &vec![0xff; n]].concat());
            }
        }
    }

    #[test]
    fn a_directory_has_no_more_entries_than_its_file_has_room_for() {
        let segment = [&b"\xff\xe1\0\x12Exif\0\0II*\0\x08\0\0\0\xff\xff"[..]].concat();
        let frame = b"\xff\xc0\0\x11\x08\0\x40\0\x40\x03\x01\x11\0\x02\x11\0\x03\x11\0";
        let file = [&b"\xff\xd8"[..], &segment.repeat((HEAD - 64) / segment.len()), frame, b"\xff\xda"].concat();
        within(200, || assert_eq!(size(&file), Some((64, 64))));

        let entry = |tag: u8, value: u8| [tag, 1, 3, 0, 1, 0, 0, 0, value, 0, 0, 0];
        let tiff = [&b"II*\0\x08\0\0\0\xff\xff"[..], &entry(0, 9), &entry(1, 7), &entry(0x12, 6)].concat();
        assert_eq!(size(&tiff), Some((7, 9)), "the last entry counts");
    }

    #[test]
    fn a_webp_that_moves_says_so_wherever_its_frames_are() {
        let file = |flags: u8| [b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec(), vec![flags; 1], vec![0; 9]].concat();
        assert!(may_move(&file(2), ImageFormat::WebP) && !may_move(&file(0x10), ImageFormat::WebP));
        assert_eq!((size(&file(2)), size(&file(8))), (Some((1, 1)), None));
    }
}
