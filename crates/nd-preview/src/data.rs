use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

use nd_components::ImageSource;
use nd_components::media::file_stamp;

/// A file's contents: on disk, or already in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Data {
    Path(PathBuf),
    /// `key` names the bytes in the image cache, so two different files must not share one.
    Bytes {
        key: String,
        bytes: Arc<[u8]>,
    },
}

impl Data {
    /// Names the contents as they are now: a file that is written again has another key.
    pub(crate) fn key(&self) -> String {
        match self {
            Data::Path(path) => format!("{:016x}:{}", file_stamp(path), path.display()),
            Data::Bytes { key, .. } => key.clone(),
        }
    }

    /// The file on disk, for the platform's players: a copy of bytes in memory, private to the
    /// user and gone once the last clone of it is.
    pub(crate) fn on_disk(&self, name: &str) -> io::Result<OnDisk> {
        let bytes = match self {
            Data::Path(path) => return Ok(OnDisk { path: path.clone(), _copy: None }),
            Data::Bytes { bytes, .. } => bytes,
        };
        let extension = std::path::Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or_default();
        let suffix = if extension.is_empty() { String::new() } else { format!(".{extension}") };
        let mut file = tempfile::Builder::new().prefix("nd-preview-").suffix(&suffix).tempfile()?;
        file.write_all(bytes)?;
        let copy = file.into_temp_path();
        Ok(OnDisk { path: copy.to_path_buf(), _copy: Some(Arc::new(copy)) })
    }

    /// The picture as the file is now.
    pub fn image(&self) -> ImageSource {
        match self {
            Data::Path(path) => ImageSource::file(path),
            Data::Bytes { key, bytes } => ImageSource::bytes(key.clone(), bytes.clone()),
        }
    }
}

/// A file a player can open.
#[derive(Clone, Debug)]
pub struct OnDisk {
    pub path: PathBuf,
    _copy: Option<Arc<tempfile::TempPath>>,
}
