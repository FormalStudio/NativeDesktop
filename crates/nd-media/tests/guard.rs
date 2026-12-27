//! What a guarded `playbin` plays and what it leaves alone, by the plugins it runs and the memory
//! it takes. The films and songs are made here, by the encoders GStreamer has.
#![cfg(target_os = "linux")]

use std::collections::BTreeSet;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use libloading::Library;
use nd_media::{Cut, Guard};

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

    /// Whether a guard hands `file` to a player, which is not run.
    fn opens(&self, file: &Path) -> bool {
        // SAFETY: as above.
        unsafe {
            let make: extern "C" fn(*const c_char, *const c_char) -> Object =
                *self.gst.get(b"gst_element_factory_make").unwrap();
            let unref: extern "C" fn(Object) = *self.gst.get(b"gst_object_unref").unwrap();
            let playbin = make(c"playbin".as_ptr(), std::ptr::null());
            let is_open = Guard::open(playbin, file).is_ok();
            unref(playbin);
            is_open
        }
    }

    /// Whether `file` plays to its end, and once more after it is told to start over there.
    fn plays_twice(&self, file: &Path) -> bool {
        const TIME: c_int = 3;
        const FLUSH: c_int = 1;
        // SAFETY: as above.
        unsafe {
            let make: extern "C" fn(*const c_char, *const c_char) -> Object =
                *self.gst.get(b"gst_element_factory_make").unwrap();
            let set: unsafe extern "C" fn(Object, *const c_char, ...) = *self.gobject.get(b"g_object_set").unwrap();
            let state: extern "C" fn(Object, c_int) -> c_int = *self.gst.get(b"gst_element_set_state").unwrap();
            let bus: extern "C" fn(Object) -> Object = *self.gst.get(b"gst_element_get_bus").unwrap();
            let pop: extern "C" fn(Object, u64, c_uint) -> Object =
                *self.gst.get(b"gst_bus_timed_pop_filtered").unwrap();
            let seek: extern "C" fn(Object, c_int, c_int, i64) -> c_int =
                *self.gst.get(b"gst_element_seek_simple").unwrap();
            let playbin = make(c"playbin".as_ptr(), std::ptr::null());
            let _guard = Guard::open(playbin, file).unwrap();
            for sink in [c"video-sink", c"audio-sink"] {
                let fake = make(c"fakesink".as_ptr(), std::ptr::null());
                set(playbin, sink.as_ptr(), fake, std::ptr::null::<c_char>());
            }
            let bus = bus(playbin);
            let ends = || {
                let message = pop(bus, 20_000_000_000, EOS | ERROR);
                !message.is_null() && *message.byte_add(64).cast::<c_uint>() == EOS
            };
            state(playbin, PLAYING);
            let is_twice = ends() && seek(playbin, TIME, FLUSH, 0) != 0 && ends();
            state(playbin, 1);
            is_twice
        }
    }

    /// Plays `file` with a guard: whether its first picture or sound came, why it was refused, and
    /// the plugins that read it.
    fn plays(&self, file: &Path, state: c_int) -> (bool, Option<String>, BTreeSet<String>) {
        self.plays_through(file, state, None)
    }

    /// With `filter`, an element of the app's that the sound goes through.
    fn plays_through(
        &self,
        file: &Path,
        state: c_int,
        filter: Option<&CStr>,
    ) -> (bool, Option<String>, BTreeSet<String>) {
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
            FILMS.store(0, Ordering::SeqCst);
            SOUNDS.store(0, Ordering::SeqCst);
            let guard = match Guard::open(playbin, file) {
                Ok(guard) => guard,
                Err(why) => return (false, Some(why), BTreeSet::new()),
            };
            connect(playbin, c"element-setup".as_ptr(), used, null_mut(), null_mut(), 0);
            let end = std::ptr::null::<c_char>();
            for sink in [c"video-sink", c"audio-sink"] {
                set(playbin, sink.as_ptr(), make(c"fakesink".as_ptr(), std::ptr::null()), end);
            }
            if let Some(filter) = filter {
                set(playbin, c"audio-filter".as_ptr(), make(filter.as_ptr(), std::ptr::null()), end);
            }
            let wanted = if state == PAUSED { ASYNC_DONE } else { EOS };
            let came = self.runs(playbin, state, wanted, || guard.refusal().is_some());
            (came, guard.refusal().map(str::to_owned), USED.lock().unwrap().clone())
        }
    }
}

static USED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Decoders of pictures and of sound that came in.
static FILMS: AtomicUsize = AtomicUsize::new(0);
static SOUNDS: AtomicUsize = AtomicUsize::new(0);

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
        let plugin = CStr::from_ptr(plugin(factory)).to_string_lossy().into_owned();
        if class.contains("Codec/Decoder") {
            let count = if class.contains("Audio") { &SOUNDS } else { &FILMS };
            count.fetch_add(1, Ordering::SeqCst);
        }
        if ["Demuxer", "Decoder", "Parser", "Subtitle"].iter().any(|word| class.contains(word)) {
            USED.lock().unwrap().insert(plugin);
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

    // First, while little has been taken for anything else.
    long_lists_take_little(g, dir.path());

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
        assert!(!came && why.as_ref().is_some_and(|why| why.contains("large")), "{came} {why:?}");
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
        assert!(!came && why.as_ref().is_some_and(|why| why.contains("large")), "{came} {why:?}");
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
        // The same as far as the file goes now, and nothing of one that was let through when it was short.
        let file = std::fs::File::open(at(name)).unwrap();
        let whole = Cut::new(&file, file.metadata().unwrap().len()).unwrap();
        let (came, why, used) = g.plays(whole.path(), PAUSED);
        assert!(came && why.is_none(), "{name}, cut at its end: {why:?} {used:?}");
        assert!(g.plays_twice(whole.path()), "{name}, cut at its end: not once more");
        if ["vp8.webm", "a.ogg"].contains(&name) {
            let short = Cut::new(&file, 64).unwrap();
            assert!(!g.plays(short.path(), PLAYING).0, "{name}: played past its cut");
        }
        played.push(name);
    }
    // GStreamer's own writer of AIFF leaves its length out.
    let head = b"FORM\0\0\x20\x2eAIFFCOMM\0\0\0\x12\0\x01\0\0\x10\0\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0SSND\0\0\x20\x08\0\0\0\0\0\0\0\0";
    std::fs::write(at("a.aiff"), [&head[..], &[0; 0x2000]].concat()).unwrap();
    // Its reader of AIFF hangs now and then on its own, so what comes is not asked for.
    let (_, why, used) = g.plays(&at("a.aiff"), PAUSED);
    assert!(why.is_none() && used.contains("aiff"), "{why:?} {used:?}");
    eprintln!("played {played:?}");

    tracks_are_counted(g, dir.path());
    size_headers_are_read(g, dir.path());

    voices_play(g, dir.path());

    // Its subtitles would be drawn by a plugin that `playbin` picks past `autoplug-select`.
    let ass = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ass.mkv");
    let (came, why, used) = g.plays(Path::new(ass), PLAYING);
    assert!(came && why.is_none() && !used.contains("assrender"), "{why:?} {used:?}");

    // One off the list that came some other way.
    let (_, why, _) = g.plays_through(&at("a.wav"), PAUSED, Some(c"audioecho"));
    assert!(why.is_some());
}

/// A chunk of a CAF file that says it is `said` bytes long.
fn chunk(kind: &[u8; 4], said: i64, body: &[u8]) -> Vec<u8> {
    [&kind[..], &said.to_be_bytes(), body].concat()
}

/// What a CAF file starts with, for sound of `kind`: its rate, and the numbers behind the kind.
fn caf(rate: f64, kind: &[u8; 4], numbers: [u32; 5]) -> Vec<u8> {
    let desc = [&rate.to_be_bytes()[..], kind, &numbers.map(u32::to_be_bytes).concat()].concat();
    [&b"caff\0\x01\0\0"[..], &chunk(b"desc", 32, &desc)].concat()
}

/// A CAF lists each packet, and here no two in a row are alike. The app's own process reads it.
fn long_lists_take_little(g: &Gst, dir: &Path) {
    let file = dir.join("long.caf");
    for (count, most, is_fine) in [(4usize << 20, 40, false), (1 << 20, 130, true)] {
        let counts = [&(count as i64).to_be_bytes()[..], &[0; 16]].concat();
        let list = [counts, [1, 1, 1, 2].repeat(count / 2)].concat();
        let sound = [vec![0; 4], vec![0xf8; count]].concat();
        let parts = [
            caf(48_000., b"opus", [0, 0, 0, 1, 0]),
            chunk(b"pakt", list.len() as i64, &list),
            chunk(b"data", sound.len() as i64, &sound),
        ];
        std::fs::write(&file, parts.concat()).unwrap();
        drop((list, sound, parts));
        // Has the kernel count the most from here on.
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = peak();
        assert_eq!(g.opens(&file), is_fine, "{count}");
        assert!(peak() < before + most, "{count}: {} MB, {before} before", peak());
    }
}

fn voices_play(g: &Gst, dir: &Path) {
    let at = |name: &str| dir.join(name);
    let sound = "audiotestsrc num-buffers=80 ! audioconvert ! audioresample";
    for (name, description) in [
        ("s16be.caf", format!("{sound} ! audio/x-raw,rate=44100,channels=2,format=S16BE ! avmux_caf")),
        ("nb.amr", format!("{sound} ! audio/x-raw,rate=8000,channels=1 ! amrnbenc")),
    ] {
        if !g.makes(&description, &at(name)) {
            eprintln!("{name}: not made here");
            continue;
        }
        if name == "nb.amr" {
            let frames = std::fs::read(at(name)).unwrap();
            std::fs::write(at(name), [b"#!AMR\n", &frames[..]].concat()).unwrap();
        }
        let (came, why, used) = g.plays(&at(name), PLAYING);
        assert!(came && why.is_none(), "{name}: {why:?} {used:?}");
        assert_eq!((FILMS.load(Ordering::SeqCst), SOUNDS.load(Ordering::SeqCst) <= 1), (0, true), "{name}");
        eprintln!("played {name} with {used:?}");
    }
    // Frames of the lowest rate, 17 bytes behind the one that says so.
    let frame = [&[0x04][..], &[0; 17]].concat();
    std::fs::write(at("wb.amr"), [b"#!AMR-WB\n", &frame.repeat(100)[..]].concat()).unwrap();
    let (came, why, used) = g.plays(&at("wb.amr"), PLAYING);
    assert!(came && why.is_none(), "AMR-WB: {why:?} {used:?}");

    // Silence, a packet of 20 ms each in Opus and of 1024 samples in AAC, and the lengths of them.
    let packed = |rate: f64, kind: &[u8; 4], channels: u32, samples: u32, packet: &[u8]| {
        let sizes = [packet.len() as u8].repeat(100);
        let counts = [&100i64.to_be_bytes()[..], &(100 * i64::from(samples)).to_be_bytes(), &[0; 8]].concat();
        let sound = [&[0; 4][..], &packet.repeat(100)].concat();
        [
            caf(rate, kind, [0, 0, samples, channels, 0]),
            chunk(b"pakt", 24 + sizes.len() as i64, &[counts, sizes].concat()),
            chunk(b"data", sound.len() as i64, &sound),
        ]
        .concat()
    };
    let plainly = |flags: u32, bits: u32| {
        let sound = [0; 4 + 48_000];
        [caf(48_000., b"lpcm", [flags, bits / 4, 1, 2, bits]), chunk(b"data", sound.len() as i64, &sound)].concat()
    };
    for (name, file) in [
        ("Opus", packed(48_000., b"opus", 1, 960, &[0xf8, 0xff, 0xfe])),
        ("AAC", packed(44_100., b"aac ", 2, 1024, &[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c])),
        ("s16le", plainly(2, 16)),
        ("s24le", plainly(2, 24)),
        ("s32le", plainly(2, 32)),
        ("f32le", plainly(3, 32)),
        ("s24be", plainly(0, 24)),
        ("f64be", plainly(1, 64)),
    ] {
        std::fs::write(at("made.caf"), file).unwrap();
        let (came, why, used) = g.plays(&at("made.caf"), PLAYING);
        assert!(came && why.is_none() && FILMS.load(Ordering::SeqCst) == 0, "{name}: {why:?} {used:?}");
    }

    let silence = [0; 40_000];
    let data = |said: i64| chunk(b"data", said, &[&[0; 4][..], &silence].concat());
    let plain = [2, 2, 1, 1, 16];
    let told = silence.len() as i64 + 4;
    for (name, file, is_fine) in [
        ("as it is", [caf(8000., b"lpcm", plain), data(told)].concat(), true),
        ("while it is made", [caf(8000., b"lpcm", plain), data(-1)].concat(), true),
        ("cut off", [caf(8000., b"lpcm", plain), data(i64::MAX)].concat(), true),
        ("a length below zero", [caf(8000., b"lpcm", plain), data(-2)].concat(), false),
        (
            "a chunk past the end",
            [caf(8000., b"lpcm", plain), chunk(b"free", i64::MAX, &[]), data(told)].concat(),
            false,
        ),
        ("no sound in it", caf(8000., b"lpcm", plain), false),
        ("65535 channels", [caf(8000., b"lpcm", [2, 131_070, 1, 65_535, 16]), data(told)].concat(), false),
        ("channels past counting", [caf(8000., b"lpcm", [2, 0, 1, u32::MAX, 16]), data(told)].concat(), false),
        ("bits past counting", [caf(8000., b"lpcm", [2, 2, 1, 8, 0x2000_0000]), data(told)].concat(), false),
        ("a rate past any", [caf(1e300, b"lpcm", plain), data(told)].concat(), false),
        ("a rate that is none", [caf(f64::NAN, b"lpcm", plain), data(told)].concat(), false),
        ("2 GHz", [caf(2e9, b"lpcm", plain), data(told)].concat(), false),
        (
            "more packets than there are",
            [
                caf(48_000., b"opus", [0, 0, 960, 1, 0]),
                chunk(b"pakt", 24, &[&i64::MAX.to_be_bytes()[..], &[0; 16]].concat()),
                data(told),
            ]
            .concat(),
            false,
        ),
        (
            "packets past the sound",
            [
                caf(48_000., b"opus", [0, 0, 960, 1, 0]),
                chunk(b"pakt", 32, &[&2i64.to_be_bytes()[..], &[0; 16], &[0x8f, 0xff, 0xff, 0x7f].repeat(2)].concat()),
                data(told),
            ]
            .concat(),
            false,
        ),
        ("one of ProRes", [caf(8000., b"apcn", plain), data(told)].concat(), false),
    ] {
        let before = peak();
        std::fs::write(at("odd.caf"), file).unwrap();
        let (came, why, used) = g.plays(&at("odd.caf"), PAUSED);
        assert_eq!((came, why.is_none()), (is_fine, is_fine), "{name}: {why:?} {used:?}");
        assert!(peak() < before + 50, "{name}: {} MB, {before} before", peak());
    }
}

fn tracks_are_counted(g: &Gst, dir: &Path) {
    let at = |name: &str| dir.join(name);
    // Some films, sounds and lines of text in one file.
    let many = |films: usize, sounds: usize, texts: usize| {
        let film = "videotestsrc num-buffers=4 ! video/x-raw,width=64,height=64,framerate=4/1 ! jpegenc ! m.";
        let sound = "audiotestsrc num-buffers=40 ! audioconvert ! vorbisenc ! m.";
        let text = "fakesrc num-buffers=4 sizetype=fixed sizemax=4 filltype=pattern format=time datarate=16 \
                    ! text/x-raw,format=utf8 ! m.";
        let tracks = [film].repeat(films).into_iter().chain([sound].repeat(sounds)).chain([text].repeat(texts));
        format!("{} matroskamux name=m", tracks.map(|t| format!("{t} ")).collect::<String>())
    };
    for (films, sounds, texts, is_fine) in
        [(1, 2, 0, true), (1, 20, 0, true), (2, 1, 0, true), (1, 1, 30, true), (8, 0, 0, false), (1, 0, 70, false)]
    {
        assert!(g.makes(&many(films, sounds, texts), &at("many.mkv")), "{films} {sounds} {texts}");
        let before = peak();
        let (came, why, used) = g.plays(&at("many.mkv"), PLAYING);
        let decoders = (FILMS.load(Ordering::SeqCst), SOUNDS.load(Ordering::SeqCst));
        assert_eq!(came, is_fine, "{films} {sounds} {texts}: {why:?} {decoders:?} {used:?}");
        assert!(is_fine || why.as_ref().is_some_and(|why| why.contains("many")), "{why:?}");
        assert!(decoders.0 <= 1 && decoders.1 <= 8, "{decoders:?}");
        assert!(peak() < before + 100, "{} MB, {before} before", peak());
    }

    // Long enough that its kind is still told behind the tags.
    let song = "audiotestsrc num-buffers=400 ! audioconvert ! audioresample ! lamemp3enc";
    if !g.makes(song, &at("song.mp3")) {
        eprintln!("no MP3 made here");
        return;
    }
    let song = std::fs::read(at("song.mp3")).unwrap();
    for (tags, is_fine) in [(2, true), (40, false), (3000, false)] {
        std::fs::write(at("tags.mp3"), [&b"ID3\x04\0\0\0\0\0\0".repeat(tags)[..], &song].concat()).unwrap();
        let (came, why, _) = g.plays(&at("tags.mp3"), PAUSED);
        assert!(came == is_fine && why.is_none() == is_fine, "{tags} tags: {came} {why:?}");
    }
}

/// A parameter set of H.264 for a picture `side` pixels wide and high.
fn parameters(side: u32) -> Vec<u8> {
    let mut bits = String::new();
    let golomb = |n: u32| format!("{:0width$b}", n + 1, width = 2 * (n + 1).ilog2() as usize + 1);
    for part in ["010000101100000000111100".into(), golomb(0), golomb(0), golomb(2), golomb(1), "0".into()] {
        bits += &part;
    }
    bits += &[golomb(side / 16 - 1), golomb(side / 16 - 1), "11001".into()].concat();
    let byte = |b: &[u8]| u8::from_str_radix(&format!("{:0<8}", std::str::from_utf8(b).unwrap()), 2).unwrap();
    [0, 0, 0, 1, 0x67].into_iter().chain(bits.as_bytes().chunks(8).map(byte)).collect()
}

fn size_headers_are_read(g: &Gst, dir: &Path) {
    let at = |name: &str| dir.join(name);
    let film = "videotestsrc num-buffers=8 ! video/x-raw,width=64,height=64,framerate=8/1 ! videoconvert";
    let bare = "h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au";
    if !g.makes(&format!("{film} ! openh264enc ! {bare}"), &at("small.h264")) {
        eprintln!("no H.264 made here");
        return;
    }
    let small = std::fs::read(at("small.h264")).unwrap();
    assert!(g.plays(&at("small.h264"), PLAYING).0);
    let start = small.windows(5).position(|b| b[..4] == [0, 0, 0, 1] && b[4] & 0x1f == 7).unwrap();
    let pictures = small.windows(5).enumerate().filter(|(_, b)| b[..4] == [0, 0, 0, 1] && matches!(b[4] & 0x1f, 1 | 5));
    let last = pictures.map(|(i, _)| i).max().unwrap();
    for (name, place) in [("in front of the small one", start), ("on its way", last)] {
        // The small one is the last the parser reads in both.
        let head = [&parameters(16128)[..], &small[start..]].concat();
        let film = if place == start { head } else { [&small[..last], &parameters(16128), &small[last..]].concat() };
        std::fs::write(at("two.h264"), film).unwrap();
        let before = peak();
        let (_, why, _) = g.plays(&at("two.h264"), PLAYING);
        assert!(why.as_ref().is_some_and(|why| why.contains("large")), "{name}: {why:?}");
        assert!(peak() < before + 100, "{} MB, {before} before", peak());
    }
}
