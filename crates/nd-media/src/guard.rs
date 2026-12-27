use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::caf;
use crate::gst::{Api, Handler, Object, Probe, api, read};
use crate::recording::Recording;
use crate::sizes::{Reader, TOO_LARGE as ANY_SIZE};
use crate::source::Source;

type Change = unsafe extern "C" fn(Object, Object, Object, *mut c_void);
type PadAdded = unsafe extern "C" fn(Object, Object, *mut c_void);
type Select = unsafe extern "C" fn(Object, Object, Object, Object, *mut c_void) -> c_int;

/// What a file is played with: the plugins that split it up, parse it and decode it.
/// GStreamer has some four hundred of these elements and takes any whose format a file claims to
/// have, down to the players of game music and the readers of scenes and drawings.
pub(crate) const READERS: [&str; 31] = [
    // Containers and tags.
    "isomp4",
    "matroska",
    "avi",
    "ogg",
    "flv",
    "wavparse",
    "aiff",
    "mpegtsdemux",
    "mpegpsdemux",
    "id3demux",
    "apetag",
    // Parsers.
    "audioparsers",
    "videoparsersbad",
    "opusparse",
    "jpegformat",
    // Decoders.
    "libav",
    "flac",
    "mpg123",
    "faad",
    "fdkaac",
    "opus",
    "vorbis",
    "vpx",
    "aom",
    "dav1d",
    "rsdav1d",
    "openh264",
    "de265",
    "jpeg",
    "amrnb",
    "amrwbdec",
];

/// The graphics card's decoders.
const CARDS: [&str; 9] = ["va", "vaapi", "nvcodec", "video4linux2", "v4l2codecs", "vulkan", "msdk", "qsv", "amfcodec"];

/// What `playbin` puts between and around those: its own bins, the queues, and what fits sound
/// and pictures to their sinks.
pub(crate) const FITTINGS: [&str; 14] = [
    // Plain bins.
    "staticelements",
    "playback",
    "coreelements",
    "app",
    "audioconvert",
    "audioresample",
    "volume",
    "videoconvertscale",
    "videoconvert",
    "videoscale",
    "videofilter",
    "deinterlace",
    "autodetect",
    "spectrum",
];

/// What the readers may be given, since one plugin reads many formats: libav has hundreds.
const FORMATS: [&str; 43] = [
    "application/ogg",
    "application/x-3gp",
    "application/x-apetag",
    "application/x-id3",
    "audio/mpeg",
    "audio/ogg",
    "audio/webm",
    "audio/x-ac3",
    "audio/x-adpcm",
    "audio/x-aiff",
    "audio/x-alac",
    "audio/x-alaw",
    "audio/x-dts",
    "audio/x-eac3",
    "audio/x-flac",
    "audio/x-m4a",
    "audio/x-matroska",
    "audio/x-mulaw",
    "audio/x-opus",
    "audio/x-private1-ac3",
    "audio/x-private1-dts",
    "audio/x-raw",
    "audio/x-vorbis",
    "audio/x-wav",
    "image/jpeg",
    "video/mpeg",
    "video/mpegts",
    "video/ogg",
    "video/quicktime",
    "video/webm",
    "video/x-av1",
    "video/x-divx",
    "video/x-flv",
    "video/x-h264",
    "video/x-h265",
    "video/x-m4v",
    "video/x-matroska",
    "video/x-matroska-3d",
    "video/x-msvideo",
    "video/x-raw",
    "video/x-vp8",
    "video/x-vp9",
    "video/x-xvid",
];

/// AMR, a phone's recording of a voice, and the elements that may have it, by their names. It is
/// played from a file of its own alone, not as the sound of a film.
const VOICES: [(&str, &[&str]); 4] = [
    ("audio/x-amr-nb-sh", &["amrparse"]),
    ("audio/x-amr-wb-sh", &["amrparse"]),
    ("audio/AMR", &["amrparse", "amrnbdec", "avdec_amrnb"]),
    ("audio/AMR-WB", &["amrparse", "amrwbdec", "avdec_amrwb"]),
];

/// Those with a parser that puts the stream in order for the decoder, which has to come first.
/// H.264 and HEVC play without theirs too, which a desktop may lack.
const PARSED: [&str; 3] = ["image/jpeg", "video/x-av1", "video/x-vp9"];

/// Pixels of a film's frame. A decoder makes room for what a file claims.
const LARGEST: i64 = 8192 * 4352;

/// Tracks of a film: with several of sound and dozens of subtitles it still plays.
const STREAMS: usize = 64;
/// Tracks of moving pictures. A second angle or a cover is left alone, a wall of them refused.
const FILMS: usize = 4;
/// Tracks of sound that are decoded.
const SOUNDS: usize = 8;
/// Demuxers one inside the other: tags at both ends, a container in a container.
const NESTED: usize = 6;
/// Demuxers, parsers and decoders at once.
const ELEMENTS: usize = 32;

/// Why a file is not played on.
const FOREIGN: u8 = 1;
const TOO_LARGE: u8 = 2;
const TOO_MANY: u8 = 3;

/// What one player's file has taken so far.
#[derive(Default)]
struct State {
    refused: AtomicU8,
    /// It is for one picture: no sound, no graphics card and one thread for each decoder.
    is_still: bool,
    /// A decoder of pictures has been given one.
    is_shown: AtomicBool,
    /// The sink of the last demuxer, for [`Guard::is_stuck`].
    input: Mutex<Option<Input>>,
    tally: Mutex<Tally>,
}

/// A pad of which this holds a reference.
struct Input(usize);

impl Drop for Input {
    fn drop(&mut self) {
        if let Ok(api) = api() {
            // SAFETY: the one reference this holds.
            unsafe { (api.unref)(self.0 as Object) };
        }
    }
}

#[derive(Default)]
struct Tally {
    demuxers: usize,
    films: usize,
    elements: usize,
    /// The demuxers' tracks, by the address of their pads.
    tracks: Vec<(usize, Track)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Track {
    Film,
    Sound,
    Other,
}

impl State {
    /// Stops the file. The first reason stays.
    fn refuse(&self, why: u8) {
        let _ = self.refused.compare_exchange(0, why, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn is_refused(&self) -> bool {
        self.refused.load(Ordering::SeqCst) != 0
    }

    fn tally<T>(&self, change: impl FnOnce(&mut Tally) -> T) -> T {
        change(&mut self.tally.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Keeps one `playbin` with a local file to common film and sound, and off the network. It plays
/// in the app's own process all the same.
pub struct Guard {
    state: Arc<State>,
    /// The file that is played, which its path leads to for as long as this is open.
    _file: Option<File>,
}

impl Guard {
    /// [`play`](Self::play) for the recording at `path`.
    ///
    /// # Safety
    /// As [`Guard::play`].
    pub unsafe fn open(playbin: *mut c_void, path: &Path) -> Result<Self, String> {
        // SAFETY: the caller's.
        unsafe { Self::play(playbin, Recording::open(path)?) }
    }

    /// Gives `playbin` the `recording` and watches every element that enters it. One that
    /// is neither among [`READERS`] nor [`FITTINGS`] stops the file, whichever bin picked it: HLS,
    /// DASH, Smooth Streaming or SDP would fetch what the file names. So do more tracks, demuxers
    /// or decoders than a film has, and a picture past [`LARGEST`]. Subtitles are not drawn. Other
    /// pipelines keep theirs.
    ///
    /// It plays that open file, up to its limit if it has one, and opens no path.
    ///
    /// GStreamer has no reader for CAF. A file of that kind is read here and handed over as the
    /// MP4 it amounts to.
    ///
    /// # Safety
    /// `playbin` is a live `playbin` element that has not left its first state.
    pub unsafe fn play(playbin: *mut c_void, recording: Recording) -> Result<Self, String> {
        let Recording { path, file, length, head } = recording;
        let about = |e: String| format!("{}: {e}", path.display());
        // SAFETY: the caller's.
        unsafe {
            let mut guard = Self::watch(playbin, false)?;
            if head.starts_with(caf::MARK) {
                caf::read(file, length.unwrap_or(u64::MAX)).map_err(about)?.feed(playbin)?;
            } else if let Some(length) = length {
                Source::new(Vec::new(), file, 0, length).feed(playbin)?;
            } else {
                let api = api()?;
                let open =
                    CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).map_err(|e| about(e.to_string()))?;
                let uri = (api.uri)(open.as_ptr(), null_mut());
                if uri.is_null() {
                    return Err(about("not a path".into()));
                }
                (api.set)(playbin, c"uri".as_ptr(), uri, null::<c_char>());
                (api.free)(uri.cast());
                guard._file = Some(file);
            }
            Ok(guard)
        }
    }

    /// Watches `playbin`, which is given its file by the caller.
    ///
    /// # Safety
    /// As [`Guard::open`].
    pub(crate) unsafe fn watch(playbin: Object, is_still: bool) -> Result<Self, String> {
        /// `GST_PLAY_FLAG_VIDEO`, and `GST_PLAY_FLAG_NATIVE_VIDEO` for no scaling in front of the sink.
        const PICTURE: c_uint = 1 | 1 << 6;
        /// `GST_PLAY_FLAG_TEXT`.
        const TEXT: c_uint = 4;
        let api = api()?;
        let state = Arc::new(State { is_still, ..State::default() });
        // SAFETY: the signals' own signatures, and the C type of the property.
        let connected = unsafe {
            let mut flags: c_uint = 0;
            (api.get)(playbin, c"flags".as_ptr(), &mut flags as *mut c_uint, null::<c_char>());
            let flags = if is_still { PICTURE } else { flags & !TEXT };
            (api.set)(playbin, c"flags".as_ptr(), flags, null::<c_char>());
            let (added, removed) =
                (std::mem::transmute::<Change, Handler>(added), std::mem::transmute::<Change, Handler>(removed));
            api.connect_with(playbin, c"deep-element-added", added, &state)
                && api.connect_with(playbin, c"deep-element-removed", removed, &state)
        };
        if connected { Ok(Self { state, _file: None }) } else { Err("this gstreamer cannot be guarded".into()) }
    }

    /// Whether what stopped the file is the size of its picture.
    pub(crate) fn is_too_large(&self) -> bool {
        self.state.refused.load(Ordering::SeqCst) == TOO_LARGE
    }

    /// Whether the demuxer has stopped and brought no track. `decodebin` throws away the error of one
    /// that fails while it is still being added, and then nothing ever comes.
    pub(crate) fn is_stuck(&self) -> bool {
        /// `GST_TASK_PAUSED`.
        const PAUSED: c_int = 2;
        let Ok(api) = api() else { return false };
        let input = self.state.input.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: a pad that is held on to.
        let is_paused = input.as_ref().is_some_and(|pad| unsafe { (api.task)(pad.0 as Object) } == PAUSED);
        is_paused && self.state.tally(|t| t.tracks.is_empty())
    }

    /// Why the file has to stop, if it has to.
    pub fn refusal(&self) -> Option<&'static str> {
        match self.state.refused.load(Ordering::SeqCst) {
            FOREIGN => Some("the file refers to the network or is of no kind that is played"),
            TOO_LARGE => Some("the picture is too large to play"),
            TOO_MANY => Some("the file holds too many tracks to play"),
            _ => None,
        }
    }
}

/// Buffers, buffer lists and events on their way down.
const DOWNSTREAM: c_uint = 0x70;
const BUFFER: c_uint = 0x10;
const LIST: c_uint = 0x20;
const EVENT: c_uint = 0x40;
/// `GST_EVENT_CAPS`, above the flags of an event's type.
const CAPS: c_uint = 50;
/// `G_CONNECT_AFTER`.
const AFTER: c_uint = 1;
/// `GstPadProbeReturn`.
const DROP: c_int = 0;
const OK: c_int = 1;
/// `GstAutoplugSelectResult`.
const TRY: c_int = 0;
const SKIP: c_int = 2;

/// What an element does, by the words of its class.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Demuxer,
    /// One that takes tags off, so what comes out is the file itself.
    Tags,
    Parser,
    Film,
    Sound,
    Fitting,
}

impl Api {
    /// What `factory` makes, or `None` where no local file is to have it. libav brings demuxers
    /// of its own, for all that GStreamer has none for. A sink is the system's choice.
    ///
    /// # Safety
    /// `factory` is a live element factory.
    unsafe fn kind(&self, factory: Object) -> Option<Kind> {
        // SAFETY: both strings are the factory's.
        let (plugin, class) =
            unsafe { (read((self.plugin)(factory)), read((self.metadata)(factory, c"klass".as_ptr()))) };
        let has = |word| class.contains(word);
        if READERS.contains(&plugin) || CARDS.contains(&plugin) {
            match () {
                () if has("Demuxer") => {
                    (plugin != "libav").then_some(if has("Metadata") { Kind::Tags } else { Kind::Demuxer })
                }
                () if has("Parser") => Some(Kind::Parser),
                () if has("Decoder") => Some(if has("Audio") { Kind::Sound } else { Kind::Film }),
                () if has("Encoder") || has("Source") => None,
                () => Some(Kind::Fitting),
            }
        } else {
            let is_fitting = FITTINGS.contains(&plugin) || has("Sink") && !has("Network");
            is_fitting.then_some(Kind::Fitting)
        }
    }

    /// Whether `caps` are of a picture past [`LARGEST`].
    ///
    /// # Safety
    /// `caps` are live and not empty.
    unsafe fn is_too_large(&self, caps: Object) -> bool {
        let (mut w, mut h) = (0, 0);
        // SAFETY: fills the two numbers where the caps have them.
        unsafe {
            let first = (self.structure)(caps, 0);
            (self.int)(first, c"width".as_ptr(), &mut w);
            (self.int)(first, c"height".as_ptr(), &mut h);
        }
        i64::from(w) * i64::from(h) > LARGEST
    }

    /// # Safety
    /// `caps` are live and not empty.
    unsafe fn format<'a>(&self, caps: Object) -> &'a str {
        unsafe { read((self.name)((self.structure)(caps, 0))) }
    }

    /// A reader for the stream `caps` describe.
    ///
    /// # Safety
    /// `caps` are live and not empty.
    unsafe fn reader(&self, caps: Object) -> Reader {
        // SAFETY: the structure and what is taken from it are the caps'.
        unsafe {
            let first = (self.structure)(caps, 0);
            let mut version = 0;
            (self.int)(first, c"mpegversion".as_ptr(), &mut version);
            let private = (self.value)(first, c"codec_data".as_ptr());
            let private = if private.is_null() { Vec::new() } else { self.bytes((self.boxed)(private)) };
            let mut divx = 0;
            (self.int)(first, c"divxversion".as_ptr(), &mut divx);
            Reader::new(
                // DivX 3 has no size in the stream, and no start codes that hold.
                if divx == 3 { "" } else { read((self.name)(first)) },
                version,
                read((self.string)(first, c"stream-format".as_ptr())),
                &private,
            )
        }
    }

    /// # Safety
    /// `buffer` is live or null.
    pub(crate) unsafe fn bytes(&self, buffer: Object) -> Vec<u8> {
        if buffer.is_null() {
            return Vec::new();
        }
        // SAFETY: fills as many bytes as there is room for.
        unsafe {
            let mut bytes = vec![0; (self.size)(buffer)];
            let length = (self.extract)(buffer, 0, bytes.as_mut_ptr(), bytes.len());
            bytes.truncate(length);
            bytes
        }
    }

    /// The caps a probe's event sets, or null for any other event.
    ///
    /// # Safety
    /// `info` is that of a probe on events.
    unsafe fn caps_set(&self, info: *mut c_void) -> Object {
        // SAFETY: an event starts as every small object of GStreamer's does, and then has its type.
        unsafe {
            let event = (self.event)(info);
            let mut caps = null_mut();
            if !event.is_null() && *event.byte_add(64).cast::<c_uint>() >> 8 == CAPS {
                (self.event_caps)(event, &mut caps);
            }
            caps
        }
    }

    /// Puts `bytes` behind those of the buffer a probe sees.
    ///
    /// # Safety
    /// `info` is that of a probe on a buffer, and no other reference to its data is used after.
    unsafe fn append(&self, info: *mut c_void, bytes: &[u8]) {
        /// `GstPadProbeInfo`, whose data a probe may replace.
        #[repr(C)]
        struct Info {
            what: c_uint,
            id: c_ulong,
            data: Object,
        }
        // SAFETY: the buffer and the new one are given away, and the joined one takes their place.
        unsafe {
            let more = (self.allocate)(null_mut(), bytes.len(), null_mut());
            if more.is_null() {
                return;
            }
            (self.fill)(more, 0, bytes.as_ptr(), bytes.len());
            let info = &mut *info.cast::<Info>();
            info.data = (self.append)((self.writable)(info.data), more);
        }
    }

    /// Has `probe` see what passes `pad`, with `data` for it alone.
    ///
    /// # Safety
    /// `pad` is live, and `probe` takes a `T`.
    unsafe fn watch<T>(&self, pad: Object, what: c_uint, probe: Probe, data: T) {
        // SAFETY: the box is let go of with the probe.
        unsafe { (self.probe)(pad, what, probe, Box::into_raw(Box::new(data)).cast(), Some(let_go::<T>)) };
    }
}

/// # Safety
/// `data` is what [`Api::watch`] was given, let go of once.
unsafe extern "C" fn let_go<T>(data: *mut c_void) {
    drop(unsafe { Box::from_raw(data.cast::<T>()) });
}

/// # Safety
/// `element` is live.
unsafe fn has_signal(api: &Api, element: Object, signal: &CStr) -> bool {
    // SAFETY: an object starts with its class, which starts with its type.
    unsafe { (api.lookup)(signal.as_ptr(), **element.cast::<*const usize>()) != 0 }
}

unsafe extern "C" fn added(_: Object, _: Object, element: Object, state: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: a live element, on the thread that adds it, before it has run; `state` is the
    // reference this handler was connected with, and each handler and probe gets one of its own.
    unsafe {
        let factory = (api.factory)(element);
        if factory.is_null() {
            return;
        }
        Arc::increment_strong_count(state.cast_const().cast::<State>());
        let state = Arc::from_raw(state.cast_const().cast::<State>());
        let kind = api.kind(factory);
        let is_bin = has_signal(api, element, c"deep-element-added");
        match kind {
            None => state.refuse(FOREIGN),
            Some(kind) if !is_bin && !state.tally(|t| t.takes(kind)) => state.refuse(TOO_MANY),
            Some(_) => {}
        }
        if state.is_refused() {
            let pad = (api.pad)(element, c"sink".as_ptr());
            if !pad.is_null() {
                (api.probe)(pad, DOWNSTREAM, dropped, null_mut(), None);
                (api.unref)(pad);
            }
            if pad.is_null() || !is_bin && kind != Some(Kind::Fitting) {
                (api.lock)(element, 1);
            }
            return;
        }
        if has_signal(api, element, c"autoplug-select") {
            let select = std::mem::transmute::<Select, Handler>(select);
            api.connect_with(element, c"autoplug-select", select, &state);
        }
        if state.is_still && kind == Some(Kind::Film) {
            // A decoder that waits for no other thread holds the fewest pictures. A seek in an FLV
            // file may end between two key frames, where there is no whole picture yet.
            for (name, value) in [
                (c"max-threads", 1),
                (c"n-threads", 1),
                (c"threads", 1),
                (c"output-corrupt", 0),
                (c"discard-corrupted-frames", 1),
            ] {
                if !(api.has_property)(*element.cast::<*const c_void>(), name.as_ptr()).is_null() {
                    (api.set)(element, name.as_ptr(), value as c_int, null::<c_char>());
                }
            }
        }
        match kind {
            Some(Kind::Demuxer) => {
                let pad = (api.pad)(element, c"sink".as_ptr());
                let input = (!pad.is_null()).then_some(Input(pad as usize));
                *state.input.lock().unwrap_or_else(PoisonError::into_inner) = input;
                let (came, taken, gone) = (
                    std::mem::transmute::<PadAdded, Handler>(track_came),
                    std::mem::transmute::<PadAdded, Handler>(track_taken),
                    std::mem::transmute::<PadAdded, Handler>(track_gone),
                );
                api.connect_with(element, c"pad-added", came, &state);
                (api.connect)(element, c"pad-added".as_ptr(), taken, null_mut(), None, AFTER);
                api.connect_with(element, c"pad-removed", gone, &state);
            }
            Some(Kind::Film) => {
                let pad = (api.pad)(element, c"sink".as_ptr());
                if !pad.is_null() {
                    api.watch(
                        pad,
                        DOWNSTREAM,
                        measured,
                        Watch {
                            state: state.clone(),
                            reader: Mutex::default(),
                            is_libvpx: read((api.plugin)(factory)) == "vpx",
                        },
                    );
                    (api.unref)(pad);
                }
                let pad = (api.pad)(element, c"src".as_ptr());
                if !pad.is_null() {
                    api.watch(pad, EVENT, settled, state);
                    (api.unref)(pad);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "C" fn removed(_: Object, _: Object, element: Object, state: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: as in `added`.
    unsafe {
        let factory = (api.factory)(element);
        if factory.is_null() || has_signal(api, element, c"deep-element-added") {
            return;
        }
        if let Some(kind) = api.kind(factory) {
            (*state.cast_const().cast::<State>()).tally(|t| t.gives_back(kind));
        }
    }
}

impl Tally {
    /// Counts an element of `kind` in: whether there is room for it.
    fn takes(&mut self, kind: Kind) -> bool {
        self.elements += usize::from(kind != Kind::Fitting);
        self.demuxers += usize::from(matches!(kind, Kind::Demuxer | Kind::Tags));
        self.films += usize::from(kind == Kind::Film);
        self.elements <= ELEMENTS && self.demuxers <= NESTED && self.films <= 1
    }

    fn gives_back(&mut self, kind: Kind) {
        let less = |count: &mut usize, by: bool| *count = count.saturating_sub(usize::from(by));
        less(&mut self.elements, kind != Kind::Fitting);
        less(&mut self.demuxers, matches!(kind, Kind::Demuxer | Kind::Tags));
        less(&mut self.films, kind == Kind::Film);
    }
}

thread_local! {
    /// Whether the track a demuxer has just brought, on this thread, is one too many to decode.
    /// `decodebin` picks the reader of a track from the same signal, between [`track_came`] and
    /// [`track_taken`]. The thread goes on to other tracks and other files.
    static IS_SPARE: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C" fn track_came(_: Object, pad: Object, state: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: a live pad, whose caps are ours to let go of, and the handler's own reference.
    unsafe {
        let state = &*state.cast_const().cast::<State>();
        let caps = (api.caps)(pad);
        let mut track = Track::Other;
        if !caps.is_null() {
            track = match api.format(caps).split('/').next() {
                Some("video" | "image") => Track::Film,
                Some("audio") => Track::Sound,
                _ => Track::Other,
            };
            if api.is_too_large(caps) {
                state.refuse(TOO_LARGE);
            }
            (api.unref_small)(caps);
        }
        let (all, alike) = state.tally(|t| {
            t.tracks.push((pad as usize, track));
            (t.tracks.len(), t.tracks.iter().filter(|(_, other)| *other == track).count())
        });
        // One that comes on the way takes over from the first, which has the only decoder.
        let takes_over = alike > 1 && state.is_shown.load(Ordering::SeqCst);
        if all > STREAMS || track == Track::Film && (alike > FILMS || takes_over) {
            state.refuse(TOO_MANY);
        }
        IS_SPARE.set(match track {
            Track::Film => alike > 1,
            Track::Sound => alike > SOUNDS,
            Track::Other => false,
        });
        Arc::increment_strong_count(state);
        api.watch(pad, EVENT, settled, Arc::from_raw(state));
    }
}

unsafe extern "C" fn track_taken(_: Object, _: Object, _: *mut c_void) {
    IS_SPARE.set(false);
}

unsafe extern "C" fn track_gone(_: Object, pad: Object, state: *mut c_void) {
    // SAFETY: the handler's own reference.
    let state = unsafe { &*state.cast_const().cast::<State>() };
    state.tally(|t| t.tracks.retain(|(track, _)| *track != pad as usize));
}

/// Whether `decodebin` may give `factory` a stream of `caps`.
unsafe extern "C" fn select(_: Object, _: Object, caps: Object, factory: Object, state: *mut c_void) -> c_int {
    let Ok(api) = api() else { return SKIP };
    // SAFETY: the signal's arguments are live for the call, and the caps are those of a stream,
    // so they have a first structure.
    unsafe {
        let state = &*state.cast_const().cast::<State>();
        if state.is_refused() || IS_SPARE.get() {
            return SKIP;
        }
        let format = api.format(caps);
        let kind = api.kind(factory).filter(|kind| *kind != Kind::Fitting);
        if state.is_still && (kind == Some(Kind::Sound) || CARDS.contains(&read((api.plugin)(factory)))) {
            return SKIP;
        }
        if let Some((_, factories)) = VOICES.iter().find(|(voice, _)| *voice == format) {
            let is_alone = state.tally(|t| t.tracks.is_empty());
            return if is_alone && factories.contains(&api.name_of(factory).as_str()) { TRY } else { SKIP };
        }
        if api.is_too_large(caps) {
            state.refuse(TOO_LARGE);
            return SKIP;
        }
        // The size in the caps is the container's word until a parser has read the stream's.
        let is_parsed = || {
            let mut parsed = 0;
            (api.boolean)((api.structure)(caps, 0), c"parsed".as_ptr(), &mut parsed);
            parsed != 0 || !PARSED.contains(&format) || kind != Some(Kind::Film)
        };
        let fine = kind.is_some() && FORMATS.contains(&format) && is_parsed();
        if fine { TRY } else { SKIP }
    }
}

/// What passes the sink of a decoder of pictures.
struct Watch {
    state: Arc<State>,
    reader: Mutex<Option<Reader>>,
    is_libvpx: bool,
}

/// Reads each size a decoder is about to be given.
unsafe extern "C" fn measured(_: Object, info: *mut c_void, watch: *mut c_void) -> c_int {
    let Ok(api) = api() else { return DROP };
    // SAFETY: a probe's information starts with its type, and `watch` is the probe's own.
    unsafe {
        let watch = &*watch.cast_const().cast::<Watch>();
        let mut reader = watch.reader.lock().unwrap_or_else(PoisonError::into_inner);
        let what = *info.cast::<c_uint>();
        let mut largest = 0;
        if what & EVENT != 0 {
            let caps = api.caps_set(info);
            if !caps.is_null() {
                let mut new = api.reader(caps);
                largest = if api.is_too_large(caps) { ANY_SIZE } else { new.largest(&[]) };
                // Only a file that is a bare stream of AV1 comes in the layout without lengths.
                if api.format(caps) == "video/x-av1" {
                    let layout = read((api.string)((api.structure)(caps, 0), c"stream-format".as_ptr()));
                    if !matches!(layout, "" | "obu-stream") {
                        watch.state.refuse(FOREIGN);
                    }
                }
                *reader = Some(new);
            }
        } else {
            watch.state.is_shown.store(true, Ordering::SeqCst);
            let mut read = |buffer| {
                let bytes = api.bytes(buffer);
                // Of a format nothing told of.
                let Some(reader) = reader.as_mut() else {
                    largest = ANY_SIZE;
                    return None;
                };
                largest = largest.max(reader.largest(&bytes));
                reader.index(&bytes).filter(|_| watch.is_libvpx)
            };
            if what & BUFFER != 0 {
                if let Some(index) = read((api.buffer)(info)) {
                    api.append(info, &index);
                }
            } else if what & LIST != 0 {
                let list = (api.list)(info);
                for i in 0..if list.is_null() { 0 } else { (api.list_length)(list) } {
                    if read((api.list_get)(list, i)).is_some() {
                        watch.state.refuse(FOREIGN);
                    }
                }
            }
        }
        if largest > LARGEST {
            watch.state.refuse(TOO_LARGE);
        }
        if watch.state.is_refused() { DROP } else { OK }
    }
}

/// Holds back a picture whose size a demuxer or decoder has settled on, if it is too large.
unsafe extern "C" fn settled(_: Object, info: *mut c_void, state: *mut c_void) -> c_int {
    let Ok(api) = api() else { return DROP };
    // SAFETY: as in `measured`.
    unsafe {
        let state = &*state.cast_const().cast::<Arc<State>>();
        let caps = api.caps_set(info);
        if !caps.is_null() && api.is_too_large(caps) {
            state.refuse(TOO_LARGE);
        }
        if state.is_refused() { DROP } else { OK }
    }
}

unsafe extern "C" fn dropped(_: Object, _: *mut c_void, _: *mut c_void) -> c_int {
    DROP
}
