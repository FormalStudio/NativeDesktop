//! What a guarded `playbin` plays and what it leaves alone, by the plugins it runs and the memory
//! it takes. The films and songs are made here, by the encoders GStreamer has.
#![cfg(target_os = "linux")]

use std::collections::BTreeSet;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

use libloading::Library;
use nd_media::Guard;

type Object = *mut c_void;

struct Gst {
    gst: Library,
    gobject: Library,
}

/// `None` where there is no GStreamer.
fn gst() -> Option<&'static Gst> {
    static GST: OnceLock<Option<Gst>> = OnceLock::new();
    let load = || unsafe {
        let gst = Library::new("libgstreamer-1.0.so.0").ok()?;
        let gobject = Library::new("libgobject-2.0.so.0").ok()?;
        let init: extern "C" fn(*mut c_int, *mut c_void) = *gst.get(b"gst_init").ok()?;
        init(null_mut(), null_mut());
        Some(Gst { gst, gobject })
    };
    GST.get_or_init(load).as_ref()
}

const PAUSED: c_int = 3;
const PLAYING: c_int = 4;
const EOS: c_uint = 1;
const ERROR: c_uint = 2;
const ASYNC_DONE: c_uint = 1 << 21;

impl Gst {
    /// Runs `pipeline` until it ends in one of `wanted`: whether that came, and not an error.
    fn runs(&self, pipeline: Object, state: c_int, wanted: c_uint, seen: impl Fn() -> bool) -> bool {
        // SAFETY: the C types of the functions, called with a live pipeline.
        unsafe {
            let set: extern "C" fn(Object, c_int) -> c_int = *self.gst.get(b"gst_element_set_state").unwrap();
            let bus: extern "C" fn(Object) -> Object = *self.gst.get(b"gst_element_get_bus").unwrap();
            let pop: extern "C" fn(Object, u64, c_uint) -> Object =
                *self.gst.get(b"gst_bus_timed_pop_filtered").unwrap();
            set(pipeline, state);
            let bus = bus(pipeline);
            for _ in 0..200 {
                // The others are thrown away, so both are asked for at once.
                let message = pop(bus, 100_000_000, wanted | ERROR);
                if seen() || !message.is_null() {
                    set(pipeline, 1);
                    // A message starts as every small object of GStreamer's does, and then has its type.
                    return !seen() && *message.byte_add(64).cast::<c_uint>() != ERROR;
                }
            }
            set(pipeline, 1);
            false
        }
    }

    /// Writes a file with `description`, a pipeline without its last element. `false` where an
    /// encoder is missing.
    fn makes(&self, description: &str, to: &Path) -> bool {
        let line = CString::new(format!("{description} ! filesink location={}", to.display())).unwrap();
        // SAFETY: as above.
        let pipeline = unsafe {
            let parse: extern "C" fn(*const c_char, *mut Object) -> Object =
                *self.gst.get(b"gst_parse_launch").unwrap();
            let mut error = null_mut();
            let pipeline = parse(line.as_ptr(), &mut error);
            if error.is_null() { pipeline } else { null_mut() }
        };
        !pipeline.is_null() && self.runs(pipeline, PLAYING, EOS, || false)
    }

    /// Plays `file` with a guard: whether its first picture or sound came, why it was refused, and
    /// the plugins that read it.
    fn plays(&self, file: &Path, state: c_int) -> (bool, Option<&'static str>, BTreeSet<String>) {
        type Handler = extern "C" fn(Object, Object, *mut c_void);
        // SAFETY: as above, and `USED` outlives the pipeline.
        unsafe {
            let make: extern "C" fn(*const c_char, *const c_char) -> Object =
                *self.gst.get(b"gst_element_factory_make").unwrap();
            let set: unsafe extern "C" fn(Object, *const c_char, ...) = *self.gobject.get(b"g_object_set").unwrap();
            let connect: extern "C" fn(Object, *const c_char, Handler, *mut c_void, Object, c_uint) -> c_ulong =
                *self.gobject.get(b"g_signal_connect_data").unwrap();
            let playbin = make(c"playbin".as_ptr(), std::ptr::null());
            assert!(!playbin.is_null());
            USED.lock().unwrap().clear();
            let guard = Guard::new(playbin).unwrap();
            connect(playbin, c"element-setup".as_ptr(), used, null_mut(), null_mut(), 0);
            let uri = CString::new(format!("file://{}", file.display())).unwrap();
            let end = std::ptr::null::<c_char>();
            for sink in [c"video-sink", c"audio-sink"] {
                set(playbin, sink.as_ptr(), make(c"fakesink".as_ptr(), std::ptr::null()), end);
            }
            set(playbin, c"uri".as_ptr(), uri.as_ptr(), end);
            let wanted = if state == PAUSED { ASYNC_DONE } else { EOS };
            let came = self.runs(playbin, state, wanted, || guard.refusal().is_some());
            (came, guard.refusal(), USED.lock().unwrap().clone())
        }
    }
}

static USED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

extern "C" fn used(_: Object, element: Object, _: *mut c_void) {
    let Some(g) = gst() else { return };
    // SAFETY: a live element, whose factory and strings are its own.
    unsafe {
        let factory: extern "C" fn(Object) -> Object = *g.gst.get(b"gst_element_get_factory").unwrap();
        let plugin: extern "C" fn(Object) -> *const c_char = *g.gst.get(b"gst_plugin_feature_get_plugin_name").unwrap();
        let class: extern "C" fn(Object, *const c_char) -> *const c_char =
            *g.gst.get(b"gst_element_factory_get_metadata").unwrap();
        let factory = factory(element);
        if factory.is_null() {
            return;
        }
        let class = CStr::from_ptr(class(factory, c"klass".as_ptr())).to_string_lossy();
        if ["Demuxer", "Decoder", "Parser"].iter().any(|word| class.contains(word)) {
            USED.lock().unwrap().insert(CStr::from_ptr(plugin(factory)).to_string_lossy().into_owned());
        }
    }
}

/// The most memory this process has held, in megabytes.
fn peak() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches(" kB").parse::<usize>().unwrap() >> 10
}

/// Says in the JPEG `nth` of `film` that it is `side` pixels wide and high.
fn claims(film: &[u8], nth: usize, side: u16) -> Vec<u8> {
    let mut film = film.to_vec();
    let starts = film.windows(3).enumerate().filter(|(_, b)| *b == [0xff, 0xd8, 0xff]).map(|(i, _)| i);
    let start = starts.collect::<Vec<_>>()[nth];
    let frame = start + film[start..].windows(4).position(|b| b == [0xff, 0xc0, 0, 0x11]).unwrap();
    film[frame + 5..frame + 9].copy_from_slice(&[side.to_be_bytes(), side.to_be_bytes()].concat());
    film
}

/// One test, for the memory to be of what it plays.
#[test]
fn common_films_and_songs_play_and_nothing_else_is_decoded() {
    let Some(g) = gst() else {
        eprintln!("no GStreamer here");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);

    const TAG: &[u8] = b"ID3\x04\0\0\0\0\0\0";
    let mut scream = [&b"IMPMsong"[..], &[0; 184]].concat();
    scream[0x28..0x2c].copy_from_slice(&[0x14, 2, 0, 2]);
    let songs: [(&str, &[u8], usize); 6] = [
        (
            "drawing",
            b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\"/>",
            4096,
        ),
        ("notes", b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x04\0\xff\x2f\0", 64),
        ("module", &scream, 4096),
        ("game", b"NESM\x1a\x01\x01\x01\0\x80\0\x80\0\x80", 4096),
        ("scene", b"v/1\x01\x02\0\0\0", 4096),
        ("picture", b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x09\0\0\0\x09\x08\x02\0\0\0", 4096),
    ];
    for (name, start, length) in songs {
        for tag in [TAG, b""] {
            let mut song = [tag, start].concat();
            song.resize(song.len().max(length), 0);
            std::fs::write(at("a.mp3"), song).unwrap();
            let (came, _, used) = g.plays(&at("a.mp3"), PAUSED);
            let known = ["playback", "id3demux", "audioparsers", "mpg123", "libav"];
            assert!(!came && used.iter().all(|p| known.contains(&p.as_str())), "{name}: {came} {used:?}");
        }
    }

    let film = "videotestsrc num-buffers=8 ! video/x-raw,width=64,height=64,framerate=8/1 ! videoconvert";
    if g.makes(&format!("{film} ! jpegenc ! avimux"), &at("small.avi")) {
        assert!(g.plays(&at("small.avi"), PLAYING).0);
        let small = std::fs::read(at("small.avi")).unwrap();
        let before = peak();
        std::fs::write(at("large.avi"), claims(&small, 0, 20_000)).unwrap();
        assert!(!g.plays(&at("large.avi"), PAUSED).0);
        std::fs::write(at("grows.avi"), claims(&small, 5, 20_000)).unwrap();
        let (came, why, _) = g.plays(&at("grows.avi"), PLAYING);
        assert!(!came && why.is_some_and(|why| why.contains("large")), "{came} {why:?}");
        assert!(peak() < before + 100, "{} MB, {before} before", peak());
    }

    if g.makes(&format!("{film} ! vp8enc keyframe-max-dist=2 ! webmmux"), &at("small.webm")) {
        let mut film = std::fs::read(at("small.webm")).unwrap();
        let sizes = film.windows(7).enumerate().filter(|(_, b)| *b == [0x9d, 1, 0x2a, 64, 0, 64, 0]);
        let last = sizes.map(|(i, _)| i).max().unwrap();
        film[last + 3..last + 7].copy_from_slice(&[0xff, 0x3f, 0xff, 0x3f]);
        let before = peak();
        std::fs::write(at("grows.webm"), film).unwrap();
        let (came, why, _) = g.plays(&at("grows.webm"), PLAYING);
        assert!(!came && why.is_some_and(|why| why.contains("large")), "{came} {why:?}");
        assert!(peak() < before + 100, "{} MB, {before} before", peak());
    }

    let sound = "audiotestsrc num-buffers=40 ! audioconvert ! audioresample";
    let mut played = Vec::new();
    for (name, description) in [
        ("h264.mp4", format!("{film} ! openh264enc ! h264parse ! mp4mux")),
        ("h265.mov", format!("{film} ! x265enc ! h265parse ! qtmux")),
        ("mpeg4.avi", format!("{film} ! avenc_mpeg4 ! avimux")),
        ("vp8.webm", format!("{film} ! vp8enc ! webmmux")),
        ("vp9.mkv", format!("{film} ! vp9enc ! matroskamux")),
        ("av1.webm", format!("{film} ! av1enc cpu-used=8 ! av1parse ! webmmux")),
        ("a.mp3", format!("{sound} ! lamemp3enc ! id3v2mux")),
        ("a.aac", format!("{sound} ! avenc_aac ! aacparse ! audio/mpeg,stream-format=adts")),
        ("a.m4a", format!("{sound} ! avenc_aac ! aacparse ! mp4mux")),
        ("a.flac", format!("{sound} ! flacenc")),
        ("a.opus", format!("{sound} ! opusenc ! oggmux")),
        ("a.ogg", format!("{sound} ! vorbisenc ! oggmux")),
        ("a.wav", format!("{sound} ! wavenc")),
    ] {
        if !g.makes(&description, &at(name)) {
            eprintln!("{name}: not made here");
            continue;
        }
        let (came, why, used) = g.plays(&at(name), PAUSED);
        assert!(came && why.is_none(), "{name}: {why:?} {used:?}");
        played.push(name);
    }
    // GStreamer's own writer of AIFF leaves its length out.
    let head = b"FORM\0\0\x20\x2eAIFFCOMM\0\0\0\x12\0\x01\0\0\x10\0\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0SSND\0\0\x20\x08\0\0\0\0\0\0\0\0";
    std::fs::write(at("a.aiff"), [&head[..], &[0; 0x2000]].concat()).unwrap();
    assert!(g.plays(&at("a.aiff"), PAUSED).0);
    eprintln!("played {played:?}");
}
