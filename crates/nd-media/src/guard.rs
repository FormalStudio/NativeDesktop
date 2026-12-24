use std::ffi::{CStr, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use libloading::Library;

type Object = *mut c_void;
type Handler = unsafe extern "C" fn();
type Setup = unsafe extern "C" fn(Object, Object, *mut c_void);
type Select = unsafe extern "C" fn(Object, Object, Object, Object, *mut c_void) -> c_int;
type Notify = unsafe extern "C" fn(*mut c_void, *mut c_void);
type LetGo = unsafe extern "C" fn(*mut c_void);
type Probe = unsafe extern "C" fn(Object, *mut c_void, *mut c_void) -> c_int;

struct Api {
    _libs: [Library; 2],
    lookup: unsafe extern "C" fn(*const c_char, usize) -> c_uint,
    connect: unsafe extern "C" fn(Object, *const c_char, Handler, *mut c_void, Option<Notify>, c_uint) -> c_ulong,
    factory: unsafe extern "C" fn(Object) -> Object,
    metadata: unsafe extern "C" fn(Object, *const c_char) -> *const c_char,
    plugin: unsafe extern "C" fn(Object) -> *const c_char,
    caps: unsafe extern "C" fn(Object) -> Object,
    structure: unsafe extern "C" fn(Object, c_uint) -> Object,
    name: unsafe extern "C" fn(Object) -> *const c_char,
    int: unsafe extern "C" fn(Object, *const c_char, *mut c_int) -> c_int,
    boolean: unsafe extern "C" fn(Object, *const c_char, *mut c_int) -> c_int,
    buffer: unsafe extern "C" fn(*mut c_void) -> Object,
    extract: unsafe extern "C" fn(Object, usize, *mut u8, usize) -> usize,
    unref_caps: unsafe extern "C" fn(Object),
    pad: unsafe extern "C" fn(Object, *const c_char) -> Object,
    probe: unsafe extern "C" fn(Object, c_uint, Probe, *mut c_void, Option<LetGo>) -> c_ulong,
    lock: unsafe extern "C" fn(Object, c_int) -> c_int,
    unref: unsafe extern "C" fn(Object),
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn load() -> Result<Api, String> {
    // SAFETY: neither library's initializer has preconditions, and each field has the C type of
    // the symbol it is loaded from.
    let load = || unsafe {
        let gst = Library::new("libgstreamer-1.0.so.0")?;
        let gobject = Library::new("libgobject-2.0.so.0")?;
        Ok(Api {
            lookup: *gobject.get(b"g_signal_lookup")?,
            connect: *gobject.get(b"g_signal_connect_data")?,
            factory: *gst.get(b"gst_element_get_factory")?,
            metadata: *gst.get(b"gst_element_factory_get_metadata")?,
            plugin: *gst.get(b"gst_plugin_feature_get_plugin_name")?,
            caps: *gst.get(b"gst_pad_get_current_caps")?,
            structure: *gst.get(b"gst_caps_get_structure")?,
            name: *gst.get(b"gst_structure_get_name")?,
            int: *gst.get(b"gst_structure_get_int")?,
            boolean: *gst.get(b"gst_structure_get_boolean")?,
            buffer: *gst.get(b"gst_pad_probe_info_get_buffer")?,
            extract: *gst.get(b"gst_buffer_extract")?,
            unref_caps: *gst.get(b"gst_mini_object_unref")?,
            pad: *gst.get(b"gst_element_get_static_pad")?,
            probe: *gst.get(b"gst_pad_add_probe")?,
            lock: *gst.get(b"gst_element_set_locked_state")?,
            unref: *gst.get(b"gst_object_unref")?,
            _libs: [gst, gobject],
        })
    };
    load().map_err(|e: libloading::Error| format!("gstreamer: {e}"))
}

/// What a file is played with: the plugins that split it up, parse it and decode it.
/// GStreamer has some four hundred of these elements and takes any whose format a file claims to
/// have, down to the players of game music and the readers of scenes and drawings.
const PLUGINS: [&str; 39] = [
    // The bins that put the others together.
    "playback",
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
    // The graphics card's.
    "va",
    "vaapi",
    "nvcodec",
    "video4linux2",
    "v4l2codecs",
    "vulkan",
    "msdk",
    "qsv",
    "amfcodec",
];

/// What those may be given, since one plugin reads many formats: libav has hundreds.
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

/// Those whose decoder makes room for the size the stream itself gives, and that have a parser to
/// read it first. H.264 and HEVC play without theirs too, which a desktop may lack.
const MEASURED: [&str; 3] = ["image/jpeg", "video/x-av1", "video/x-vp9"];

/// Pixels of a film's frame. A decoder makes room for what a file claims.
const LARGEST: i64 = 8192 * 4352;

/// Why a file is not played on.
const NETWORK: u8 = 1;
const TOO_LARGE: u8 = 2;

/// Keeps one `playbin` with a local file to common film and sound, and off the network. It plays
/// in the app's own process all the same.
pub struct Guard(Arc<AtomicU8>);

impl Guard {
    /// Watches every element `playbin` takes in. A demuxer, parser or decoder that is not among
    /// [`PLUGINS`] is passed over, and gets no data if it comes in some other way: one of HLS,
    /// DASH, Smooth Streaming or SDP would fetch what the file names. Other pipelines keep
    /// theirs.
    ///
    /// # Safety
    /// `playbin` is a live `playbin` element that has not left its first state.
    pub unsafe fn new(playbin: *mut c_void) -> Result<Self, String> {
        let api = api()?;
        let refused = Arc::new(AtomicU8::new(0));
        // SAFETY: the signal's own signature.
        let connected = unsafe {
            let setup = std::mem::transmute::<Setup, Handler>(setup);
            connect(api, playbin, c"element-setup", setup, &refused)
        };
        if connected { Ok(Self(refused)) } else { Err("this gstreamer cannot be guarded".into()) }
    }

    /// Why the file has to stop, if it has to.
    pub fn refusal(&self) -> Option<&'static str> {
        match self.0.load(Ordering::SeqCst) {
            NETWORK => Some("the file refers to the network or is of no kind that is played"),
            TOO_LARGE => Some("the picture is too large to play"),
            _ => None,
        }
    }
}

/// Connects `handler` with a reference to `refused`, which goes with it.
///
/// # Safety
/// `object` is live and `handler` has the signature of its `signal`, with the reference last.
unsafe fn connect(api: &Api, object: Object, signal: &CStr, handler: Handler, refused: &Arc<AtomicU8>) -> bool {
    let data = Arc::into_raw(refused.clone()).cast_mut().cast();
    // SAFETY: as above; `release` gives the reference back with the handler.
    unsafe { (api.connect)(object, signal.as_ptr(), handler, data, Some(release), 0) != 0 }
}

unsafe extern "C" fn release(data: *mut c_void, _: *mut c_void) {
    // SAFETY: the reference `connect` let go of, given back once.
    drop(unsafe { Arc::from_raw(data.cast_const().cast::<AtomicU8>()) });
}

/// Words of an element's class. `Editing` is a timeline that names its clips.
const READS: [&str; 6] = ["Demuxer", "Decoder", "Parser", "Adaptive", "Network", "Editing"];
/// Buffers, buffer lists and events on their way down.
const DOWNSTREAM: c_uint = 0x70;
/// Buffers and buffer lists.
const DATA: c_uint = 0x30;
/// `GstPadProbeReturn`.
const DROP: c_int = 0;
const OK: c_int = 1;
/// `GstAutoplugSelectResult`.
const TRY: c_int = 0;
const SKIP: c_int = 2;

/// # Safety
/// `text` is a string that outlives the call, or null.
unsafe fn read<'a>(text: *const c_char) -> &'a str {
    if text.is_null() { "" } else { unsafe { CStr::from_ptr(text) }.to_str().unwrap_or_default() }
}

impl Api {
    /// Whether `factory` is one of an allowed plugin. libav brings demuxers of its own, for all
    /// that GStreamer has none for.
    ///
    /// # Safety
    /// `factory` is a live element factory.
    unsafe fn is_allowed(&self, factory: Object) -> bool {
        // SAFETY: both strings are the factory's.
        let (plugin, class) = unsafe { (read((self.plugin)(factory)), self.class(factory)) };
        PLUGINS.contains(&plugin) && !(plugin == "libav" && class.contains("Demuxer"))
    }

    unsafe fn class<'a>(&self, factory: Object) -> &'a str {
        unsafe { read((self.metadata)(factory, c"klass".as_ptr())) }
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
}

impl Api {
    /// Whether `buffer` starts a VP8 picture past [`LARGEST`]. No parser reads the size of these.
    ///
    /// # Safety
    /// `buffer` is live or null.
    unsafe fn is_large_vp8(&self, buffer: Object) -> bool {
        let mut head = [0; 10];
        // SAFETY: fills the ten bytes, or fewer.
        if buffer.is_null() || unsafe { (self.extract)(buffer, 0, head.as_mut_ptr(), head.len()) } < head.len() {
            return false;
        }
        let side = |low: u8, high: u8| i64::from(u16::from_le_bytes([low, high]) & 0x3fff);
        head[0] & 1 == 0 && side(head[6], head[7]) * side(head[8], head[9]) > LARGEST
    }
}

unsafe extern "C" fn setup(_: Object, element: Object, refused: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: a live element, on the thread that adds it, before it has run; `refused` is the
    // reference this handler was connected with, and each probe on a pad gets one of its own.
    unsafe {
        let factory = (api.factory)(element);
        if factory.is_null() {
            return;
        }
        let class = api.class(factory);
        if !READS.iter().any(|word| class.contains(word)) {
            return;
        }
        Arc::increment_strong_count(refused.cast_const().cast::<AtomicU8>());
        let mine = Arc::from_raw(refused.cast_const().cast::<AtomicU8>());
        if !api.is_allowed(factory) {
            mine.store(NETWORK, Ordering::SeqCst);
            let pad = (api.pad)(element, c"sink".as_ptr());
            if pad.is_null() {
                (api.lock)(element, 1);
            } else {
                (api.probe)(pad, DOWNSTREAM, dropped, null_mut(), None);
                (api.unref)(pad);
            }
            return;
        }
        // An object starts with its class, which starts with its type.
        let kind = **element.cast::<*const usize>();
        if (api.lookup)(c"autoplug-select".as_ptr(), kind) != 0 {
            let select = std::mem::transmute::<Select, Handler>(select);
            connect(api, element, c"autoplug-select", select, &mine);
        } else if class.contains("Decoder") {
            let pad = (api.pad)(element, c"sink".as_ptr());
            if !pad.is_null() {
                (api.probe)(pad, DATA, measured, Arc::into_raw(mine).cast_mut().cast(), Some(let_go));
                (api.unref)(pad);
            }
        }
    }
}

/// Whether `element` may be given `factory` for a stream of `caps`.
unsafe extern "C" fn select(_: Object, _: Object, caps: Object, factory: Object, _: *mut c_void) -> c_int {
    let Ok(api) = api() else { return SKIP };
    // SAFETY: the signal's arguments are live for the call, and the caps are those of a stream,
    // so they have a first structure.
    unsafe {
        let format = read((api.name)((api.structure)(caps, 0)));
        // The size in the caps is the container's word until a parser has read the stream's.
        let is_read = || {
            let mut parsed = 0;
            (api.boolean)((api.structure)(caps, 0), c"parsed".as_ptr(), &mut parsed);
            parsed != 0 || !MEASURED.contains(&format) || !api.class(factory).contains("Decoder")
        };
        let fine = api.is_allowed(factory) && FORMATS.contains(&format) && !api.is_too_large(caps) && is_read();
        if fine { TRY } else { SKIP }
    }
}

/// A stream may grow after its decoder was picked.
unsafe extern "C" fn measured(pad: Object, info: *mut c_void, refused: *mut c_void) -> c_int {
    let Ok(api) = api() else { return DROP };
    // SAFETY: a live pad, whose caps are ours to let go of, and the probe's own reference.
    unsafe {
        let caps = (api.caps)(pad);
        if caps.is_null() {
            return OK;
        }
        let large = api.is_too_large(caps)
            || read((api.name)((api.structure)(caps, 0))) == "video/x-vp8" && api.is_large_vp8((api.buffer)(info));
        (api.unref_caps)(caps);
        if large {
            (*refused.cast_const().cast::<AtomicU8>()).store(TOO_LARGE, Ordering::SeqCst);
        }
        if large { DROP } else { OK }
    }
}

unsafe extern "C" fn let_go(data: *mut c_void) {
    // SAFETY: the reference the probe was given, given back once.
    drop(unsafe { Arc::from_raw(data.cast_const().cast::<AtomicU8>()) });
}

unsafe extern "C" fn dropped(_: Object, _: *mut c_void, _: *mut c_void) -> c_int {
    DROP
}
