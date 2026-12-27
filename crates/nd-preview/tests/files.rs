//! Every kind of file read from bytes and from disk, whole, cut short and scrambled. A file may
//! fail to load; it may not take the test down.

use std::io::Write;
use std::sync::Arc;

use nd_preview::{Cancel, Content, Data, FileState, Leaf, Trouble, load};

/// A one page PDF, 200 by 100 points, with a line across it.
fn pdf() -> Vec<u8> {
    let stream = "0 0 1 RG 4 w 10 50 m 190 50 l S";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut starts = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        starts.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", starts.len() + 1).bytes());
    for at in starts {
        out.extend(format!("{at:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer << /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF").bytes());
    out
}

fn zipped() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["photos/one.jpg", "photos/two.jpg", "read me.txt"] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).expect("an entry");
        zip.write_all(name.as_bytes()).expect("written");
    }
    zip.finish().expect("a zip").into_inner()
}

fn tarred() -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(5);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, "src/main.rs", &b"main!"[..]).expect("an entry");
    tar.into_inner().expect("a tar").finish().expect("a gzip")
}

/// A tenth of a second of silence.
fn wav() -> Vec<u8> {
    let data = vec![0u8; 1600];
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(8000u32.to_le_bytes());
    out.extend(16000u32.to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

fn font() -> Vec<u8> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../nd-os-web/assets/fonts/NotoSans-Regular.ttf");
    std::fs::read(path).expect("the web's font")
}

const NOTES: &str = "---\ntitle: Notes\n---\n# Hello\n\n- [x] done\n- [ ] open\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n```rust\nfn main() {}\n```\n";

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("page.pdf", pdf()),
        ("photos.zip", zipped()),
        ("source.tar.gz", tarred()),
        ("quiet.wav", wav()),
        ("letters.ttf", font()),
        ("notes.md", NOTES.into()),
        ("numbers.csv", "name;count\n\"a;b\";2\n".into()),
        ("data.json", format!("{{\"list\":[{}]}}", vec!["1"; 200].join(",")).into_bytes()),
        ("main.rs", "fn main() {\n    println!(\"hi\");\n}\n".into()),
        ("page.html", "<script>alert(1)</script>".into()),
    ]
}

fn read(name: &str, bytes: Vec<u8>) -> Result<Content, Trouble> {
    load(&Data::Bytes { key: format!("{name}:{}", bytes.len()), bytes: Arc::from(bytes) }, name, "", &Cancel::default())
}

#[test]
fn each_kind_reads_as_what_it_is() {
    for (name, bytes) in files() {
        let content = read(name, bytes).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let right = match (&content, name) {
            (Content::Pdf(pages), "page.pdf") => pages.len() == 1 && pages.page(0).is_some(),
            (Content::Archive(l), "photos.zip") => l.total == 3 && l.names.iter().any(|n| n.contains("two.jpg")),
            (Content::Archive(l), "source.tar.gz") => l.names.iter().any(|n| n.contains("main.rs")),
            (Content::Audio(tags, file), "quiet.wav") => {
                file.path.extension().is_some_and(|e| e == "wav")
                    && tags.duration.is_some_and(|d| (d - 0.1).abs() < 0.02)
            }
            (Content::Font(f), "letters.ttf") => f.family.contains("Noto") && f.glyphs > 100,
            (Content::Markdown(md, source), "notes.md") => {
                md.front == [("title".to_owned(), "Notes".to_owned())]
                    && matches!(md.rows[0].leaf, Leaf::Heading { level: 1, .. })
                    && source.lines.len() >= 14
            }
            (Content::Table(t, _), "numbers.csv") => t.rows == [["name", "count"], ["a;b", "2"]],
            (Content::Text(t), "data.json") => t.lines.len() > 200,
            (Content::Text(t), "main.rs") => t.lines.len() == 3,
            // Markup is shown as its source and never run.
            (Content::Text(_), "page.html") => true,
            _ => false,
        };
        assert!(right, "{name}: {content:?}");
    }
}

#[test]
fn a_copy_for_the_player_goes_with_its_content() {
    let Ok(Content::Audio(_, file)) = read("quiet.wav", wav()) else { panic!("audio") };
    let path = file.path.clone();
    assert!(path.exists());
    drop(file);
    assert!(!path.exists(), "{path:?} is left behind");
}

#[test]
fn a_file_on_disk_is_played_from_where_it_is() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("quiet.wav");
    std::fs::write(&path, wav()).expect("written");
    let Ok(Content::Audio(_, file)) = load(&Data::Path(path.clone()), "quiet.wav", "", &Cancel::default()) else {
        panic!("audio")
    };
    assert_eq!(file.path, path);
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        let next = dir.path().join("next");
        std::fs::write(&next, "another").expect("written");
        std::fs::rename(&next, &path).expect("replaced");
        assert_eq!(std::fs::read(file.source()).expect("the player's"), wav());
    }
    drop(file);
    assert!(path.exists());
    assert!(matches!(load(&Data::Path(dir.path().into()), "folder", "", &Cancel::default()), Ok(Content::Nothing)));
    assert!(load(&Data::Path(dir.path().join("gone")), "gone", "", &Cancel::default()).is_err());
}

/// What a page or a specimen draws must hold up as well as the reading.
fn draw(content: &Content) {
    let source = match content {
        Content::Pdf(pages) => pages.page(0),
        Content::Font(f) => Some(f.picture([0, 0, 0, 255])),
        Content::Image(source) => Some(source.clone()),
        _ => None,
    };
    if let Some(source) = source {
        use nd_components::media::{DecodeRequest, ImageFit, ImagePipeline};
        let (tx, rx) = std::sync::mpsc::channel();
        let request = DecodeRequest::at(source, 64., 64., 1., ImageFit::Contain);
        ImagePipeline::global().load(request, move |r| {
            let _ = tx.send(r.is_ok());
        });
        rx.recv_timeout(std::time::Duration::from_secs(60)).expect("an answer, good or bad");
    }
}

#[test]
fn files_cut_short_or_scrambled_never_panic() {
    for (name, bytes) in files() {
        for part in [0, 1, 4, 16, 100, bytes.len() / 3, bytes.len() / 2, bytes.len().saturating_sub(3)] {
            if let Ok(content) = read(name, bytes[..part.min(bytes.len())].to_vec()) {
                draw(&content);
            }
        }
        // The same damage each run.
        let mut seed = 0x9e37_79b9_u32;
        for round in 0..12 {
            let mut hurt = bytes.clone();
            for _ in 0..(8 << (round % 4)) {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let at = seed as usize % hurt.len();
                hurt[at] ^= (seed >> 8) as u8 | 1;
            }
            hurt.push(round);
            if let Ok(content) = read(name, hurt) {
                draw(&content);
            }
        }
    }
}

/// A file that is written all the time is shown as it was found, and no further than it went then.
#[test]
fn a_file_that_is_written_all_the_time_still_reads() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    let dir = tempfile::tempdir().expect("a folder");
    let (log, zip) = (dir.path().join("a.log"), dir.path().join("a.zip"));
    std::fs::write(&log, "line\n".repeat(20)).expect("a file");
    std::fs::write(&zip, zipped()).expect("a file");
    let is_over = AtomicBool::new(false);
    std::thread::scope(|threads| {
        for path in [&log, &zip] {
            let is_over = &is_over;
            threads.spawn(move || {
                let mut file = std::fs::File::options().append(true).open(path).expect("the file");
                while !is_over.load(SeqCst) {
                    file.write_all(b"line\n").expect("written");
                    std::thread::sleep(std::time::Duration::from_micros(50));
                }
            });
        }
        let read = |path: &std::path::Path| {
            let name = path.file_name().expect("a name").to_string_lossy();
            nd_preview::read(&Data::Path(path.to_path_buf()), &name, "", &Cancel::default())
        };
        let text = read(&log);
        // The writer may not get its turn during a read.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut reads = std::iter::repeat_with(|| read(&zip)).take_while(|_| std::time::Instant::now() < end);
        let archive = reads.find(|found| found.is_changing);
        is_over.store(true, SeqCst);
        let length = text.stamp.expect("a stamp").length();
        let Ok(Content::Text(text)) = text.content else { panic!("{:?}", text.content) };
        assert!(text.lines.len() as u64 <= length / 5 + 1, "{} lines of {length} bytes", text.lines.len());
        let archive = archive.expect("one that was written meanwhile");
        assert!(archive.stamp.expect("a stamp").length() > zipped().len() as u64);
    });
}

/// Whatever is appended, written or put in its place, a player gets the bytes that the request allows.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_player_gets_no_more_of_a_file_than_was_allowed() {
    const HEAD: &[u8] = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
    let dir = tempfile::tempdir().expect("a folder");
    let (path, next) = (dir.path().join("a.mp4"), dir.path().join("next"));
    let mut seed = 0x9e37_79b9_u32;
    let mut below = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    let film = |mark: u32, length: usize| {
        let mut film = [HEAD, &mark.to_le_bytes()].concat();
        film.resize(length, mark as u8);
        film
    };
    std::fs::write(&path, film(0, 60)).expect("a film");
    let mut held = Vec::new();
    let (mut played, mut refused) = (0, 0);
    for mark in 1..400 {
        let most = [100, 1 << 20][below(2) as usize];
        let state = FileState { most, ..FileState::now(&path) };
        for _ in 0..below(3) {
            let length = 60 + below(100) as usize;
            match below(3) {
                0 => std::fs::write(&path, film(mark, length)).expect("written"),
                1 => {
                    std::fs::write(&next, film(mark, length)).expect("written");
                    std::fs::rename(&next, &path).expect("replaced");
                }
                _ => {
                    let mut file = std::fs::File::options().append(true).open(&path).expect("the film");
                    file.write_all(&vec![0; length]).expect("written");
                }
            }
        }
        let data = Data::File { path: path.clone(), state };
        let loaded = nd_preview::read(&data, "a.mp4", "", &Cancel::default());
        match loaded.content {
            Ok(Content::Video(film)) => {
                let stamp = loaded.stamp.expect("a stamp");
                assert!(stamp.length() <= most || Some(stamp) == state.stamp);
                played += 1;
                held.push((film, stamp.length()));
            }
            Err(Trouble::Changed) => refused += 1,
            other => panic!("{other:?}"),
        }
        if held.len() > 4 {
            held.remove(0);
        }
        for (film, length) in &held {
            assert!(film.is_pinned());
            #[cfg(target_os = "linux")]
            assert_eq!(nd_media::cut_at(film.source()), Some(*length));
            #[cfg(target_os = "macos")]
            assert_eq!(std::fs::metadata(film.source()).expect("the copy").len(), *length);
        }
    }
    assert!(played > 100 && refused > 50, "{played} played, {refused} refused");
}
