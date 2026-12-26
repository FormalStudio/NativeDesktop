use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nd_components::media::{FileState, OpenedFile};

use crate::input::Held;

/// A file's contents: on disk, or already in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Data {
    /// The file there, whatever state it is in.
    Path(PathBuf),
    /// The file there in one state, for an app that has looked at it: see [`FileState`].
    File { path: PathBuf, state: FileState },
    /// `key` names the bytes in the image cache, so two different files must not share one.
    Bytes { key: String, bytes: Arc<[u8]> },
}

impl Data {
    /// Where the file is, for one on disk.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Data::Path(path) | Data::File { path, .. } => Some(path),
            Data::Bytes { .. } => None,
        }
    }
}

/// A file a player can open, for as long as this is kept: the one that was read, where
/// [`is_pinned`](Self::is_pinned) says so.
#[derive(Clone, Debug)]
pub struct OnDisk {
    /// Where the file was when it was read.
    pub path: PathBuf,
    source: PathBuf,
    is_pinned: bool,
    _file: Option<OpenedFile>,
    _copy: Option<Kept>,
}

impl OnDisk {
    pub(crate) fn of(held: &Held, name: &str) -> io::Result<Self> {
        match held {
            Held::File(file) => {
                let by_path = Self { _file: Some(file.clone()), ..Self::by_path(file.path()) };
                Ok(match pinned(file) {
                    Some((source, _copy)) => Self { source, is_pinned: true, _copy, ..by_path },
                    None => by_path,
                })
            }
            Held::Bytes(bytes) => Self::copy(bytes, name),
        }
    }

    /// A copy of bytes in memory, private to the user and gone once the last clone of it is.
    fn copy(bytes: &[u8], name: &str) -> io::Result<Self> {
        let extension = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or_default();
        let suffix = if extension.is_empty() { String::new() } else { format!(".{extension}") };
        let mut file = tempfile::Builder::new().prefix("nd-preview-").suffix(&suffix).tempfile()?;
        file.write_all(bytes)?;
        let copy = file.into_temp_path();
        let by_path = Self::by_path(&copy);
        Ok(Self { is_pinned: true, _copy: Some(Arc::new(copy)), ..by_path })
    }

    /// The file that is at `path` when a player opens it.
    pub fn by_path(path: &Path) -> Self {
        Self { path: path.into(), source: path.into(), is_pinned: false, _file: None, _copy: None }
    }

    /// What a player in this process opens.
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// Whether [`source`](Self::source) leads to the file that was read, even with another one in its
    /// place by now. Otherwise it is the path, and whoever waits before he plays it reads it again.
    pub fn is_pinned(&self) -> bool {
        self.is_pinned
    }
}

type Kept = Arc<tempfile::TempPath>;

/// A path that leads to the open `file` whatever happens to its own, with what has to be kept for it.
/// `None` where the system has none.
fn pinned(file: &OpenedFile) -> Option<(PathBuf, Option<Kept>)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        let open = PathBuf::from(format!("/proc/self/fd/{}", file.file().as_raw_fd()));
        open.exists().then_some((open, None))
    }
    #[cfg(target_os = "macos")]
    {
        let copy = Arc::new(clone_of(file).ok()?);
        Some((copy.to_path_buf(), Some(copy)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = file;
        None
    }
}

/// A copy that shares the blocks of `file` until either is written, so it costs no more than its name.
/// Only a file system that can do that makes one, and only of its own files.
#[cfg(target_os = "macos")]
fn clone_of(file: &OpenedFile) -> io::Result<tempfile::TempPath> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;

    // The player goes by the extension.
    let extension = file.path().extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let clone = tempfile::Builder::new().prefix("nd-preview-").suffix(&extension).make(|path| {
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: the descriptor is open and the path ends in a zero for the length of the call.
        let made = unsafe { libc::fclonefileat(file.file().as_raw_fd(), libc::AT_FDCWD, path.as_ptr(), 0) };
        if made == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    })?;
    Ok(clone.into_temp_path())
}
