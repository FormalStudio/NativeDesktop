//! The image pipeline both backends draw `image()` from: fetch, decode off the main thread at
//! the size the image is shown, keep decoded frames in a memory LRU and downloads in a disk
//! cache. Backends never decode; they ask for a [`DecodeRequest`] and get RGBA frames back.
//! Neither does this process: a file's decoder runs in a helper ([`ask`](super::ask)).
//!
//! - Display-size decode: the box is rounded up to a multiple of [`EDGE_STEP`] device pixels,
//!   so a resize of a few points reuses the decode, and an image is never scaled up.
//! - Header probe: [`ImagePipeline::intrinsic_size`] reads only the file's start, so a row can
//!   be laid out at its final size before anything decodes. For a URL that is not on disk yet
//!   the app passes the size it knows (`image().size_hint(..)`).
//! - A picture with a colour profile is converted to sRGB. A camera's raw file shows the
//!   largest preview it embeds. What no decoder here reads goes to the operating system's
//!   ([`set_system_decoder`](super::set_system_decoder)), and a decoder that panics is a failure.
//! - Animated GIF, WebP and PNG decode every frame at the display size. An animation over
//!   [`PipelineConfig::animation_budget`] drops every other frame, folding its delay into the
//!   kept one, until it fits; a frame delay under 20 ms plays at 100 ms, as browsers do.
//! - Memory: decoded bytes are capped at [`PipelineConfig::memory_budget`], least recently used
//!   first, except entries used in the last [`IN_USE`] and the newest one, so what is on screen
//!   never flickers back to its placeholder.
//! - Work runs on [`PipelineConfig::workers`] threads, newest request first: when a list
//!   scrolls fast, what the user stopped on decodes before what already scrolled away. Requests
//!   for the same key share one decode. A failure is remembered, for [`FIRST_RETRY`] the first
//!   time and longer each time it fails again. One whose helper was lost is no failure yet: the
//!   pipeline asks another helper.
//! - Downloads land in `<cache dir>/images/<FNV-1a of the URL>` through a temp file and a
//!   rename, so a crash never leaves half a file under the final name.
//! - SVG renders with resvg at the box size (a vector scales up too); `data:` URLs (base64 or
//!   percent-encoded) are bytes. A request with a tint fills every pixel with the tint's colour
//!   and keeps the pixel's alpha, for monochrome icons in a token colour.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use nd_core::paths::{app_cache_dir, executable};
use nd_core::time::{Duration, Instant};
use nd_ui::prelude::SharedString;

use super::ask::{DEADLINE, Ready};
#[cfg(not(target_arch = "wasm32"))]
use super::ask::{HURRY, open, size_of_file};
pub use super::decode::decode;
use super::decode::{thinned, turn};
use super::sniff;
#[cfg(not(target_arch = "wasm32"))]
use super::stamp::not_read;
use super::stamp::{FileState, FileVersion};

/// Display-size decodes round the box up to a multiple of this many device pixels.
pub const EDGE_STEP: u32 = 64;
/// An entry drawn this recently is never evicted.
pub const IN_USE: Duration = Duration::from_secs(1);
/// A load that failed is not tried again before this, and before four times as long each time it
/// fails again, up to [`LAST_RETRY`].
pub const FIRST_RETRY: Duration = Duration::from_secs(1);
pub const LAST_RETRY: Duration = Duration::from_secs(600);
/// How long a picture whose helper was lost waits for another one, and four times as long after
/// that one, up to [`HELPERS`] of them.
#[cfg(not(target_arch = "wasm32"))]
const NEXT_HELPER: Duration = Duration::from_millis(100);
#[cfg(not(target_arch = "wasm32"))]
const HELPERS: u32 = 4;
/// The shortest frame delay played as given; shorter ones play at [`SLOW_FRAME`].
pub const MIN_FRAME: Duration = Duration::from_millis(20);
pub const SLOW_FRAME: Duration = Duration::from_millis(100);

/// Where an image comes from. Equal sources share decodes and cache entries.
#[derive(Clone)]
pub enum ImageSource {
    Path(Arc<Path>),
    /// A file as it was at one moment; see [`ImageSource::file`].
    File {
        path: Arc<Path>,
        state: FileState,
    },
    /// A file that was opened, as it was then; see [`FileVersion`].
    Opened(FileVersion),
    /// `https:` or `http:`; downloaded once into the disk cache.
    Url(SharedString),
    /// Bytes the app already holds (a pasted image, a thumbnail from a server). `key` names
    /// them in the caches, so two different images must not share one.
    Bytes {
        key: SharedString,
        bytes: Arc<[u8]>,
    },
    /// A picture the app draws itself at the size it is shown, on the pipeline's threads: a page
    /// of a PDF, a sheet of glyphs.
    Drawn(Drawn),
    /// Another source turned clockwise by this many quarters; see [`ImageSource::turned`].
    Turned(Arc<ImageSource>, u8),
}

/// A picture drawn on demand; see [`ImageSource::Drawn`].
#[derive(Clone)]
pub struct Drawn {
    /// Names it in the caches, so two different pictures must not share one.
    pub key: SharedString,
    /// Its size at 100%, in pixels. It is drawn larger when zoomed.
    pub width: u32,
    pub height: u32,
    pub draw: Draw,
}

/// Draws straight sRGB RGBA, row-major, at the width and height it is given.
pub type Draw = Arc<dyn Fn(u32, u32) -> Result<Vec<u8>, String> + Send + Sync>;

impl ImageSource {
    pub fn path(path: impl AsRef<Path>) -> Self {
        ImageSource::Path(Arc::from(path.as_ref()))
    }

    /// A file that may change while it is shown: once it has, this is another picture to the
    /// caches. It reads what the system says of the file, and nothing in it.
    pub fn file(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        ImageSource::File { path: Arc::from(path), state: FileState::now(path) }
    }

    pub fn url(url: impl Into<SharedString>) -> Self {
        ImageSource::Url(url.into())
    }

    pub fn bytes(key: impl Into<SharedString>, bytes: impl Into<Arc<[u8]>>) -> Self {
        ImageSource::Bytes { key: key.into(), bytes: bytes.into() }
    }

    /// A picture drawn by `draw` at the size it is shown, `width` by `height` pixels at 100%.
    pub fn drawn(
        key: impl Into<SharedString>,
        (width, height): (u32, u32),
        draw: impl Fn(u32, u32) -> Result<Vec<u8>, String> + Send + Sync + 'static,
    ) -> Self {
        ImageSource::Drawn(Drawn { key: key.into(), width, height, draw: Arc::new(draw) })
    }

    /// The picture turned clockwise by `quarters` of a turn, on top of any turn it has.
    pub fn turned(self, quarters: i32) -> Self {
        let (of, already) = match self {
            ImageSource::Turned(of, quarters) => (of, i32::from(quarters)),
            other => (Arc::new(other), 0),
        };
        match (already + quarters).rem_euclid(4) {
            0 => Arc::unwrap_or_clone(of),
            quarters => ImageSource::Turned(of, quarters as u8),
        }
    }

    /// The source without its turn, and the quarters it is turned by.
    pub(super) fn upright(&self) -> (&ImageSource, u8) {
        match self {
            ImageSource::Turned(of, quarters) => (of, *quarters),
            other => (other, 0),
        }
    }

    /// An SVG or a drawn picture, which has no pixels of its own and renders sharp at any size.
    pub fn is_vector(&self) -> bool {
        if let Some(path) = self.file_path() {
            return path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        }
        match self {
            ImageSource::Url(u) => u.ends_with(".svg"),
            ImageSource::Bytes { bytes, .. } => sniff::is_svg(bytes),
            ImageSource::Drawn(_) => true,
            ImageSource::Turned(of, _) => of.is_vector(),
            ImageSource::Path(_) | ImageSource::File { .. } | ImageSource::Opened(_) => false,
        }
    }

    /// Where it is, for a file on disk that is not turned.
    pub fn file_path(&self) -> Option<&Arc<Path>> {
        match self {
            ImageSource::Path(path) | ImageSource::File { path, .. } => Some(path),
            ImageSource::Opened(version) => Some(version.path()),
            _ => None,
        }
    }

    /// What the caches key it by.
    pub fn key(&self) -> String {
        match self {
            ImageSource::Path(p) => format!("file:{}", p.display()),
            ImageSource::File { path, state } => format!("file{}:{}", state.name(), path.display()),
            ImageSource::Opened(version) => {
                let how = if version.is_changing { "changing" } else { "opened" };
                format!("{how}{:016x}:{}", version.stamp().name(), version.path().display())
            }
            ImageSource::Url(u) => u.to_string(),
            ImageSource::Bytes { key, .. } => format!("bytes:{key}"),
            ImageSource::Drawn(drawn) => format!("drawn:{}", drawn.key),
            ImageSource::Turned(of, quarters) => format!("turned{quarters}:{}", of.key()),
        }
    }
}

impl PartialEq for ImageSource {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ImageSource::Path(a), ImageSource::Path(b)) => a == b,
            (ImageSource::File { path: a, state: x }, ImageSource::File { path: b, state: y }) => x == y && a == b,
            (ImageSource::Opened(a), ImageSource::Opened(b)) => a == b,
            (ImageSource::Url(a), ImageSource::Url(b)) => a == b,
            (ImageSource::Bytes { key: a, .. }, ImageSource::Bytes { key: b, .. }) => a == b,
            (ImageSource::Drawn(a), ImageSource::Drawn(b)) => a.key == b.key,
            (ImageSource::Turned(a, x), ImageSource::Turned(b, y)) => x == y && a == b,
            _ => false,
        }
    }
}

impl Eq for ImageSource {}

impl Hash for ImageSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl fmt::Debug for ImageSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageSource::Bytes { key, bytes } => write!(f, "Bytes({key}, {} bytes)", bytes.len()),
            other => f.write_str(&other.key()),
        }
    }
}

/// The bytes a `data:` URL carries: base64 when it says so, else percent-encoded text.
pub fn data_url_bytes(url: &str) -> Option<Vec<u8>> {
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    if head.ends_with(";base64") {
        use base64::Engine;
        let body: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        return base64::engine::general_purpose::STANDARD.decode(body).ok();
    }
    let bytes = body.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    Some(out)
}

impl From<&str> for ImageSource {
    /// A string with a scheme is a URL, a `data:` URL its bytes, anything else a path.
    fn from(s: &str) -> Self {
        if s.starts_with("data:") {
            let bytes = data_url_bytes(s).unwrap_or_default();
            return ImageSource::bytes(format!("data:{:016x}", fnv1a(s)), bytes);
        }
        if s.starts_with("https:") || s.starts_with("http:") {
            ImageSource::url(SharedString::from(s.to_owned()))
        } else {
            ImageSource::path(s.strip_prefix("file://").unwrap_or(s))
        }
    }
}

impl From<String> for ImageSource {
    fn from(s: String) -> Self {
        ImageSource::from(s.as_str())
    }
}

impl From<PathBuf> for ImageSource {
    fn from(p: PathBuf) -> Self {
        ImageSource::Path(Arc::from(p.as_path()))
    }
}

/// How an image fills a box of another aspect ratio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ImageFit {
    /// Fills the box, cropping the overflow around the centre (artwork, avatars).
    #[default]
    Cover,
    /// Fits inside the box, letterboxed (photos shown whole).
    Contain,
}

/// One decode: a source at a box size in device pixels.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DecodeRequest {
    pub source: ImageSource,
    /// The box in device pixels, each side rounded up to [`EDGE_STEP`]; 0 decodes full size.
    pub width: u32,
    pub height: u32,
    pub fit: ImageFit,
    /// Straight sRGB RGBA every pixel takes, keeping its own alpha times the tint's.
    pub tint: Option<[u8; 4]>,
    /// A gaussian blur's sigma in tenths of a decoded pixel, edges held; 0 for none.
    pub blur: u32,
}

impl DecodeRequest {
    /// The request for showing `source` in a `width` x `height` point box at `scale`.
    pub fn at(source: ImageSource, width: f32, height: f32, scale: f32, fit: ImageFit) -> Self {
        // Below one pixel per point only for a blurred picture, which wants its few pixels as
        // they are: rounding up to the step would sharpen it again.
        let scale = if scale > 0. { scale } else { 1. };
        let step = |v: f32| -> u32 {
            let px = (v.max(0.) * scale).ceil() as u32;
            match px {
                0 => 0,
                _ if scale < 1. => px,
                _ => px.div_ceil(EDGE_STEP) * EDGE_STEP,
            }
        };
        Self { source, width: step(width), height: step(height), fit, tint: None, blur: 0 }
    }

    /// The same request blurred by `sigma` decoded pixels.
    pub fn blurred(mut self, sigma: f32) -> Self {
        self.blur = (sigma.max(0.) * 10.).round() as u32;
        self
    }

    /// The same request drawn in `tint` (a theme token).
    pub fn tinted(mut self, tint: Option<nd_ui::prelude::Hsla>) -> Self {
        self.tint = tint.map(|c| {
            let c = c.to_rgb();
            [c.r, c.g, c.b, c.a].map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
        });
        self
    }
}

/// One decoded frame, straight (not premultiplied) RGBA, row-major.
#[derive(Clone)]
pub struct Frame {
    pub rgba: Arc<[u8]>,
    pub delay: Duration,
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Frame({} bytes, {:?})", self.rgba.len(), self.delay)
    }
}

/// A decoded image: one frame for a still, several for an animation.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    /// The file's own size, before the display-size decode.
    pub source_width: u32,
    pub source_height: u32,
    pub frames: Vec<Frame>,
}

impl Decoded {
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Decoded bytes, what the memory budget counts.
    pub fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.rgba.len()).sum()
    }

    /// One loop of the animation.
    pub fn loop_duration(&self) -> Duration {
        self.frames.iter().map(|f| f.delay).sum()
    }

    /// The frame showing `elapsed` into playback, looping.
    pub fn frame_at(&self, elapsed: Duration) -> usize {
        let total = self.loop_duration();
        if self.frames.len() < 2 || total.is_zero() {
            return 0;
        }
        let mut t = Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64);
        for (i, f) in self.frames.iter().enumerate() {
            if t < f.delay {
                return i;
            }
            t -= f.delay;
        }
        self.frames.len() - 1
    }
}

pub type LoadResult = Result<Arc<Decoded>, String>;
type Done = Box<dyn FnOnce(LoadResult) + Send>;
/// Fetches a URL's bytes; tests swap in their own. It holds one of the few download threads until it
/// returns, so one that takes long asks now and then whether the picture is still [`Wanted`].
pub type Fetch = Arc<dyn Fn(&str, &Wanted) -> Result<Vec<u8>, FetchError> + Send + Sync>;
/// Whether anyone still waits for a download. Once it has said no, what the fetch fails with is not
/// held against the picture.
pub type Wanted = Arc<dyn Fn() -> bool + Send + Sync>;

/// Why a URL gave no bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// Nothing answered, or the line went silent: no network, no such host, a connection lost before
    /// a response, a download that stalled. The picture is fetched again when it comes back on
    /// screen.
    NoAnswer(String),
    /// The server answered, and not with a picture that can be taken.
    Refused(String),
}

#[derive(Clone)]
pub struct PipelineConfig {
    /// Decoded bytes kept in memory.
    pub memory_budget: usize,
    /// Largest decoded size of one animation before frames are thinned.
    pub animation_budget: usize,
    /// Download cache; `None` keeps downloads in memory only.
    pub disk_dir: Option<PathBuf>,
    pub workers: usize,
    pub fetch: Fetch,
}

impl fmt::Debug for PipelineConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipelineConfig")
            .field("memory_budget", &self.memory_budget)
            .field("animation_budget", &self.animation_budget)
            .field("disk_dir", &self.disk_dir)
            .field("workers", &self.workers)
            .finish_non_exhaustive()
    }
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            memory_budget: 64 << 20,
            animation_budget: 48 << 20,
            disk_dir: Some(app_cache_dir(&executable()).join("images")),
            workers: 3,
            fetch: Arc::new(http_get),
        }
    }
}

const LARGEST_DOWNLOAD: u64 = 64 << 20;

/// How long each part of a download may take.
struct Patience {
    /// To find the host, and again to connect to it. A page is not told of either.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    connect: Duration,
    /// Without a byte, and until the response has started.
    silence: Duration,
    /// All of it: [`LARGEST_DOWNLOAD`] on a line of one megabit a second.
    whole: Duration,
}

const PATIENCE: Patience =
    Patience { connect: Duration::from_secs(10), silence: Duration::from_secs(20), whole: Duration::from_secs(600) };

/// Counts what comes in on a connection, and ends one whose download nobody wants. ureq's own limit is
/// on what a compressed body unpacks to, and one that unpacks to nothing never gets to it, nor back to
/// whoever reads it.
#[cfg(not(target_arch = "wasm32"))]
mod metered {
    use std::fmt;

    use ureq::Error;
    use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, Transport};

    use super::{LARGEST_DOWNLOAD, Wanted};

    /// With room for the headers and the sizes of chunks.
    const MOST: u64 = LARGEST_DOWNLOAD + (1 << 20);

    pub struct Meter(pub Wanted);

    impl fmt::Debug for Meter {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("Meter")
        }
    }

    pub struct Line<T> {
        of: T,
        read: u64,
        wanted: Wanted,
    }

    impl<T: Transport> fmt::Debug for Line<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "Line({:?}, {} bytes)", self.of, self.read)
        }
    }

    impl<In: Transport> Connector<In> for Meter {
        type Out = Line<In>;

        fn connect(&self, _: &ConnectionDetails, chained: Option<In>) -> Result<Option<Line<In>>, Error> {
            Ok(chained.map(|of| Line { of, read: 0, wanted: self.0.clone() }))
        }
    }

    impl<T: Transport> Transport for Line<T> {
        fn buffers(&mut self) -> &mut dyn Buffers {
            self.of.buffers()
        }

        fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
            self.of.transmit_output(amount, timeout)
        }

        fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
            let before = self.of.buffers().input().len();
            let more = self.of.await_input(timeout)?;
            self.read += self.of.buffers().input().len().saturating_sub(before) as u64;
            if self.read > MOST {
                return Err(Error::BodyExceedsLimit(LARGEST_DOWNLOAD));
            }
            if !(self.wanted)() {
                return Err(std::io::Error::other("nobody waits for it any more").into());
            }
            Ok(more)
        }

        fn is_open(&mut self) -> bool {
            self.of.is_open()
        }

        fn is_tls(&self) -> bool {
            self.of.is_tls()
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn http_get(url: &str, wanted: &Wanted) -> Result<Vec<u8>, FetchError> {
    http_get_within(url, &PATIENCE, wanted)
}

#[cfg(not(target_arch = "wasm32"))]
fn http_get_within(url: &str, patience: &Patience, wanted: &Wanted) -> Result<Vec<u8>, FetchError> {
    use ureq::unversioned::{resolver::DefaultResolver, transport::Connector, transport::DefaultConnector};
    // Tile servers such as OpenStreetMap's refuse requests that do not name the application.
    let agent = format!("{} (NativeDesktop/{})", executable(), env!("CARGO_PKG_VERSION"));
    let config = ureq::Agent::config_builder()
        .timeout_resolve(Some(patience.connect))
        .timeout_connect(Some(patience.connect))
        .timeout_recv_response(Some(patience.silence))
        .timeout_per_read(Some(patience.silence))
        .timeout_global(Some(patience.whole))
        .build();
    let connector = DefaultConnector::default().chain(metered::Meter(wanted.clone()));
    let request = ureq::Agent::with_parts(config, connector, DefaultResolver::default()).get(url);
    let mut response = request.header("User-Agent", &agent).call().map_err(|e| {
        let is_answer = match &e {
            // A certificate that was turned down comes as one of these.
            ureq::Error::Io(e) => e.kind() == std::io::ErrorKind::InvalidData,
            ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => false,
            _ => true,
        };
        if is_answer { FetchError::Refused(e.to_string()) } else { FetchError::NoAnswer(e.to_string()) }
    })?;
    let body = response.body_mut().with_config().limit(LARGEST_DOWNLOAD);
    body.read_to_vec().map_err(|e| match e {
        // Silence is the network's doing, and each try costs its whole wait, so a picture that comes
        // back often is not downloaded again and again. One too long for its line would be.
        ureq::Error::Timeout(ureq::Timeout::PerRead) => FetchError::NoAnswer(e.to_string()),
        _ => FetchError::Refused(e.to_string()),
    })
}

#[cfg(target_arch = "wasm32")]
fn http_get(url: &str, _: &Wanted) -> Result<Vec<u8>, FetchError> {
    Err(FetchError::Refused(format!("{url}: the web backend fetches asynchronously, through the pipeline's queue")))
}

/// Ends a fetch of the page after a time, unless it is dropped before.
#[cfg(target_arch = "wasm32")]
struct Limit {
    window: web_sys::Window,
    timer: i32,
    _abort: wasm_bindgen::closure::Closure<dyn FnMut()>,
}

#[cfg(target_arch = "wasm32")]
impl Limit {
    fn new(window: &web_sys::Window, abort: &web_sys::AbortController, after: Duration) -> Option<Self> {
        use wasm_bindgen::JsCast;
        let abort = abort.clone();
        let abort = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || abort.abort());
        let (what, after) = (abort.as_ref().unchecked_ref(), after.as_millis() as i32);
        let timer = window.set_timeout_with_callback_and_timeout_and_arguments_0(what, after).ok()?;
        Some(Self { window: window.clone(), timer, _abort: abort })
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Limit {
    fn drop(&mut self) {
        self.window.clear_timeout_with_handle(self.timer);
    }
}

/// The fetches a browser has under way with one host over HTTP/1.1. The others wait inside it, and the
/// page is not told.
#[cfg(target_arch = "wasm32")]
const PER_HOST: usize = 6;

/// A fetch of the page. Its limits start when it is one of the first [`PER_HOST`] of its host, since
/// one that waits in the browser looks like a silent server.
#[cfg(target_arch = "wasm32")]
struct Sent {
    host: String,
    window: web_sys::Window,
    abort: web_sys::AbortController,
    began: std::cell::Cell<Option<Instant>>,
    limits: std::cell::RefCell<[Option<Limit>; 2]>,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// In the order the browser was asked.
    static SENT: std::cell::RefCell<Vec<std::rc::Rc<Sent>>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(target_arch = "wasm32")]
impl Sent {
    /// What came in shows that it is under way, whatever its place.
    fn hear(&self) {
        let limit = |after| Limit::new(&self.window, &self.abort, after);
        let [whole, silence] = &mut *self.limits.borrow_mut();
        if self.began.get().is_none() {
            self.began.set(Some(Instant::now()));
            *whole = limit(PATIENCE.whole);
        }
        *silence = limit(PATIENCE.silence);
    }

    fn was_silent(&self) -> bool {
        self.abort.signal().aborted() && self.began.get().is_some_and(|began| began.elapsed() < PATIENCE.whole)
    }
}

/// The place of a fetch in [`SENT`], for as long as it takes.
#[cfg(target_arch = "wasm32")]
struct Turn(std::rc::Rc<Sent>);

#[cfg(target_arch = "wasm32")]
impl Turn {
    fn new(url: &str, window: &web_sys::Window, abort: web_sys::AbortController) -> Self {
        let host = window.location().href().and_then(|page| web_sys::Url::new_with_base(url, &page));
        let host = host.map(|url| url.host()).unwrap_or_default();
        let (window, began, limits) = (window.clone(), Default::default(), Default::default());
        let sent = std::rc::Rc::new(Sent { host, window, abort, began, limits });
        SENT.with_borrow_mut(|all| all.push(sent.clone()));
        Self::start(&sent.host);
        Self(sent)
    }

    fn start(host: &str) {
        SENT.with_borrow(|all| {
            let first = all.iter().filter(|sent| sent.host == host).take(PER_HOST);
            first.filter(|sent| sent.began.get().is_none()).for_each(|sent| sent.hear());
        });
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Turn {
    fn drop(&mut self) {
        SENT.with_borrow_mut(|all| all.retain(|sent| !std::rc::Rc::ptr_eq(sent, &self.0)));
        Self::start(&self.0.host);
    }
}

/// `fetch(url)` in the page, resolved against the page's own URL.
#[cfg(target_arch = "wasm32")]
async fn web_fetch(url: &str) -> Result<Vec<u8>, FetchError> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let refused = |why: String| FetchError::Refused(format!("{url}: {why}"));
    let no_answer = |e: wasm_bindgen::JsValue| FetchError::NoAnswer(format!("{url}: {e:?}"));
    let window = web_sys::window().ok_or_else(|| refused("no window".into()))?;
    let abort = web_sys::AbortController::new().map_err(|e| refused(format!("{e:?}")))?;
    let init = web_sys::RequestInit::new();
    init.set_signal(Some(&abort.signal()));
    let turn = Turn::new(url, &window, abort.clone());
    let response = JsFuture::from(window.fetch_with_str_and_init(url, &init)).await.map_err(no_answer)?;
    let response: web_sys::Response = response.dyn_into().map_err(|_| refused("not a Response".into()))?;
    if !response.ok() {
        abort.abort();
        return Err(refused(format!("HTTP {}", response.status())));
    }
    let mut bytes = Vec::new();
    let Some(body) = response.body() else { return Ok(bytes) };
    let body: web_sys::ReadableStreamDefaultReader = body.get_reader().unchecked_into();
    loop {
        turn.0.hear();
        // As outside the page: silence is no answer, and a body that is cut off or takes too long is.
        let part = JsFuture::from(body.read())
            .await
            .map_err(|e| if turn.0.was_silent() { no_answer(e) } else { refused(format!("{e:?}")) })?;
        let of = |name: &str| js_sys::Reflect::get(&part, &name.into()).unwrap_or_default();
        if of("done").is_truthy() {
            return Ok(bytes);
        }
        bytes.extend(js_sys::Uint8Array::new(&of("value")).to_vec());
        if bytes.len() as u64 > LARGEST_DOWNLOAD {
            abort.abort();
            return Err(refused("too large".into()));
        }
    }
}

enum Slot {
    Ready {
        image: Arc<Decoded>,
        used: Instant,
        inserted: u64,
    },
    /// It `is_other` when it is of another file than the request names: whoever asks anew has the file looked
    /// at again, and who shows it waits as for any failure.
    Failed {
        error: String,
        tries: u32,
        again: Instant,
        fetch_again: Option<Instant>,
        is_decoding: bool,
        is_other: bool,
    },
}

/// Why a load failed.
struct Failure {
    error: String,
    /// Its URL was not answered, which says nothing about the file.
    is_unanswered: bool,
    /// The file was there, and it is the picture in it that failed, at the size that was asked for.
    is_decoding: bool,
    /// It is of another file than the request names.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    is_other: bool,
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self { error, is_unanswered: false, is_decoding: false, is_other: false }
    }
}

impl Failure {
    fn decoding(error: String) -> Self {
        Self { is_decoding: true, ..error.into() }
    }
}

impl From<FetchError> for Failure {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::NoAnswer(error) => Self { is_unanswered: true, ..error.into() },
            FetchError::Refused(error) => error.into(),
        }
    }
}

/// How long a request that has failed `tries` times is left alone.
fn wait_after(tries: u32, error: &str) -> Duration {
    // One that kept a helper busy has cost as much as several others.
    let tries = if nd_helper::is_slow(error) { tries + 3 } else { tries };
    FIRST_RETRY.saturating_mul(4u32.saturating_pow(tries.saturating_sub(1))).min(LAST_RETRY)
}

/// Whether another helper is asked after `error`, with `lost` lost before it and time `left` for it.
#[cfg(not(target_arch = "wasm32"))]
fn is_asked_again(error: &str, lost: u32, left: Duration) -> bool {
    nd_helper::is_lost(error) && lost + 1 < HELPERS && !left.is_zero()
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Job {
    request: DecodeRequest,
    /// Opened and found to be slow, in the lane for those, and whether it is what the request names.
    ready: Option<(Ready, bool)>,
    /// It looked quick and was not, which its file does not tell when it is fetched once more.
    is_slow: bool,
    /// The helpers that were lost over it, and when the next one is asked.
    lost: u32,
    due: Instant,
    /// What is left of [`DEADLINE`] for all its decodes together.
    left: Duration,
    /// Who it is downloaded from, in the lane for that.
    host: String,
    /// Its file, open already: kept until it is read, or that would be a matter of its path.
    #[cfg(not(target_arch = "wasm32"))]
    _held: Option<Arc<std::fs::File>>,
}

impl Job {
    fn new(request: DecodeRequest, left: Duration) -> Self {
        Self {
            request,
            ready: None,
            is_slow: false,
            lost: 0,
            due: Instant::now(),
            left,
            host: String::new(),
            #[cfg(not(target_arch = "wasm32"))]
            _held: None,
        }
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Waiter {
    wanted: Box<dyn Fn() -> bool + Send>,
    done: Done,
}

/// Who shows a picture that failed.
struct Watcher {
    request: DecodeRequest,
    wanted: Box<dyn Fn() -> bool + Send>,
    done: Box<dyn FnOnce() + Send>,
}

/// Every request starts in the first lane, and a file is opened in one for that. What may take long goes on in one of the others, so
/// that the avatars and thumbnails behind it do not wait for it. So does a file that looked quick
/// and was not.
/// The web has no threads and only this lane.
const QUICK: usize = 0;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SLOW: usize = 1;
/// What the app draws itself: the pages of a document that may take its reader's whole deadline.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const DRAWN: usize = 2;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SLOW_WORKERS: usize = 3;
/// Where a URL is downloaded. The picture in it is decoded in one of the others.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const FETCH: usize = 3;
/// Where a file is opened, and its first bytes read. A dead disk or server holds up the threads here
/// and no others.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const OPEN: usize = 4;
#[cfg(not(target_arch = "wasm32"))]
const OPENERS: usize = 8;
/// Where the first bytes of a file are read that is open already, which waits for none of those.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const HELD: usize = 5;
#[cfg(not(target_arch = "wasm32"))]
const HOLDERS: usize = 4;
const LANES: usize = 6;
/// How long a thread that has nothing to do stays.
#[cfg(not(target_arch = "wasm32"))]
const IDLE: Duration = Duration::from_secs(30);
/// How often what waits for a thread is looked through for what nobody wants any more.
const SWEEP: Duration = Duration::from_millis(100);
/// The downloads from one host at a time. There are this many more than workers in all, so a host that
/// does not answer never has them all.
#[cfg(not(target_arch = "wasm32"))]
const PER_HOST: usize = 3;
/// How long a download counts among those. One that takes longer mostly waits for its server, and another
/// host has its turn.
#[cfg(not(target_arch = "wasm32"))]
const LATE: Duration = Duration::from_secs(1);
/// The downloads at a time, late ones included.
#[cfg(not(target_arch = "wasm32"))]
const DOWNLOADS: usize = 32;

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn lane_of(ready: &Ready) -> usize {
    match ready {
        Ready::Drawn(_) => DRAWN,
        ready if ready.is_quick() => QUICK,
        _ => SLOW,
    }
}

#[derive(Default)]
struct Lane {
    queue: VecDeque<Job>,
    #[cfg(not(target_arch = "wasm32"))]
    threads: usize,
}

#[derive(Default)]
struct State {
    cache: HashMap<DecodeRequest, Slot>,
    bytes: usize,
    inserted: u64,
    waiting: HashMap<DecodeRequest, Vec<Waiter>>,
    watching: Vec<Watcher>,
    lanes: [Lane; LANES],
    /// When [`sweep`](Self::sweep) was last here.
    swept: Option<Instant>,
    /// The host of each download under way, and since when.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    hosts: Vec<(String, Instant)>,
    /// The hosts that did not answer the last time.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    silent: HashSet<String>,
    sizes: HashMap<ImageSource, Option<(u32, u32)>>,
    /// The versions of each file that something is remembered of, the last [`VERSIONS`] of them.
    versions: HashMap<Arc<Path>, VecDeque<ImageSource>>,
}

/// The versions of one file whose size, or failure, is remembered: the one on screen and the one that
/// takes its place. A file that is written all the time leaves no more behind.
const VERSIONS: usize = 2;

#[cfg(not(target_arch = "wasm32"))]
impl State {
    /// The job that a thread of `lane` does now. `usual` is how many downloads there are at a time while
    /// none is late.
    fn next_job(&mut self, lane: usize, usual: usize, now: Instant) -> Option<Job> {
        let State { lanes, hosts, silent, .. } = self;
        let queue = &mut lanes[lane].queue;
        if lane != FETCH {
            return queue.iter().position(|j| j.due <= now).and_then(|i| queue.remove(i));
        }
        if hosts.iter().filter(|(_, since)| now.duration_since(*since) < LATE).count() >= usual {
            return None;
        }
        let ready = queue.iter().enumerate().filter(|(_, j)| j.due <= now).filter_map(|(i, j)| {
            let busy = hosts.iter().filter(|(host, _)| *host == j.host).count();
            let is_silent = silent.contains(&j.host);
            // Hosts that did not answer leave room for the others, and one of them has a turn with any number of
            // workers.
            let most = if is_silent { DOWNLOADS.saturating_sub(usual).max(1) } else { DOWNLOADS };
            (busy < PER_HOST && hosts.len() < most).then_some((is_silent, busy, i))
        });
        let (.., i) = ready.min()?;
        let job = queue.remove(i)?;
        hosts.push((job.host.clone(), now));
        Some(job)
    }

    /// Whether an idle thread of `lane` sweeps for the others, which are at work or held up. Each job was in
    /// the first lane, so that has one.
    fn is_looked_after_in(&self, lane: usize) -> bool {
        lane == QUICK && self.lanes.iter().any(|lane| !lane.queue.is_empty())
    }

    /// How long a thread of `lane` that has nothing to do now waits for something.
    fn nap(&self, lane: usize, now: Instant) -> Duration {
        let queue = &self.lanes[lane].queue;
        let due = queue.iter().map(|j| j.due).filter(|due| *due > now);
        let is_fetch = lane == FETCH && !queue.is_empty();
        let late = self.hosts.iter().filter(|_| is_fetch).map(|(_, since)| *since + LATE).filter(|late| *late > now);
        let nap = due.chain(late).min().map_or(IDLE, |next| next - now);
        if self.is_looked_after_in(lane) { nap.min(SWEEP) } else { nap }
    }
}

impl State {
    /// Takes out what nobody wants any more, wherever it waits: who asked for it says so to none. The threads
    /// may all be held up, so this is no part of their work. What was taken out is dropped by the caller
    /// without the lock: it may be an app's, or a file on a server that hangs.
    #[must_use = "it is dropped without the lock"]
    fn sweep(&mut self, now: Instant) -> Option<(Vec<Waiter>, Vec<Job>)> {
        if self.swept.is_some_and(|last| now.duration_since(last) < SWEEP) {
            return None;
        }
        self.swept = Some(now);
        let (mut gone, mut jobs) = (Vec::new(), Vec::new());
        for waiters in self.waiting.values_mut() {
            gone.extend(waiters.extract_if(.., |waiter| !(waiter.wanted)()));
        }
        let waiting = &mut self.waiting;
        for lane in &mut self.lanes {
            // One that a thread is at stays known, so the next who asks for it waits with it.
            let is_wanted = |job: &Job| waiting.get(&job.request).is_some_and(|waiters| !waiters.is_empty());
            if lane.queue.iter().all(is_wanted) {
                continue;
            }
            let (left, unwanted): (VecDeque<_>, _) = std::mem::take(&mut lane.queue).into_iter().partition(is_wanted);
            lane.queue = left;
            for job in unwanted {
                waiting.remove(&job.request);
                jobs.push(job);
            }
        }
        (!gone.is_empty() || !jobs.is_empty()).then_some((gone, jobs))
    }

    /// Something is remembered of `source`. What is of an older version of its file goes, except pixels,
    /// which have their budget.
    fn remembers(&mut self, source: &ImageSource) {
        let of = source.upright().0;
        let (ImageSource::File { .. } | ImageSource::Opened(_), Some(path)) = (of, of.file_path()) else { return };
        let versions = self.versions.entry(path.clone()).or_default();
        if let Some(at) = versions.iter().position(|version| version == of) {
            versions.remove(at);
        }
        versions.push_back(of.clone());
        if versions.len() > VERSIONS
            && let Some(old) = versions.pop_front()
        {
            self.cache.retain(|r, slot| matches!(slot, Slot::Ready { .. }) || r.source.upright().0 != &old);
            let old = Arc::new(old);
            self.sizes.remove(&*old);
            for quarters in 1..4 {
                self.sizes.remove(&ImageSource::Turned(old.clone(), quarters));
            }
        }
    }

    fn has_failed(&self, request: &DecodeRequest) -> bool {
        matches!(self.cache.get(request), Some(Slot::Failed { .. }))
    }

    /// `source` was loaded: its file is there, so the other sizes that had none are asked for again.
    /// One whose picture failed to decode sits out its wait, which another size says nothing about.
    fn tell_watchers(&mut self, source: &ImageSource) {
        let of = source.upright().0;
        self.cache.retain(|request, slot| {
            !matches!(slot, Slot::Failed { is_decoding: false, .. }) || request.source.upright().0 != of
        });
        let (failed, loaded) =
            std::mem::take(&mut self.watching).into_iter().partition(|w| self.has_failed(&w.request));
        self.watching = failed;
        for watcher in loaded {
            if (watcher.wanted)() {
                (watcher.done)();
            }
        }
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Shared {
    config: PipelineConfig,
    /// [`DEADLINE`], and less in a test.
    deadline: Duration,
    state: Mutex<State>,
    work: [Condvar; LANES],
    /// [`prepare`], and what waits for the test in one.
    #[cfg(not(target_arch = "wasm32"))]
    prepare: Prepare,
}

#[cfg(not(target_arch = "wasm32"))]
type Prepare = fn(&PipelineConfig, &DecodeRequest, &Wanted) -> Result<(Ready, bool), Failure>;

/// The decode queue and caches. Cheap to clone; [`ImagePipeline::global`] is the one apps use.
#[derive(Clone)]
pub struct ImagePipeline(Arc<Shared>);

impl ImagePipeline {
    pub fn new(config: PipelineConfig) -> Self {
        Self::with_deadline(config, DEADLINE)
    }

    fn with_deadline(config: PipelineConfig, deadline: Duration) -> Self {
        Self(Arc::new(Shared {
            config,
            deadline,
            state: Mutex::default(),
            work: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            prepare,
        }))
    }

    /// The process's pipeline, with [`PipelineConfig::default`].
    pub fn global() -> &'static ImagePipeline {
        static GLOBAL: OnceLock<ImagePipeline> = OnceLock::new();
        GLOBAL.get_or_init(|| ImagePipeline::new(PipelineConfig::default()))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The decoded image for `request` when it is in memory; marks it in use.
    pub fn get(&self, request: &DecodeRequest) -> Option<Arc<Decoded>> {
        let mut state = self.state();
        match state.cache.get_mut(request) {
            Some(Slot::Ready { image, used, .. }) => {
                *used = Instant::now();
                Some(image.clone())
            }
            _ => None,
        }
    }

    /// The largest decode of `source` in memory, whatever box and fit it was asked for in: what
    /// stands in for a larger one that is not ready. Not a tinted or blurred one. One in memory
    /// at another turn is turned here, with fewer of its pixels where it has too many to do that
    /// in a frame.
    pub fn best(&self, source: &ImageSource) -> Option<Arc<Decoded>> {
        const TURNS: usize = 16 << 20;
        let (of, to) = source.upright();
        let ready: Vec<_> = {
            let state = self.state();
            let plain = state.cache.iter().filter(|(r, _)| r.tint.is_none() && r.blur == 0);
            plain
                .filter_map(|(request, slot)| match (request.source.upright(), slot) {
                    ((same, from), Slot::Ready { image, .. }) if same == of => Some((from, image.clone())),
                    _ => None,
                })
                .collect()
        };
        let widest = |turned: bool| {
            let found = ready.iter().filter(|(from, _)| (*from != to) == turned);
            found.max_by_key(|(_, d)| d.bytes())
        };
        if let Some((_, image)) = widest(false) {
            return Some(image.clone());
        }
        let (from, image) = widest(true)?;
        let mut image = thinned(image, TURNS);
        turn(&mut image, (4 + to - from) % 4);
        Some(Arc::new(image))
    }

    /// The error of a failed load still inside its retry wait, when it is of the file that `request` names.
    pub fn failed(&self, request: &DecodeRequest) -> Option<String> {
        match self.state().cache.get(request) {
            Some(Slot::Failed { error, again, is_other: false, .. }) if Instant::now() < *again => Some(error.clone()),
            _ => None,
        }
    }

    /// How long a failed load is still inside its retry wait. Whoever shows `request` asks again
    /// after that.
    pub fn retry_in(&self, request: &DecodeRequest) -> Option<Duration> {
        match self.state().cache.get(request) {
            Some(Slot::Failed { again, .. }) => Some(again.saturating_duration_since(Instant::now())),
            _ => None,
        }
    }

    /// A picture of `request` comes on screen: one whose URL was not answered is fetched by the next
    /// load, unless that failed less than [`FIRST_RETRY`] ago.
    pub fn comes_on_screen(&self, request: &DecodeRequest) {
        if let Some(Slot::Failed { tries, again, fetch_again: Some(at), .. }) = self.state().cache.get_mut(request)
            && *at < *again
            && Instant::now() < *again
        {
            // One tried before its wait is over does not make the next wait longer.
            (*tries, *again) = (tries.saturating_sub(1), *at);
        }
    }

    /// Calls `done` once `request`, which failed, is worth asking for before its wait is over: it was
    /// loaded for another place, or its file was there for another size. At once if that has
    /// happened, and never when `wanted` says no by then. Neither may wait or call the pipeline.
    pub fn when_loaded(
        &self,
        request: DecodeRequest,
        wanted: impl Fn() -> bool + Send + 'static,
        done: impl FnOnce() + Send + 'static,
    ) {
        let mut state = self.state();
        if !state.has_failed(&request) {
            drop(state);
            return done();
        }
        state.watching.retain(|w| (w.wanted)());
        state.watching.push(Watcher { request, wanted: Box::new(wanted), done: Box::new(done) });
    }

    /// Forgets that `source` failed, for the next load to try it again.
    pub fn forget_failure(&self, source: &ImageSource) {
        let of = source.upright().0;
        self.state().cache.retain(|r, slot| r.source.upright().0 != of || matches!(slot, Slot::Ready { .. }));
    }

    /// Marks a shown image as in use, so eviction passes it over.
    pub fn touch(&self, request: &DecodeRequest) {
        if let Some(Slot::Ready { used, .. }) = self.state().cache.get_mut(request) {
            *used = Instant::now();
        }
    }

    /// Decodes `request` off the calling thread and calls `done` with the result, on a worker
    /// thread. An image already in memory, or a failure inside its retry wait, calls `done`
    /// before returning.
    pub fn load(&self, request: DecodeRequest, done: impl FnOnce(LoadResult) + Send + 'static) {
        self.load_while(request, || true, done);
    }

    /// [`load`](Self::load) for as long as `wanted` says so. A decode nobody wants any more is
    /// stopped, and its `done` is dropped. `wanted` is asked often and must not wait or call the
    /// pipeline.
    pub fn load_while(
        &self,
        request: DecodeRequest,
        wanted: impl Fn() -> bool + Send + 'static,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) {
        let mut state = self.state();
        if let Some(gone) = state.sweep(Instant::now()) {
            drop(state);
            drop(gone);
            state = self.state();
        }
        match state.cache.get_mut(&request) {
            Some(Slot::Ready { image, used, .. }) => {
                *used = Instant::now();
                let image = image.clone();
                drop(state);
                done(Ok(image));
                return;
            }
            Some(Slot::Failed { error, again, is_other: false, .. }) if Instant::now() < *again => {
                let error = error.clone();
                drop(state);
                done(Err(error));
                return;
            }
            _ => {}
        }
        let is_known = state.waiting.contains_key(&request);
        let waiter = Waiter { wanted: Box::new(wanted), done: Box::new(done) };
        state.waiting.entry(request.clone()).or_default().push(waiter);
        if is_known {
            // Already queued or decoding: it goes to the front again, it is wanted now.
            for lane in &mut state.lanes {
                let at = lane.queue.iter().position(|j| j.request == request);
                if let Some(job) = at.and_then(|i| lane.queue.remove(i)) {
                    lane.queue.push_front(job);
                }
            }
            return;
        }
        self.enqueue(&mut state, QUICK, Job::new(request, self.0.deadline));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn enqueue(&self, state: &mut State, lane: usize, job: Job) {
        state.lanes[lane].queue.push_front(job);
        self.spawn_workers(state, lane);
        self.0.work[lane].notify_one();
    }

    #[cfg(target_arch = "wasm32")]
    fn enqueue(&self, state: &mut State, lane: usize, job: Job) {
        state.lanes[lane].queue.push_front(job);
        self.spawn_workers(state);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn spawn_workers(&self, state: &mut State, lane: usize) {
        let (name, most) = match lane {
            QUICK => ("nd-image", self.0.config.workers.max(1)),
            SLOW => ("nd-image-slow", SLOW_WORKERS),
            // One that is free looks after the queue while the others wait for their servers.
            FETCH => ("nd-image-fetch", (state.hosts.len() + 1).min(DOWNLOADS)),
            OPEN => ("nd-image-open", OPENERS),
            HELD => ("nd-image-held", HOLDERS),
            _ => ("nd-image-drawn", SLOW_WORKERS),
        };
        let threads = &mut state.lanes[lane].threads;
        while *threads < most {
            let shared = Arc::downgrade(&self.0);
            let name = format!("{name}-{}", *threads + 1);
            if std::thread::Builder::new().name(name).spawn(move || worker(shared, lane)).is_err() {
                break;
            }
            *threads += 1;
        }
    }

    /// Whether anyone still waits for `request`.
    #[cfg(not(target_arch = "wasm32"))]
    fn is_wanted(&self, request: &DecodeRequest) -> bool {
        self.state().waiting.get(request).is_some_and(|w| w.iter().any(|w| (w.wanted)()))
    }

    #[cfg(target_arch = "wasm32")]
    fn spawn_workers(&self, state: &mut State) {
        // No threads on the web: bytes decode now, on the caller's turn. A URL, or a path (which
        // on the web is relative to the page, e.g. assets the bundle ships), is fetched first.
        while let Some(job) = state.lanes[QUICK].queue.pop_front() {
            let url = match job.request.source.upright().0 {
                ImageSource::Bytes { .. } | ImageSource::Drawn(_) | ImageSource::Turned(..) => None,
                ImageSource::Url(url) => Some(url.to_string()),
                file => file.file_path().map(|path| path.to_string_lossy().into_owned()),
            };
            let Some(url) = url else {
                let budget = self.0.config.animation_budget;
                let ready = prepare(&self.0.config, &job.request, &(Arc::new(|| true) as Wanted));
                let result = ready.and_then(|(r, _)| {
                    let decoded = r.decode(&job.request, budget, DEADLINE, || true).unwrap_or(Err(String::new()));
                    decoded.map(Arc::new).map_err(Failure::decoding)
                });
                let waiters = state.waiting.remove(&job.request).unwrap_or_default();
                finish(&self.0.config, state, &job.request, &result, true);
                let result = result.map_err(|e| e.error);
                for waiter in waiters {
                    (waiter.done)(result.clone());
                }
                continue;
            };
            let shared = self.0.clone();
            let request = job.request;
            wasm_bindgen_futures::spawn_local(async move {
                let result = match web_fetch(&url).await {
                    Ok(bytes) => Ready::bytes(bytes.into()).map_err(Failure::from).and_then(|r| {
                        let decoded = r.decode(&request, shared.config.animation_budget, DEADLINE, || true);
                        decoded.unwrap_or(Err(String::new())).map(Arc::new).map_err(Failure::decoding)
                    }),
                    Err(error) => Err(error.into()),
                };
                let waiters = {
                    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    finish(&shared.config, &mut state, &request, &result, true);
                    state.waiting.remove(&request).unwrap_or_default()
                };
                let result = result.map_err(|e| e.error);
                for waiter in waiters {
                    (waiter.done)(result.clone());
                }
            });
        }
    }

    /// The image's own size when it has been read or decoded already: no file is opened for it.
    pub fn known_size(&self, source: &ImageSource) -> Option<(u32, u32)> {
        let state = self.state();
        let of = |source: &ImageSource| state.sizes.get(source).copied().flatten();
        of(source).or_else(|| match source {
            ImageSource::Drawn(drawn) => Some((drawn.width, drawn.height)),
            ImageSource::Turned(upright, quarters) => {
                of(upright).map(|(w, h)| if quarters % 2 == 1 { (h, w) } else { (w, h) })
            }
            _ => None,
        })
    }

    /// The image's own size from its header, without decoding: synchronous for files, bytes
    /// and URLs already on disk, `None` for a URL not downloaded yet or a header that does not
    /// give it, which is known once the picture is decoded. It reads a bounded part of a file and
    /// decodes nothing. Cached per source.
    pub fn intrinsic_size(&self, source: &ImageSource) -> Option<(u32, u32)> {
        if let Some(found) = self.known_size(source) {
            return Some(found);
        }
        if self.state().sizes.contains_key(source) {
            return None;
        }
        let size = match source {
            // On the web a path is fetched like a URL: unknown until it has loaded.
            #[cfg(target_arch = "wasm32")]
            ImageSource::Path(_) | ImageSource::File { .. } | ImageSource::Opened(_) => return None,
            #[cfg(not(target_arch = "wasm32"))]
            ImageSource::Path(_) | ImageSource::File { .. } | ImageSource::Opened(_) => match open(source)? {
                // The size of another state of the file is not remembered as this one's.
                Ok((opened, false)) => return size_of_file(&opened),
                Ok((opened, true)) => {
                    let size = size_of_file(&opened);
                    let is_strict = matches!(source, ImageSource::Opened(version) if !version.is_changing);
                    match opened.check() {
                        Err(_) if is_strict => None,
                        Err(_) if !matches!(source, ImageSource::Opened(_)) => return size,
                        _ => size,
                    }
                }
                Err(_) => None,
            },
            ImageSource::Bytes { bytes, .. } => sniff::size(bytes),
            ImageSource::Drawn(drawn) => Some((drawn.width, drawn.height)),
            // Not remembered while the picture itself is not known.
            ImageSource::Turned(of, quarters) => {
                return self.intrinsic_size(of).map(|(w, h)| if quarters % 2 == 1 { (h, w) } else { (w, h) });
            }
            ImageSource::Url(url) => {
                let path = self.0.config.disk_dir.as_ref().map(|d| d.join(disk_name(url)));
                match path {
                    #[cfg(not(target_arch = "wasm32"))]
                    Some(p) if p.exists() => FileState::ANY.open(&p).ok().and_then(|opened| size_of_file(&opened)),
                    // Not cached yet: unknown, and not remembered, so the next ask after the
                    // download answers.
                    _ => return None,
                }
            }
        };
        let mut state = self.state();
        state.sizes.insert(source.clone(), size);
        state.remembers(source);
        size
    }

    /// Decoded bytes held in memory.
    pub fn memory_used(&self) -> usize {
        self.state().bytes
    }

    /// Requests waiting for a worker.
    pub fn queued(&self) -> usize {
        self.state().lanes.iter().map(|lane| lane.queue.len()).sum()
    }

    pub fn config(&self) -> &PipelineConfig {
        &self.0.config
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn worker(shared: std::sync::Weak<Shared>, lane: usize) {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    loop {
        let Some(shared) = shared.upgrade() else { return };
        let pipeline = ImagePipeline(shared);
        let usual = pipeline.0.config.workers.max(1) + PER_HOST;
        let job = {
            let since = Instant::now();
            let mut state = pipeline.state();
            loop {
                let now = Instant::now();
                if let Some(job) = state.next_job(lane, usual, now) {
                    if lane == FETCH && !state.lanes[FETCH].queue.is_empty() {
                        pipeline.spawn_workers(&mut state, FETCH);
                        pipeline.0.work[FETCH].notify_one();
                    }
                    break job;
                }
                // What waits for its host is left to the thread that is done with that.
                let nap = state.nap(lane, now);
                let work = &pipeline.0.work[lane];
                let (next, timeout) = work.wait_timeout(state, nap).unwrap_or_else(|e| e.into_inner());
                state = next;
                if let Some(gone) = state.sweep(Instant::now()) {
                    drop(state);
                    drop(gone);
                    state = pipeline.state();
                }
                // An idle worker exits; the next load starts it again.
                let is_idle = timeout.timed_out() && since.elapsed() >= IDLE;
                if is_idle && state.lanes[lane].queue.is_empty() && !state.is_looked_after_in(lane) {
                    state.lanes[lane].threads -= 1;
                    return;
                }
            }
        };
        let (request, host) = (job.request.clone(), job.host.clone());
        // What panics, the callback of an app included, costs its own picture and no thread.
        let ran = catch_unwind(AssertUnwindSafe(|| pipeline.run(job, lane)));
        if lane == FETCH {
            let hosts = &mut pipeline.state().hosts;
            if let Some(i) = hosts.iter().position(|(of, _)| *of == host) {
                hosts.swap_remove(i);
            }
        }
        if ran.is_err() {
            pipeline.done(&request, Err("this picture failed".to_owned().into()), true);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ImagePipeline {
    fn run(&self, mut job: Job, lane: usize) {
        let request = job.request.clone();
        let wanted = || self.is_wanted(&request);
        let ready = match job.ready.take() {
            _ if !wanted() => None,
            Some(ready) => Some(Ok(ready)),
            None if lane != FETCH && is_away(&self.0.config, &request.source) => {
                let host = host_of(&request.source);
                self.enqueue(&mut self.state(), FETCH, Job { host, ..job });
                return;
            }
            None if !matches!(lane, FETCH | OPEN | HELD) && !is_at_hand(&request.source) => {
                let of = request.source.upright().0;
                let held = if let ImageSource::Opened(version) = of { version.held() } else { None };
                let to = if held.is_some() { HELD } else { OPEN };
                self.enqueue(&mut self.state(), to, Job { _held: held, ..job });
                return;
            }
            None => {
                let gone = Arc::new(AtomicBool::new(false));
                let (pipeline, of, tell) = (self.clone(), request.clone(), gone.clone());
                let wanted: Wanted = Arc::new(move || {
                    let is_wanted = pipeline.is_wanted(&of);
                    tell.fetch_or(!is_wanted, Ordering::Relaxed);
                    is_wanted
                });
                match (self.0.prepare)(&self.0.config, &request, &wanted) {
                    Err(_) if gone.load(Ordering::Relaxed) => None,
                    ready => Some(ready),
                }
            }
        };
        if let (FETCH, Some(ready)) = (lane, &ready) {
            let silent = &mut self.state().silent;
            if matches!(ready, Err(Failure { is_unanswered: true, .. })) {
                silent.insert(job.host.clone());
            } else {
                silent.remove(&job.host);
            }
        }
        let result = match ready {
            Some(Ok(ready)) if matches!(lane, FETCH | OPEN | HELD) || lane == QUICK && lane_of(&ready.0) != QUICK => {
                let to = if job.is_slow { SLOW } else { lane_of(&ready.0) };
                self.enqueue(&mut self.state(), to, Job { ready: Some(ready), _held: None, ..job });
                return;
            }
            Some(Ok((ready, is_named))) => {
                let deadline = if lane == QUICK { job.left.min(HURRY) } else { job.left };
                let started = Instant::now();
                let opened = ready.opened();
                let decoded = ready.decode(&request, self.0.config.animation_budget, deadline, wanted);
                job.left = job.left.saturating_sub(started.elapsed());
                // It may have been written while it was read, and then it is no version of the file.
                let kept = opened.map_or(Ok(()), |o| o.check().map_err(|e| not_read(o.path(), &e)));
                match (request.source.upright().0, kept) {
                    (ImageSource::Opened(version), Err(changed)) if !version.is_changing => {
                        return self.done(&request, Err(Failure::from(changed)), true);
                    }
                    (_, kept) => decoded.map(|decoded| (decoded, is_named && kept.is_ok())),
                }
            }
            Some(Err(why)) => {
                let is_named = !why.is_other;
                return self.done(&request, Err(why), is_named);
            }
            None => None,
        };
        match result {
            Some((Err(error), _)) if lane == QUICK && error == nd_helper::TOO_LONG && !job.left.is_zero() => {
                self.enqueue(&mut self.state(), SLOW, Job { is_slow: true, ..job });
            }
            Some((Err(error), _)) if is_asked_again(&error, job.lost, job.left) => {
                tracing::warn!("a picture is read once more: {error}");
                let due = Instant::now() + NEXT_HELPER * 4u32.pow(job.lost);
                self.enqueue(&mut self.state(), lane, Job { lost: job.lost + 1, due, ..job });
            }
            Some((result, is_named)) => {
                self.done(&request, result.map(Arc::new).map_err(Failure::decoding), is_named);
            }
            None => {
                let mut state = self.state();
                // Someone may have come to wait for it since.
                if state.waiting.get(&request).is_some_and(|w| w.iter().any(|w| (w.wanted)())) {
                    self.enqueue(&mut state, QUICK, Job::new(request, self.0.deadline));
                } else {
                    let dropped = state.waiting.remove(&request);
                    drop(state);
                    drop(dropped);
                }
            }
        }
    }

    /// Keeps `result`, when the file it is of `is_named` by the request, and hands it to everyone who waits.
    fn done(&self, request: &DecodeRequest, result: Result<Arc<Decoded>, Failure>, is_named: bool) {
        let waiters = {
            let mut state = self.state();
            finish(&self.0.config, &mut state, request, &result, is_named);
            state.waiting.remove(request).unwrap_or_default()
        };
        let result = result.map_err(|e| e.error);
        for waiter in waiters {
            (waiter.done)(result.clone());
        }
    }
}

/// Whether `source` has to be downloaded first.
#[cfg(not(target_arch = "wasm32"))]
fn is_away(config: &PipelineConfig, source: &ImageSource) -> bool {
    match source.upright().0 {
        ImageSource::Url(url) => !config.disk_dir.as_ref().is_some_and(|dir| dir.join(disk_name(url)).exists()),
        _ => false,
    }
}

/// Whether nothing has to be read for `source`.
#[cfg(not(target_arch = "wasm32"))]
fn is_at_hand(source: &ImageSource) -> bool {
    matches!(source.upright().0, ImageSource::Bytes { .. } | ImageSource::Drawn(_))
}

/// The host of `source`, the same for each of its ports.
#[cfg(not(target_arch = "wasm32"))]
fn host_of(source: &ImageSource) -> String {
    let ImageSource::Url(url) = source.upright().0 else { return String::new() };
    let url = url.parse::<ureq::http::Uri>();
    url.ok().and_then(|url| url.host().map(str::to_lowercase)).unwrap_or_default()
}

/// Reads what `request` is of, finds out how it is decoded, and whether it is what the request names:
/// a file may be in another state by now.
fn prepare(config: &PipelineConfig, request: &DecodeRequest, wanted: &Wanted) -> Result<(Ready, bool), Failure> {
    let source = request.source.upright().0;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(opened) = open(source) {
        // The state that is asked for was there once, so one that cannot be opened now is another.
        let is_seen = matches!(source, ImageSource::File { state, .. } if state.stamp.is_some());
        let (opened, is_named) = opened.map_err(|error| Failure { is_other: is_seen, ..error.into() })?;
        let ready = Ready::file(&opened).map_err(|error| Failure { is_other: !is_named, ..error.into() })?;
        return Ok((ready, is_named));
    }
    match source {
        ImageSource::Drawn(drawn) => Ok((Ready::Drawn(drawn.clone()), true)),
        source => Ok((Ready::bytes(bytes_of(config, source, wanted)?)?, true)),
    }
}

/// Records `result` in the cache and evicts over budget. A picture that is not the one the request
/// names is for those who wait for it alone, and so is its failure: only the wait is kept.
fn finish(
    config: &PipelineConfig,
    state: &mut State,
    request: &DecodeRequest,
    result: &Result<Arc<Decoded>, Failure>,
    is_named: bool,
) {
    let now = Instant::now();
    match result {
        Ok(_) if !is_named => {
            if state.has_failed(request) {
                state.cache.remove(request);
            }
            state.tell_watchers(&request.source);
        }
        Ok(image) => {
            state.inserted += 1;
            state.bytes += image.bytes();
            let slot = Slot::Ready { image: image.clone(), used: now, inserted: state.inserted };
            if let Some(Slot::Ready { image: old, .. }) = state.cache.insert(request.clone(), slot) {
                state.bytes -= old.bytes();
            }
            // The decoder's word over that of the file's first bytes.
            state.sizes.insert(request.source.clone(), Some((image.source_width, image.source_height)));
            state.remembers(&request.source);
            evict(config.memory_budget, state, now);
            state.tell_watchers(&request.source);
        }
        Err(Failure { error, is_unanswered, is_decoding, .. }) => {
            let before = match state.cache.get(request) {
                Some(Slot::Failed { tries, .. }) => *tries,
                _ => 0,
            };
            let tries = before.saturating_add(1);
            let again = now + wait_after(tries, error);
            let fetch_again = is_unanswered.then_some(now + FIRST_RETRY);
            state.cache.insert(
                request.clone(),
                Slot::Failed {
                    error: error.clone(),
                    tries,
                    again,
                    fetch_again,
                    is_decoding: *is_decoding,
                    is_other: !is_named,
                },
            );
            state.remembers(&request.source);
        }
    }
}

fn evict(budget: usize, state: &mut State, now: Instant) {
    if state.bytes <= budget {
        return;
    }
    let newest = state.inserted;
    let mut candidates: Vec<(Instant, DecodeRequest, usize)> = state
        .cache
        .iter()
        .filter_map(|(k, slot)| match slot {
            Slot::Ready { image, used, inserted } if *inserted != newest && now.duration_since(*used) >= IN_USE => {
                Some((*used, k.clone(), image.bytes()))
            }
            _ => None,
        })
        .collect();
    candidates.sort_by_key(|c| c.0);
    for (_, key, bytes) in candidates {
        if state.bytes <= budget {
            break;
        }
        state.cache.remove(&key);
        state.bytes -= bytes;
    }
}

/// FNV-1a, 64 bit: stable across runs and platforms, unlike `DefaultHasher`.
pub fn fnv1a(text: &str) -> u64 {
    fnv1a_bytes(text.as_bytes())
}

pub fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn disk_name(url: &str) -> String {
    format!("{:016x}", fnv1a(url))
}

/// Reads the source's bytes, downloading a URL into the disk cache first.
fn bytes_of(config: &PipelineConfig, source: &ImageSource, wanted: &Wanted) -> Result<Arc<[u8]>, Failure> {
    match source {
        ImageSource::Path(_) | ImageSource::File { .. } | ImageSource::Opened(_) => {
            Err(format!("{}: is opened", source.key()).into())
        }
        ImageSource::Bytes { bytes, .. } => Ok(bytes.clone()),
        ImageSource::Drawn(drawn) => Err(format!("{}: a drawn picture has no file", drawn.key).into()),
        ImageSource::Turned(of, _) => bytes_of(config, of, wanted),
        ImageSource::Url(url) => {
            let Some(dir) = &config.disk_dir else { return Ok((config.fetch)(url, wanted)?.into()) };
            let path = dir.join(disk_name(url));
            if let Ok(bytes) = std::fs::read(&path) {
                return Ok(Arc::from(bytes));
            }
            let bytes = (config.fetch)(url, wanted)?;
            if std::fs::create_dir_all(dir).is_ok() {
                let tmp = dir.join(format!("{}.{}.tmp", disk_name(url), std::process::id()));
                if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &path).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
            Ok(Arc::from(bytes))
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_picture_whose_helper_was_lost_is_read_again_only_while_there_is_time() {
        let second = Duration::from_secs(1);
        for error in [nd_helper::ENDED, nd_helper::GONE, nd_helper::NOT_STARTED] {
            assert!(is_asked_again(error, 0, second), "{error}");
            assert!(!is_asked_again(error, 0, Duration::ZERO), "{error}");
            assert!(!is_asked_again(error, HELPERS - 1, second), "{error}");
        }
        for error in [nd_helper::ENDED_LATE, nd_helper::TOO_LONG] {
            assert!(!is_asked_again(error, 0, second), "{error}");
            assert!(wait_after(1, error) > Duration::from_secs(60), "{error}");
        }
    }

    /// Each start takes most of the deadline, so the second one is past it.
    #[test]
    fn helpers_lost_over_one_picture_share_one_deadline() {
        use std::sync::atomic::AtomicU32;
        let pipeline = ImagePipeline::with_deadline(PipelineConfig::default(), Duration::from_millis(300));
        let starts = Arc::new(AtomicU32::new(0));
        let counted = starts.clone();
        let source = ImageSource::drawn("slow start", (8, 8), move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(200));
            Err(nd_helper::NOT_STARTED.to_owned())
        });
        let (tx, rx) = std::sync::mpsc::channel();
        pipeline.load(DecodeRequest::at(source, 8., 8., 1., ImageFit::Cover), move |r| tx.send(r.is_err()).unwrap());
        assert!(rx.recv_timeout(Duration::from_secs(20)).unwrap());
        assert!(starts.load(Ordering::SeqCst) <= 2, "{starts:?}");
    }

    #[test]
    fn coming_back_on_screen_does_not_make_the_wait_longer() {
        let pipeline = ImagePipeline::new(PipelineConfig::default());
        let request = DecodeRequest::at(ImageSource::url("https://example.com/a"), 8., 8., 1., ImageFit::Cover);
        let fail = || {
            let failed = Err(FetchError::NoAnswer("offline".into()).into());
            finish(pipeline.config(), &mut pipeline.state(), &request, &failed, true);
        };
        for _ in 0..8 {
            fail();
            // Two places that show it.
            pipeline.comes_on_screen(&request);
            pipeline.comes_on_screen(&request);
        }
        fail();
        let wait = pipeline.retry_in(&request).unwrap();
        assert!(wait <= FIRST_RETRY * 4, "{wait:?}");
        fail();
        let wait = pipeline.retry_in(&request).unwrap();
        assert!(wait > FIRST_RETRY * 4, "a wait that was sat out: {wait:?}");
    }

    /// A backend that asks again once the wait is over says that the picture comes on screen, too.
    #[test]
    fn a_wait_that_was_sat_out_still_counts_when_the_picture_comes_on_screen() {
        let pipeline = ImagePipeline::new(PipelineConfig::default());
        let request = DecodeRequest::at(ImageSource::url("https://example.com/a"), 8., 8., 1., ImageFit::Cover);
        for tries in 1..5 {
            let failed = Err(FetchError::NoAnswer("offline".into()).into());
            finish(pipeline.config(), &mut pipeline.state(), &request, &failed, true);
            assert!(pipeline.retry_in(&request).unwrap() > wait_after(tries, "offline") / 2, "{tries}");
            let now = Instant::now();
            if let Some(Slot::Failed { again, fetch_again, .. }) = pipeline.state().cache.get_mut(&request) {
                (*again, *fetch_again) = (now, now.checked_sub(FIRST_RETRY));
            }
            pipeline.comes_on_screen(&request);
        }
    }

    fn got(answer: impl FnOnce(&mut std::net::TcpStream) + Send + 'static) -> Result<Vec<u8>, FetchError> {
        got_within(&PATIENCE, answer)
    }

    /// What `answer` sends to the first request, until it is cut off.
    fn got_within(
        patience: &Patience,
        answer: impl FnOnce(&mut std::net::TcpStream) + Send + 'static,
    ) -> Result<Vec<u8>, FetchError> {
        use std::io::Read;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut line, _) = server.accept().unwrap();
            let _ = line.read(&mut [0; 4096]);
            answer(&mut line);
        });
        http_get_within(&url, patience, &always())
    }

    fn always() -> Wanted {
        Arc::new(|| true)
    }

    /// Longer than any test waits.
    const FOREVER: Duration = Duration::from_secs(600);

    #[test]
    fn a_download_that_goes_silent_is_given_up_and_a_slow_one_is_not() {
        use std::io::Write;
        let second = Duration::from_secs(1);
        let patience = Patience { connect: second, silence: second, whole: second * 60 };
        let went_silent = |got: Result<Vec<u8>, FetchError>| matches!(got, Err(FetchError::NoAnswer(_)));
        let started = Instant::now();
        assert!(went_silent(got_within(&patience, |_| std::thread::sleep(FOREVER))), "before its response");
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc";
        let stalled = got_within(&patience, |line| {
            line.write_all(head).unwrap();
            std::thread::sleep(FOREVER);
        });
        assert!(went_silent(stalled), "in the middle");
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let handshake = format!("https://{}/a", silent.local_addr().unwrap());
        assert!(went_silent(http_get_within(&handshake, &patience, &always())), "in its handshake");
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
        let drip = |line: &mut std::net::TcpStream| {
            line.write_all(head).unwrap();
            for byte in b"defghi" {
                std::thread::sleep(Duration::from_millis(250));
                if line.write_all(&[*byte]).is_err() {
                    break;
                }
            }
        };
        assert_eq!(got_within(&patience, drip), Ok(b"abcdefghi".to_vec()), "slower than the silence in all");
        let hasty = Patience { whole: Duration::from_millis(800), ..patience };
        assert!(matches!(got_within(&hasty, drip), Err(FetchError::Refused(_))), "too long for its line");
    }

    /// Each of these never goes silent, so only its own limit ends it, and the error names that one.
    #[test]
    fn a_server_that_drips_before_its_response_is_given_up() {
        use std::io::Write;
        let second = Duration::from_secs(1);
        let patience = Patience { connect: second, silence: second, whole: second * 60 };
        let drip = |line: &mut std::net::TcpStream, head: &[u8]| {
            let _ = line.write_all(head);
            while line.write_all(b"a").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let ended_by = |got: Result<Vec<u8>, FetchError>, limit: ureq::Timeout| {
            let error = ureq::Error::Timeout(limit).to_string();
            assert_eq!(got, Err(FetchError::NoAnswer(error)));
        };
        let headers = got_within(&patience, move |line| drip(line, b"HTTP/1.1 200 OK\r\nX: "));
        ended_by(headers, ureq::Timeout::RecvResponse);
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/a", server.local_addr().unwrap());
        // The start of a TLS record of 16 KiB.
        std::thread::spawn(move || drip(&mut server.accept().unwrap().0, &[0x16, 3, 3, 0x40, 0]));
        ended_by(http_get_within(&url, &patience, &always()), ureq::Timeout::Connect);
        // Finding the host and connecting to it are both out of time, and the first look at the clock that
        // sees it move names the one it is at.
        let at_once = Patience { connect: Duration::ZERO, ..patience };
        let [resolve, connect] = [ureq::Timeout::Resolve, ureq::Timeout::Connect]
            .map(|limit| Err(FetchError::NoAnswer(ureq::Error::Timeout(limit).to_string())));
        let is_resolve = |_| {
            let got = http_get_within(&url, &at_once, &always());
            assert!(got == resolve || got == connect, "{got:?}");
            got == resolve
        };
        assert!((0..1000).any(is_resolve));
    }

    #[test]
    fn a_compressed_body_that_unpacks_to_nothing_is_refused() {
        use std::io::Write;
        let got = got(|line| {
            let _ = line.write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n\x1f\x8b\x08\0\0\0\0\0\0\x03");
            let nothing = [0, 0, 0, 0xff, 0xff].repeat(10_000);
            for _ in 0..2 * LARGEST_DOWNLOAD / nothing.len() as u64 {
                if line.write_all(&nothing).is_err() {
                    return;
                }
            }
            panic!("all of it was taken");
        });
        let error = ureq::Error::BodyExceedsLimit(LARGEST_DOWNLOAD).to_string();
        assert_eq!(got, Err(FetchError::Refused(error)));
    }

    #[test]
    fn a_small_body_that_unpacks_to_too_much_is_refused() {
        use std::io::Write;
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        packed.write_all(&vec![0; LARGEST_DOWNLOAD as usize + 1]).unwrap();
        let packed = packed.finish().unwrap();
        assert!(packed.len() < 1 << 20);
        let got = got(move |line| {
            let _ = line.write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n");
            let _ = line.write_all(&packed);
        });
        let error = ureq::Error::BodyExceedsLimit(LARGEST_DOWNLOAD).to_string();
        assert_eq!(got.map(|bytes| bytes.len()), Err(FetchError::Refused(error)));
    }

    #[test]
    fn urls_that_stall_hold_up_no_picture_that_is_here() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        let config = PipelineConfig { disk_dir: None, ..PipelineConfig::default() };
        let stalled = config.workers;
        let pipeline = ImagePipeline::new(config);
        let of = |source: ImageSource| DecodeRequest::at(source, 8., 8., 1., ImageFit::Cover);
        for i in 0..stalled {
            let host = ["127.0.0.1", "localhost"][i % 2];
            pipeline.load(of(ImageSource::url(format!("http://{host}:{port}/{i}"))), |_| ());
        }
        // Each is at work once it has connected.
        let lines: Vec<_> = (0..stalled).map(|_| silent.accept().unwrap()).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let here = ImageSource::bytes("here", b"P6\n2 2\n255\nabcabcabcabc".to_vec());
        pipeline.load(of(here), move |r| tx.send(r.is_ok()).unwrap());
        assert_eq!(rx.recv_timeout(PATIENCE.silence / 2), Ok(true));
        drop(lines);
    }

    #[test]
    fn a_dead_host_leaves_threads_for_the_others() {
        use std::sync::atomic::AtomicUsize;
        let (busy, most) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)));
        let seen = most.clone();
        let fetch: Fetch = Arc::new(move |url, _| {
            if url.contains("good.example") {
                return Ok(b"P6\n2 2\n255\nabcabcabcabc".to_vec());
            }
            seen.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(200));
            busy.fetch_sub(1, Ordering::SeqCst);
            Err(FetchError::NoAnswer("dead".into()))
        });
        let pipeline = ImagePipeline::new(PipelineConfig { disk_dir: None, workers: 1, fetch, ..Default::default() });
        let (tx, rx) = std::sync::mpsc::channel();
        let load = |url: String| {
            let (tx, name) = (tx.clone(), url.clone());
            let request = DecodeRequest::at(ImageSource::url(url), 8., 8., 1., ImageFit::Cover);
            pipeline.load(request, move |r| tx.send((name, r.is_ok())).unwrap());
        };
        // One host, however it is written.
        let dead = |i: usize| load(format!("http://{}/{i}", ["dead.example", "DEAD.example:81"][i % 2]));
        (0..10).for_each(dead);
        load("http://good.example/a".into());
        (10..20).for_each(dead);
        let ended: Vec<_> = (0..21).map(|_| rx.recv_timeout(Duration::from_secs(20)).unwrap()).collect();
        let good = ended.iter().position(|(url, is_ok)| url.contains("good") && *is_ok);
        assert!(good.is_some_and(|at| at < 7), "{ended:?}");
        assert_eq!(most.load(Ordering::SeqCst), 3);
    }

    /// None has been asked before, so nothing tells the good one from the others.
    #[test]
    fn a_good_host_does_not_wait_for_the_dead_ones() {
        for hosts in [3, 5, 30] {
            let fetch: Fetch = Arc::new(|url, _| {
                if url.contains("good") {
                    return Ok(b"P6\n2 2\n255\nabcabcabcabc".to_vec());
                }
                std::thread::sleep(PATIENCE.silence);
                Err(FetchError::NoAnswer("dead".into()))
            });
            let pipeline = ImagePipeline::new(PipelineConfig { disk_dir: None, fetch, ..Default::default() });
            let (tx, rx) = std::sync::mpsc::channel();
            let load = |url: String| {
                let tx = tx.clone();
                let request = DecodeRequest::at(ImageSource::url(url), 8., 8., 1., ImageFit::Cover);
                pipeline.load(request, move |r| {
                    let _ = tx.send(r.is_ok());
                });
            };
            let dead = |i: usize| load(format!("http://dead{}.example/{i}", i % hosts));
            (0..45).for_each(dead);
            load("http://good.example/a".into());
            (45..90).for_each(dead);
            assert_eq!(rx.recv_timeout(PATIENCE.silence / 2), Ok(true), "{hosts} hosts");
        }
    }

    #[test]
    fn hosts_that_did_not_answer_go_last_and_leave_room() {
        let (mut state, now, usual) = (State::default(), Instant::now(), 6);
        let job = |host: &str| {
            let source = ImageSource::url(format!("http://{host}/a"));
            let request = DecodeRequest::at(source, 8., 8., 1., ImageFit::Cover);
            Job { host: host.into(), due: now, ..Job::new(request, DEADLINE) }
        };
        let next = |state: &mut State| state.next_job(FETCH, usual, now).map(|job| job.host);
        state.silent.insert("dead".into());
        state.lanes[FETCH].queue.extend(["dead", "good"].map(job));
        assert_eq!([(); 3].map(|()| next(&mut state)), [Some("good".into()), Some("dead".into()), None]);
        // More workers than downloads.
        state.hosts.clear();
        state.lanes[FETCH].queue.push_back(job("dead"));
        assert_eq!(state.next_job(FETCH, DOWNLOADS + 1, now).map(|job| job.host), Some("dead".into()));
        // Late ones, of other hosts.
        let since = now.checked_sub(LATE).unwrap();
        state.hosts = (0..DOWNLOADS - usual).map(|i| (format!("other{i}"), since)).collect();
        state.lanes[FETCH].queue.extend(["dead", "good"].map(job));
        assert_eq!([(); 2].map(|()| next(&mut state)), [Some("good".into()), None]);
    }

    #[test]
    fn a_host_goes_last_from_when_it_did_not_answer_until_it_does() {
        let fetch: Fetch = Arc::new(|url, _| {
            let why = url.to_owned();
            Err(if url.ends_with("/silence") { FetchError::NoAnswer(why) } else { FetchError::Refused(why) })
        });
        let pipeline = ImagePipeline::new(PipelineConfig { disk_dir: None, fetch, ..Default::default() });
        for (name, is_silent) in [("answer", false), ("silence", true), ("other", false)] {
            let source = ImageSource::url(format!("http://a.example/{name}"));
            let request = DecodeRequest::at(source, 8., 8., 1., ImageFit::Cover);
            let (tx, rx) = std::sync::mpsc::channel();
            pipeline.load(request, move |r| tx.send(r.is_ok()).unwrap());
            assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(false));
            assert_eq!(pipeline.state().silent.contains("a.example"), is_silent, "{name}");
        }
    }

    /// Its server drips a compressed body that unpacks to nothing, so whoever reads it never gets a byte.
    #[test]
    fn a_download_nobody_wants_any_more_is_abandoned() {
        use std::io::Write;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let config = PipelineConfig { disk_dir: None, ..PipelineConfig::default() };
        let pipeline = ImagePipeline::new(config);
        let request =
            |name: &str| DecodeRequest::at(ImageSource::url(format!("{url}/{name}")), 8., 8., 1., ImageFit::Cover);
        let on_screen = Arc::new(AtomicBool::new(true));
        let names = ["a", "b", "c"];
        for name in names {
            let on_screen = on_screen.clone();
            pipeline.load_while(request(name), move || on_screen.load(Ordering::SeqCst), |_| ());
        }
        let (tx, ended) = std::sync::mpsc::channel();
        for _ in 0..PER_HOST {
            let (mut line, tx) = (server.accept().unwrap().0, tx.clone());
            std::thread::spawn(move || {
                let _ =
                    line.write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n\x1f\x8b\x08\0\0\0\0\0\0\x03");
                while line.write_all(&[0, 0, 0, 0xff, 0xff]).is_ok() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                tx.send(()).unwrap();
            });
        }
        assert!(ended.recv_timeout(Duration::from_secs(1)).is_err(), "it is wanted");
        on_screen.store(false, Ordering::SeqCst);
        for _ in 0..PER_HOST {
            ended.recv_timeout(Duration::from_secs(5)).expect("the connection is closed");
        }
        // The next one from that host has its turn, and what was abandoned has not failed.
        pipeline.load(request("d"), |_| ());
        server.accept().unwrap();
        for name in names {
            assert!(pipeline.retry_in(&request(name)).is_none(), "{name}");
        }
    }

    /// Its noise has more octaves than anyone waits for, in a file of a few bytes.
    #[test]
    fn a_download_that_looked_quick_goes_on_among_the_slow() {
        use std::sync::atomic::AtomicU32;
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><filter id='f'>\
            <feTurbulence baseFrequency='0.1' numOctaves='4000000000'/></filter>\
            <rect width='8' height='8' filter='url(#f)'/></svg>";
        let fetches = Arc::new(AtomicU32::new(0));
        let counted = fetches.clone();
        let fetch = Arc::new(move |_: &str, _: &Wanted| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(svg.as_bytes().to_vec())
        });
        let config = PipelineConfig { disk_dir: None, fetch, ..PipelineConfig::default() };
        let pipeline = ImagePipeline::with_deadline(config, HURRY * 4);
        let request = DecodeRequest::at(ImageSource::url("https://example.com/a"), 8., 8., 1., ImageFit::Cover);
        let (tx, rx) = std::sync::mpsc::channel();
        pipeline.load(request, move |r| tx.send(r.err()).unwrap());
        assert_eq!(rx.recv_timeout(Duration::from_secs(30)), Ok(Some(nd_helper::TOO_LONG.to_owned())));
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
    }

    /// More opens hang than there are workers, wanted or not.
    #[test]
    fn files_that_hang_hold_up_no_picture_that_is_here() {
        static ARE_FREE: AtomicBool = AtomicBool::new(false);
        static OPENS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let prepare: Prepare = |config, request, wanted| {
            if request.source.file_path().is_some_and(|path| path.starts_with("/dead")) {
                OPENS.fetch_add(1, Ordering::SeqCst);
                while !ARE_FREE.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            prepare(config, request, wanted)
        };
        let config = PipelineConfig { workers: 2, ..PipelineConfig::default() };
        let shared = Shared { config, deadline: DEADLINE, state: Mutex::default(), work: Default::default(), prepare };
        let pipeline = ImagePipeline(Arc::new(shared));
        let request = |source| DecodeRequest::at(source, 8., 8., 1., ImageFit::Contain);
        for n in 0..6 {
            pipeline.load_while(request(ImageSource::path(format!("/dead/{n}.png"))), move || n % 2 == 0, |_| ());
        }
        let hangs = Instant::now();
        while OPENS.load(Ordering::SeqCst) < 3 {
            assert!(hangs.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        let dir = tempfile::tempdir().unwrap();
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'/>";
        let path = dir.path().join("here.svg");
        std::fs::write(&path, svg).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        for source in [ImageSource::bytes("here", svg.as_bytes().to_vec()), ImageSource::path(&path)] {
            let tx = tx.clone();
            pipeline.load(request(source), move |r| drop(tx.send(r.map(|d| d.source_width))));
        }
        let came = [(); 2].map(|()| rx.recv_timeout(Duration::from_secs(20)));
        ARE_FREE.store(true, Ordering::SeqCst);
        assert_eq!(came, [Ok(Ok(8)), Ok(Ok(8))]);
    }

    /// Every thread that opens files hangs, and nobody comes to ask for anything more.
    #[test]
    fn what_nobody_wants_leaves_the_queue_while_every_open_hangs() {
        static ARE_FREE: AtomicBool = AtomicBool::new(false);
        static OPENS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let prepare: Prepare = |config, request, wanted| {
            if request.source.file_path().is_some_and(|path| path.starts_with("/dead")) {
                OPENS.fetch_add(1, Ordering::SeqCst);
                while !ARE_FREE.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            prepare(config, request, wanted)
        };
        let config = PipelineConfig { workers: 2, ..PipelineConfig::default() };
        let shared = Shared { config, deadline: DEADLINE, state: Mutex::default(), work: Default::default(), prepare };
        let pipeline = ImagePipeline(Arc::new(shared));
        let request = |source| DecodeRequest::at(source, 8., 8., 1., ImageFit::Contain);
        let until = |what: &str, is_so: &dyn Fn() -> bool| {
            let begun = Instant::now();
            while !is_so() {
                assert!(begun.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let (is_wanted, held) = (Arc::new(AtomicBool::new(true)), Arc::new(()));
        for n in 0..100 {
            let (wanted, held) = (is_wanted.clone(), held.clone());
            let source = ImageSource::path(format!("/dead/{n}.png"));
            pipeline.load_while(request(source), move || wanted.load(Ordering::SeqCst), move |_| drop(held));
        }
        until("they hang", &|| OPENS.load(Ordering::SeqCst) == OPENERS && pipeline.queued() == 100 - OPENERS);

        // One that is open already has its own way, and is read though its path leads nowhere by then.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("here.svg");
        std::fs::write(&path, "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'/>").unwrap();
        let opened = super::super::FileState::now(&path).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let source = ImageSource::Opened(opened.version_of_changing());
        pipeline.load(request(source), move |r| drop(tx.send(r.map(|d| d.source_width))));
        let came = rx.recv_timeout(Duration::from_secs(20));

        is_wanted.store(false, Ordering::SeqCst);
        until("they are let go of", &|| pipeline.queued() == 0 && Arc::strong_count(&held) == 1);
        let opens = OPENS.load(Ordering::SeqCst);
        ARE_FREE.store(true, Ordering::SeqCst);
        assert_eq!((came, opens), (Ok(Ok(8)), OPENERS));
        until("nothing is left", &|| pipeline.state().waiting.is_empty());
    }

    #[test]
    fn a_place_that_waits_hears_when_another_has_loaded_its_picture() {
        let pipeline = ImagePipeline::new(PipelineConfig::default());
        let request = |name: &str, side: f32| {
            let source = ImageSource::url(format!("https://example.com/{name}"));
            DecodeRequest::at(source, side, side, 1., ImageFit::Cover)
        };
        let ends = |request: &DecodeRequest, result: Result<Arc<Decoded>, Failure>| {
            finish(pipeline.config(), &mut pipeline.state(), request, &result, true);
        };
        let watch = |request: &DecodeRequest| {
            let heard = Arc::new(AtomicBool::new(false));
            let tell = heard.clone();
            pipeline.when_loaded(request.clone(), || true, move || tell.store(true, Ordering::SeqCst));
            move || heard.load(Ordering::SeqCst)
        };
        let (same, larger, broken) = (request("a", 64.), request("a", 128.), request("a", 256.));
        let other = request("b", 64.);
        for request in [&same, &larger, &other] {
            ends(request, Err(FetchError::NoAnswer("offline".into()).into()));
        }
        ends(&broken, Err(Failure::decoding("damaged".into())));
        let heard = [&same, &larger, &broken, &other].map(watch);
        let frames = vec![Frame { rgba: Arc::from([0u8; 4]), delay: Duration::ZERO }];
        let picture = Decoded { width: 1, height: 1, source_width: 1, source_height: 1, frames };
        ends(&same, Ok(Arc::new(picture)));
        assert_eq!(heard.each_ref().map(|heard| heard()), [true, true, false, false]);
        assert!(pipeline.failed(&larger).is_none() && pipeline.failed(&broken).is_some());
        assert!(watch(&larger)(), "one that comes after it");
    }

    #[test]
    fn only_a_server_that_does_not_answer_is_an_outage() {
        use std::io::Write;
        let answered = |got: Result<Vec<u8>, FetchError>| matches!(got, Err(FetchError::Refused(_)));
        for status in ["404 Not Found", "503 Service Unavailable"] {
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            assert!(answered(got(move |line| line.write_all(head.as_bytes()).unwrap())), "{status}");
        }
        let too_large = got(|line| {
            let _ = line.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let part = vec![0; 1 << 20];
            for _ in 0..=LARGEST_DOWNLOAD >> 20 {
                if line.write_all(&part).is_err() {
                    break;
                }
            }
        });
        assert!(answered(too_large), "too large");
        let cut_short = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc";
        assert!(answered(got(|line| line.write_all(cut_short).unwrap())), "cut short");
        let plain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let no_tls = format!("https://{}/a", plain.local_addr().unwrap());
        std::thread::spawn(move || plain.accept().unwrap().0.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n"));
        assert!(answered(http_get(&no_tls, &always())), "no TLS");
        let hangs_up = got(|_| ());
        assert!(matches!(hangs_up, Err(FetchError::NoAnswer(_))), "{hangs_up:?}");
        let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let nobody = http_get(&format!("http://{nobody}/a"), &always());
        assert!(matches!(nobody, Err(FetchError::NoAnswer(_))), "{nobody:?}");
    }
}
