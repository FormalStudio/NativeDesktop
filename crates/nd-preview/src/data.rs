use std::any::Any;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nd_components::media::{FileState, OpenedFile, TOO_LARGE, not_read};

use crate::input::{Cancel, Held};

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
/// [`is_pinned`](Self::is_pinned) says so. One that was asked for with a limit is always that one, and is
/// played no further than it went when it was opened.
#[derive(Clone, Debug)]
pub struct OnDisk {
    /// Where the file was when it was read.
    pub path: PathBuf,
    source: PathBuf,
    is_pinned: bool,
    is_bounded: bool,
    _file: Option<OpenedFile>,
    _copy: Option<Kept>,
}

impl OnDisk {
    /// The file that is `held` of `data`, for a player.
    pub(crate) fn of(held: &Held, data: &Data, name: &str, cancel: &Cancel) -> Result<Self, String> {
        match held {
            Held::File(file) => {
                let by_path = Self { _file: Some(file.clone()), ..Self::by_path(file.path()) };
                let has_limit = matches!(data, Data::File { state, .. } if state.most < u64::MAX);
                match pinned(file, has_limit) {
                    Some((source, is_bounded, _copy)) => {
                        Ok(Self { source, is_pinned: true, is_bounded, _copy, ..by_path })
                    }
                    // Its player would open the path, and read whatever is there by then.
                    None if has_limit => Self::snapshot(file, cancel),
                    None => Ok(by_path),
                }
            }
            Held::Bytes(bytes) => Self::copy(bytes, name).map_err(|e| not_read(Path::new(name), &e)),
        }
    }

    /// A copy of `file` as far as it went when it was opened, for a system that has no other way to hold a
    /// player to that.
    fn snapshot(file: &OpenedFile, cancel: &Cancel) -> Result<Self, String> {
        if file.stamp().length() > COPIED {
            return Err(TOO_LARGE.into());
        }
        let failed = |e: io::Error| not_read(file.path(), &e);
        let mut copy = temporary(file.path()).map_err(failed)?;
        let mut reader = file.reader();
        loop {
            cancel.check()?;
            if io::copy(&mut (&mut reader).take(1 << 20), &mut copy).map_err(failed)? == 0 {
                break;
            }
        }
        Ok(Self { path: file.path().into(), ..Self::kept(copy) })
    }

    /// A copy of bytes in memory, private to the user and gone once the last clone of it is.
    fn copy(bytes: &[u8], name: &str) -> io::Result<Self> {
        let mut file = temporary(Path::new(name))?;
        file.write_all(bytes)?;
        Ok(Self::kept(file))
    }

    fn kept(copy: tempfile::NamedTempFile) -> Self {
        let copy = copy.into_temp_path();
        let by_path = Self::by_path(&copy);
        Self { is_pinned: true, is_bounded: true, _copy: Some(Arc::new(copy)), ..by_path }
    }

    /// The file that is at `path` when a player opens it.
    pub fn by_path(path: &Path) -> Self {
        Self { path: path.into(), source: path.into(), is_pinned: false, is_bounded: false, _file: None, _copy: None }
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

    /// Whether a player gets no more than the file had when it was opened. Of another one it plays what is
    /// written meanwhile as well.
    pub fn is_bounded(&self) -> bool {
        self.is_bounded
    }
}

/// The longest file that is copied for a player.
const COPIED: u64 = 256 << 20;

/// A file private to the user, with the extension of `like`, which a player goes by.
fn temporary(like: &Path) -> io::Result<tempfile::NamedTempFile> {
    let extension = like.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    tempfile::Builder::new().prefix("nd-preview-").suffix(&extension).tempfile()
}

type Kept = Arc<dyn Any + Send + Sync>;

/// A path that leads to the open `file` whatever happens to its own, with what has to be kept for it.
/// Where it `has_limit`, a player gets no more than the file had when it was opened, and the answer says
/// whether that is so. `None` where the system has none.
fn pinned(file: &OpenedFile, has_limit: bool) -> Option<(PathBuf, bool, Option<Kept>)> {
    #[cfg(target_os = "linux")]
    {
        use nd_media::Cut;
        let cut = if has_limit { Cut::new(file.file(), file.stamp().length()) } else { Cut::live(file.file()) };
        let cut = cut.ok()?;
        Some((cut.path().to_path_buf(), has_limit, Some(Arc::new(cut))))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = has_limit;
        let copy = clone_of(file).ok()?;
        Some((copy.to_path_buf(), true, Some(Arc::new(copy))))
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// For a system whose player only takes a path: what comes after the file was opened is not played, and
    /// neither is another file in its place.
    #[test]
    fn a_copy_for_a_player_has_what_the_file_had_when_it_was_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, "as it was").unwrap();
        let file = FileState::now(&path).open(&path).unwrap();
        std::fs::File::options().append(true).open(&path).unwrap().write_all(b" and more").unwrap();
        let copy = OnDisk::snapshot(&file, &Cancel::default()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(std::fs::read(copy.source()).unwrap(), b"as it was");
        assert!(copy.is_pinned() && copy.is_bounded() && copy.path == path);
        assert_eq!(copy.source().extension(), path.extension());

        let cancel = Cancel::default();
        cancel.cancel();
        assert!(OnDisk::snapshot(&file, &cancel).is_err());
        let long = dir.path().join("long.mp4");
        std::fs::File::create(&long).unwrap().set_len(COPIED + 1).unwrap();
        let long = FileState::ANY.open(&long).unwrap();
        assert_eq!(OnDisk::snapshot(&long, &Cancel::default()).unwrap_err(), TOO_LARGE);
    }
}
