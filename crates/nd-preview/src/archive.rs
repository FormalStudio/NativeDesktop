use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use flate2::read::GzDecoder;
use nd_core::time::Instant;
use serde::{Deserialize, Serialize};
use tar::EntryType;

use crate::data::Data;
use crate::input::{Cancel, Input};

/// The names in an archive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub names: Vec<String>,
    /// How many there are, or were counted before the time ran out.
    pub total: usize,
}

const LISTED: usize = 2000;
/// Characters of a name that are shown.
const MAX_NAME: usize = 512;
/// Bytes read of a name, or of the record a tar keeps a long one in.
const MAX_RECORD: u64 = 64 << 10;
/// How long counting past the listed names may take.
const COUNT_BUDGET: Duration = Duration::from_millis(300);
/// Stepping to the next header of a tar decompresses the whole entry before it, so one huge
/// member would hold the reader for as long as that takes.
const TIME_BUDGET: Duration = Duration::from_secs(2);
const READ_BUDGET: u64 = 512 << 20;
const TOOL_BUDGET: Duration = Duration::from_secs(3);

pub(crate) fn list(data: &Data, name: &str) -> Option<Listing> {
    let file = Input { data, cancel: &Cancel::default() };
    let (head, _) = file.head(512).ok()?;
    if head.starts_with(b"PK") {
        return zip(file.open().ok()?);
    }
    if head.starts_with(&[0x1f, 0x8b])
        && let Some(found) = tar(GzDecoder::new(file.open().ok()?))
    {
        return Some(found);
    }
    if head.get(257..262) == Some(b"ustar") || name.to_ascii_lowercase().ends_with(".tar") {
        return tar(file.open().ok()?);
    }
    match data {
        Data::Path(path) => by_tool(path),
        Data::Bytes { .. } => None,
    }
}

impl Listing {
    fn add(&mut self, name: &[u8]) {
        self.total += 1;
        if self.names.len() < LISTED {
            self.names.push(shown(&String::from_utf8_lossy(name)));
        }
    }

    fn found(self) -> Option<Self> {
        (self.total > 0).then_some(self)
    }
}

fn shown(name: &str) -> String {
    match name.char_indices().nth(MAX_NAME) {
        Some((end, _)) => format!("{}\u{2026}", &name[..end]),
        None => name.to_owned(),
    }
}

/// Reads the names off a zip's directory as far as they are listed. A zip library reads all of
/// the directory first, which is as large as the file likes.
fn zip(mut file: impl Read + Seek) -> Option<Listing> {
    /// The record at the end of the file, and the longest comment behind it.
    const TAIL: u64 = 22 + 65_535;
    let length = file.seek(SeekFrom::End(0)).ok()?;
    let from = length.saturating_sub(TAIL);
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(from)).ok()?;
    file.by_ref().take(TAIL).read_to_end(&mut tail).ok()?;
    let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let number = |bytes: &[u8], at: usize, n: usize| -> Option<u64> {
        Some(bytes.get(at..at + n)?.iter().rev().fold(0, |sum, b| sum << 8 | u64::from(*b)))
    };
    let (mut total, mut size) = (number(&tail, end + 10, 2)?, number(&tail, end + 12, 4)?);
    // The directory ends where its record starts, whatever was put in front of the archive.
    let mut ends = from + end as u64;
    if (total == 0xffff || size == 0xffff_ffff)
        && let Some(locator) = end.checked_sub(20).filter(|at| tail[*at..].starts_with(b"PK\x06\x07"))
    {
        let mut record = [0; 56];
        let at = number(&tail, locator + 8, 8)?;
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut record).ok()?;
        if record.starts_with(b"PK\x06\x06") {
            (total, size, ends) = (number(&record, 32, 8)?, number(&record, 40, 8)?, at);
        }
    }
    file.seek(SeekFrom::Start(ends.checked_sub(size)?)).ok()?;
    let mut found = Listing::default();
    while (found.names.len() as u64) < total.min(LISTED as u64) {
        let mut entry = [0; 46];
        if file.read_exact(&mut entry).is_err() || !entry.starts_with(b"PK\x01\x02") {
            break;
        }
        let mut name = vec![0; number(&entry, 28, 2)? as usize];
        file.read_exact(&mut name).ok()?;
        let marked = entry[9] & 8 != 0;
        found.names.push(shown(&match String::from_utf8(name) {
            Ok(name) => name,
            Err(e) if marked => String::from_utf8_lossy(e.as_bytes()).into_owned(),
            Err(e) => e.as_bytes().iter().map(|b| old_letter(*b)).collect(),
        }));
        let after = number(&entry, 30, 2)? + number(&entry, 32, 2)?;
        file.seek(SeekFrom::Current(after as i64)).ok()?;
    }
    // A name takes the directory 46 bytes at least, so a count it has no room for is a lie.
    found.total = found.names.len().max(total.min(size / 46) as usize);
    found.found()
}

/// Code page 437, which names in a zip are in unless they are marked as UTF-8.
fn old_letter(byte: u8) -> char {
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    match byte.checked_sub(128) {
        Some(high) => HIGH.chars().nth(usize::from(high)).unwrap_or('?'),
        None => char::from(byte),
    }
}

fn tar(reader: impl Read) -> Option<Listing> {
    let started = Instant::now();
    let mut archive = tar::Archive::new(Budgeted { inner: reader, started, read: 0 });
    let mut found = Listing::default();
    // Raw, since the library reads the record of a long name into memory whole.
    let mut long: Option<Vec<u8>> = None;
    for entry in archive.entries().ok()?.raw(true) {
        let Ok(mut entry) = entry else { break };
        let kind = entry.header().entry_type();
        let mut record = |max: u64| {
            let mut out = Vec::new();
            entry.by_ref().take(max).read_to_end(&mut out).is_ok().then_some(out)
        };
        match kind {
            EntryType::GNULongName => {
                long = record(MAX_RECORD).map(|name| name.split(|b| *b == 0).next().unwrap_or_default().to_vec());
            }
            EntryType::XHeader => {
                let named = |record: Vec<u8>| {
                    let mut paths = record.split(|b| *b == b'\n').filter_map(|line| {
                        let line = line.splitn(2, |b| *b == b' ').nth(1)?;
                        line.strip_prefix(b"path=")
                    });
                    paths.next().map(<[u8]>::to_vec)
                };
                long = record(MAX_RECORD).and_then(named).or(long);
            }
            EntryType::GNULongLink | EntryType::XGlobalHeader => {}
            _ => match long.take() {
                Some(name) => found.add(&name),
                None => found.add(&entry.path_bytes()),
            },
        }
        if found.names.len() == LISTED && started.elapsed() > COUNT_BUDGET {
            break;
        }
    }
    found.found()
}

struct Budgeted<R> {
    inner: R,
    started: Instant,
    read: u64,
}

impl<R: Read> Read for Budgeted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read > READ_BUDGET || self.started.elapsed() > TIME_BUDGET {
            return Err(io::Error::other("the time for listing this archive is up"));
        }
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

/// The next line's first [`MAX_RECORD`] bytes, `None` at the end.
fn line(from: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    from.take(MAX_RECORD).read_until(b'\n', &mut out).ok().filter(|n| *n > 0)?;
    let mut rest = out.len() as u64 == MAX_RECORD && out.last() != Some(&b'\n');
    while rest {
        let mut over = Vec::new();
        from.take(MAX_RECORD).read_until(b'\n', &mut over).ok()?;
        rest = !over.is_empty() && over.last() != Some(&b'\n');
    }
    while matches!(out.last(), Some(b'\n' | b'\r')) {
        out.pop();
    }
    Some(out)
}

/// The formats only libarchive reads: 7z, rar, xz and zstd tarballs, deb, rpm. macOS and Windows
/// ship its `tar`; GNU tar, elsewhere, reads the compressed tarballs.
fn by_tool(path: &Path) -> Option<Listing> {
    ["bsdtar", "tar"].into_iter().find_map(|tool| run(&which(tool)?, path))
}

fn which(tool: &str) -> Option<PathBuf> {
    let file = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(&file)).find(|p| p.is_file())
}

fn run(tool: &Path, path: &Path) -> Option<Listing> {
    // GNU tar takes `host:name` for an archive on another machine, unless a slash comes first.
    let path = std::path::absolute(path).ok()?;
    let mut command = Command::new(tool);
    command.arg("-tf").arg(path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a console would flash over the app.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().ok()?;
    let out = child.stdout.take()?;
    let (send, lines) = mpsc::sync_channel::<Vec<u8>>(256);
    std::thread::spawn(move || {
        let mut out = BufReader::new(out);
        while let Some(name) = line(&mut out) {
            if send.send(name).is_err() {
                break;
            }
        }
    });
    let started = Instant::now();
    let mut found = Listing::default();
    while let Some(left) = TOOL_BUDGET.checked_sub(started.elapsed()) {
        let Ok(name) = lines.recv_timeout(left) else { break };
        found.add(&name);
    }
    drop(lines);
    let _ = child.kill();
    let _ = child.wait();
    found.found()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn bytes(key: &str, bytes: Vec<u8>) -> Data {
        Data::Bytes { key: key.into(), bytes: bytes.into() }
    }

    fn a_tar(names: &[&str]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for name in names {
            let mut h = tar::Header::new_gnu();
            h.set_size(2);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, &b"hi"[..]).unwrap();
        }
        b.into_inner().unwrap()
    }

    #[test]
    fn zip_tar_and_tgz_list_their_names() {
        let mut w = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for i in 0..LISTED + 5 {
            w.start_file(format!("dir/{i}"), zip::write::SimpleFileOptions::default()).unwrap();
        }
        let l = list(&bytes("a", w.finish().unwrap().into_inner()), "a.epub").unwrap();
        assert_eq!((l.names.len(), l.total, l.names[0].as_str()), (LISTED, LISTED + 5, "dir/0"));

        let raw = a_tar(&["a/one", "two"]);
        assert_eq!(list(&bytes("b", raw.clone()), "b").unwrap().names, ["a/one", "two"]);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        assert_eq!(list(&bytes("c", gz.finish().unwrap()), "c.tgz").unwrap().total, 2);
    }

    #[test]
    fn a_broken_archive_lists_nothing() {
        assert!(list(&bytes("d", b"PK\x03\x04junk".to_vec()), "a.zip").is_none());
        assert!(list(&bytes("e", b"\x1f\x8bjunk".to_vec()), "a.gz").is_none());
        assert!(list(&bytes("f", Vec::new()), "a.tar").is_none());
    }

    #[test]
    fn a_directory_is_read_only_as_far_as_it_is_listed() {
        let mut out = Vec::new();
        let entries = 60_000u32;
        for i in 0..entries {
            let mut entry = [0u8; 46];
            entry[..4].copy_from_slice(b"PK\x01\x02");
            entry[28..30].copy_from_slice(&5u16.to_le_bytes());
            entry[30..32].copy_from_slice(&1000u16.to_le_bytes());
            out.extend(entry);
            out.extend(format!("{i:05}").bytes());
            out.extend([0; 1000]);
        }
        let size = out.len() as u32;
        out.extend(b"PK\x05\x06\0\0\0\0\0\0");
        out.extend((entries as u16).to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend([0; 6]);
        struct Counted(io::Cursor<Vec<u8>>, u64);
        impl Read for Counted {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1 += n as u64;
                Ok(n)
            }
        }
        impl Seek for Counted {
            fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
                self.0.seek(to)
            }
        }
        let mut file = Counted(io::Cursor::new(out), 0);
        let found = zip(&mut file).unwrap();
        assert_eq!((found.names.len(), found.total), (LISTED, entries as usize));
        assert!(file.1 < 1 << 20, "{} bytes read", file.1);
    }

    #[test]
    fn a_long_name_is_cut_and_a_lie_about_its_length_is_not_believed() {
        let long = "n".repeat(3_000_000);
        let raw = a_tar(&[&long, "after"]);
        let names = list(&bytes("g", raw), "a.tar").unwrap().names;
        assert_eq!((names[0].chars().count(), names[1].as_str()), (MAX_NAME + 1, "after"));

        let mut lines = io::Cursor::new([&vec![b'x'; 200_000][..], b"\nsecond\r\n"].concat());
        assert_eq!(line(&mut lines).unwrap().len() as u64, MAX_RECORD);
        assert_eq!(line(&mut lines).unwrap(), b"second");
        assert_eq!(line(&mut lines), None);
    }

    #[test]
    fn names_older_than_unicode_read_as_they_were_written() {
        assert_eq!([0x81, 0x9a, 0xe1, 0xff].map(old_letter), ['ü', 'Ü', 'ß', '\u{a0}']);
        assert!((128..=255).all(|b| old_letter(b) != '?'));
    }

    /// A tar whose one member goes on for ever, by the reads and bytes taken of it.
    struct Endless {
        head: io::Cursor<Vec<u8>>,
        pause: Duration,
        read: u64,
    }

    impl Endless {
        fn new(pause: Duration) -> Self {
            let mut h = tar::Header::new_gnu();
            h.set_path("huge").unwrap();
            h.set_size(1 << 40);
            h.set_cksum();
            Self { head: io::Cursor::new(h.as_bytes().to_vec()), pause, read: 0 }
        }
    }

    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // The end of the test, not of the file.
            if self.read > 2 << 30 {
                return Ok(0);
            }
            std::thread::sleep(self.pause);
            let n = match self.head.read(buf)? {
                0 => {
                    buf.fill(0);
                    buf.len()
                }
                n => n,
            };
            self.read += n as u64;
            Ok(n)
        }
    }

    #[test]
    fn a_huge_member_ends_the_listing_by_its_bytes_and_by_time() {
        let mut fast = Endless::new(Duration::ZERO);
        assert_eq!(tar(&mut fast).unwrap().names, ["huge"]);
        assert!(fast.read < READ_BUDGET + (1 << 20), "{}", fast.read);

        let started = Instant::now();
        let mut slow = Endless::new(Duration::from_millis(20));
        assert_eq!(tar(&mut slow).unwrap().names, ["huge"]);
        assert!(started.elapsed() < TIME_BUDGET * 3, "{:?}", started.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_with_a_colon_is_a_file_here_and_no_other_machine() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("tool");
        std::fs::write(&tool, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let given = run(&tool, Path::new("host:a.7z")).unwrap().names;
        assert_eq!(given[0], "-tf");
        assert!(given[1].starts_with('/') && given[1].ends_with("/host:a.7z"), "{given:?}");
    }
}
