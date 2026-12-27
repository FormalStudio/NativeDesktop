//! What a small file may cost: hostile pictures against the pipeline's bounds, with every byte
//! this process allocates counted.
#![cfg(not(target_arch = "wasm32"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use image::{ImageFormat, Rgba, RgbaImage};
use nd_components::media::pipeline::{PipelineConfig, decode};
use nd_components::*;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: hands every call to the system's allocator and only counts beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        PEAK.fetch_max(LIVE.fetch_add(layout.size(), SeqCst) + layout.size(), SeqCst);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), SeqCst);
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The tests take turns, for a count to be of one of them.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// What `f` returns and the most memory held during it, in megabytes.
fn cost<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    let out = f();
    (out, PEAK.load(SeqCst).saturating_sub(before) >> 20)
}

fn whole(bytes: Vec<u8>) -> DecodeRequest {
    DecodeRequest::at(ImageSource::bytes("a", bytes), 0., 0., 1., ImageFit::Contain)
}

fn boxed(bytes: Vec<u8>, side: f32) -> DecodeRequest {
    DecodeRequest::at(ImageSource::bytes("a", bytes), side, side, 1., ImageFit::Contain)
}

fn pipeline() -> ImagePipeline {
    ImagePipeline::new(PipelineConfig { disk_dir: None, workers: 2, ..PipelineConfig::default() })
}

fn load(p: &ImagePipeline, request: DecodeRequest) -> Result<Arc<Decoded>, String> {
    let (tx, rx) = mpsc::channel();
    p.load(request, move |r| {
        let _ = tx.send(r);
    });
    rx.recv_timeout(Duration::from_secs(60)).expect("the pipeline answers")
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    RgbaImage::from_pixel(w, h, Rgba([9, 9, 9, 255])).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
    out
}

/// A PNG that claims `w` by `h` pixels and holds none.
fn png_claiming(w: u32, h: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8], data: &[u8]| {
        let body = [name, data].concat();
        let crc = !body.iter().fold(!0u32, |crc, b| {
            (0..8).fold(crc ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 })
        });
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(body);
        out.extend(crc.to_be_bytes());
    };
    chunk(b"IHDR", &[&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 6, 0, 0, 0]].concat());
    chunk(b"IDAT", &[0x78, 0x9c, 3, 0, 0, 0, 0, 1]);
    chunk(b"IEND", &[]);
    out
}

/// A GIF with a canvas of `side` squared and `frames` frames of one pixel each.
fn gif(side: u16, frames: usize) -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend([side.to_le_bytes(), side.to_le_bytes()].concat());
    out.extend([0x80, 0, 0, 200, 0, 0, 0, 0, 200]);
    for _ in 0..frames {
        out.extend([0x21, 0xf9, 4, 0, 5, 0, 0, 0]);
        out.extend([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0]);
    }
    out.push(0x3b);
    out
}

#[test]
fn a_header_that_claims_too_much_is_refused_before_memory_is_taken() {
    let _alone = alone();
    static ASKED: AtomicBool = AtomicBool::new(false);
    set_system_decoder(|bytes, _| {
        // No bytes are asked for once, to have its libraries loaded.
        ASKED.fetch_or(!bytes.is_empty(), SeqCst);
        Err("no".into())
    });
    let p = pipeline();
    for bytes in [
        b"P6\n4000000 4000000\n255\n".to_vec(),
        b"P5\n4000000 4000000\n255\n".to_vec(),
        b"farbfeld\0\x3d\x09\0\0\x3d\x09\0".to_vec(),
        png_claiming(30_000, 30_000),
        png_claiming(u32::MAX >> 1, u32::MAX >> 1),
    ] {
        let ((direct, loaded), most) = cost(|| {
            let request = whole(bytes.clone());
            (decode(&bytes, &request, 1 << 20), load(&p, request))
        });
        assert!(direct.is_err() && loaded.is_err());
        assert!(most < 32, "{most} MB for {} bytes", bytes.len());
    }
    let error = load(&p, boxed(png_claiming(30_000, 30_000), 64.)).unwrap_err();
    assert_eq!(error, "too large to show");
    let mut huge = png_claiming(40_000, 40_000);
    huge.truncate(100);
    assert!(load(&p, boxed(huge, 128.)).is_err());
    assert!(!ASKED.load(SeqCst), "a size refused is not tried again by the system");
}

#[test]
fn an_animation_holds_one_frame_at_a_time() {
    let _alone = alone();
    let bytes = gif(300, 30);
    let request = boxed(bytes.clone(), 64.);
    let (decoded, most) = cost(|| decode(&bytes, &request, 1 << 20).unwrap());
    assert!(decoded.is_animated());
    assert_eq!(decoded.loop_duration().as_millis(), 30 * 50);
    // A frame is 0.4 MB: the decoder's canvas, its copy and the one being scaled. All are 11 MB.
    assert!(most < 6, "{most} MB");

    let bytes = gif(8000, 3);
    let request = boxed(bytes.clone(), 64.);
    let (decoded, most) = cost(|| decode(&bytes, &request, 1 << 20).unwrap());
    assert_eq!(decoded.frames.len(), 1, "one too large to play is a still");
    assert!(most < 600, "{most} MB");
}

#[test]
fn a_compressed_svg_inside_an_svg_is_not_expanded() {
    use base64::Engine;
    let _alone = alone();
    let mut inner = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    inner.write_all(br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">"#).unwrap();
    for _ in 0..100 {
        inner.write_all(&vec![b' '; 1 << 20]).unwrap();
    }
    inner.write_all(br#"<rect width="8" height="8" fill="red"/></svg>"#).unwrap();
    let inner = base64::engine::general_purpose::STANDARD.encode(inner.finish().unwrap());
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8"><image width="8" height="8" xlink:href="data:image/svg+xml;base64,{inner}"/></svg>"#
    );
    let p = pipeline();
    let request = whole(svg.into_bytes());
    let ((size, loaded), most) = cost(|| (p.intrinsic_size(&request.source), load(&p, request.clone())));
    assert_eq!(size, Some((8, 8)));
    assert!(loaded.unwrap().frames[0].rgba.iter().all(|b| *b == 0), "nothing of it is drawn");
    assert!(most < 64, "{most} MB");
}

#[test]
fn an_embedded_picture_is_drawn_when_it_is_small_and_not_when_it_claims_to_be_huge() {
    use base64::Engine;
    let _alone = alone();
    let svg = |picture: Vec<u8>| {
        let data = base64::engine::general_purpose::STANDARD.encode(picture);
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image width="8" height="8" href="data:image/png;base64,{data}"/></svg>"#
        )
        .into_bytes()
    };
    let drawn = |bytes: Vec<u8>| {
        let (d, most) = cost(|| decode(&bytes, &whole(bytes.clone()), 1 << 20).unwrap());
        assert!(most < 32, "{most} MB");
        d.frames[0].rgba.iter().any(|b| *b != 0)
    };
    assert!(drawn(svg(png(8, 8))));
    assert!(!drawn(svg(png_claiming(20_000, 20_000))));
}

#[test]
fn the_size_of_an_svg_is_read_without_drawing_it() {
    let _alone = alone();
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20"><defs><g id="a0"><path d="M0 0h9v9z"/></g>"#,
    );
    for i in 1..=5 {
        svg += &format!(r#"<g id="a{i}">{}</g>"#, format!(r##"<use href="#a{}"/>"##, i - 1).repeat(10));
    }
    svg += r##"</defs><use href="#a5"/></svg>"##;
    let started = Instant::now();
    assert_eq!(pipeline().intrinsic_size(&ImageSource::bytes("n", svg.into_bytes())), Some((40, 20)));
    assert!(started.elapsed() < Duration::from_millis(100), "{:?}", started.elapsed());
}

#[test]
fn a_picture_asked_for_larger_than_memory_allows_is_drawn_smaller() {
    let _alone = alone();
    let asked = Arc::new(Mutex::new((0, 0)));
    let seen = asked.clone();
    let source = ImageSource::drawn("page", (800, 1100), move |w, h| {
        *seen.lock().unwrap() = (w, h);
        Ok(vec![0; w as usize * h as usize * 4])
    });
    let page = load(&pipeline(), DecodeRequest::at(source, 12_800., 17_600., 2., ImageFit::Contain)).unwrap();
    assert_eq!((page.width, page.height), *asked.lock().unwrap());
    assert!(page.bytes() <= 257 << 20 && page.width > 6000, "{} x {}", page.width, page.height);
}

#[test]
fn a_large_picture_that_is_turned_has_a_stand_in_at_once() {
    let _alone = alone();
    let p = pipeline();
    let (w, h) = (3001usize, 2000usize);
    let source = ImageSource::drawn("wide", (w as u32, h as u32), |w, h| {
        // Its left edge is lit.
        Ok((0..w * h).flat_map(|i| if i % w < 60 { [255; 4] } else { [0, 0, 0, 255] }).collect())
    });
    let request = |s: ImageSource| DecodeRequest::at(s, 0., 0., 1., ImageFit::Contain);
    assert_eq!(load(&p, request(source.clone())).unwrap().bytes(), w * h * 4);
    let turned = p.best(&source.turned(1)).expect("a stand-in");
    assert_eq!((turned.width, turned.height), (1000, 1501));
    assert_eq!((turned.source_width, turned.source_height), (2000, 3001));
    assert_eq!(turned.frames[0].rgba[..4], [255; 4], "clockwise, the left edge is on top");
}

#[test]
fn slow_pictures_do_not_hold_up_the_others() {
    let _alone = alone();
    let p = pipeline();
    let (release, wait) = mpsc::channel::<()>();
    let wait = Arc::new(Mutex::new(wait));
    let mut slow = Vec::new();
    for i in 0..8 {
        let wait = wait.clone();
        let source = ImageSource::drawn(format!("slow{i}"), (8, 8), move |w, h| {
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(30));
            Ok(vec![0; (w * h * 4) as usize])
        });
        let (tx, rx) = mpsc::channel();
        p.load(DecodeRequest::at(source, 8., 8., 1., ImageFit::Contain), move |r| {
            let _ = tx.send(r.is_ok());
        });
        slow.push(rx);
    }
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    load(&p, whole(png(20, 20))).unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(release);
    for rx in slow {
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
    }
}

#[test]
fn a_callback_that_panics_costs_no_thread() {
    let _alone = alone();
    let p = pipeline();
    for i in 0..8 {
        let source = ImageSource::bytes(format!("panic{i}"), png(8 + i, 8));
        p.load(DecodeRequest::at(source, 8., 8., 1., ImageFit::Contain), |_| panic!("the app's own mistake"));
    }
    load(&p, whole(png(20, 20))).expect("the threads are still there");
}

#[test]
fn a_progressive_jpeg_counts_what_it_keeps_until_its_last_scan() {
    let _alone = alone();
    let mut bytes = Vec::new();
    image::RgbImage::new(8, 8).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Jpeg).unwrap();
    let frame = bytes.windows(2).position(|m| m == [0xff, 0xc0]).unwrap();
    bytes[frame + 1] = 0xc2;
    let side = 12_000_u16.to_be_bytes();
    bytes[frame + 5..frame + 9].copy_from_slice(&[side, side].concat());
    let (error, most) = cost(|| decode(&bytes, &boxed(bytes.clone(), 64.), 1 << 20).unwrap_err());
    assert_eq!(error, "too large to show");
    assert!(most < 32, "{most} MB");
}

#[test]
fn what_nobody_waits_for_is_not_decoded() {
    let _alone = alone();
    let p = pipeline();
    let drawn = Arc::new(AtomicUsize::new(0));
    let request = |drawn: &Arc<AtomicUsize>| {
        let drawn = drawn.clone();
        let source = ImageSource::drawn("page", (8, 8), move |w, h| {
            drawn.fetch_add(1, SeqCst);
            Ok(vec![0; (w * h * 4) as usize])
        });
        DecodeRequest::at(source, 8., 8., 1., ImageFit::Contain)
    };
    let (tx, rx) = mpsc::channel::<()>();
    p.load_while(
        request(&drawn),
        || false,
        move |_| {
            let _ = tx.send(());
        },
    );
    let answer = rx.recv_timeout(Duration::from_secs(20));
    assert_eq!(answer, Err(mpsc::RecvTimeoutError::Disconnected), "its callback is let go of");
    assert_eq!(drawn.load(SeqCst), 0);
    load(&p, request(&drawn)).expect("asked for again it is decoded");
}

#[test]
fn a_file_that_changed_is_another_picture() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    let p = pipeline();
    let size = || {
        let d = load(&p, DecodeRequest::at(ImageSource::file(&path), 0., 0., 1., ImageFit::Contain)).unwrap();
        (d.width, d.height)
    };
    std::fs::write(&path, png(10, 10)).unwrap();
    assert_eq!(size(), (10, 10));
    std::fs::write(&path, png(30, 20)).unwrap();
    assert_eq!(size(), (30, 20));
    assert_eq!(ImageSource::file(&path), ImageSource::file(&path));
}

#[test]
fn a_file_put_in_the_place_of_another_is_another_picture() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let (path, next) = (dir.path().join("a.png"), dir.path().join("b.png"));
    std::fs::write(&path, png(10, 10)).unwrap();
    std::fs::write(&next, png(10, 10)).unwrap();
    let state = || {
        let about = std::fs::metadata(&path).unwrap();
        (about.len(), about.modified().unwrap())
    };
    let (before, was) = (ImageSource::file(&path), state());
    std::fs::File::options().write(true).open(&next).unwrap().set_modified(was.1).unwrap();
    std::fs::rename(&next, &path).unwrap();
    assert_eq!(state(), was);
    assert_ne!(ImageSource::file(&path), before);
}

#[test]
fn a_file_rewritten_with_its_length_and_time_kept_has_another_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a");
    std::fs::write(&path, "one").unwrap();
    let (was, written) = (FileStamp::at(&path).unwrap(), std::fs::metadata(&path).unwrap().modified().unwrap());
    let mut file = std::fs::File::options().write(true).open(&path).unwrap();
    assert_eq!(FileStamp::of(&file).unwrap(), was);
    // Longer than the clock that files are stamped by takes to tick.
    std::thread::sleep(Duration::from_millis(50));
    std::io::Write::write_all(&mut file, b"two").unwrap();
    file.set_modified(written).unwrap();
    // Windows has no time that a program cannot set.
    assert_eq!(FileStamp::at(&path).unwrap() != was, cfg!(unix));
    assert!(FileStamp::at(dir.path()).is_some() && FileStamp::at(dir.path().join("none")).is_none());
}

#[cfg(unix)]
#[test]
fn what_is_kept_of_a_file_is_kept_as_the_version_it_is_of() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let path = at("live.png");
    std::fs::write(at("first"), png(10, 10)).unwrap();
    std::fs::write(at("second"), png(20, 20)).unwrap();
    let link = |to: &str| {
        std::os::unix::fs::symlink(at(to), at("next")).unwrap();
        std::fs::rename(at("next"), &path).unwrap();
    };
    link("first");
    let p = pipeline();
    let request = DecodeRequest::at(ImageSource::file(&path), 64., 64., 1., ImageFit::Contain);
    link("second");
    assert_eq!(p.intrinsic_size(&request.source), Some((20, 20)));
    assert_eq!(load(&p, request.clone()).unwrap().source_width, 20);
    assert!(p.get(&request).is_none() && p.known_size(&request.source).is_none());
    link("first");
    assert_eq!(ImageSource::file(&path), request.source);
    assert_eq!(p.intrinsic_size(&request.source), Some((10, 10)));
    assert_eq!(load(&p, request).unwrap().source_width, 10);
}

#[test]
fn a_limit_holds_for_who_asked_with_it() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    std::fs::write(&path, png(10, 10)).unwrap();
    let of = |most| {
        let source =
            ImageSource::File { path: Arc::from(path.as_path()), state: FileState { most, ..FileState::now(&path) } };
        DecodeRequest::at(source, 64., 64., 1., ImageFit::Contain)
    };
    let (any, small) = (of(u64::MAX), of(1));
    let p = pipeline();
    assert_eq!(p.intrinsic_size(&small.source), Some((10, 10)));
    std::fs::write(&path, png(40, 40)).unwrap();
    assert_eq!(load(&p, any).unwrap().source_width, 40);
    let error = load(&p, small).unwrap_err();
    assert!(is_changed(&error), "{error}");
}

#[test]
fn a_version_is_the_open_file_and_then_the_same_one_or_none() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let (path, next) = (dir.path().join("a.png"), dir.path().join("b.png"));
    std::fs::write(&path, png(10, 10)).unwrap();
    std::fs::write(&next, png(40, 40)).unwrap();
    let opened = FileState::ANY.open(&path).unwrap();
    let version = ImageSource::Opened(opened.version());
    let of = |side: f32| DecodeRequest::at(version.clone(), side, side, 1., ImageFit::Contain);
    let (now, later) = (of(64.), of(256.));
    std::fs::rename(&next, &path).unwrap();
    let p = pipeline();
    // Both are read from one open file at a time.
    let sizes = std::thread::scope(|s| {
        let all: Vec<_> = (1..9)
            .map(|n| {
                s.spawn({
                    let (p, of) = (&p, of(n as f32 * 64.));
                    move || load(p, of)
                })
            })
            .collect();
        all.into_iter().map(|one| one.join().unwrap().unwrap().source_width).collect::<Vec<_>>()
    });
    assert_eq!(sizes, [10; 8]);
    drop(opened);
    let p = pipeline();
    let error = load(&p, now).unwrap_err();
    assert!(is_changed(&error), "{error}");
    std::fs::remove_file(&path).unwrap();
    assert!(!is_changed(&load(&p, later).unwrap_err()));
}

#[test]
fn a_file_written_over_while_it_is_open_is_not_the_version_it_was() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.png");
    std::fs::write(&path, png(10, 10)).unwrap();
    let opened = FileState::ANY.open(&path).unwrap();
    let of = |version| DecodeRequest::at(ImageSource::Opened(version), 64., 64., 1., ImageFit::Contain);
    let (strict, changing) = (of(opened.version()), of(opened.version_of_changing()));
    let p = pipeline();
    assert_eq!(p.intrinsic_size(&strict.source), Some((10, 10)));
    // No longer than it was, which is as far as it is read.
    let smaller = png(1, 1);
    std::fs::write(&path, &smaller).unwrap();
    assert!((smaller.len() as u64) <= opened.stamp().length());
    assert!(opened.check().is_err());
    let error = load(&p, strict.clone()).unwrap_err();
    assert!(is_changed(&error) && p.get(&strict).is_none(), "{error}");
    assert_eq!(load(&p, changing).unwrap().source_width, 1);
}

/// Rewritten with its length and time kept, and with another name of it gone, it looks like a file that
/// another was put in the place of.
#[cfg(unix)]
#[test]
fn a_rewrite_that_looks_like_a_lost_name_is_no_version_of_the_file() {
    let _alone = alone();
    let picture = |ink: [u8; 3]| [b"P6\n1 1\n255\n".as_slice(), &ink].concat();
    for is_known in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (path, other) = (dir.path().join("live.ppm"), dir.path().join("other.ppm"));
        std::fs::write(&path, picture([255, 0, 0])).unwrap();
        std::fs::hard_link(&path, &other).unwrap();
        let opened = FileState::ANY.open(&path).unwrap();
        let before = is_known.then(|| opened.version());
        let written = opened.file().metadata().unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(&path, picture([0, 0, 255])).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(written).unwrap();
        std::fs::remove_file(other).unwrap();
        assert!(opened.check().is_err());
        let source = ImageSource::Opened(before.unwrap_or_else(|| opened.version()));
        let request = DecodeRequest::at(source, 1., 1., 1., ImageFit::Contain);
        let p = pipeline();
        let error = load(&p, request.clone()).unwrap_err();
        assert!(is_changed(&error) && p.get(&request).is_none(), "{error}");
    }
}

#[test]
fn a_picture_that_grows_is_decoded_no_further_than_it_went() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.png");
    let whole = png(72, 49);
    std::fs::write(&path, &whole[..16]).unwrap();
    let opened = FileState { most: 16, ..FileState::ANY }.open(&path).unwrap();
    std::fs::write(&path, &whole).unwrap();
    let p = pipeline();
    let source = ImageSource::Opened(opened.version_of_changing());
    assert_eq!(p.intrinsic_size(&source), None);
    assert!(load(&p, DecodeRequest::at(source, 100., 100., 1., ImageFit::Contain)).is_err());
}

#[test]
fn a_version_is_read_no_further_than_it_went() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.log");
    std::fs::write(&path, "one").unwrap();
    let opened = FileState::ANY.open(&path).unwrap();
    std::fs::write(&path, "one and more").unwrap();
    let mut read = String::new();
    std::io::Read::read_to_string(&mut opened.reader(), &mut read).unwrap();
    assert_eq!(read, "one");
}

#[test]
fn the_versions_of_a_file_leave_no_sizes_behind() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.png");
    let p = pipeline();
    let mut data = png(10, 10);
    let mut sources = Vec::new();
    for _ in 0..64 {
        data.push(0);
        std::fs::write(&path, &data).unwrap();
        let source = ImageSource::file(&path).turned(1);
        assert_eq!(p.intrinsic_size(&source), Some((10, 10)));
        sources.push(source);
    }
    assert_eq!(sources.iter().filter(|s| p.known_size(s).is_some()).count(), 2);
    assert!(p.known_size(&sources[63]).is_some());
}

#[test]
fn a_file_past_a_gigabyte_is_not_read() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    std::fs::write(&path, png(10, 10)).unwrap();
    // The rest is a hole, which takes no space.
    std::fs::File::options().write(true).open(&path).unwrap().set_len((1 << 30) + 1).unwrap();
    let request = DecodeRequest::at(ImageSource::path(&path), 0., 0., 1., ImageFit::Contain);
    let (loaded, most) = cost(|| load(&pipeline(), request));
    assert!(loaded.unwrap_err().contains("too large"));
    assert!(most < 64, "{most} MB");
}

/// Another file is behind the path for a moment, and it is damaged.
#[cfg(unix)]
#[test]
fn a_failure_of_another_file_is_not_that_of_the_one_that_was_asked_for() {
    let _guard = alone();
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("good"), png(23, 18)).unwrap();
    std::fs::write(at("bad"), &png(55, 23)[..32]).unwrap();
    std::fs::write(at("words"), "no picture").unwrap();
    let point = |to: &str| {
        std::os::unix::fs::symlink(at(to), at("next")).unwrap();
        std::fs::rename(at("next"), at("live.png")).unwrap();
    };
    point("good");
    let request = DecodeRequest::at(ImageSource::file(at("live.png")), 64., 64., 1., ImageFit::Contain);
    for other in ["bad", "words", "gone"] {
        let p = pipeline();
        point(other);
        load(&p, request.clone()).unwrap_err();
        assert!(p.failed(&request).is_none(), "{other}");
        assert!(p.retry_in(&request).is_some_and(|wait| !wait.is_zero()), "{other}: who shows it waits");
        point("good");
        assert_eq!(load(&p, request.clone()).map(|d| d.source_width), Ok(23), "{other}");
    }
    let p = pipeline();
    let bad = DecodeRequest::at(ImageSource::file(at("bad")), 64., 64., 1., ImageFit::Contain);
    load(&p, bad.clone()).unwrap_err();
    assert!(p.failed(&bad).is_some(), "its own is kept");
}
