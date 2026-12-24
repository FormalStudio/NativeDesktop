use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use std::path::PathBuf;
use std::sync::Arc;

use nd_components::ImageSource;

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

pub(crate) trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}

impl Data {
    pub(crate) fn open(&self) -> io::Result<Box<dyn Source>> {
        Ok(match self {
            Data::Path(path) => Box::new(BufReader::new(File::open(path)?)),
            Data::Bytes { bytes, .. } => Box::new(Cursor::new(bytes.clone())),
        })
    }

    /// Up to `max` bytes from the start, and whether there are more.
    pub(crate) fn head(&self, max: usize) -> io::Result<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        self.open()?.take(max as u64 + 1).read_to_end(&mut out)?;
        let more = out.len() > max;
        out.truncate(max);
        Ok((out, more))
    }

    /// The whole file, refused past `max` bytes.
    pub(crate) fn whole(&self, max: usize) -> Result<Arc<[u8]>, String> {
        if let Data::Bytes { bytes, .. } = self {
            return Ok(bytes.clone());
        }
        let (bytes, more) = self.head(max).map_err(|e| e.to_string())?;
        if more { Err("too large to show".to_owned()) } else { Ok(Arc::from(bytes)) }
    }

    pub(crate) fn key(&self) -> String {
        match self {
            Data::Path(path) => path.display().to_string(),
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

    pub fn image(&self) -> ImageSource {
        match self {
            Data::Path(path) => ImageSource::path(path),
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
