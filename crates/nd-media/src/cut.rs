//! An open file as far as it went at one moment, for a player that is told a path.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

static CUTS: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

/// The first bytes of an open file under a path of this process. [`Guard`](crate::Guard) plays no more
/// than those, whatever is appended to the file, for as long as this is kept. Who else opens the path gets
/// all of the file.
#[derive(Debug)]
pub struct Cut {
    path: PathBuf,
    /// The path is this one's alone while the descriptor in it is open.
    _file: File,
}

impl Cut {
    pub fn new(file: &File, length: u64) -> io::Result<Self> {
        let file = file.try_clone()?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        path.metadata()?;
        CUTS.lock().unwrap_or_else(PoisonError::into_inner).push((path.clone(), length));
        Ok(Self { path, _file: file })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Cut {
    fn drop(&mut self) {
        CUTS.lock().unwrap_or_else(PoisonError::into_inner).retain(|(path, _)| *path != self.path);
    }
}

/// How much of the file at `path` may be read, where that is a [`Cut`].
pub fn cut_at(path: &Path) -> Option<u64> {
    let cuts = CUTS.lock().unwrap_or_else(PoisonError::into_inner);
    cuts.iter().find(|(cut, _)| cut == path).map(|(_, length)| *length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_cut_for_as_long_as_somebody_keeps_it() {
        let file = tempfile::tempfile().unwrap();
        let (one, two) = (Cut::new(&file, 4).unwrap(), Cut::new(&file, 9).unwrap());
        assert_eq!((cut_at(one.path()), cut_at(two.path())), (Some(4), Some(9)));
        let was = one.path().to_path_buf();
        drop(one);
        assert_eq!((cut_at(&was), cut_at(two.path())), (None, Some(9)));
    }
}
