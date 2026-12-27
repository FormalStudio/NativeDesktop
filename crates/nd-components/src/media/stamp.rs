use std::fs::File;
use std::path::Path;
use std::sync::{Arc, Weak};

use nd_helper::FromStart;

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

    /// Whether `now` differs from this in no more than the time of its last change, which a file also gets
    /// when a name of it goes: so it is for one that another was put in the place of. A program that
    /// writes a file and sets its time back leaves the same.
    #[cfg(not(target_arch = "wasm32"))]
    fn may_be(&self, now: &Self) -> bool {
        let but_changed = |mut stamp: Self| {
            stamp.file[2] = 0;
            stamp
        };
        cfg!(unix) && but_changed(*self) == but_changed(*now)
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

/// A file is no longer in the state it was to be read in, or was written while it was read. It comes in
/// an [`std::io::Error`].
#[derive(Debug)]
struct Changed;

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(CHANGED)
    }
}

impl std::error::Error for Changed {}

const CHANGED: &str = "the file is in another state";

/// What a picture fails with for the `error` of its file at `path`.
pub fn not_read(path: &Path, error: &std::io::Error) -> String {
    let why = if error.get_ref().is_some_and(|e| e.is::<Changed>()) { CHANGED } else { NOT_OPENED };
    format!("{why}: {}: {error}", path.display())
}

/// Whether `error`, from [`not_read`], is that the file is no longer in the state it was to be read in.
pub fn is_changed(error: &str) -> bool {
    error.starts_with(CHANGED)
}

/// The state a file is to be read in. It can be in another one once it is opened: then it is read
/// if it is no more than `most` bytes long, and otherwise given up, so nobody reads a large file
/// that was not asked for. Who reads it asks [`OpenedFile::check`] afterwards, for one that is written
/// on meanwhile.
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
            return Err(std::io::Error::other(Changed));
        }
        Ok(OpenedFile { path: Arc::from(path), stamp, links: links_of(&file)?, print: None, file: Arc::new(file) })
    }

    /// Its name in the key of a cache.
    pub(super) fn name(&self) -> String {
        format!("{:016x}-{:x}", self.stamp.map_or(0, |stamp| stamp.name()), self.most)
    }
}

/// How many names an open file has. Where that says nothing of its stamp it is not asked for.
#[cfg(not(target_arch = "wasm32"))]
fn links_of(file: &File) -> std::io::Result<u64> {
    #[cfg(unix)]
    return Ok(std::os::unix::fs::MetadataExt::nlink(&file.metadata()?));
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(0)
    }
}

/// A file that is open, and the state it was opened in. It stays open for as long as a clone of
/// this is kept, which does not keep others from writing to it: see [`check`](Self::check).
#[derive(Clone, Debug)]
pub struct OpenedFile {
    path: Arc<Path>,
    stamp: FileStamp,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    links: u64,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    print: Option<u64>,
    file: Arc<File>,
}

/// The longest file that a print is taken of: it is read whole for that.
#[cfg(not(target_arch = "wasm32"))]
const PRINTED: u64 = 64 << 20;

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

    /// Reads it as far as it went when it was opened: what is appended since is not in the bytes that
    /// the stamp is of, and may be more than was asked for.
    pub fn reader(&self) -> FromStart<&File> {
        FromStart::new(&self.file, self.stamp.length)
    }

    /// An error, for [`not_read`], when the file was written since it was opened. What was read of it
    /// before this is of its [`stamp`](Self::stamp) only where this finds nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn check(&self) -> std::io::Result<()> {
        let now = FileStamp::of(&self.file)?;
        let is_kept = now == self.stamp
            || self.stamp.may_be(&now)
                && links_of(&self.file)? < self.links
                && self.print.is_some()
                && self.print_in(now) == self.print;
        if is_kept { Ok(()) } else { Err(std::io::Error::other(Changed)) }
    }

    /// What tells its bytes from others, when the file is in the state `stamp` before and after they are
    /// read. `None` for a long one as well.
    #[cfg(not(target_arch = "wasm32"))]
    fn print_in(&self, stamp: FileStamp) -> Option<u64> {
        use std::hash::Hasher as _;
        use std::io::Read as _;

        let is_so = || FileStamp::of(&self.file).is_ok_and(|now| now == stamp);
        if stamp.length > PRINTED || !is_so() {
            return None;
        }
        let (mut print, mut reader) = (std::hash::DefaultHasher::new(), self.reader());
        let mut part = vec![0; 128 << 10];
        loop {
            match reader.read(&mut part) {
                Ok(0) => break,
                Ok(read) => print.write(&part[..read]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        is_so().then(|| print.finish())
    }

    /// The file as it is, for a picture of it. It is read once here, unless it is a long one: by its bytes
    /// it is still known once another file was put in its place.
    pub fn version(&self) -> FileVersion {
        #[cfg(not(target_arch = "wasm32"))]
        let print = self.print.or_else(|| self.print_in(self.stamp));
        #[cfg(target_arch = "wasm32")]
        let print = None;
        FileVersion { print, is_changing: false, ..self.version_of_changing() }
    }

    /// This one for a file that is written all the time, of which no version can be had: while it is
    /// open it is read as it is then, up to the length it was opened with.
    pub fn version_of_changing(&self) -> FileVersion {
        FileVersion {
            path: self.path.clone(),
            stamp: self.stamp,
            links: self.links,
            print: None,
            file: Arc::downgrade(&self.file),
            is_changing: true,
        }
    }
}

/// One version of a file, from [`OpenedFile::version`]. It does not keep the file open: while an
/// [`OpenedFile`] does, this reads that one, whatever the path leads to by then, and after that
/// the path's. Either is read only in the same state.
#[derive(Clone, Debug)]
pub struct FileVersion {
    path: Arc<Path>,
    stamp: FileStamp,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    links: u64,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    print: Option<u64>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    file: Weak<File>,
    pub(super) is_changing: bool,
}

impl PartialEq for FileVersion {
    fn eq(&self, other: &Self) -> bool {
        (self.stamp, self.is_changing) == (other.stamp, other.is_changing) && self.path == other.path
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

    /// The file, when somebody still has it open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn held(&self) -> Option<Arc<File>> {
        self.file.upgrade()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn open(&self) -> std::io::Result<OpenedFile> {
        if let Some(file) = self.file.upgrade() {
            let (path, print) = (self.path.clone(), self.print);
            let opened = OpenedFile { path, stamp: self.stamp, links: self.links, print, file };
            return if self.is_changing { Ok(opened) } else { opened.check().map(|()| opened) };
        }
        let opened = FileState::ANY.open(&self.path)?;
        if opened.stamp == self.stamp { Ok(opened) } else { Err(std::io::Error::other(Changed)) }
    }
}
