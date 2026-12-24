//! What the pipeline knows of image files beyond their pixels: colour profiles, the preview a
//! camera's raw file embeds, and the operating system's own decoders, which take the formats no
//! pure Rust decoder here reads (AVIF, JPEG XL). None of it may take the app down, whatever the
//! file holds.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use moxcms::{ColorProfile, Layout, TransformOptions};

/// A picture an operating system's decoder returned: straight RGBA in sRGB, upright.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes a whole image file of at most so many pixels, or says why not. A file that claims more
/// is refused before memory is taken for it. It runs in the helper process.
pub type SystemDecoder = fn(&[u8], u64) -> Result<SystemImage, String>;

static SYSTEM: OnceLock<SystemDecoder> = OnceLock::new();

/// Registers what decodes the images the pipeline itself cannot. The first one stays.
pub fn set_system_decoder(decoder: SystemDecoder) {
    let _ = SYSTEM.set(decoder);
}

pub(super) fn has_system_decoder() -> bool {
    SYSTEM.get().is_some()
}

pub(super) fn system_decode(bytes: &[u8], most: u64) -> Result<SystemImage, String> {
    let decoder = SYSTEM.get().ok_or("not a picture")?;
    let image = guarded(|| decoder(bytes, most))?;
    let pixels = image.width as usize * image.height as usize * 4;
    if pixels == 0 || image.rgba.len() != pixels {
        return Err("the system's decoder returned no picture".to_owned());
    }
    Ok(image)
}

/// Runs a decoder on bytes nobody vouches for: a panic in it is an error like any other.
pub fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("the decoder failed on this file".to_owned()))
}

/// Converts straight RGBA from the profile `icc` to sRGB, in place. A profile that does not
/// parse, or is not one of RGB, leaves the pixels alone.
pub(super) fn to_srgb(rgba: &mut [u8], width: u32, icc: &[u8]) {
    let Ok(profile) = ColorProfile::new_from_slice(icc) else { return };
    if profile.color_space != moxcms::DataColorSpace::Rgb {
        return;
    }
    let srgb = ColorProfile::new_srgb();
    let Ok(transform) = profile.create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, TransformOptions::default())
    else {
        return;
    };
    let row = width as usize * 4;
    let mut out = vec![0; row];
    for line in rgba.chunks_exact_mut(row.max(4)) {
        if transform.transform(line, &mut out).is_ok() {
            line.copy_from_slice(&out);
        }
    }
}

/// The profile a HEIF file declares for its picture, or for the tiles it is made of.
pub(super) fn heif_icc(bytes: &[u8]) -> Option<Vec<u8>> {
    let file = heic_rs::context::Context::open(bytes).ok()?;
    file.declared_icc(file.meta.primary).ok()?.map(<[u8]>::to_vec)
}

/// A camera's raw file: Fujifilm, Panasonic, Olympus and Canon's CR3 by their magic, the ones
/// that are TIFF inside (CR2, NEF, ARW, DNG, PEF) by the tags only they carry.
pub(super) fn is_raw(bytes: &[u8]) -> bool {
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

/// The largest JPEG inside a raw file, and the EXIF orientation the raw file gives it.
pub(super) fn raw_preview(bytes: &[u8]) -> Option<(&[u8], Option<u8>)> {
    let mut best: Option<(u64, usize)> = None;
    let mut at = 0;
    while let Some(found) = find(&bytes[at..], &[0xff, 0xd8, 0xff]) {
        let start = at + found;
        if let Some(pixels) = jpeg_pixels(&bytes[start..])
            && best.is_none_or(|(most, _)| pixels > most)
        {
            best = Some((pixels, start));
        }
        at = start + 3;
    }
    let (_, start) = best?;
    let orientation = Tiff::open(bytes).and_then(|t| t.tag(0x112)).and_then(|v| u8::try_from(v).ok());
    Some((&bytes[start..], orientation))
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|w| w == what)
}

/// The pixels of the JPEG `bytes` start with; `None` for one of raw sensor data (a lossless
/// frame) and for bytes that only look like a JPEG.
fn jpeg_pixels(bytes: &[u8]) -> Option<u64> {
    let mut at = 2;
    while let Some(&[0xff, marker, hi, lo]) = bytes.get(at..at + 4) {
        let length = u16::from_be_bytes([hi, lo]) as usize;
        match marker {
            0xc0..=0xc2 => {
                let side = |i: usize| Some(u64::from(u16::from_be_bytes([*bytes.get(i)?, *bytes.get(i + 1)?])));
                return Some(side(at + 5)? * side(at + 7)?);
            }
            0xc3..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => return None,
            0xd8..=0xda | 0x00 => return None,
            _ => at += 2 + length,
        }
    }
    None
}

/// The first directory of a TIFF file.
struct Tiff<'a> {
    bytes: &'a [u8],
    big: bool,
    directory: usize,
}

impl<'a> Tiff<'a> {
    fn open(bytes: &'a [u8]) -> Option<Self> {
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
        let b: [u8; 2] = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(u32::from(if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }))
    }

    fn long(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    /// The tag's value, or the offset it is at when it does not fit an entry.
    fn tag(&self, tag: u32) -> Option<u32> {
        let count = self.short(self.directory)? as usize;
        let entry = (0..count).map(|i| self.directory + 2 + i * 12).find(|at| self.short(*at) == Some(tag))?;
        // Type 3 is a short, held in the entry's first two bytes.
        if self.short(entry + 2)? == 3 { self.short(entry + 8) } else { self.long(entry + 8) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(sof: u8, w: u16, h: u16) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, sof, 0, 17, 8];
        out.extend(h.to_be_bytes());
        out.extend(w.to_be_bytes());
        out.extend([3; 10]);
        out
    }

    /// A little-endian TIFF whose directory holds `tags`, with `after` behind it.
    fn tiff(tags: &[(u16, u16, u32)], after: &[u8]) -> Vec<u8> {
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        out.extend((tags.len() as u16).to_le_bytes());
        for (tag, kind, value) in tags {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(1u32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend([0; 4]);
        out.extend(after);
        out
    }

    #[test]
    fn a_raw_file_gives_its_largest_picture_and_not_its_sensor_data() {
        let small = jpeg(0xc0, 160, 120);
        let large = jpeg(0xc0, 1620, 1080);
        let sensor = jpeg(0xc3, 6000, 4000);
        let file = tiff(&[(0x10f, 2, 0), (0x112, 3, 6), (0x14a, 4, 0)], &[small, large.clone(), sensor].concat());
        assert!(is_raw(&file));
        let (found, orientation) = raw_preview(&file).unwrap();
        assert!(found.starts_with(&large));
        assert_eq!(orientation, Some(6));
    }

    #[test]
    fn a_plain_tiff_is_not_raw() {
        assert!(!is_raw(&tiff(&[(0x112, 3, 1)], &[])));
        assert!(!is_raw(b"II*\0\xff\xff\xff\xff"));
        assert!(!is_raw(b""));
        assert!(raw_preview(&tiff(&[], &[0xff, 0xd8, 0xff])).is_none());
    }

    #[test]
    fn a_display_p3_picture_comes_out_in_srgb() {
        let icc = ColorProfile::new_display_p3().encode().unwrap();
        // sRGB red is (234, 51, 35) in Display P3.
        let mut px = vec![234, 51, 35, 128];
        to_srgb(&mut px, 1, &icc);
        assert!(px[0] >= 253 && px[1] <= 4 && px[2] <= 4, "{px:?}");
        assert_eq!(px[3], 128);
        let mut same = vec![10, 20, 30, 40];
        to_srgb(&mut same, 1, b"no profile");
        assert_eq!(same, [10, 20, 30, 40]);
    }

    #[test]
    fn a_panic_is_an_error() {
        assert!(guarded::<()>(|| panic!("bad file")).is_err());
    }
}
