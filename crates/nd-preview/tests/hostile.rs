//! Small files made to take everything, read the way an app reads them: with the helper as a
//! process of its own. Each ends as an error, soon, and holds up nothing else.
#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use nd_components::ImageSource;
use nd_components::media::{DecodeRequest, Decoded, ImageFit, ImagePipeline};
use nd_preview::{Cancel, Content, Data, load};

/// The most memory this process has held, in megabytes: a helper's is not among it.
#[cfg(target_os = "linux")]
fn peak() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches(" kB").parse::<usize>().unwrap() >> 10
}

/// Whether this process runs the test `name` and nothing else, for its memory to be of that test
/// alone. Else the test is run in such a process.
fn alone(name: &str) -> bool {
    if std::env::var_os("ND_TEST_ALONE").is_some() {
        return true;
    }
    let mut test = std::process::Command::new(std::env::current_exe().unwrap());
    let ran = test.args([name, "--exact", "--nocapture"]).env("ND_TEST_ALONE", "1").output().unwrap();
    let said = [ran.stdout, ran.stderr].map(|b| String::from_utf8_lossy(&b).into_owned()).concat();
    assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    false
}

fn with_helper() {
    nd_helper::set_program(env!("CARGO_BIN_EXE_nd-preview-helper"));
}

fn data(key: &str, bytes: impl Into<Vec<u8>>) -> Data {
    Data::Bytes { key: key.into(), bytes: Arc::from(bytes.into()) }
}

type Answer = mpsc::Receiver<Result<Arc<Decoded>, String>>;

fn ask(source: ImageSource, side: f32) -> Answer {
    let (tx, rx) = mpsc::channel();
    ImagePipeline::global().load(DecodeRequest::at(source, side, side, 1., ImageFit::Contain), move |r| {
        let _ = tx.send(r);
    });
    rx
}

/// Longer than any deadline there is.
const AT_LAST: Duration = Duration::from_secs(60);

fn picture() -> ImageSource {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    ImageSource::bytes(format!("fine{n}"), b"P6\n2 2\n255\nabcabcabcabc".to_vec())
}

/// A PDF of one page whose content is a form that draws another ten times, and so on down.
fn nested_pdf(levels: usize) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> >>"
            .to_owned(),
        "<< /Length 5 >>\nstream\n/F Do\nendstream".to_owned(),
    ];
    for level in 0..levels {
        let (stream, inner) = if level + 1 == levels {
            ("0 0 200 100 re f ".repeat(10), String::new())
        } else {
            ("/F Do ".repeat(10), format!("/XObject << /F {} 0 R >>", level + 6))
        };
        objects.push(format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 200 100] /Resources << {inner} >> /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    written(objects.into_iter().map(String::into_bytes).collect())
}

/// A PDF of four pages, the first with a picture that takes more memory than a helper has.
fn pdf_with_a_bad_page() -> Vec<u8> {
    use std::io::Write;
    const SIDE: usize = 20_000;
    let mut pixels = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    for _ in 0..(SIDE * SIDE * 3).div_ceil(1 << 20) {
        pixels.write_all(&[0; 1 << 20]).unwrap();
    }
    let pixels = pixels.finish().unwrap();
    let page = |contents: u32, resources: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {contents} 0 R /Resources << {resources} >> >>"
        )
    };
    let stream = |s: &str| format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len());
    let mut objects: Vec<Vec<u8>> = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>".to_owned(),
        page(7, "/XObject << /I 9 0 R >>"),
        page(8, ""),
        page(8, ""),
        page(8, ""),
        stream("200 0 0 100 0 0 cm /I Do"),
        stream("1 0 0 rg 0 0 100 50 re f"),
    ]
    .map(String::into_bytes)
    .into();
    let head = format!(
        "<< /Type /XObject /Subtype /Image /Width {SIDE} /Height {SIDE} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
        pixels.len()
    );
    objects.push([head.as_bytes(), &pixels, b"\nendstream"].concat());
    written(objects)
}

fn written(objects: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut starts = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        starts.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", starts.len() + 1).bytes());
    for at in &starts {
        out.extend(format!("{at:010} 00000 n \n").bytes());
    }
    let size = starts.len() + 1;
    out.extend(format!("trailer << /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF").bytes());
    out
}

fn pages(key: &str, levels: usize) -> nd_preview::Pages {
    let Ok(Content::Pdf(pages)) = load(&data(key, nested_pdf(levels)), "a.pdf", "", &Cancel::default()) else {
        panic!("it opens")
    };
    pages
}

#[test]
fn a_page_without_end_stops_at_the_deadline_and_others_draw_meanwhile() {
    with_helper();
    let hostile: Vec<_> = (0..3).map(|i| pages(&format!("bomb{i}"), 12)).collect();
    let answers: Vec<_> = hostile.iter().map(|p| ask(p.page(0).unwrap(), 200.)).collect();
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    ask(picture(), 0.).recv_timeout(AT_LAST).unwrap().expect("a picture");
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    for answer in answers {
        assert!(answer.recv_timeout(AT_LAST).expect("an answer").is_err());
    }
}

#[test]
fn a_page_that_ends_its_helper_leaves_the_others_alone() {
    with_helper();
    let Ok(Content::Pdf(pages)) = load(&data("bad-page", pdf_with_a_bad_page()), "a.pdf", "", &Cancel::default())
    else {
        panic!("it opens")
    };
    let page = |i: usize| pages.page(i).unwrap();
    // The good ones wait for the same helper as the bad one, and lose it.
    let bad = ask(page(0), 200.);
    let good = [1, 2].map(|i| ask(page(i), 200.));
    for answer in good {
        answer.recv_timeout(AT_LAST).unwrap().expect("a good page");
    }
    assert!(bad.recv_timeout(AT_LAST).unwrap().is_err());
    // Until it has ended as many helpers as it may.
    for _ in 0..3 {
        ImagePipeline::global().forget_failure(&page(0));
        assert!(ask(page(0), 200.).recv_timeout(AT_LAST).unwrap().is_err());
    }
    ask(page(3), 200.).recv_timeout(AT_LAST).unwrap().expect("a good page after it");
    ImagePipeline::global().forget_failure(&page(1));
    ask(page(1), 300.).recv_timeout(AT_LAST).unwrap().expect("a good page once more");
}

#[test]
fn letting_go_of_a_document_ends_its_drawing() {
    with_helper();
    let pages = pages("dropped", 12);
    let answer = ask(pages.page(0).unwrap(), 200.);
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    drop(pages);
    assert!(answer.recv_timeout(AT_LAST).unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn a_page_draws_at_eight_times_its_size_on_a_sharp_screen() {
    with_helper();
    let pages = pages("plain", 1);
    let page = ask(pages.page(0).unwrap(), 200. * 96. / 72. * 8. * 2. * 4.);
    let page = page.recv_timeout(AT_LAST).unwrap().expect("a page");
    assert!(page.width > 8000 && page.bytes() <= 257 << 20, "{} x {}", page.width, page.height);
    assert_eq!((page.source_width, page.source_height), (267, 133));
}

/// A TrueType font whose letters are made of the one before twice, 60 deep.
fn chained_font() -> Vec<u8> {
    const GLYPHS: u16 = 200;
    let be = |v: u16| v.to_be_bytes();
    let (mut glyf, mut loca) = (Vec::new(), Vec::new());
    for g in 0..GLYPHS {
        loca.extend((glyf.len() as u32).to_be_bytes());
        if g == 0 {
            // One contour of three points.
            for v in [1u16, 0, 0, 500, 500, 2, 0] {
                glyf.extend(be(v));
            }
            glyf.extend([1, 1, 1]);
            for v in [0u16, 500, 0, 0, 0, 500] {
                glyf.extend(be(v));
            }
            glyf.push(0);
        } else {
            for v in [0xffffu16, 0, 0, 500, 500] {
                glyf.extend(be(v));
            }
            // Words that are offsets, with more to come but for the last.
            let parts = 32;
            for i in 0..parts {
                let more = if i + 1 < parts { 0x20 } else { 0 };
                for v in [0x3 | more, (g - 1) % 6, 0, 0] {
                    glyf.extend(be(v));
                }
            }
        }
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
    }
    loca.extend((glyf.len() as u32).to_be_bytes());
    let mut head = vec![0u8; 54];
    head[..4].copy_from_slice(&[0, 1, 0, 0]);
    head[12..16].copy_from_slice(&0x5f0f_3cf5u32.to_be_bytes());
    head[18..20].copy_from_slice(&be(1000));
    head[50..52].copy_from_slice(&be(1));
    let mut hhea = vec![0u8; 36];
    hhea[..4].copy_from_slice(&[0, 1, 0, 0]);
    hhea[4..6].copy_from_slice(&be(800));
    hhea[34..36].copy_from_slice(&be(1));
    let mut maxp = vec![0u8; 32];
    maxp[..4].copy_from_slice(&[0, 1, 0, 0]);
    maxp[4..6].copy_from_slice(&be(GLYPHS));
    let hmtx = [&be(600)[..], &vec![0; 2 + 2 * usize::from(GLYPHS)]].concat();
    let tables = [(b"glyf", glyf), (b"head", head), (b"hhea", hhea), (b"hmtx", hmtx), (b"loca", loca), (b"maxp", maxp)];
    let mut out = [&[0, 1, 0, 0][..], &be(6), &be(64), &be(2), &be(32)].concat();
    let mut at = 12 + 16 * tables.len();
    let mut body = Vec::new();
    for (tag, table) in &tables {
        out.extend(*tag);
        out.extend([0; 4]);
        out.extend((at as u32).to_be_bytes());
        out.extend((table.len() as u32).to_be_bytes());
        body.extend(table);
        body.resize(body.len().next_multiple_of(4), 0);
        at = 12 + 16 * tables.len() + body.len();
    }
    out.extend(body);
    out
}

#[test]
fn a_font_of_letters_within_letters_ends_as_an_error_or_a_picture() {
    with_helper();
    let Ok(Content::Font(font)) = load(&data("font", chained_font()), "a.ttf", "", &Cancel::default()) else {
        panic!("it opens")
    };
    assert_eq!(font.glyphs, 200);
    let drawn = ask(font.picture([0, 0, 0, 255]), 960.);
    let started = Instant::now();
    ask(picture(), 0.).recv_timeout(AT_LAST).unwrap().expect("a picture meanwhile");
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    let drawn = drawn.recv_timeout(AT_LAST).expect("an answer");
    assert!(drawn.is_err(), "32 to the fifth of a letter's parts");
}

/// An SVG that draws a square ten to the power of `levels` times.
fn nested_svg(levels: usize) -> Vec<u8> {
    let mut out = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="640"><defs>"#);
    out += r#"<rect id="a0" width="640" height="640" opacity=".5"/>"#;
    for i in 1..=levels {
        out += &format!(r#"<g id="a{i}">{}</g>"#, format!(r##"<use href="#a{}"/>"##, i - 1).repeat(10));
    }
    out += &format!(r##"</defs><use href="#a{levels}"/></svg>"##);
    out.into_bytes()
}

#[test]
fn an_svg_without_end_is_stopped_once_nobody_wants_it() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    with_helper();
    let wanted = Arc::new(AtomicBool::new(true));
    let (tx, rx) = mpsc::channel();
    let request = DecodeRequest::at(ImageSource::bytes("uses", nested_svg(5)), 640., 640., 1., ImageFit::Contain);
    let still = wanted.clone();
    ImagePipeline::global().load_while(
        request,
        move || still.load(SeqCst),
        move |drawn| {
            let _ = tx.send(drawn.map(|_| ()));
        },
    );
    std::thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    wanted.store(false, SeqCst);
    assert_eq!(rx.recv_timeout(AT_LAST), Err(mpsc::RecvTimeoutError::Disconnected));
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn a_picture_too_large_for_the_app_is_read_in_the_helper() {
    with_helper();
    // 100 megapixels in a run-length file: past what the app decodes itself.
    let (w, h) = (10_000u32, 10_000u32);
    let mut pixels = image_rows(w, h);
    let mut file = format!("P5\n{w} {h}\n255\n").into_bytes();
    file.append(&mut pixels);
    let shown = ask(ImageSource::bytes("gray", file), 256.).recv_timeout(AT_LAST).unwrap().expect("a picture");
    assert_eq!((shown.source_width, shown.source_height), (w, h));
    assert_eq!((shown.width, shown.height), (256, 256));
    assert!(shown.frames[0].rgba.as_chunks::<4>().0.iter().all(|p| *p == [90, 90, 90, 255]));
}

fn image_rows(w: u32, h: u32) -> Vec<u8> {
    vec![90; w as usize * h as usize]
}

#[test]
fn cancelling_ends_a_load_at_once() {
    with_helper();
    // A tarball that takes seconds to list: long names of no member, which count as nothing listed.
    let mut tar = tar::Header::new_gnu();
    tar.set_path("name").unwrap();
    tar.set_entry_type(tar::EntryType::GNULongName);
    tar.set_size(0);
    tar.set_cksum();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let names = tar.as_bytes().repeat(1000);
    for _ in 0..600 {
        std::io::Write::write_all(&mut gz, &names).unwrap();
    }
    let file = data("names", gz.finish().unwrap());
    let cancel = Cancel::default();
    let other = cancel.clone();
    let loading = std::thread::spawn(move || load(&file, "a.tgz", "", &other));
    std::thread::sleep(Duration::from_millis(100));
    cancel.cancel();
    let started = Instant::now();
    let loaded = loading.join().unwrap();
    assert!(matches!(loaded, Ok(Content::Nothing) | Err(_)), "{:?}", loaded.map(|c| std::mem::discriminant(&c)));
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
}

#[test]
fn a_file_written_again_has_new_pages() {
    with_helper();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    let page = |levels| {
        std::fs::write(&path, nested_pdf(levels)).unwrap();
        let Ok(Content::Pdf(pages)) = load(&Data::Path(path.clone()), "a.pdf", "", &Cancel::default()) else {
            panic!("a PDF")
        };
        pages.page(0).unwrap()
    };
    assert_ne!(page(1), page(2));
}

/// Zeros in a zlib stream, `megabytes` of them, made of one block over and over.
fn zeros(megabytes: usize) -> Vec<u8> {
    use flate2::{Compress, Compression, FlushCompress};
    let mut one = Compress::new(Compression::best(), false);
    let mut block = Vec::with_capacity(8 << 10);
    one.compress_vec(&vec![0; 1 << 20], &mut block, FlushCompress::Full).unwrap();
    let mut out = vec![0x78, 0xda];
    out.extend(block.repeat(megabytes));
    // A last, empty block and the sum of it all.
    out.extend([3, 0]);
    out.extend((((((megabytes << 20) % 65_521) as u32) << 16) | 1).to_be_bytes());
    out
}

fn png(size: (u32, u32), chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let header = [&size.0.to_be_bytes()[..], &size.1.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    for (name, data) in [(b"IHDR", header)].iter().chain(chunks).chain(&[(b"IEND", Vec::new())]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut sum = flate2::Crc::new();
        sum.update(*name);
        sum.update(data);
        out.extend(*name);
        out.extend(data);
        out.extend(sum.sum().to_be_bytes());
    }
    out
}

/// Frames of 4096 by 4096 pixels, `n` of them, each a few kilobytes.
fn heavy_apng(n: u32) -> Vec<u8> {
    const SIDE: u32 = 4096;
    // The rows and the byte before each are 64 MB and a bit; what is missing counts as cut off.
    let pixels = zeros(65);
    let frame = |at: u32| {
        [&at.to_be_bytes()[..], &SIDE.to_be_bytes(), &SIDE.to_be_bytes(), &[0; 8], &[0, 1, 0, 10, 0, 0]].concat()
    };
    let mut chunks =
        vec![(b"acTL", [n.to_be_bytes(), [0; 4]].concat()), (b"fcTL", frame(0)), (b"IDAT", pixels.clone())];
    for i in 0..n - 1 {
        chunks.push((b"fcTL", frame(i * 2 + 1)));
        chunks.push((b"fdAT", [&(i * 2 + 2).to_be_bytes()[..], &pixels].concat()));
    }
    png((SIDE, SIDE), &chunks)
}

/// A black JPEG of `side` squared, two bits for each of its blocks.
fn jpeg(side: u16) -> Vec<u8> {
    let segment =
        |marker: u8, data: &[u8]| [&[0xff, marker][..], &(data.len() as u16 + 2).to_be_bytes(), data].concat();
    let table = |class: u8| [&[class, 1, 1][..], &[0; 14], &[0, 1]].concat();
    let blocks = usize::from(side).div_ceil(16).pow(2) * 6;
    let side = side.to_be_bytes();
    [
        &[0xff, 0xd8][..],
        &segment(0xdb, &[&[0][..], &[1; 64]].concat()),
        &segment(0xc4, &[table(0), table(0x10)].concat()),
        &segment(0xc0, &[&[8][..], &side, &side, &[3, 1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0]].concat()),
        &segment(0xda, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]),
        &vec![0; blocks / 4 + 2],
        &[0xff, 0xd9],
    ]
    .concat()
}

/// A TIFF that claims `strips` of 16 by 16 pixels, each of them the same huge JPEG.
fn tiff_of_jpegs(strips: u32) -> Vec<u8> {
    let jpeg = jpeg(16_384);
    let after = 8 + 2 + 10 * 12 + 4;
    let data = after + 8 + 8 * strips;
    let table = |of: u32| std::iter::repeat_n(of.to_le_bytes(), strips as usize).flatten().collect::<Vec<u8>>();
    let entries: [(u16, u16, u32, u32); 10] = [
        (256, 4, 1, 16),
        (257, 4, 1, 16 * strips),
        (258, 3, 3, after),
        (259, 3, 1, 7),
        (262, 3, 1, 2),
        (273, 4, strips, after + 8),
        (277, 3, 1, 3),
        (278, 4, 1, 16),
        (279, 4, strips, after + 8 + 4 * strips),
        (284, 3, 1, 1),
    ];
    let mut out = b"II*\0\x08\0\0\0\x0a\0".to_vec();
    for (tag, kind, count, value) in entries {
        out.extend([tag.to_le_bytes(), kind.to_le_bytes()].concat());
        out.extend([count.to_le_bytes(), value.to_le_bytes()].concat());
    }
    out.extend([0, 0, 0, 0, 8, 0, 8, 0, 8, 0, 0, 0]);
    out.extend(table(data));
    out.extend(table(jpeg.len() as u32));
    out.extend(jpeg);
    out
}

fn svg(inside: &str) -> Vec<u8> {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="800" {inside}</svg>"#).into_bytes()
}

fn deep_svg() -> Vec<u8> {
    svg(&format!(">{}{}", "<g>".repeat(4000), "</g>".repeat(4000)))
}

/// Huge arcs with a stroke as wide, which take gigabytes to follow.
fn wide_arcs() -> Vec<u8> {
    let arcs = "a1e9 1e9 0 1 1 9 9".repeat(50);
    svg(&format!(r#"><path d="M0 0{arcs}" stroke="red" stroke-width="1e6"/>"#))
}

#[test]
fn pictures_that_take_everything_end_in_the_helper_and_hold_up_no_other() {
    if !alone("pictures_that_take_everything_end_in_the_helper_and_hold_up_no_other") {
        return;
    }
    with_helper();
    let bomb = [&b"a\0\0"[..], &zeros(3500)].concat();
    let files = [
        ("deep", deep_svg()),
        ("arcs", wide_arcs()),
        ("strips", tiff_of_jpegs(20)),
        ("strip", tiff_of_jpegs(1)),
        ("profile", png((8, 8), &[(b"iCCP", bomb), (b"IDAT", zeros(1))])),
        ("frames", heavy_apng(200)),
    ];
    let started = Instant::now();
    let answers = files.map(|(name, bytes)| (name, ask(ImageSource::bytes(name, bytes), 640.)));
    for _ in 0..20 {
        let one = Instant::now();
        ask(picture(), 0.).recv_timeout(AT_LAST).unwrap().expect("a picture meanwhile");
        assert!(one.elapsed() < Duration::from_secs(8), "{:?}", one.elapsed());
    }
    for (name, answer) in answers {
        match answer.recv_timeout(AT_LAST * 2).unwrap_or_else(|_| panic!("{name} has no answer")) {
            Ok(drawn) => assert!(drawn.bytes() <= 640 * 640 * 4 * 64, "{name}: {} bytes", drawn.bytes()),
            Err(why) => assert!(!why.is_empty(), "{name}"),
        }
    }
    assert!(started.elapsed() < Duration::from_secs(100), "{:?}", started.elapsed());
    #[cfg(target_os = "linux")]
    assert!(peak() < 400, "{} MB", peak());
}

#[test]
fn a_thumbnail_of_a_thread_of_pixels_is_no_larger_than_its_box_shows() {
    if !alone("a_thumbnail_of_a_thread_of_pixels_is_no_larger_than_its_box_shows") {
        return;
    }
    with_helper();
    // Its rows and the byte before each.
    let pixels = zeros(246);
    let sizes = [(64, 1_000_000), (64, 1_000_000), (64, 1_000_000), (1_000_000, 64), (1_000_000, 64), (1_000_000, 64)];
    let answers: Vec<_> = (0..sizes.len())
        .zip(sizes)
        .map(|(n, size)| {
            let source = ImageSource::bytes(format!("thread{n}"), png(size, &[(b"IDAT", pixels.clone())]));
            let (tx, rx) = mpsc::channel();
            let request = DecodeRequest::at(source, 64., 64., 1., ImageFit::Cover);
            ImagePipeline::global().load(request, move |r| drop(tx.send(r)));
            (size, rx)
        })
        .collect();
    for (size, answer) in answers {
        let drawn = answer.recv_timeout(AT_LAST).unwrap().expect("a thumbnail");
        assert_eq!((drawn.source_width, drawn.source_height), size);
        assert_eq!((drawn.width.min(drawn.height), drawn.width.max(drawn.height)), (64, 4096));
    }
    #[cfg(target_os = "linux")]
    assert!(peak() < 200, "{} MB", peak());
}

#[test]
fn a_picture_inside_a_document_is_no_way_around_the_helper() {
    use base64::Engine;
    with_helper();
    let inner = base64::engine::general_purpose::STANDARD.encode(deep_svg());
    let text = format!("# Hi\n\n![deep](data:image/svg+xml;base64,{inner})\n\n{}", "![](a.png)".repeat(40_000));
    let Ok(Content::Markdown(document, _)) = load(&data("doc", text), "a.md", "", &Cancel::default()) else {
        panic!("a document")
    };
    assert!(document.cut && document.rows.len() == 20_000, "{} rows", document.rows.len());
    let nd_preview::Leaf::Image(picture) = &document.rows[1].leaf else { panic!("a picture") };
    assert_eq!(picture.size, Some((1200, 800)));
    let drawn = ask(picture.source.clone().unwrap(), 100.).recv_timeout(AT_LAST).expect("an answer");
    assert!(drawn.is_err());
}

#[test]
fn a_songs_compressed_cover_does_not_unfold_in_the_app() {
    if !alone("a_songs_compressed_cover_does_not_unfold_in_the_app") {
        return;
    }
    with_helper();
    let safe = |n: usize| [21, 14, 7, 0].map(|by| (n >> by & 127) as u8);
    let cover = [&safe((1 << 28) - 1)[..], &zeros(3500)].concat();
    let frame = [&b"APIC"[..], &safe(cover.len()), &[0, 9], &cover].concat();
    let sound = [&[0xff, 0xfb, 0x90, 0][..], &[0; 413]].concat().repeat(50);
    let song = [&b"ID3\x04\0\0"[..], &safe(frame.len()), &frame, &sound].concat();
    let started = Instant::now();
    let loaded = load(&data("song", song), "a.mp3", "", &Cancel::default());
    let Ok(Content::Audio(tags, _)) = loaded else { panic!("{loaded:?}") };
    assert!(tags.cover.is_none());
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    #[cfg(target_os = "linux")]
    assert!(peak() < 200, "{} MB", peak());
}

#[cfg(unix)]
#[test]
fn a_webp_of_nothing_is_not_walked_to_its_end() {
    if !alone("a_webp_of_nothing_is_not_walked_to_its_end") {
        return;
    }
    with_helper();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.webp");
    let mut start = b"RIFF\xf0\xff\xff\x3fWEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
    start.extend([7, 0, 0, 7, 0, 0]);
    std::fs::write(&path, start).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_len(1 << 30).unwrap();
    let started = Instant::now();
    let Ok(Content::Image(source)) = load(&Data::Path(path), "a.webp", "", &Cancel::default()) else {
        panic!("a picture")
    };
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    assert!(ask(source, 100.).recv_timeout(AT_LAST).expect("an answer").is_err());
    #[cfg(target_os = "linux")]
    assert!(peak() < 200, "{} MB", peak());
}

#[cfg(unix)]
fn decoded(base64: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(base64).unwrap()
}

/// The libraries load before the helper is confined and work after it.
#[cfg(unix)]
#[test]
fn the_systems_decoders_work_in_the_sandbox() {
    with_helper();
    // The app knows there is one, and it is the helper's that has to answer.
    nd_components::set_system_decoder(|_, _| Err("asked in the app".into()));
    let avif = "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUEAAADrbWV0YQAAAAAAAAAhaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAAAAAAAOcGl0bQAAAAAAAQAAAB5pbG9jAAAAAEQAAAEAAQAAAAEAAAETAAAAIgAAAChpaW5mAAAAAAABAAAAGmluZmUCAAAAAAEAAGF2MDFDb2xvcgAAAABqaXBycAAAAEtpcGNvAAAAFGlzcGUAAAAAAAAAEAAAAAgAAAAQcGl4aQAAAAADCAgIAAAADGF2MUOBIAAAAAAAE2NvbHJuY2x4AAEADQAAgAAAABdpcG1hAAAAAAAAAAEAAQQBAoMEAAAAKm1kYXQSAAoIOAy/8oCGgBAyFBAAAAAXiWaPZx3Qsq+nBFutruaA";
    let jxl = "/wrBQSQIAAEAUABLGIsVANSIQRljHkA8GJgKAMjjVA==";
    for (name, file, library) in [("a.avif", avif, "libheif.so.1"), ("a.jxl", jxl, "libjxl.so.0")] {
        let listed = std::process::Command::new("ldconfig").arg("-p").output().map(|o| o.stdout).unwrap_or_default();
        if cfg!(target_os = "linux") && !String::from_utf8_lossy(&listed).contains(library) {
            eprintln!("{library} is not installed");
            continue;
        }
        let Ok(Content::Image(source)) = load(&data(name, decoded(file)), name, "", &Cancel::default()) else {
            panic!("a picture")
        };
        let drawn = ask(source, 0.).recv_timeout(AT_LAST).unwrap().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((drawn.width, drawn.height), (16, 8), "{name}");
        let first = &drawn.frames[0].rgba[..4];
        assert!(first.iter().zip([200u8, 30, 30, 255]).all(|(a, b)| a.abs_diff(b) < 3), "{name}: {first:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_7z_and_an_xz_tarball_list_their_names_in_the_sandbox() {
    with_helper();
    let seven = "N3q8ryccAAMQNa0QjgAAAAAAAAAhAAAAAAAAAG0f2iUANBo9Rk2cct/rv//93RAAAACBMweuD87ysgwHyEOAg4Fb/6x2z3g/Dlvd8045N8NXUi6F/7jDAjBWo/VVgMlg72t2fgx6jK2jcZ8vfgGGhMrsgjhYpgwzpZTxfCbQ14HZhkJCDHratDIOUyMhLWpTz5EHzICe/Q+jb66S8WxafjGJky3WPYBqMf/s/fgAFwYQAQl+AAcLAQABIwMBAQVdAACAAAyAwwoBZKFgEwAA";
    let xz = "/Td6WFoAAATm1rRGAgAhARYAAAB0L+Wj4BX/AOtdACgYSwSGSBse52ctuQjZKLyQJJHktFlkkUV+P4Eq9qxpU/Zdz8rPIpBhxV2VeNu64jhqUbNBuLC9u/6loTUFApjPY0DpQNItFGc/SMyumaEJsH6AABmDqUDxNKMDAmdkHwL8aPr2Hv6JvwK/PxW0heeNclFhSSk1v35nAIrwaoCDPpYBYyNuhvEve4u2xRa8+mw1rCjTlKZSbJcS2JdwZFMuxSBNEbxA/VLaW3R+ze25fDbPjm+uJOcneF5NKYQC8eNschp31ZHyFUzgSN5GSe8uGkVDhvpR1qJ5HRNCAz0TCDea6c4degrFKukAAKH1JLTLBX3TAAGHAoAsAABiqi5mscRn+wIAAAAABFla";
    for (name, file) in [("a.7z", seven), ("a.txz", xz)] {
        let loaded = load(&data(name, decoded(file)), name, "", &Cancel::default());
        let Ok(Content::Archive(listing)) = loaded else { panic!("{name}: {loaded:?}") };
        assert_eq!(listing.total, 3, "{name}: {listing:?}");
        // macOS writes an accent as a letter of its own.
        let named = |n: &String| n.ends_with("/\u{65e5}\u{672c}.txt") && !n.contains(['?', '\u{fffd}']);
        assert!(listing.names.iter().any(named), "{name}: {listing:?}");
    }
}
