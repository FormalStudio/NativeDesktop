//! What a player reads in place of a file it opens by its name: some bytes made here and then a
//! part of a file that is open already.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::io::{self, Seek};
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::gst::{Handler, Object, api};

pub struct Source {
    head: Vec<u8>,
    rest: Option<Part>,
}

struct Part {
    file: File,
    from: u64,
    length: u64,
}

impl Source {
    pub fn new(head: Vec<u8>, file: File, from: u64, length: u64) -> Self {
        Self { head, rest: Some(Part { file, from, length }) }
    }

    /// The first `most` bytes of `file`.
    pub fn file(mut file: File, most: u64) -> io::Result<Self> {
        // A confined helper has no `statx`, and the standard library goes on asking for it once it
        // was there.
        let length = file.seek(io::SeekFrom::End(0))?.min(most);
        Ok(Self::new(Vec::new(), file, 0, length))
    }

    pub fn bytes(bytes: Vec<u8>) -> Self {
        Self { head: bytes, rest: None }
    }

    pub fn length(&self) -> u64 {
        self.head.len() as u64 + self.rest.as_ref().map_or(0, |part| part.length)
    }

    /// Up to `most` bytes from `at`, fewer only at the end.
    pub fn read(&self, at: u64, most: usize) -> io::Result<Vec<u8>> {
        let left = self.length().saturating_sub(at).min(most as u64) as usize;
        let head = self.head.get(at as usize..).unwrap_or_default();
        let mut bytes = head[..head.len().min(left)].to_vec();
        if let Some(part) = self.rest.as_ref().filter(|_| bytes.len() < left) {
            let mut filled = bytes.len();
            let from = part.from + (at + filled as u64 - self.head.len() as u64);
            let start = filled;
            bytes.resize(left, 0);
            while filled < left {
                match part.file.read_at(&mut bytes[filled..], from + (filled - start) as u64) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            bytes.truncate(filled);
        }
        Ok(bytes)
    }

    /// Has `playbin` play this.
    ///
    /// # Safety
    /// `playbin` is a live `playbin` element that has not left its first state.
    pub unsafe fn feed(self, playbin: Object) -> Result<(), String> {
        type Setup = unsafe extern "C" fn(Object, Object, *mut c_void);
        let api = api()?;
        let feed = Arc::new(Feed { source: self, at: AtomicU64::new(0) });
        // SAFETY: the signal's own signature, and a string property.
        unsafe {
            let setup = std::mem::transmute::<Setup, Handler>(setup);
            if !api.connect_with(playbin, c"source-setup", setup, &feed) {
                return Err("this gstreamer takes no source".into());
            }
            (api.set)(playbin, c"uri".as_ptr(), c"appsrc://".as_ptr(), null::<c_char>());
        }
        Ok(())
    }
}

struct Feed {
    source: Source,
    at: AtomicU64,
}

/// `GstBuffer`, which is public, up to its last field here. A `GstMiniObject` comes first.
#[repr(C)]
struct Buffer {
    object: Mini,
    pool: *mut c_void,
    times: [u64; 3],
    offset: u64,
    offset_end: u64,
}

#[repr(C)]
struct Mini {
    kind: usize,
    counts: [c_int; 2],
    flags: c_uint,
    calls: [*mut c_void; 3],
    private: c_uint,
    more: *mut c_void,
}

/// The most that is read where the reader does not say how much it wants.
const BLOCK: usize = 64 << 10;

unsafe extern "C" fn setup(_: Object, appsrc: Object, feed: *mut c_void) {
    /// `GST_APP_STREAM_TYPE_RANDOM_ACCESS`.
    const ANYWHERE: c_int = 2;
    type Need = unsafe extern "C" fn(Object, c_uint, *mut c_void);
    type Seek = unsafe extern "C" fn(Object, u64, *mut c_void) -> c_int;
    let Ok(api) = api() else { return };
    // SAFETY: a live element, and the handler's own reference, of which each handler here gets one.
    // Each value has its property's C type.
    unsafe {
        Arc::increment_strong_count(feed.cast_const().cast::<Feed>());
        let feed = Arc::from_raw(feed.cast_const().cast::<Feed>());
        (api.set)(
            appsrc,
            c"stream-type".as_ptr(),
            ANYWHERE,
            c"size".as_ptr(),
            feed.source.length() as i64,
            null::<c_char>(),
        );
        api.connect_with(appsrc, c"need-data", std::mem::transmute::<Need, Handler>(need), &feed);
        api.connect_with(appsrc, c"seek-data", std::mem::transmute::<Seek, Handler>(seek), &feed);
    }
}

unsafe extern "C" fn need(appsrc: Object, most: c_uint, feed: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: as in `setup`. A buffer that is pushed is given away.
    unsafe {
        let feed = &*feed.cast_const().cast::<Feed>();
        let most = if most == c_uint::MAX { BLOCK } else { most as usize };
        let at = feed.at.load(Ordering::SeqCst);
        let bytes = feed.source.read(at, most).unwrap_or_default();
        let buffer = if bytes.is_empty() { null_mut() } else { (api.allocate)(null_mut(), bytes.len(), null_mut()) };
        if buffer.is_null() {
            (api.end)(appsrc);
            return;
        }
        (api.fill)(buffer, 0, bytes.as_ptr(), bytes.len());
        let to = at + bytes.len() as u64;
        // `tsdemux` finds its way by these and reads nothing where they are missing.
        let placed = buffer.cast::<Buffer>();
        (*placed).offset = at;
        (*placed).offset_end = to;
        feed.at.store(to, Ordering::SeqCst);
        (api.push)(appsrc, buffer);
    }
}

unsafe extern "C" fn seek(_: Object, to: u64, feed: *mut c_void) -> c_int {
    // SAFETY: as in `setup`.
    unsafe { &*feed.cast_const().cast::<Feed>() }.at.store(to, Ordering::SeqCst);
    1
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn bytes_and_a_part_of_a_file_read_as_one() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"..file....").unwrap();
        let source = Source::new(b"head".to_vec(), file, 2, 4);
        assert_eq!(source.length(), 8);
        assert_eq!(source.read(0, 100).unwrap(), b"headfile");
        assert_eq!(source.read(2, 4).unwrap(), b"adfi");
        assert_eq!(source.read(5, 2).unwrap(), b"il");
        assert!(source.read(8, 4).unwrap().is_empty() && source.read(u64::MAX, 4).unwrap().is_empty());
        // It was cut since its length was read.
        let short = Source::new(Vec::new(), tempfile::tempfile().unwrap(), 5, 1 << 40);
        assert!(short.read(9, 4).unwrap().is_empty());
        assert_eq!(Source::bytes(b"whole".to_vec()).read(1, 3).unwrap(), b"hol");
    }
}
