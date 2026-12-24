use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use flate2::read::GzDecoder;
use nd_core::time::Instant;

use crate::data::Data;

/// The names in an archive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub names: Vec<String>,
    /// How many there are, or were counted before the time ran out.
    pub total: usize,
}

const LISTED: usize = 2000;
/// How long counting past the listed names may take.
const COUNT_BUDGET: Duration = Duration::from_millis(300);
/// Stepping to the next header of a tar decompresses the whole entry before it, so one huge
/// member would hold the reader for as long as that takes.
const TIME_BUDGET: Duration = Duration::from_secs(2);
const READ_BUDGET: u64 = 512 << 20;
const TOOL_BUDGET: Duration = Duration::from_secs(3);

pub(crate) fn list(data: &Data, name: &str) -> Option<Listing> {
    let (head, _) = data.head(512).ok()?;
    if head.starts_with(b"PK") {
        return zip(data);
    }
    if head.starts_with(&[0x1f, 0x8b])
        && let Some(found) = tar(GzDecoder::new(data.open().ok()?))
    {
        return Some(found);
    }
    if head.get(257..262) == Some(b"ustar") || name.to_ascii_lowercase().ends_with(".tar") {
        return tar(data.open().ok()?);
    }
    match data {
        Data::Path(path) => by_tool(path),
        Data::Bytes { .. } => None,
    }
}

fn zip(data: &Data) -> Option<Listing> {
    let zip = zip::ZipArchive::new(data.open().ok()?).ok()?;
    let names = zip.file_names().take(LISTED).map(str::to_owned).collect();
    Some(Listing { names, total: zip.len() })
}

fn tar(reader: impl Read) -> Option<Listing> {
    let started = Instant::now();
    let mut archive = tar::Archive::new(Budgeted { inner: reader, started, read: 0 });
    let mut found = Listing::default();
    for entry in archive.entries().ok()? {
        let Ok(entry) = entry else { break };
        found.total += 1;
        if found.names.len() < LISTED {
            found.names.push(String::from_utf8_lossy(&entry.path_bytes()).into_owned());
        } else if started.elapsed() > COUNT_BUDGET {
            break;
        }
    }
    (found.total > 0).then_some(found)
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
    let (send, lines) = mpsc::sync_channel::<String>(4096);
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let started = Instant::now();
    let mut found = Listing::default();
    while let Some(left) = TOOL_BUDGET.checked_sub(started.elapsed()) {
        let Ok(line) = lines.recv_timeout(left) else { break };
        found.total += 1;
        if found.names.len() < LISTED {
            found.names.push(line);
        }
    }
    drop(lines);
    let _ = child.kill();
    let _ = child.wait();
    (found.total > 0).then_some(found)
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
}
