use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::data::Data;

/// Ends a [`load`](crate::load) that nobody waits for any more. Clones are the same one.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if self.is_cancelled() { Err("cancelled".to_owned()) } else { Ok(()) }
    }
}

pub(crate) trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}

/// A file being read, for as long as its [`Cancel`] lets it.
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub data: &'a Data,
    pub cancel: &'a Cancel,
}

impl Input<'_> {
    pub fn open(&self) -> io::Result<Box<dyn Source>> {
        let cancel = self.cancel.clone();
        Ok(match self.data {
            Data::Path(path) => Box::new(BufReader::new(Cancelled { inner: std::fs::File::open(path)?, cancel })),
            Data::Bytes { bytes, .. } => Box::new(Cancelled { inner: Cursor::new(bytes.clone()), cancel }),
        })
    }

    /// Up to `max` bytes from the start, and whether there are more.
    pub fn head(&self, max: usize) -> io::Result<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        self.open()?.take(max as u64 + 1).read_to_end(&mut out)?;
        let more = out.len() > max;
        out.truncate(max);
        Ok((out, more))
    }
}

struct Cancelled<R> {
    inner: R,
    cancel: Cancel,
}

impl<R> Cancelled<R> {
    fn check(&self) -> io::Result<()> {
        // Not `Interrupted`, which readers take as a reason to try again.
        self.cancel.check().map_err(io::Error::other)
    }
}

impl<R: Read> Read for Cancelled<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Cancelled<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.check()?;
        self.inner.seek(to)
    }
}
