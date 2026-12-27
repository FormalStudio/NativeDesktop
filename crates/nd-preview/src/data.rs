use std::any::Any;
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
/// [`is_pinned`](Self::is_pinned) says so. One that was asked for with a limit is played no further than
/// it went when it was opened.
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
    /// The file that is `held` of `data`, for a player.
    pub(crate) fn of(held: &Held, data: &Data, name: &str) -> io::Result<Self> {
        match held {
            Held::File(file) => {
                let by_path = Self { _file: Some(file.clone()), ..Self::by_path(file.path()) };
                let has_limit = matches!(data, Data::File { state, .. } if state.most < u64::MAX);
                Ok(match pinned(file, has_limit) {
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

    /// What a player in this process opens. nd's own keep to the limit; another one that opens this on
    /// Linux gets all that the file has by then.
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// Whether [`source`](Self::source) leads to the file that was read, even with another one in its
    /// place by now. Otherwise it is the path: read the file again before a player opens it later, and see
    /// whether it is still the same once one did.
    pub fn is_pinned(&self) -> bool {
        self.is_pinned
    }
}

type Kept = Arc<dyn Any + Send + Sync>;

/// A path that leads to the open `file` whatever happens to its own, with what has to be kept for it.
/// Where it `has_limit`, a player gets no more than the file had when it was opened. `None` where the
/// system has none.
fn pinned(file: &OpenedFile, has_limit: bool) -> Option<(PathBuf, Option<Kept>)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        if has_limit {
            let cut = nd_media::Cut::new(file.file(), file.stamp().length()).ok()?;
            return Some((cut.path().to_path_buf(), Some(Arc::new(cut))));
        }
        let open = PathBuf::from(format!("/proc/self/fd/{}", file.file().as_raw_fd()));
        open.exists().then_some((open, None))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = has_limit;
        let copy = clone_of(file).ok()?;
        Some((copy.to_path_buf(), Some(Arc::new(copy))))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (file, has_limit);
        None
    }
}

/// A copy that shares the blocks of `file` until either is written, so it costs no more than its name. It
/// ends where the file did when that was opened.
/// Only a file system that can do that makes one, and only of its own files.
#[cfg(target_os = "macos")]
fn clone_of(file: &OpenedFile) -> io::Result<tempfile::TempPath> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::PermissionsExt as _;

    // The player goes by the extension.
    let extension = file.path().extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let clone = tempfile::Builder::new()
        .prefix("nd-preview-")
        .suffix(&extension)
        .make(|path| {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
            // SAFETY: the descriptor is open and the path ends in a zero for the length of the call.
            let made = unsafe { libc::fclonefileat(file.file().as_raw_fd(), libc::AT_FDCWD, path.as_ptr(), 0) };
            if made == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        })?
        .into_temp_path();
    if clone.metadata()?.len() > file.stamp().length() {
        std::fs::set_permissions(&clone, std::fs::Permissions::from_mode(0o600))?;
        std::fs::File::options().write(true).open(&clone)?.set_len(file.stamp().length())?;
    }
    Ok(clone)
}
