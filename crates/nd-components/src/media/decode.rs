//! Files to pixels, for the [pipeline](super::pipeline). A picture may come from a stranger, so
//! what it claims is checked before anything is allocated for it, and what cannot be bounded that
//! way is read in a helper process with a memory limit and a deadline ([`nd_helper`]).
//!
//! | | Where it is read |
//! | --- | --- |
//! | PNG, JPEG, GIF, WebP, TIFF, BMP, ICO, PNM, QOI, HDR, DDS up to [`HERE`] of memory | here |
//! | an SVG of little work ([`svg::light`]) | here |
//! | larger ones, HEIC, a camera's raw file, any other SVG, what the system decodes | the helper |
//!
//! None of the decoders reads a large file at a smaller size, so one past [`APART`] is refused,
//! and the pixels of the others are averaged down in one pass without a second full copy.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use nd_core::time::Duration;
use nd_helper::{Helper, Message};
use serde::{Deserialize, Serialize};

use super::pipeline::{DecodeRequest, Decoded, Drawn, Frame, ImageFit, ImageSource, MIN_FRAME, SLOW_FRAME};
use super::{formats, svg};

/// Memory for the pixels of one picture read in the app's own process.
pub const HERE: u64 = 256 << 20;
/// The same in the helper: a 200 megapixel photo with room to spare.
pub const APART: u64 = 1 << 30;
/// Pixels of a decoded picture, 256 MB of them. One shown at more than this is shown at this.
pub const LARGEST: f32 = (64 << 20) as f32;
/// Pixels a frame of an animation may have. A larger one shows its first frame.
const LARGEST_FRAME: u64 = 16 << 20;
/// Pixels decoded for one animation: half a minute of video at full HD.
const LONGEST: u64 = 2_000_000_000;
const MOST_FRAMES: usize = 5000;
/// Pixels the system's decoders are let loose on.
const SYSTEM: u64 = 100_000_000;
/// Decoded on the threads every picture shares; more takes one of the slow ones.
const QUICK: u64 = 16 << 20;
/// Read whole by the app before it knows what a file is.
const SMALL_FILE: u64 = 64 << 20;
/// Enough of a file to tell what it is, and for most to hold its size.
const HEAD: usize = 1 << 20;

const TOO_LARGE: &str = "too large to show";

const LIMITS: nd_helper::Limits = nd_helper::Limits { memory: 2 << 30, deadline: std::time::Duration::from_secs(20) };
const SERVICE: &str = "picture";

/// The largest picture file that is read, well past any camera's raw file.
const LARGEST_FILE: u64 = 1 << 30;

/// Refuses what is no picture file before it is opened: opening a named pipe waits for a writer
/// that may never come, and a device has no end.
pub(super) fn regular(path: &Path) -> std::io::Result<()> {
    let about = std::fs::metadata(path)?;
    if !about.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file"));
    }
    if about.len() > LARGEST_FILE {
        return Err(std::io::Error::new(std::io::ErrorKind::FileTooLarge, "too large for a picture"));
    }
    Ok(())
}

pub(super) fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    regular(path)?;
    std::fs::read(path)
}

/// The first bytes of a file.
fn head_of(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    regular(path)?;
    let mut head = Vec::new();
    std::fs::File::open(path)?.take(HEAD as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// What a file is, by its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nature {
    Svg,
    Heif,
    Raw,
    /// One of `image`'s decoders reads it.
    Known(ImageFormat),
    /// For the system's decoders, if it is a picture at all.
    Other,
}

fn nature(head: &[u8]) -> Nature {
    if svg::is_svg(head) {
        Nature::Svg
    } else if is_heif(head) {
        Nature::Heif
    } else if formats::is_raw(head) {
        Nature::Raw
    } else {
        match image::guess_format(head) {
            Ok(format) if format.reading_enabled() => Nature::Known(format),
            _ => Nature::Other,
        }
    }
}

/// The picture's own size, from the first bytes of the file. `None` where they do not say, as for
/// a camera's raw file.
pub(super) fn size_of_file(path: &Path) -> Option<(u32, u32)> {
    let head = head_of(path).ok()?;
    size_in(&head).or_else(|| {
        // A TIFF keeps its directory behind the pixels, a WebP its list of parts in between.
        let Nature::Known(format @ (ImageFormat::Tiff | ImageFormat::WebP)) = nature(&head) else { return None };
        let file = || std::fs::File::open(path).map(std::io::BufReader::new).ok();
        formats::guarded(|| raster_size(file, format).ok_or_else(String::new)).ok()
    })
}

/// The upright size in a header, which `open` starts to read.
fn raster_size<R: std::io::BufRead + std::io::Seek>(
    open: impl Fn() -> Option<R>,
    format: ImageFormat,
) -> Option<(u32, u32)> {
    let size = ImageReader::with_format(open()?, format).into_dimensions().ok()?;
    let turn = ImageReader::with_format(open()?, format).into_decoder().ok().and_then(|mut d| d.orientation().ok());
    oriented(size, turn)
}

pub(super) fn size_in(bytes: &[u8]) -> Option<(u32, u32)> {
    let head = &bytes[..bytes.len().min(HEAD)];
    formats::guarded(|| {
        let size = match nature(head) {
            Nature::Svg => svg::size(head),
            Nature::Heif => heic_rs::probe(head).ok().map(|info| (info.width, info.height)),
            Nature::Known(format) => raster_size(|| Some(Cursor::new(head)), format),
            Nature::Raw | Nature::Other => None,
        };
        size.ok_or_else(String::new)
    })
    .ok()
}

/// Sizes as shown: a JPEG rotated a quarter turn by its EXIF orientation swaps sides.
fn oriented((w, h): (u32, u32), orientation: Option<Orientation>) -> Option<(u32, u32)> {
    use Orientation::*;
    match orientation {
        Some(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) => Some((h, w)),
        _ => Some((w, h)),
    }
}

/// A request that is ready to be decoded, with the thread it needs.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) enum Ready {
    Drawn(Drawn),
    Here { bytes: Arc<[u8]>, quick: bool },
    Helper(File),
}

/// A file for the helper, which opens a path itself.
pub(super) enum File {
    Path(PathBuf),
    Bytes(Arc<[u8]>),
}

impl Ready {
    /// Whether it is soon done, whatever the file holds.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn is_quick(&self) -> bool {
        matches!(self, Ready::Here { quick: true, .. })
    }

    pub(super) fn path(path: &Path, request: &DecodeRequest) -> Result<Self, String> {
        let about = |e: std::io::Error| format!("{}: {e}", path.display());
        regular(path).map_err(about)?;
        if std::fs::metadata(path).map_err(about)?.len() > SMALL_FILE {
            known(&head_of(path).map_err(about)?)?;
            return Ok(Ready::Helper(File::Path(path.to_path_buf())));
        }
        Self::bytes(read_file(path).map_err(about)?.into(), request)
    }

    pub(super) fn bytes(bytes: Arc<[u8]>, request: &DecodeRequest) -> Result<Self, String> {
        known(&bytes)?;
        let here = match nature(&bytes) {
            Nature::Svg => {
                let upright = before_turn(request);
                let pixels = |size: resvg::usvg::Size| {
                    let (w, h) = vector_size(size.width(), size.height(), &upright);
                    w as f32 * h as f32
                };
                formats::guarded(|| Ok(svg::light(&bytes, pixels))).unwrap_or(false)
            }
            Nature::Known(format) => {
                let (_, memory) = claimed(&bytes, format)?;
                if memory > APART {
                    return Err(TOO_LARGE.into());
                }
                memory <= HERE
            }
            Nature::Heif | Nature::Raw | Nature::Other => false,
        };
        if !here {
            return Ok(Ready::Helper(File::Bytes(bytes)));
        }
        let quick = match nature(&bytes) {
            Nature::Known(format) => !may_move(&bytes, format) && claimed(&bytes, format)?.0 <= QUICK,
            _ => true,
        };
        Ok(Ready::Here { bytes, quick })
    }

    /// The picture as `request` wants it. `None` once `wanted` says nobody waits for it.
    pub(super) fn decode(
        self,
        request: &DecodeRequest,
        animation_budget: usize,
        wanted: impl Fn() -> bool,
    ) -> Option<Result<Decoded, String>> {
        let upright = before_turn(request);
        let decoded = match self {
            Ready::Drawn(drawn) => formats::guarded(|| draw(&drawn, &upright)),
            Ready::Here { bytes, .. } => {
                let decoded = read(&bytes, &upright, animation_budget, HERE, &wanted);
                if decoded.is_err() && !wanted() {
                    return None;
                }
                decoded
            }
            Ready::Helper(file) => ask_helper(file, &upright, animation_budget, wanted)?,
        };
        Some(decoded.and_then(|decoded| finished(decoded, request)))
    }
}

/// An error for a file that neither a decoder here nor the system's reads.
fn known(head: &[u8]) -> Result<(), String> {
    let other = nature(head) == Nature::Other;
    if other && (!formats::has_system_decoder() || svg::is_compressed(head)) {
        return Err("not a picture".into());
    }
    Ok(())
}

/// The pixels a file's header claims, and the memory they take.
fn claimed(bytes: &[u8], format: ImageFormat) -> Result<(u64, u64), String> {
    formats::guarded(|| {
        let decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder();
        decoder.map(|d| memory_of(&d)).map_err(|e| e.to_string())
    })
}

fn memory_of(decoder: &impl ImageDecoder) -> (u64, u64) {
    let (w, h) = decoder.dimensions();
    let pixels = u64::from(w) * u64::from(h);
    (pixels, decoder.total_bytes().max(pixels.saturating_mul(4)))
}

/// Whether the file has, or can have, more frames than one.
fn may_move(bytes: &[u8], format: ImageFormat) -> bool {
    let head = &bytes[..bytes.len().min(4096)];
    let has = |mark: &[u8]| head.windows(mark.len()).any(|w| w == mark);
    match format {
        ImageFormat::Gif => true,
        ImageFormat::WebP => has(b"ANIM"),
        ImageFormat::Png => has(b"acTL"),
        _ => false,
    }
}

#[derive(Serialize, Deserialize)]
struct Question {
    /// `None` for a file that comes after the question.
    path: Option<PathBuf>,
    width: u32,
    height: u32,
    contain: bool,
    animation_budget: usize,
    memory: u64,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    size: (u32, u32),
    source: (u32, u32),
    /// Each frame's delay in microseconds, its pixels one after the other behind this.
    delays: Vec<u64>,
}

/// Makes this executable able to read pictures as a helper: before [`nd_helper::enter`].
pub fn serve_pictures() {
    nd_helper::register(SERVICE, || {
        Box::new(|m: Message| {
            let q: Question = m.head()?;
            let bytes = match &q.path {
                Some(path) => read_file(path).map_err(|e| e.to_string())?,
                None => m.body,
            };
            let request = DecodeRequest {
                source: ImageSource::bytes("", Vec::new()),
                width: q.width,
                height: q.height,
                fit: if q.contain { ImageFit::Contain } else { ImageFit::Cover },
                tint: None,
                blur: 0,
            };
            let d = read(&bytes, &request, q.animation_budget, q.memory, &|| true)?;
            let answer = Answer {
                size: (d.width, d.height),
                source: (d.source_width, d.source_height),
                delays: d.frames.iter().map(|f| f.delay.as_micros() as u64).collect(),
            };
            let mut pixels = Vec::with_capacity(d.bytes());
            for frame in d.frames {
                pixels.extend_from_slice(&frame.rgba);
            }
            Ok(Message::new(&answer, pixels))
        })
    });
}

fn ask_helper(
    file: File,
    request: &DecodeRequest,
    animation_budget: usize,
    wanted: impl Fn() -> bool,
) -> Option<Result<Decoded, String>> {
    serve_pictures();
    let helper = match Helper::start(SERVICE, LIMITS) {
        Ok(helper) => helper,
        Err(e) => return Some(Err(e)),
    };
    let (path, body) = match file {
        File::Path(path) => (std::path::absolute(&path).ok().or(Some(path)), Vec::new()),
        File::Bytes(bytes) => (None, bytes.to_vec()),
    };
    let question = Question {
        path,
        width: request.width,
        height: request.height,
        contain: request.fit == ImageFit::Contain,
        animation_budget,
        memory: if helper.is_limited() { APART } else { HERE },
    };
    let answer = helper.ask_while(Message::new(&question, body), wanted)?;
    Some(answer.and_then(|m| {
        let Answer { size: (width, height), source, delays } = m.head()?;
        let one = width as usize * height as usize * 4;
        if one == 0 || delays.is_empty() || m.body.len() != one * delays.len() {
            return Err("the helper sent no picture".into());
        }
        let frames = m.body.chunks_exact(one).zip(delays);
        let frames = frames.map(|(rgba, d)| Frame { rgba: Arc::from(rgba), delay: Duration::from_micros(d) }).collect();
        Ok(Decoded { width, height, source_width: source.0, source_height: source.1, frames })
    }))
}

/// The request for the picture as it is before its turn, which lays the box on its side.
fn before_turn(request: &DecodeRequest) -> DecodeRequest {
    let (source, quarters) = request.source.upright();
    let (width, height) =
        if quarters % 2 == 1 { (request.height, request.width) } else { (request.width, request.height) };
    DecodeRequest { source: source.clone(), width, height, ..request.clone() }
}

/// Draws a picture to fill the request's box by its fit, at its own size for an open box.
fn draw(drawn: &Drawn, request: &DecodeRequest) -> Result<Decoded, String> {
    let (w, h) = vector_size(drawn.width.max(1) as f32, drawn.height.max(1) as f32, request);
    let rgba = (drawn.draw)(w, h)?;
    if rgba.len() != w as usize * h as usize * 4 {
        return Err(format!("{}: drawn at another size than asked for", drawn.key));
    }
    Ok(still(w, h, (drawn.width, drawn.height), rgba))
}

fn still(width: u32, height: u32, source: (u32, u32), rgba: Vec<u8>) -> Decoded {
    let frames = vec![Frame { rgba: Arc::from(rgba), delay: Duration::ZERO }];
    Decoded { width, height, source_width: source.0, source_height: source.1, frames }
}

/// The scale that fills the request's box by its fit with a picture that has no pixels of its
/// own; 1 for an open box.
fn vector_scale(w: f32, h: f32, request: &DecodeRequest) -> f32 {
    if request.width == 0 || request.height == 0 {
        return 1.;
    }
    let (sx, sy) = (request.width as f32 / w, request.height as f32 / h);
    match request.fit {
        ImageFit::Cover => sx.max(sy),
        ImageFit::Contain => sx.min(sy),
    }
}

/// The size to draw a `w` by `h` picture without pixels of its own at, within [`LARGEST`].
fn vector_size(w: f32, h: f32, request: &DecodeRequest) -> (u32, u32) {
    /// `RenderContext` of the PDF pages counts pixels in a `u16`.
    const SIDE: f32 = 16_000.;
    let scale = vector_scale(w, h, request).min((LARGEST / (w * h)).sqrt()).min(SIDE / w.max(h));
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

/// The scale that shows a `w` x `h` image in the request's box, never above 1.
fn scale_for(w: u32, h: u32, request: &DecodeRequest) -> f32 {
    if request.width == 0 || request.height == 0 || w == 0 || h == 0 {
        return 1.;
    }
    let sx = request.width as f32 / w as f32;
    let sy = request.height as f32 / h as f32;
    let s = match request.fit {
        ImageFit::Cover => sx.max(sy),
        ImageFit::Contain => sx.min(sy),
    };
    s.min(1.)
}

fn resize(image: RgbaImage, scale: f32) -> RgbaImage {
    if scale >= 1. {
        return image;
    }
    let (w, h) = image.dimensions();
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    // Triangle is sharp enough for thumbnails and several times faster than CatmullRom; small
    // targets (avatars) gain nothing from a wider kernel.
    let filter = if nw.max(nh) <= 24 { FilterType::Triangle } else { FilterType::CatmullRom };
    image::imageops::resize(&image, nw, nh, filter)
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

fn decode_heif(bytes: &[u8], request: &DecodeRequest, memory: u64) -> Result<Decoded, String> {
    let info = heic_rs::probe(bytes).map_err(|e| e.to_string())?;
    // Beside the pixels it holds the planes they are made from.
    let most = memory / 8;
    if u64::from(info.width) * u64::from(info.height) > most {
        return Err(TOO_LARGE.into());
    }
    let options = heic_rs::DecodeOptions {
        layout: heic_rs::PixelLayout::Rgba8,
        max_pixels: Some(most),
        ..heic_rs::DecodeOptions::default()
    };
    let image = heic_rs::decode(bytes, &options).map_err(|e| e.to_string())?;
    let rgba = RgbaImage::from_raw(image.width, image.height, image.data)
        .ok_or_else(|| "heif: pixel buffer does not match its size".to_string())?;
    Ok(shown(DynamicImage::ImageRgba8(rgba), None, formats::heif_icc(bytes).as_deref(), request))
}

/// A still at the size `request` shows it, upright and in sRGB.
fn shown(image: DynamicImage, turn: Option<Orientation>, icc: Option<&[u8]>, request: &DecodeRequest) -> Decoded {
    let (w, h) = (image.width(), image.height());
    let (sw, sh) = oriented((w, h), turn).unwrap_or((w, h));
    let pixels = w as f32 * h as f32;
    let scale = scale_for(sw, sh, request).min((LARGEST / pixels.max(1.)).sqrt());
    // The sharper filter works on a copy in floating point, several times the size of the file.
    let image = if scale < 0.5 && pixels > QUICK as f32 {
        let part = |side: u32| ((side as f32 * scale * 2.).round() as u32).clamp(1, side);
        image.thumbnail_exact(part(w), part(h))
    } else {
        image
    };
    let left = scale * w as f32 / image.width().max(1) as f32;
    let mut image = DynamicImage::ImageRgba8(resize(image.into_rgba8(), left));
    if let Some(turn) = turn {
        image.apply_orientation(turn);
    }
    let mut rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    if let Some(icc) = icc {
        formats::to_srgb(&mut rgba, width, icc);
    }
    still(width, height, (sw, sh), rgba.into_raw())
}

/// Renders an SVG to fill the request's box by its fit, at its own size for an open box.
fn decode_svg(bytes: &[u8], request: &DecodeRequest) -> Result<Decoded, String> {
    let tree = svg::tree(bytes)?;
    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    let (w, h) = vector_size(sw, sh, request);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or("svg too large to render")?;
    let scale = resvg::tiny_skia::Transform::from_scale(w as f32 / sw, h as f32 / sh);
    resvg::render(&tree, scale, &mut pixmap.as_mut());
    // tiny-skia keeps premultiplied alpha; frames are straight.
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Ok(still(w, h, (sw.ceil() as u32, sh.ceil() as u32), rgba))
}

/// The first frame in at most `bytes`, by leaving pixels out: a stand-in, made in a moment.
pub(super) fn thinned(decoded: &Decoded, bytes: usize) -> Decoded {
    let (w, h) = (decoded.width as usize, decoded.height as usize);
    let mut frames = decoded.frames.get(..1).unwrap_or_default().to_vec();
    let step = ((w * h * 4) as f64 / bytes as f64).sqrt().ceil().max(1.) as usize;
    if step > 1 {
        for frame in &mut frames {
            let rows = frame.rgba.chunks_exact(w * 4).step_by(step);
            frame.rgba = rows.flat_map(|row| row.as_chunks::<4>().0.iter().step_by(step).flatten().copied()).collect();
        }
    }
    let (width, height) = (w.div_ceil(step) as u32, h.div_ceil(step) as u32);
    Decoded { width, height, source_width: decoded.source_width, source_height: decoded.source_height, frames }
}

/// Turns every frame clockwise by `quarters` of a turn.
pub(super) fn turn(decoded: &mut Decoded, quarters: u8) {
    use image::imageops::{rotate90, rotate180, rotate270};
    let rotate: fn(&RgbaImage) -> RgbaImage = match quarters {
        1 => rotate90,
        2 => rotate180,
        3 => rotate270,
        _ => return,
    };
    for frame in &mut decoded.frames {
        let Some(image) = RgbaImage::from_raw(decoded.width, decoded.height, frame.rgba.to_vec()) else { continue };
        frame.rgba = Arc::from(rotate(&image).into_raw());
    }
    if quarters != 2 {
        std::mem::swap(&mut decoded.width, &mut decoded.height);
        std::mem::swap(&mut decoded.source_width, &mut decoded.source_height);
    }
}

/// Every pixel in `tint`'s colour, its alpha scaled by the tint's.
fn apply_tint(decoded: &mut Decoded, [r, g, b, a]: [u8; 4]) {
    for frame in &mut decoded.frames {
        let mut rgba = frame.rgba.to_vec();
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = ((u16::from(px[3]) * u16::from(a) + 127) / 255) as u8;
            px[..3].copy_from_slice(&[r, g, b]);
        }
        frame.rgba = Arc::from(rgba);
    }
}

/// A gaussian blur over every frame, each edge pixel standing in for what lies past it, so the
/// picture keeps its own colour to its edges.
fn apply_blur(decoded: &mut Decoded, sigma: f32) {
    let (w, h) = (decoded.width, decoded.height);
    for frame in &mut decoded.frames {
        let Some(image) = RgbaImage::from_raw(w, h, frame.rgba.to_vec()) else { continue };
        frame.rgba = Arc::from(image::imageops::fast_blur(&image, sigma).into_raw());
    }
}

/// Decodes `bytes` for `request` on this thread, with [`HERE`] of memory for its pixels.
pub fn decode(bytes: &[u8], request: &DecodeRequest, animation_budget: usize) -> Result<Decoded, String> {
    finished(read(bytes, &before_turn(request), animation_budget, HERE, &|| true)?, request)
}

/// The decode with the request's blur, tint and turn on it.
fn finished(mut decoded: Decoded, request: &DecodeRequest) -> Result<Decoded, String> {
    if request.blur > 0 {
        apply_blur(&mut decoded, request.blur as f32 / 10.);
    }
    if let Some(tint) = request.tint {
        apply_tint(&mut decoded, tint);
    }
    turn(&mut decoded, request.source.upright().1);
    Ok(decoded)
}

/// Animated GIF, WebP and PNG frame by frame, SVG rendered at the box size, anything else as a
/// still with its EXIF orientation applied. `memory` bounds the pixels of one still, and an
/// animation ends early, as an error, once it is not `wanted`.
fn read(
    bytes: &[u8],
    request: &DecodeRequest,
    animation_budget: usize,
    memory: u64,
    wanted: &dyn Fn() -> bool,
) -> Result<Decoded, String> {
    formats::guarded(|| match nature(bytes) {
        Nature::Svg => decode_svg(bytes, request),
        Nature::Heif => decode_heif(bytes, request, memory)
            .or_else(|why| if why == TOO_LARGE { Err(why) } else { decode_by_system(bytes, request, memory) }),
        Nature::Raw => {
            let (jpeg, orientation) = formats::raw_preview(bytes).ok_or("a raw file without a preview")?;
            let orientation = orientation.and_then(Orientation::from_exif);
            decode_still(jpeg, ImageFormat::Jpeg, orientation, request, memory)
        }
        Nature::Known(format) => match animation(bytes, format, request, animation_budget, wanted)? {
            Some(moving) => Ok(moving),
            None => decode_still(bytes, format, None, request, memory),
        },
        Nature::Other if svg::is_compressed(bytes) => Err("not a picture".into()),
        Nature::Other => decode_by_system(bytes, request, memory),
    })
}

fn decode_by_system(bytes: &[u8], request: &DecodeRequest, memory: u64) -> Result<Decoded, String> {
    let system = formats::system_decode(bytes, SYSTEM.min(memory / 8))?;
    let rgba = RgbaImage::from_raw(system.width, system.height, system.rgba).ok_or("no picture")?;
    Ok(shown(DynamicImage::ImageRgba8(rgba), None, None, request))
}

/// A still, turned upright by `orientation`, or by its own where that gives none.
fn decode_still(
    bytes: &[u8],
    format: ImageFormat,
    orientation: Option<Orientation>,
    request: &DecodeRequest,
    memory: u64,
) -> Result<Decoded, String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(memory);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    // `DynamicImage::from_decoder` allocates what the header claims, whatever the limits.
    if memory_of(&decoder).1 > memory {
        return Err(TOO_LARGE.into());
    }
    let orientation = orientation.or_else(|| decoder.orientation().ok());
    let icc = decoder.icc_profile().ok().flatten();
    let image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    Ok(shown(image, orientation, icc.as_deref(), request))
}

/// The frames of an animation, `None` for a file that has one or whose frames are too large.
fn animation(
    bytes: &[u8],
    format: ImageFormat,
    request: &DecodeRequest,
    budget: usize,
    wanted: &dyn Fn() -> bool,
) -> Result<Option<Decoded>, String> {
    if !may_move(bytes, format) || claimed(bytes, format)?.0 > LARGEST_FRAME {
        return Ok(None);
    }
    let said = |e: image::ImageError| e.to_string();
    let mut limits = Limits::default();
    limits.max_alloc = Some(LARGEST_FRAME * 16);
    let data = Cursor::new(bytes);
    let frames = match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(data).map_err(said)?;
            decoder.set_limits(limits).map_err(said)?;
            decoder.into_frames()
        }
        ImageFormat::WebP => WebPDecoder::new(data).map_err(said)?.into_frames(),
        _ => {
            let decoder = PngDecoder::with_limits(data, limits).map_err(said)?;
            if !decoder.is_apng().unwrap_or(false) {
                return Ok(None);
            }
            decoder.apng().map_err(said)?.into_frames()
        }
    };
    animate(frames, request, budget, wanted)
}

/// Takes the frames one at a time, each scaled as it comes. Once the kept ones pass `budget`
/// every other goes, its delay folded into the one before, so the loop keeps its length.
fn animate(
    frames: image::Frames<'_>,
    request: &DecodeRequest,
    budget: usize,
    wanted: &dyn Fn() -> bool,
) -> Result<Option<Decoded>, String> {
    let mut kept: Vec<Frame> = Vec::new();
    let (mut source, mut size) = ((0, 0), (0, 0));
    let (mut stride, mut seen, mut left) = (1usize, 0usize, LONGEST);
    for frame in frames.take(MOST_FRAMES) {
        if !wanted() {
            return Err("stopped".into());
        }
        // One cut short plays as far as it goes.
        let frame = match frame {
            Ok(frame) => frame,
            Err(_) if seen > 1 => break,
            Err(e) => return Err(e.to_string()),
        };
        let delay = match Duration::from(frame.delay()) {
            d if d < MIN_FRAME => SLOW_FRAME,
            d => d,
        };
        let pixels = frame.into_buffer();
        let (w, h) = pixels.dimensions();
        let cost = u64::from(w) * u64::from(h);
        let Some(rest) = left.checked_sub(cost) else { break };
        left = rest;
        if seen.is_multiple_of(stride) {
            let small = resize(pixels, scale_for(w, h, request));
            (source, size) = ((w, h), small.dimensions());
            kept.push(Frame { rgba: Arc::from(small.into_raw()), delay });
        } else if let Some(last) = kept.last_mut() {
            last.delay += delay;
        }
        seen += 1;
        let one = size.0 as usize * size.1 as usize * 4;
        while kept.len() > 1 && one * kept.len() > budget {
            stride *= 2;
            let mut merged: Vec<Frame> = Vec::with_capacity(kept.len().div_ceil(2));
            for (i, frame) in kept.drain(..).enumerate() {
                match merged.last_mut() {
                    Some(last) if i % 2 == 1 => last.delay += frame.delay,
                    _ => merged.push(frame),
                }
            }
            kept = merged;
        }
    }
    if seen < 2 {
        return Ok(None);
    }
    Ok(Some(Decoded { width: size.0, height: size.1, source_width: source.0, source_height: source.1, frames: kept }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turned_svg_is_weighed_as_it_is_drawn() {
        let root = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="2000">"#;
        let bytes: Arc<[u8]> = format!("{root}{}</svg>", "<g/>".repeat(9000)).into_bytes().into();
        let is_here = |quarters| {
            let source = ImageSource::bytes("a", bytes.to_vec()).turned(quarters);
            let request = DecodeRequest::at(source, 8000., 400., 1., ImageFit::Contain);
            matches!(Ready::bytes(bytes.clone(), &request), Ok(Ready::Here { .. }))
        };
        assert_eq!([0, 1, 2, 3].map(is_here), [true, false, true, false]);
    }
}
