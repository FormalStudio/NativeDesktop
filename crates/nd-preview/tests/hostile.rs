//! Small files made to take everything, read the way an app reads them: with the helper as a
//! process of its own. Each ends as an error, soon, and holds up nothing else.
#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use nd_components::ImageSource;
use nd_components::media::{DecodeRequest, Decoded, ImageFit, ImagePipeline};
use nd_preview::{Cancel, Content, Data, load};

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
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut starts = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        starts.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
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
