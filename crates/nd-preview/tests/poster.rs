//! Posters of films made here, taken the way an app takes them: in the helper, which is a process of
//! its own and confined.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use nd_preview::{Cancel, Data, Poster, Trouble, poster};

/// Writes `name` with a pipeline of GStreamer's, `None` where a part of it is missing.
fn film(dir: &Path, name: &str, pipeline: &str) -> Option<PathBuf> {
    let to = dir.join(name);
    let line = pipeline.replace("OUT", &format!("filesink location={}", to.display()));
    let made = Command::new("gst-launch-1.0").arg("-q").args(line.split_whitespace()).output();
    let is_made = made.is_ok_and(|made| made.status.success());
    if !is_made {
        eprintln!("{name}: not made here");
    }
    is_made.then_some(to)
}

fn take(path: &Path, at: f32, side: u32) -> Result<Poster, Trouble> {
    nd_helper::set_program(env!("CARGO_BIN_EXE_nd-preview-helper"));
    poster(&Data::Path(path.into()), Duration::from_secs_f32(at), side, &Cancel::default())
}

/// The most memory this process has held, in megabytes: a helper's is not among it.
fn peak() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches(" kB").parse::<usize>().unwrap() >> 10
}

/// Whether the picture is red (0), green (1) or blue (2) at a part of its width and height.
fn hue(poster: &Poster, x: f32, y: f32) -> usize {
    let at = |part: f32, side: u32| (part * side as f32) as usize;
    let start = (at(y, poster.height) * poster.width as usize + at(x, poster.width)) * 4;
    let pixel = &poster.rgba[start..start + 4];
    assert_eq!(pixel[3], 255);
    (0..3).max_by_key(|i| pixel[*i]).unwrap()
}

const SHAPE: &str = "video/x-raw,width=320,height=240,framerate=10/1";

#[test]
fn a_poster_is_the_first_picture_or_the_one_near_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let part = |color: &str| format!("videotestsrc pattern={color} num-buffers=20 ! {SHAPE} ! c.");
    let line = format!(
        "concat name=c ! videoconvert ! vp8enc keyframe-max-dist=5 ! webmmux ! OUT {} {}",
        part("red"),
        part("blue")
    );
    let Some(path) = film(dir.path(), "two.webm", &line) else { return };
    let first = take(&path, 0., 160).unwrap();
    assert_eq!(((first.width, first.height), first.film), ((160, 120), (320, 240)));
    assert_eq!(hue(&first, 0.5, 0.5), 0);
    assert!(first.duration.is_some_and(|d| d.as_secs_f32() > 3.5 && d.as_secs_f32() < 4.5), "{:?}", first.duration);
    assert_eq!(hue(&take(&path, 3., 160).unwrap(), 0.5, 0.5), 2);
    // Past the end, and no larger than the film.
    let last = take(&path, 1e6, 4000).unwrap();
    assert_eq!(((last.width, last.height), hue(&last, 0.5, 0.5)), ((320, 240), 2));
    // The same from memory.
    let bytes = Data::Bytes { key: "two".into(), bytes: std::fs::read(&path).unwrap().into() };
    assert_eq!(poster(&bytes, Duration::ZERO, 160, &Cancel::default()).unwrap(), first);
    // One picture for the image pipeline.
    let shown = first.image("two");
    assert!(matches!(shown, nd_preview::ImageSource::Bytes { bytes, .. } if bytes.len() == 160 * 120 * 3 + 15));
}

#[test]
fn a_poster_is_a_whole_picture_wherever_the_time_falls() {
    let dir = tempfile::tempdir().unwrap();
    let red = format!("videotestsrc pattern=red num-buffers=30 ! {SHAPE} ! videoconvert");
    for (name, line) in [
        ("one-key.flv", format!("{red} ! openh264enc gop-size=1000 ! h264parse ! flvmux ! OUT")),
        ("a.ts", format!("{red} ! avenc_mpeg2video ! mpegvideoparse ! mpegtsmux ! OUT")),
        ("b.ts", format!("{red} ! openh264enc ! h264parse ! mpegtsmux ! OUT")),
    ] {
        let Some(path) = film(dir.path(), name, &line) else { continue };
        for at in [0., 1.55] {
            let poster = take(&path, at, 160).unwrap_or_else(|e| panic!("{name} at {at}: {e:?}"));
            assert!(poster.rgba[0] > 200 && poster.rgba[1] < 60, "{name} at {at}: {:?}", &poster.rgba[..4]);
        }
    }
}

#[test]
fn a_poster_is_upright() {
    let dir = tempfile::tempdir().unwrap();
    // Red above blue, and turned by the player.
    let line = format!(
        "compositor name=c sink_1::ypos=240 ! videoconvert ! jpegenc ! taginject \
         tags=image-orientation=rotate-90 ! qtmux ! OUT videotestsrc pattern=red num-buffers=5 ! {SHAPE} ! c. \
         videotestsrc pattern=blue num-buffers=5 ! {SHAPE} ! c."
    );
    let Some(path) = film(dir.path(), "turned.mov", &line) else { return };
    let turned = take(&path, 0., 240).unwrap();
    assert_eq!(((turned.width, turned.height), turned.film), ((240, 160), (480, 320)));
    assert_eq!((hue(&turned, 0.9, 0.5), hue(&turned, 0.1, 0.5)), (0, 2));
}

#[test]
fn what_is_no_film_to_play_has_no_poster_and_the_app_stays_small() {
    let dir = tempfile::tempdir().unwrap();
    let before = peak();
    let picture = "videotestsrc num-buffers=3 ! video/x-raw,width=64,height=64,framerate=3/1 ! jpegenc";
    if let Some(path) = film(dir.path(), "claims.avi", &format!("{picture} ! avimux ! OUT")) {
        let mut film = std::fs::read(&path).unwrap();
        assert!(take(&path, 0., 64).is_ok());
        let start = film.windows(4).position(|b| b == [0xff, 0xc0, 0, 0x11]).unwrap();
        film[start + 5..start + 9].copy_from_slice(&[0x4e, 0x20, 0x4e, 0x20]);
        std::fs::write(&path, film).unwrap();
        assert_eq!(take(&path, 0., 64), Err(Trouble::TooLarge));
    }
    let tracks = |count: usize| format!("matroskamux name=m ! OUT {}", format!("{picture} ! m. ").repeat(count));
    if let Some(path) = film(dir.path(), "tracks2.mkv", &tracks(2)) {
        assert!(take(&path, 0., 64).is_ok());
    }
    if let Some(path) = film(dir.path(), "tracks32.mkv", &tracks(32)) {
        assert_eq!(take(&path, 0., 64), Err(Trouble::Unsupported));
    }
    let song = "audiotestsrc num-buffers=40 ! audioconvert ! vorbisenc ! oggmux ! OUT";
    if let Some(path) = film(dir.path(), "song.ogg", song) {
        assert_eq!(take(&path, 0., 64), Err(Trouble::Unsupported));
    }
    let list = dir.path().join("list.mp4");
    std::fs::write(&list, "#EXTM3U\n#EXTINF:1,\nhttp://127.0.0.1/a.ts\n").unwrap();
    assert_eq!(take(&list, 0., 64), Err(Trouble::Unsupported));
    assert_eq!(take(&dir.path().join("none.mp4"), 0., 64), Err(Trouble::NotOpened));
    std::fs::write(&list, [&b"\0\0\0\x20ftypisom\0\0\x02\0"[..], &[0; 4000]].concat()).unwrap();
    // Now and then GStreamer keeps the error of such a file to itself.
    for _ in 0..20 {
        assert_eq!(take(&list, 0., 64), Err(Trouble::Damaged));
    }
    assert!(peak() < before + 60, "{} MB, {before} before", peak());
}

#[test]
fn a_poster_nobody_waits_for_is_given_up() {
    let cancel = Cancel::default();
    cancel.cancel();
    let data = Data::Bytes { key: "a".into(), bytes: b"RIFF\0\0\0\0AVI ".to_vec().into() };
    assert_eq!(poster(&data, Duration::ZERO, 64, &cancel), Err(Trouble::Ended));
}
