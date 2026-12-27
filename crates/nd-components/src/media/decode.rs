//! A picture's file to pixels, in the helper process [`ask`](super::ask) starts for it: the
//! limits here keep an honest file from failing there, and the helper's own hold the others.
//!
//! None of the decoders reads a large file at a smaller size, so one past the memory it is given
//! is refused, and the pixels of the others are averaged down in one pass without a second full
//! copy.

use std::io::Cursor;
use std::sync::Arc;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use nd_core::time::{Duration, Instant};

use super::pipeline::{DecodeRequest, Decoded, Drawn, EDGE_STEP, Frame, ImageFit, MIN_FRAME, SLOW_FRAME};
use super::sniff::{Nature, jpeg_frame, may_move, nature};
use super::{formats, svg};

/// Memory for the pixels of one picture where no helper's limit holds it.
pub(super) const HERE: u64 = 256 << 20;
/// Pixels of a decoded picture, 256 MB of them. One shown at more than this is shown at this.
pub(super) const LARGEST: f32 = (64 << 20) as f32;
/// Pixels a frame of an animation may have. A larger one shows its first frame.
const LARGEST_FRAME: u64 = 16 << 20;
/// Pixels decoded for one animation: half a minute of video at full HD.
const LONGEST: u64 = 2_000_000_000;
pub(super) const MOST_FRAMES: usize = 5000;
/// How long the frames of one animation may take to read. It plays as far as that got.
pub(super) const PATIENCE: Duration = Duration::from_secs(5);
/// Pixels the system's decoders are let loose on.
const SYSTEM: u64 = 100_000_000;
/// Pixels past which a picture is averaged down before the sharper filter.
const PLENTY: f32 = (16 << 20) as f32;

/// The errors that say what is wrong with a picture's file, and not with reading it.
pub const TOO_LARGE: &str = "too large to show";
pub const NO_PICTURE: &str = "not a picture";
/// What the error of a file that could not be opened starts with.
pub const NOT_OPENED: &str = "not opened";

/// Sizes as shown: a JPEG rotated a quarter turn by its EXIF orientation swaps sides.
fn oriented((w, h): (u32, u32), orientation: Option<Orientation>) -> (u32, u32) {
    use Orientation::*;
    match orientation {
        Some(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) => (h, w),
        _ => (w, h),
    }
}

/// The pixels a file claims, and the memory it takes to read them.
fn memory_of(decoder: &impl ImageDecoder, bytes: &[u8], format: ImageFormat) -> (u64, u64) {
    let (w, h) = decoder.dimensions();
    let pixels = u64::from(w) * u64::from(h);
    let shown = decoder.total_bytes().max(pixels.saturating_mul(4));
    // Two bytes for each of three colours are held until the last scan of a progressive file.
    let held = if format == ImageFormat::Jpeg && jpeg_frame(bytes).is_some_and(|(_, whole)| whole) { 6 } else { 0 };
    (pixels, shown.saturating_add(pixels.saturating_mul(held)))
}

fn reader(bytes: &[u8], format: ImageFormat, memory: u64) -> Result<impl ImageDecoder + '_, String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(memory);
    reader.limits(limits);
    reader.into_decoder().map_err(said)
}

fn said(error: image::ImageError) -> String {
    match error {
        image::ImageError::Limits(_) => TOO_LARGE.to_owned(),
        image::ImageError::Unsupported(_) => NO_PICTURE.to_owned(),
        e => e.to_string(),
    }
}

/// The request for the picture as it is before its turn, which lays the box on its side.
pub(super) fn before_turn(request: &DecodeRequest) -> DecodeRequest {
    let (source, quarters) = request.source.upright();
    let (width, height) =
        if quarters % 2 == 1 { (request.height, request.width) } else { (request.width, request.height) };
    DecodeRequest { source: source.clone(), width, height, ..request.clone() }
}

/// Draws a picture to fill the request's box by its fit, at its own size for an open box.
pub(super) fn draw(drawn: &Drawn, request: &DecodeRequest) -> Result<Decoded, String> {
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

/// The most pixels a side of a picture that covers its box has: `side` as the box, `other` as the
/// box's other side. What a box does not show of a picture far longer than itself is left out.
/// A box may be up to a step smaller than the one asked for, and so longer in shape; and it
/// changes shape while it moves, for which a picture of common shape stays whole.
pub(super) fn covered(side: u32, other: u32) -> u32 {
    side.saturating_mul((other / other.saturating_sub(EDGE_STEP - 1).max(1)).max(4))
}

/// What is kept of a picture of `w` by `h` pixels, where `request` shows it that large.
fn kept(w: u32, h: u32, request: &DecodeRequest) -> (u32, u32) {
    if request.fit == ImageFit::Contain || request.width == 0 || request.height == 0 {
        return (w, h);
    }
    (w.min(covered(request.width, request.height)), h.min(covered(request.height, request.width)))
}

/// The middle of `image` that is [`kept`] once it is shown at `scale`.
fn cropped(image: DynamicImage, scale: f32, request: &DecodeRequest) -> DynamicImage {
    let (w, h) = (image.width(), image.height());
    let shown = |side: u32| ((side as f32 * scale).round() as u32).max(1);
    let (kw, kh) = kept(shown(w), shown(h), request);
    if (kw, kh) == (shown(w), shown(h)) {
        return image;
    }
    let part = |side: u32, kept: u32| {
        if kept == shown(side) { side } else { ((kept as f32 / scale).floor() as u32).clamp(1, side) }
    };
    let (cw, ch) = (part(w, kw), part(h, kh));
    image.crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch)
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
    let (sw, sh) = oriented((image.width(), image.height()), turn);
    let scale = scale_for(sw, sh, request);
    // The picture lies as its file has it, and so the box for it.
    let lying = oriented((request.width, request.height), turn);
    let image = cropped(image, scale, &DecodeRequest { width: lying.0, height: lying.1, ..request.clone() });
    let (w, h) = (image.width(), image.height());
    let pixels = w as f32 * h as f32;
    let scale = scale.min((LARGEST / pixels.max(1.)).sqrt());
    // The sharper filter works on a copy in floating point, several times the size of the file.
    let image = if scale < 0.5 && pixels > PLENTY {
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
    let (kw, kh) = kept(w, h, request);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(kw, kh).ok_or("svg too large to render")?;
    let (left, top) = ((w - kw) / 2, (h - kh) / 2);
    let scale = resvg::tiny_skia::Transform::from_scale(w as f32 / sw, h as f32 / sh)
        .post_translate(-(left as f32), -(top as f32));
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
    Ok(still(kw, kh, (sw.ceil() as u32, sh.ceil() as u32), rgba))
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

/// Decodes `bytes` for `request` on this thread and in this process, for a test of what the helper
/// does. An animation is read to its end, however long that takes.
#[doc(hidden)]
pub fn decode(bytes: &[u8], request: &DecodeRequest, animation_budget: usize) -> Result<Decoded, String> {
    finished(read(bytes, &before_turn(request), animation_budget, HERE, Duration::MAX)?, request)
}

/// The decode with the request's blur, tint and turn on it.
pub(super) fn finished(mut decoded: Decoded, request: &DecodeRequest) -> Result<Decoded, String> {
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
/// still with its EXIF orientation applied. `memory` bounds the pixels of one still, and `patience` the
/// time for the frames of an animation.
pub(super) fn read(
    bytes: &[u8],
    request: &DecodeRequest,
    animation_budget: usize,
    memory: u64,
    patience: Duration,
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
        Nature::Known(format) => match animation(bytes, format, request, animation_budget, memory, patience)? {
            Some(moving) => Ok(moving),
            None => decode_still(bytes, format, None, request, memory),
        },
        Nature::Other if svg::is_compressed(bytes) => Err(NO_PICTURE.into()),
        Nature::Other => decode_by_system(bytes, request, memory),
    })
}

fn decode_by_system(bytes: &[u8], request: &DecodeRequest, memory: u64) -> Result<Decoded, String> {
    let system = formats::system_decode(bytes, SYSTEM.min(memory / 8))?;
    let rgba = RgbaImage::from_raw(system.width, system.height, system.rgba).ok_or("no picture")?;
    Ok(shown(DynamicImage::ImageRgba8(rgba), None, system.icc.as_deref(), request))
}

/// A still, turned upright by `orientation`, or by its own where that gives none.
fn decode_still(
    bytes: &[u8],
    format: ImageFormat,
    orientation: Option<Orientation>,
    request: &DecodeRequest,
    memory: u64,
) -> Result<Decoded, String> {
    let mut decoder = reader(bytes, format, memory)?;
    // `DynamicImage::from_decoder` allocates what the header claims, whatever the limits.
    if memory_of(&decoder, bytes, format).1 > memory {
        return Err(TOO_LARGE.into());
    }
    let orientation = orientation.or_else(|| decoder.orientation().ok());
    let icc = decoder.icc_profile().ok().flatten();
    let image = DynamicImage::from_decoder(decoder).map_err(said)?;
    Ok(shown(image, orientation, icc.as_deref(), request))
}

/// The frames of an animation, `None` for a file that has one or whose frames are too large.
fn animation(
    bytes: &[u8],
    format: ImageFormat,
    request: &DecodeRequest,
    budget: usize,
    memory: u64,
    patience: Duration,
) -> Result<Option<Decoded>, String> {
    if !may_move(bytes, format) || memory_of(&reader(bytes, format, memory)?, bytes, format).0 > LARGEST_FRAME {
        return Ok(None);
    }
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
    animate(frames, request, budget, patience)
}

/// Takes the frames one at a time, each scaled as it comes. Once the kept ones pass `budget`
/// every other goes, its delay folded into the one before, so the loop keeps its length.
fn animate(
    frames: image::Frames<'_>,
    request: &DecodeRequest,
    budget: usize,
    patience: Duration,
) -> Result<Option<Decoded>, String> {
    let mut kept: Vec<Frame> = Vec::new();
    let (mut source, mut size) = ((0, 0), (0, 0));
    let (mut stride, mut seen, mut left) = (1usize, 0usize, LONGEST);
    let started = Instant::now();
    for frame in frames.take(MOST_FRAMES) {
        if seen > 1 && started.elapsed() > patience {
            break;
        }
        // One cut short plays as far as it goes.
        let frame = match frame {
            Ok(frame) => frame,
            Err(_) if seen > 1 => break,
            Err(e) => return Err(said(e)),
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
            let scale = scale_for(w, h, request);
            let small = resize(cropped(DynamicImage::ImageRgba8(pixels), scale, request).into_rgba8(), scale);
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use image::codecs::gif::GifEncoder;

    use super::super::pipeline::ImageSource;
    use super::*;

    #[test]
    fn an_animation_that_takes_too_long_plays_as_far_as_it_got() {
        let mut bytes = Vec::new();
        let frame = || image::Frame::new(RgbaImage::new(4, 4));
        GifEncoder::new(&mut bytes).encode_frames((0..20).map(|_| frame())).unwrap();
        let request = DecodeRequest::at(ImageSource::bytes("a", bytes.clone()), 0., 0., 1., ImageFit::Contain);
        let frames = |patience| read(&bytes, &request, 1 << 20, HERE, patience).unwrap().frames.len();
        assert_eq!(frames(Duration::ZERO), 2, "two frames make it an animation");
        assert_eq!(frames(Duration::MAX), 20);
    }
}
