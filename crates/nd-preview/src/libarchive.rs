//! libarchive for the archives no reader here takes: 7z, rar, xz and zstd tarballs, deb, rpm.
//! macOS and Windows ship it, and nearly every Linux desktop has it. It is opened at run time:
//! without it such an archive shows its icon and facts. It runs in the helper alone.

#[cfg(unix)]
use std::ffi::c_char;
use std::ffi::{c_int, c_void};
use std::io::{Read, Seek, SeekFrom};
use std::ptr::null_mut;
use std::sync::{LazyLock, mpsc};
use std::time::{Duration, Instant};

use libloading::Library;

use crate::archive::Listing;
use crate::input::Source;

type Archive = *mut c_void;
type Entry = *mut c_void;

const OK: c_int = 0;
/// The entry is usable, and something about it is off.
const WARN: c_int = -20;
const FATAL: c_int = -30;
const BLOCK: usize = 64 << 10;

/// How long listing may take. A solid archive is decompressed whole to get to its last names.
const BUDGET: Duration = Duration::from_secs(3);

/// The formats by their function's name: not `all`, which has some that read other files.
const FORMATS: [&str; 11] = ["7zip", "ar", "cab", "cpio", "gnutar", "iso9660", "lha", "rar", "rar5", "tar", "xar"];
const FILTERS: [&str; 9] = ["bzip2", "compress", "gzip", "lz4", "lzip", "lzma", "rpm", "xz", "zstd"];

type OnRead = unsafe extern "C" fn(Archive, *mut c_void, *mut *const c_void) -> isize;
type OnSeek = unsafe extern "C" fn(Archive, *mut c_void, i64, c_int) -> i64;
type OnSkip = unsafe extern "C" fn(Archive, *mut c_void, i64) -> i64;

struct Api {
    _lib: Library,
    new: unsafe extern "C" fn() -> Archive,
    supports: Vec<unsafe extern "C" fn(Archive) -> c_int>,
    set_read: unsafe extern "C" fn(Archive, OnRead) -> c_int,
    set_seek: unsafe extern "C" fn(Archive, OnSeek) -> c_int,
    set_skip: unsafe extern "C" fn(Archive, OnSkip) -> c_int,
    set_data: unsafe extern "C" fn(Archive, *mut c_void) -> c_int,
    open: unsafe extern "C" fn(Archive) -> c_int,
    next: unsafe extern "C" fn(Archive, *mut Entry) -> c_int,
    free: unsafe extern "C" fn(Archive) -> c_int,
    #[cfg(unix)]
    utf8: unsafe extern "C" fn(Entry) -> *const c_char,
    #[cfg(unix)]
    raw: unsafe extern "C" fn(Entry) -> *const c_char,
    #[cfg(windows)]
    wide: unsafe extern "C" fn(Entry) -> *const u16,
    /// Names are read through the locale, and a program's own is plain ASCII.
    #[cfg(unix)]
    locale: usize,
}

static API: LazyLock<Option<Api>> = LazyLock::new(|| unsafe {
    let lib = open_library()?;
    let supports = FILTERS.iter().map(|n| format!("archive_read_support_filter_{n}\0"));
    let supports = supports.chain(FORMATS.iter().map(|n| format!("archive_read_support_format_{n}\0")));
    Some(Api {
        new: *lib.get(b"archive_read_new\0").ok()?,
        supports: supports.filter_map(|name| lib.get(name.as_bytes()).ok().map(|f| *f)).collect(),
        set_read: *lib.get(b"archive_read_set_read_callback\0").ok()?,
        set_seek: *lib.get(b"archive_read_set_seek_callback\0").ok()?,
        set_skip: *lib.get(b"archive_read_set_skip_callback\0").ok()?,
        set_data: *lib.get(b"archive_read_set_callback_data\0").ok()?,
        open: *lib.get(b"archive_read_open1\0").ok()?,
        next: *lib.get(b"archive_read_next_header\0").ok()?,
        free: *lib.get(b"archive_read_free\0").ok()?,
        #[cfg(unix)]
        utf8: *lib.get(b"archive_entry_pathname_utf8\0").ok()?,
        #[cfg(unix)]
        raw: *lib.get(b"archive_entry_pathname\0").ok()?,
        #[cfg(windows)]
        wide: *lib.get(b"archive_entry_pathname_w\0").ok()?,
        #[cfg(unix)]
        locale: {
            let named = |name: &std::ffi::CStr| libc::newlocale(libc::LC_CTYPE_MASK, name.as_ptr(), null_mut());
            [c"C.UTF-8", c"en_US.UTF-8"].into_iter().map(named).find(|l| !l.is_null()).unwrap_or(null_mut()) as usize
        },
        _lib: lib,
    })
});

unsafe fn open_library() -> Option<Library> {
    #[cfg(target_os = "macos")]
    let names = ["/usr/lib/libarchive.2.dylib"];
    #[cfg(all(unix, not(target_os = "macos")))]
    let names = ["libarchive.so.13"];
    #[cfg(unix)]
    return names.into_iter().find_map(|name| unsafe { Library::new(name) }.ok());
    #[cfg(windows)]
    {
        use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library as Loaded};
        // The one its own `tar` uses.
        unsafe { Loaded::load_with_flags("archiveint.dll", LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok().map(Into::into)
    }
}

pub(crate) fn load() {
    LazyLock::force(&API);
}

struct Reading {
    file: Source,
    block: Vec<u8>,
    until: Instant,
}

unsafe extern "C" fn on_read(_: Archive, data: *mut c_void, block: *mut *const c_void) -> isize {
    let reading = unsafe { &mut *data.cast::<Reading>() };
    if Instant::now() > reading.until {
        return FATAL as isize;
    }
    match reading.file.read(&mut reading.block) {
        Ok(n) => {
            unsafe { *block = reading.block.as_ptr().cast() };
            n as isize
        }
        Err(_) => FATAL as isize,
    }
}

unsafe extern "C" fn on_seek(_: Archive, data: *mut c_void, by: i64, whence: c_int) -> i64 {
    let reading = unsafe { &mut *data.cast::<Reading>() };
    // The numbers of `SEEK_SET` and the others are the same everywhere.
    let to = match whence {
        0 => u64::try_from(by).ok().map(SeekFrom::Start),
        1 => Some(SeekFrom::Current(by)),
        2 => Some(SeekFrom::End(by)),
        _ => None,
    };
    to.and_then(|to| reading.file.seek(to).ok()).map_or(FATAL.into(), |at| at as i64)
}

unsafe extern "C" fn on_skip(_: Archive, data: *mut c_void, by: i64) -> i64 {
    let reading = unsafe { &mut *data.cast::<Reading>() };
    let mut skip = || {
        let at = reading.file.stream_position().ok()?;
        let end = reading.file.seek(SeekFrom::End(0)).ok()?;
        let to = at.saturating_add(u64::try_from(by).ok()?).min(end);
        reading.file.seek(SeekFrom::Start(to)).ok()?;
        Some((to - at) as i64)
    };
    skip().unwrap_or(FATAL.into())
}

/// Its names as far as they are read in [`BUDGET`]. The thread that reads on past it ends with
/// the helper.
pub(crate) fn list(file: Source) -> Option<Listing> {
    let api = API.as_ref().filter(|_| !nd_helper::is_weak())?;
    let (send, names) = mpsc::sync_channel::<String>(256);
    let until = Instant::now() + BUDGET;
    std::thread::Builder::new()
        .name("nd-archive".into())
        .spawn(move || unsafe { api.names(Reading { file, block: vec![0; BLOCK], until }, |n| send.send(n).is_ok()) })
        .ok()?;
    let mut found = Listing::default();
    while let Ok(name) = names.recv_timeout(until.saturating_duration_since(Instant::now())) {
        found.add(&name);
    }
    found.found()
}

impl Api {
    unsafe fn names(&self, mut reading: Reading, mut tell: impl FnMut(String) -> bool) {
        unsafe {
            #[cfg(unix)]
            if self.locale != 0 {
                libc::uselocale(self.locale as libc::locale_t);
            }
            let archive = (self.new)();
            if archive.is_null() {
                return;
            }
            for supports in &self.supports {
                supports(archive);
            }
            (self.set_read)(archive, on_read);
            (self.set_seek)(archive, on_seek);
            (self.set_skip)(archive, on_skip);
            (self.set_data)(archive, (&raw mut reading).cast());
            if (self.open)(archive) == OK {
                let mut entry = null_mut();
                while matches!((self.next)(archive, &mut entry), OK | WARN) {
                    if !self.name(entry).is_none_or(&mut tell) {
                        break;
                    }
                }
            }
            (self.free)(archive);
        }
    }

    #[cfg(unix)]
    unsafe fn name(&self, entry: Entry) -> Option<String> {
        let read = |name: *const c_char| {
            (!name.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned())
        };
        unsafe { read((self.utf8)(entry)).or_else(|| read((self.raw)(entry))) }
    }

    #[cfg(windows)]
    unsafe fn name(&self, entry: Entry) -> Option<String> {
        unsafe {
            let name = (self.wide)(entry);
            if name.is_null() {
                return None;
            }
            let length = (0..).take_while(|i| *name.add(*i) != 0).count();
            Some(String::from_utf16_lossy(std::slice::from_raw_parts(name, length)))
        }
    }
}
