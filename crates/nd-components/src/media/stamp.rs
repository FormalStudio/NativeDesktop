use std::path::Path;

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
            let mut options = std::fs::File::options();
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
    pub fn of(file: &std::fs::File) -> std::io::Result<Self> {
        Ok(Self::said(&file.metadata()?))
    }

    /// The state of the open `file`, whatever its path leads to by now.
    #[cfg(windows)]
    pub fn of(file: &std::fs::File) -> std::io::Result<Self> {
        use std::os::windows::fs::MetadataExt as _;
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

        let about = file.metadata()?;
        let mut found = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for the call, which writes to `found` alone.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut found) }?;
        let number = u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow);
        // The time it was made does not do alone: Windows gives a file put in the place of another
        // the time of the one before.
        let file = [found.dwVolumeSerialNumber.into(), number, about.creation_time(), 0];
        Ok(Self { written: about.last_write_time(), length: about.len(), file })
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
        let all: Vec<u8> =
            [self.written, self.length].into_iter().chain(self.file).flat_map(u64::to_le_bytes).collect();
        fnv1a_bytes(&all)
    }
}

/// The error for a file that is no longer in the state it was to be read in.
pub const CHANGED: &str = "it is in another state by now";

/// The state a file is to be read in. It can be in another one once it is opened: then it is read
/// up to `most` bytes long, and otherwise given up as [`CHANGED`], so nobody reads a large file
/// that was not asked for. Two are equal by their stamps.
#[derive(Clone, Copy, Debug)]
pub struct FileState {
    /// `None` for a file that was not there.
    pub stamp: Option<FileStamp>,
    pub most: u64,
}

impl PartialEq for FileState {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
    }
}

impl Eq for FileState {}

impl FileState {
    /// The state of the file at `path` as it is now, to be read in any other as well.
    pub fn now(path: impl AsRef<Path>) -> Self {
        Self { stamp: FileStamp::at(path), most: u64::MAX }
    }

    /// Opens the file at `path` to read, in this state or a short enough one.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(&self, path: impl AsRef<Path>) -> std::io::Result<std::fs::File> {
        let file = nd_helper::open(path)?;
        if self.most < u64::MAX {
            let found = FileStamp::of(&file)?;
            if Some(found) != self.stamp && found.length > self.most {
                return Err(std::io::Error::other(CHANGED));
            }
        }
        Ok(file)
    }

    pub(super) fn name(&self) -> u64 {
        self.stamp.map_or(0, |stamp| stamp.name())
    }
}
