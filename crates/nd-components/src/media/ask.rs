//! A picture's file handed to the helper that decodes it, and the pixels it hands back.
//!
//! A picture may come from a stranger, so no decoder runs in the app's own process:
//!
//! | In the app | In the helper |
//! | --- | --- |
//! | what a file is, its size and whether it moves, from its first bytes ([`sniff`](super::sniff)) | every decoder: PNG, JPEG, GIF, WebP, TIFF, BMP, ICO, PNM, QOI, HDR, DDS, SVG, HEIC, a camera's raw file and the system's own |
//! | the check of what comes back, and turning, tinting and blurring its pixels | colour profiles, EXIF, scaling to the size it is shown at |
//!
//! The answer is a stranger's word as well: a helper that something in a file has taken over may
//! say anything. Its sizes have to be those that were asked for, and its pixels as many.
//!
//! An executable that has no helper ([`nd_helper::enter`]) and the web decode in place.

use std::sync::Arc;

use nd_core::time::Duration;
use nd_helper::{Bounds, FromStart, Message, Pool};
use serde::{Deserialize, Serialize};

use super::decode::{
    HERE, LARGEST, MOST_FRAMES, NO_PICTURE, PATIENCE, TOO_LARGE, before_turn, covered, draw, finished, read,
};
use super::pipeline::{DecodeRequest, Decoded, Drawn, Frame, ImageFit, ImageSource, MIN_FRAME};
use super::sniff::{self, HEAD, Nature, nature};
#[cfg(not(target_arch = "wasm32"))]
use super::stamp::{FileState, OpenedFile, not_read};
use super::{formats, svg};

const SERVICE: &str = "picture";
/// Memory of a helper, and the part of it the pixels of one picture may take: a 200 megapixel
/// photo with room to spare.
const MEMORY: u64 = 2 << 30;
const PIXELS: u64 = 1 << 30;
static HELPERS: Pool = Pool::new(SERVICE, MEMORY);

/// What a picture that ought to be done at once may take before it goes to the slow ones.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) const HURRY: std::time::Duration = std::time::Duration::from_secs(1);
/// What it may take in all, however many helpers are lost over it.
pub(super) const DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// The largest picture file that is read, well past any camera's raw file.
const LARGEST_FILE: u64 = 1 << 30;
/// A file and a picture that are decoded on the threads every picture shares.
const QUICK_FILE: u64 = 16 << 20;
const QUICK: u64 = 16 << 20;
/// Whatever it is, a file as small as an icon's goes there.
const TINY_FILE: u64 = 64 << 10;
/// Points of a picture that are laid out; what a file claims past it is of no use.
const LONGEST_SIDE: u32 = 1 << 24;

/// A request that is ready to be decoded, with the thread it needs.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) enum Ready {
    Drawn(Drawn),
    File { file: File, quick: bool },
}

pub(super) enum File {
    #[cfg(not(target_arch = "wasm32"))]
    Open(OpenedFile),
    Bytes(Arc<[u8]>),
}

/// Opens the file of a picture, and tells whether it is in the state `source` is of. One in
/// another state may be shown and is not what `source` names in a cache. `None` for a picture
/// that is not on disk.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn open(source: &ImageSource) -> Option<Result<(OpenedFile, bool), String>> {
    let (path, opened) = match source {
        ImageSource::Path(path) => (path, FileState::ANY.open(path)),
        ImageSource::File { path, state } => (path, state.open(path)),
        ImageSource::Opened(version) => (version.path(), version.open()),
        _ => return None,
    };
    let is_it = |opened: &OpenedFile| match source {
        ImageSource::File { state, .. } => state.stamp == Some(opened.stamp()),
        _ => true,
    };
    Some(
        opened
            .map(|opened| {
                let is_it = is_it(&opened);
                (opened, is_it)
            })
            .map_err(|e| not_read(path, &e)),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn first_bytes(opened: &OpenedFile) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut head = Vec::new();
    opened.reader().take(HEAD as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// The picture's own size, from the first bytes of its file.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn size_of_file(opened: &OpenedFile) -> Option<(u32, u32)> {
    sniff::size(&first_bytes(opened).ok()?)
}

/// Whether a file that starts with `head` belongs on the threads every picture shares, or an
/// error for one that is no picture.
fn is_quick(head: &[u8], length: u64) -> Result<bool, String> {
    let kind = nature(head);
    if kind == Nature::Other && (!formats::has_system_decoder() || svg::is_compressed(head)) {
        return Err(NO_PICTURE.into());
    }
    if length > LARGEST_FILE {
        return Err(TOO_LARGE.into());
    }
    let pixels = sniff::size(head).map(|(w, h)| u64::from(w) * u64::from(h));
    Ok(match kind {
        Nature::Known(image::ImageFormat::Tiff) | Nature::Heif | Nature::Raw | Nature::Other => false,
        Nature::Known(format) if sniff::may_move(head, format) => false,
        _ if length <= TINY_FILE => pixels.is_none_or(|pixels| pixels <= QUICK),
        Nature::Svg => false,
        Nature::Known(_) => length <= QUICK_FILE && pixels.is_some_and(|pixels| pixels <= QUICK),
    })
}

impl Ready {
    /// Whether it is soon done, if the file is what it says.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn is_quick(&self) -> bool {
        matches!(self, Ready::File { quick: true, .. })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn file(opened: &OpenedFile) -> Result<Self, String> {
        let head = first_bytes(opened).map_err(|e| not_read(opened.path(), &e))?;
        let quick = is_quick(&head, opened.stamp().length())?;
        Ok(Ready::File { file: File::Open(opened.clone()), quick })
    }

    /// The file that it is read from.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn opened(&self) -> Option<OpenedFile> {
        if let Ready::File { file: File::Open(opened), .. } = self { Some(opened.clone()) } else { None }
    }

    pub(super) fn bytes(bytes: Arc<[u8]>) -> Result<Self, String> {
        let quick = is_quick(&bytes[..bytes.len().min(HEAD)], bytes.len() as u64)?;
        Ok(Ready::File { file: File::Bytes(bytes), quick })
    }

    /// The picture as `request` wants it, `None` once `wanted` says nobody waits for it. A file's
    /// is given up after `deadline`, as [`nd_helper::TOO_LONG`].
    pub(super) fn decode(
        self,
        request: &DecodeRequest,
        animation_budget: usize,
        deadline: std::time::Duration,
        wanted: impl Fn() -> bool,
    ) -> Option<Result<Decoded, String>> {
        let upright = before_turn(request);
        let decoded = match self {
            Ready::Drawn(drawn) => formats::guarded(|| draw(&drawn, &upright)),
            Ready::File { file, .. } => ask(file, &upright, animation_budget, deadline, wanted)?,
        };
        Some(decoded.and_then(|decoded| formats::guarded(|| finished(decoded, request))))
    }
}

#[derive(Serialize, Deserialize)]
struct Question {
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
        formats::prepare_system();
        Box::new(serve)
    });
}

fn serve(message: Message) -> Result<Message, String> {
    let q: Question = message.head()?;
    let bytes = match message.file {
        Some(file) => whole(FromStart::new(file, message.length)).map_err(|e| e.to_string())?,
        None => message.body,
    };
    let request = DecodeRequest {
        source: ImageSource::bytes("", Vec::new()),
        width: q.width,
        height: q.height,
        fit: if q.contain { ImageFit::Contain } else { ImageFit::Cover },
        tint: None,
        blur: 0,
    };
    let d = read(&bytes, &request, q.animation_budget, q.memory, PATIENCE)?;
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
}

fn whole(file: FromStart<std::fs::File>) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(LARGEST_FILE).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The longest sides a frame of an answer to `request` has: those of its box where the picture has
/// to fit in it, and of what is kept of one that covers it, with a pixel for a side that is
/// rounded. `None` for an open box.
fn longest_sides(request: &DecodeRequest) -> Option<(u32, u32)> {
    let (w, h) = (request.width, request.height);
    let sides = match request.fit {
        _ if w == 0 || h == 0 => return None,
        ImageFit::Contain => (w, h),
        ImageFit::Cover => (covered(w, h), covered(h, w)),
    };
    Some((sides.0.saturating_add(1), sides.1.saturating_add(1)))
}

/// The most pixels it has. One that covers its box is longer than it on one side alone.
fn most_pixels(request: &DecodeRequest) -> u64 {
    let most = LARGEST as u64 * 101 / 100;
    let area = |w: u32, h: u32| u64::from(w) * u64::from(h);
    let Some((w, h)) = longest_sides(request) else { return most };
    let (bw, bh) = (request.width.saturating_add(1), request.height.saturating_add(1));
    most.min(area(w, bh).max(area(bw, h)))
}

fn ask(
    file: File,
    request: &DecodeRequest,
    animation_budget: usize,
    deadline: std::time::Duration,
    wanted: impl Fn() -> bool,
) -> Option<Result<Decoded, String>> {
    serve_pictures();
    let (bytes, file): (_, Option<(std::fs::File, u64)>) = match file {
        #[cfg(not(target_arch = "wasm32"))]
        File::Open(opened) => match opened.file().try_clone() {
            Ok(file) => (Vec::new(), Some((file, opened.stamp().length()))),
            Err(e) => return Some(Err(not_read(opened.path(), &e))),
        },
        File::Bytes(bytes) => (bytes.to_vec(), None),
    };
    let question = |limited: bool| {
        let head = Question {
            width: request.width,
            height: request.height,
            contain: request.fit == ImageFit::Contain,
            animation_budget,
            memory: if limited { PIXELS } else { HERE },
        };
        match file {
            Some((file, length)) => Message::with_file(&head, file, length),
            None => Message::new(&head, bytes),
        }
    };
    let bounds = Bounds { deadline, head: 256 << 10, body: (most_pixels(request) * 4).max(animation_budget as u64) };
    let answer = HELPERS.ask(question, &bounds, wanted)?;
    Some(answer.and_then(|m| checked(m.head()?, &m.body, request).ok_or_else(|| "the helper sent no picture".into())))
}

/// The picture in an answer, when it is one to `request`.
fn checked(answer: Answer, pixels: &[u8], request: &DecodeRequest) -> Option<Decoded> {
    let Answer { size: (width, height), source, delays } = answer;
    if longest_sides(request).is_some_and(|(w, h)| width > w || height > h)
        || u64::from(width) * u64::from(height) > most_pixels(request)
        || delays.is_empty()
        || delays.len() > MOST_FRAMES
    {
        return None;
    }
    let one = (width as usize).checked_mul(height as usize)?.checked_mul(4).filter(|n| *n > 0)?;
    if one.checked_mul(delays.len())? != pixels.len() {
        return None;
    }
    let moves = delays.len() > 1;
    let delay = |micros: u64| {
        let delay = Duration::from_micros(micros).min(Duration::from_secs(3600));
        if moves { delay.max(MIN_FRAME) } else { Duration::ZERO }
    };
    let frames = pixels.chunks_exact(one).zip(delays);
    let frames = frames.map(|(rgba, d)| Frame { rgba: Arc::from(rgba), delay: delay(d) }).collect();
    let side = |of: u32| of.clamp(1, LONGEST_SIDE);
    Some(Decoded { width, height, source_width: side(source.0), source_height: side(source.1), frames })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_checked_against_what_was_asked() {
        let request = |side: u32, fit| DecodeRequest {
            source: ImageSource::bytes("a", Vec::new()),
            width: side,
            height: side,
            fit,
            tint: None,
            blur: 0,
        };
        let boxed = request(64, ImageFit::Contain);
        let check = |size: (u32, u32), delays: Vec<u64>, pixels: usize, request: &DecodeRequest| {
            checked(Answer { size, source: (0, u32::MAX), delays }, &vec![0; pixels], request)
        };
        let fine = check((64, 2), vec![0], 512, &boxed).unwrap();
        assert_eq!((fine.source_width, fine.source_height), (1, LONGEST_SIDE));
        let moving = check((1, 1), vec![0, u64::MAX], 8, &boxed).unwrap();
        assert!(moving.frames[0].delay == MIN_FRAME && moving.loop_duration() < Duration::from_secs(4000));
        for (size, delays, pixels) in [
            ((1 << 31, 1 << 31), vec![0], 0),
            ((0, 9), vec![0], 0),
            ((9, 9), vec![], 0),
            ((9, 9), vec![0], 9 * 9 * 4 - 1),
            ((9, 9), vec![0, 0], 9 * 9 * 4),
            ((100, 1), vec![0], 400),
            ((1, 1), vec![0; MOST_FRAMES + 1], 4 * (MOST_FRAMES + 1)),
        ] {
            assert!(check(size, delays, pixels, &boxed).is_none(), "{size:?}");
        }
        assert!(check((20_000, 20_000), vec![0], 0, &request(0, ImageFit::Contain)).is_none());
        assert!(check((65_536, 65_536), vec![0], 0, &request(64, ImageFit::Cover)).is_none());
        assert!(most_pixels(&boxed) < 5000);
        let covers = request(64, ImageFit::Cover);
        assert!(check((64, 4096), vec![0], 64 * 4096 * 4, &covers).is_some());
        assert!(check((64, 8192), vec![0], 64 * 8192 * 4, &covers).is_none());
        assert!(check((4096, 4096), vec![0], 4096 * 4096 * 4, &covers).is_none());
        assert!(most_pixels(&request(640, ImageFit::Cover)) < 1_700_000);
    }
}
