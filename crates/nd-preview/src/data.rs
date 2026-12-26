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

/// A file a player can open: the one that was read, for as long as this is kept.
#[derive(Clone, Debug)]
pub struct OnDisk {
    /// Where the file was when it was read.
    pub path: PathBuf,
    source: PathBuf,
    _file: Option<OpenedFile>,
    _copy: Option<Arc<tempfile::TempPath>>,
}

impl OnDisk {
    pub(crate) fn of(held: &Held, name: &str) -> io::Result<Self> {
        match held {
            Held::File(file) => Ok(Self {
                path: file.path().to_path_buf(),
                source: source_of(file),
                _file: Some(file.clone()),
                _copy: None,
            }),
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
        Ok(Self { path: copy.to_path_buf(), source: copy.to_path_buf(), _file: None, _copy: Some(Arc::new(copy)) })
    }

    /// What a player in this process opens. On Linux that is the file that was read, even with another
    /// one in its place by now. Elsewhere a player only takes the path.
    pub fn source(&self) -> &Path {
        &self.source
    }
}

fn source_of(file: &OpenedFile) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        let open = PathBuf::from(format!("/proc/self/fd/{}", file.file().as_raw_fd()));
        if open.exists() {
            return open;
        }
    }
    file.path().to_path_buf()
}
