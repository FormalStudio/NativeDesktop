//! The one place where a video or sound file is opened to be played.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A file that starts like a recording, open, and how much of it may be read. Whatever looks at it or plays
/// it goes on with this one, so another file in its place is never played for the one that was checked.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Recording {
    pub(crate) path: PathBuf,
    pub(crate) file: File,
    /// The bytes that may be read, where there is a limit.
    #[cfg(target_os = "linux")]
    pub(crate) length: Option<u64>,
    /// Its first bytes.
    pub(crate) head: Vec<u8>,
}

impl Recording {
    /// Opens the file at `path`, and refuses one that is no recording. Of a path that is a `Cut` no more is
    /// read than that is of.
    pub fn open(path: &Path) -> Result<Self, String> {
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        #[cfg(target_os = "linux")]
        let cut = crate::Cut::at(path);
        #[cfg(target_os = "linux")]
        let length = cut.as_ref().and_then(crate::Cut::length);
        let file = File::open(path).map_err(failed)?;
        let mut head = Vec::new();
        let most = crate::HEAD as u64;
        #[cfg(target_os = "linux")]
        let most = length.unwrap_or(u64::MAX).min(most);
        (&file).take(most).read_to_end(&mut head).map_err(failed)?;
        if !crate::is_media(&head) {
            return Err(format!("{}: no video or sound", path.display()));
        }
        Ok(Self {
            path: path.into(),
            file,
            #[cfg(target_os = "linux")]
            length,
            head,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::Cut;

    #[test]
    fn the_first_look_at_a_file_reads_no_further_than_its_cut() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"\0\0\0\x20ftypisom").unwrap();
        let cut = Cut::new(&file, 12).unwrap();
        file.write_all(&[7; 20_000]).unwrap();
        assert_eq!(Recording::open(cut.path()).unwrap().head, b"\0\0\0\x20ftypisom");
        assert!(crate::check_file(cut.path()).is_ok());
        assert_eq!(Recording::open(Cut::live(&file).unwrap().path()).unwrap().head.len(), crate::HEAD);
        let short = Cut::new(&file, 6).unwrap();
        assert!(crate::check_file(short.path()).is_err(), "what makes it one comes after its end");
    }

    /// The path is written over between the look at it and its player.
    #[test]
    fn a_recording_is_the_file_that_was_looked_at() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, b"\0\0\0\x20ftypisom").unwrap();
        let mut recording = Recording::open(&path).unwrap();
        std::fs::write(dir.path().join("b"), "#EXTM3U").unwrap();
        std::fs::rename(dir.path().join("b"), &path).unwrap();
        std::io::Seek::rewind(&mut recording.file).unwrap();
        let mut all = Vec::new();
        recording.file.read_to_end(&mut all).unwrap();
        assert_eq!(all, recording.head);
    }
}
