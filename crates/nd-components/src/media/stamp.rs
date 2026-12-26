use std::fs::File;
use std::path::Path;
use std::sync::{Arc, Weak};

use super::decode::NOT_OPENED;
use super::pipeline::fnv1a_bytes;

/// One state of a file: when it was last written, its length and which file it is, with what else
/// the system says that a program cannot set back. A file put in the place of another can have the
/// length and time of the one before, and still has another stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileStamp {
    written: u64,
    length: u64,
    file: [u64; 4],
}

impl FileStamp {
    /// The state of the file or folder at `path`. `None` where there is none, and on the web.
    pub fn at(path: impl AsRef<Path>) -> Option<Self> {
        #[cfg(unix)]
        return Some(Self::said(&std::fs::metadata(path).ok()?));
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
            // No access is asked for, so it opens a file that another program holds as well. The flag
            // is for folders.
            let mut options = File::options();
            options.access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
            Self::of(&options.open(path).ok()?).ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            None
        }
    }

    /// The state of the open `file`, whatever its path leads to by now.
    #[cfg(unix)]
    pub fn of(file: &File) -> std::io::Result<Self> {
        Ok(Self::said(&file.metadata()?))
    }

    /// The state of the open `file`, whatever its path leads to by now.
    #[cfg(windows)]
    pub fn of(file: &File) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::{FILETIME, HANDLE};
        use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

        let mut found = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for the call, which writes to `found` alone.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut found) }?;
        let both = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        let time = |time: FILETIME| both(time.dwHighDateTime, time.dwLowDateTime);
        let number = both(found.nFileIndexHigh, found.nFileIndexLow);
        // The time it was made does not do alone: Windows gives a file put in the place of another
        // the time of the one before.
        let file = [found.dwVolumeSerialNumber.into(), number, time(found.ftCreationTime), 0];
        Ok(Self { written: time(found.ftLastWriteTime), length: both(found.nFileSizeHigh, found.nFileSizeLow), file })
    }

    #[cfg(unix)]
    fn said(about: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;
        let nanoseconds = |seconds: i64, rest: i64| seconds.wrapping_mul(1_000_000_000).wrapping_add(rest) as u64;
        Self {
            written: nanoseconds(about.mtime(), about.mtime_nsec()),
            length: about.len(),
            file: [about.dev(), about.ino(), nanoseconds(about.ctime(), about.ctime_nsec()), 0],
        }
    }

    /// The file's length in bytes.
    pub fn length(&self) -> u64 {
        self.length
    }

    /// A short name for it, for the key of a cache.
    pub fn name(&self) -> u64 {
        let [a, b, c, d] = self.file;
        let all = [self.written, self.length, a, b, c, d].map(u64::to_le_bytes);
        fnv1a_bytes(all.as_flattened())
    }
}

/// The error for a file that is no longer in the state it was to be read in.
const CHANGED: &str = "it is in another state by now";

/// Whether `error`, a picture's, is that its file is no longer in the state it was to be read in.
pub fn is_changed(error: &str) -> bool {
    error.starts_with(NOT_OPENED) && error.ends_with(CHANGED)
}

/// The state a file is to be read in. It can be in another one once it is opened: then it is read
/// if it is no more than `most` bytes long, and otherwise given up, so nobody reads a large file
/// that was not asked for. The length is the one it has when it is opened: one that is written on
/// while it is read may bring more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileState {
    /// `None` for a file that was not there.
    pub stamp: Option<FileStamp>,
    pub most: u64,
}

impl FileState {
    /// Whatever state the file is in.
    pub const ANY: Self = Self { stamp: None, most: u64::MAX };

    /// The state of the file at `path` as it is now, to be read in any other as well.
    pub fn now(path: impl AsRef<Path>) -> Self {
        Self { stamp: FileStamp::at(path), most: u64::MAX }
    }

    /// Whether a file that was opened in the state `found` may be read.
    pub fn allows(&self, found: FileStamp) -> bool {
        self.stamp == Some(found) || found.length <= self.most
    }

    /// Opens the file at `path` to read, in this state or a short enough one.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(&self, path: impl AsRef<Path>) -> std::io::Result<OpenedFile> {
        let path = path.as_ref();
        let file = nd_helper::open(path)?;
        let stamp = FileStamp::of(&file)?;
        if !self.allows(stamp) {
            return Err(std::io::Error::other(CHANGED));
        }
        Ok(OpenedFile { path: Arc::from(path), stamp, file: Arc::new(file) })
    }

    /// Its name in the key of a cache.
    pub(super) fn name(&self) -> String {
        format!("{:016x}-{:x}", self.stamp.map_or(0, |stamp| stamp.name()), self.most)
    }
}

/// A file that is open, and the state it was opened in. It stays open for as long as a clone of
/// this is kept.
#[derive(Clone, Debug)]
pub struct OpenedFile {
    path: Arc<Path>,
    stamp: FileStamp,
    file: Arc<File>,
}

impl OpenedFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The state it was opened in, which need not be the one that was asked for.
    pub fn stamp(&self) -> FileStamp {
        self.stamp
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn version(&self) -> FileVersion {
        FileVersion { path: self.path.clone(), stamp: self.stamp, file: Arc::downgrade(&self.file) }
    }
}

/// One version of a file, from [`OpenedFile::version`]. It does not keep the file open: while an
/// [`OpenedFile`] does, this reads that one, whatever the path leads to by then, and after that
/// the path's, if it is still in the same state.
#[derive(Clone, Debug)]
pub struct FileVersion {
    path: Arc<Path>,
    stamp: FileStamp,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    file: Weak<File>,
}

impl PartialEq for FileVersion {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp && self.path == other.path
    }
}

impl Eq for FileVersion {}

impl FileVersion {
    pub fn path(&self) -> &Arc<Path> {
        &self.path
    }

    pub fn stamp(&self) -> FileStamp {
        self.stamp
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn open(&self) -> std::io::Result<OpenedFile> {
        if let Some(file) = self.file.upgrade() {
            return Ok(OpenedFile { path: self.path.clone(), stamp: self.stamp, file });
        }
        let opened = FileState::ANY.open(&self.path)?;
        if opened.stamp == self.stamp { Ok(opened) } else { Err(std::io::Error::other(CHANGED)) }
    }
}
