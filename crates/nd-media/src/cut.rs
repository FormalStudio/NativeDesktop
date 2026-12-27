//! An open file under a path of this process, for a player that is told a path.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

static CUTS: Mutex<Vec<Weak<Entry>>> = Mutex::new(Vec::new());

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    length: Option<u64>,
    /// The path is this one's alone while the descriptor in it is open.
    _file: File,
}

/// An open file under a path of this process, and how much of it may be read. [`Recording`](crate::Recording)
/// reads no more than that, whatever is appended to the file, for as long as a clone of this is kept. Who else
/// opens the path gets all of the file.
#[derive(Clone, Debug)]
pub struct Cut(Arc<Entry>);

impl Cut {
    /// The first `length` bytes of `file`.
    pub fn new(file: &File, length: u64) -> io::Result<Self> {
        Self::of(file, Some(length))
    }

    /// All of `file`, and what is appended to it.
    pub fn live(file: &File) -> io::Result<Self> {
        Self::of(file, None)
    }

    fn of(file: &File, length: Option<u64>) -> io::Result<Self> {
        let file = file.try_clone()?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        path.metadata()?;
        let cut = Arc::new(Entry { path, length, _file: file });
        CUTS.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&cut));
        Ok(Self(cut))
    }

    /// The one that `path` is of. Who opens the path on another thread keeps this until then: the number in
    /// the path is another file's soon after the last clone went.
    pub fn at(path: &Path) -> Option<Self> {
        // The last clone may go here, and that takes the lock.
        let cuts: Vec<_> =
            CUTS.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(Weak::upgrade).collect();
        cuts.into_iter().find(|cut| cut.path == path).map(Self)
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// How much of it may be read, where there is a limit.
    pub fn length(&self) -> Option<u64> {
        self.0.length
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        CUTS.lock().unwrap_or_else(PoisonError::into_inner).retain(|cut| cut.strong_count() > 0);
    }
}

/// How much of the file at `path` may be read, where that is a [`Cut`] with a limit.
pub fn cut_at(path: &Path) -> Option<u64> {
    Cut::at(path)?.length()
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
        let kept = Cut::at(&was).unwrap();
        drop(one);
        assert_eq!(cut_at(&was), Some(4));
        drop(kept);
        assert_eq!((cut_at(&was), cut_at(two.path())), (None, Some(9)));
        let live = Cut::live(&file).unwrap();
        assert!(Cut::at(live.path()).is_some_and(|cut| cut.length().is_none()));
    }
}
