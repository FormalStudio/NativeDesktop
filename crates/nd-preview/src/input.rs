use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(target_arch = "wasm32"))]
use nd_components::media::FileState;
use nd_components::media::OpenedFile;
use nd_helper::{FromStart, Message};
use serde::Serialize;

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

/// A file's contents, opened once: every reader is given the same file, whatever its path leads
/// to by then.
pub(crate) enum Held {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    File(OpenedFile),
    Bytes(Arc<[u8]>),
}

impl Held {
    /// `None` for what is no plain file.
    pub fn open(data: &Data) -> io::Result<Option<Self>> {
        match data {
            Data::Bytes { bytes, .. } => Ok(Some(Held::Bytes(bytes.clone()))),
            #[cfg(target_arch = "wasm32")]
            Data::Path(_) | Data::File { .. } => Err(io::ErrorKind::Unsupported.into()),
            #[cfg(not(target_arch = "wasm32"))]
            Data::Path(path) | Data::File { path, .. } => {
                if !std::fs::metadata(path)?.is_file() {
                    return Ok(None);
                }
                let state = if let Data::File { state, .. } = data { *state } else { FileState::ANY };
                state.open(path).map(Held::File).map(Some)
            }
        }
    }

    /// Names these contents of `data` in a cache: another version of a file has another key.
    pub fn key(&self, data: &Data) -> String {
        match (self, data) {
            (Held::File(file), _) => format!("{:016x}:{}", file.stamp().name(), file.path().display()),
            (Held::Bytes(_), Data::Bytes { key, .. }) => key.clone(),
            (Held::Bytes(_), _) => String::new(),
        }
    }

    /// Up to `max` bytes from the start, and whether there are more.
    pub fn head(&self, max: usize) -> io::Result<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        match self {
            Held::File(opened) => {
                opened.reader().take(max as u64 + 1).read_to_end(&mut out)?;
            }
            Held::Bytes(bytes) => out.extend_from_slice(&bytes[..bytes.len().min(max + 1)]),
        }
        let more = out.len() > max;
        out.truncate(max);
        Ok((out, more))
    }

    /// A question about this file.
    pub fn message(&self, head: &impl Serialize) -> Result<Message, String> {
        Ok(match self {
            Held::File(file) => {
                let open = file.file().try_clone().map_err(|e| e.to_string())?;
                Message::with_file(head, open, file.stamp().length())
            }
            Held::Bytes(bytes) => Message::new(head, bytes.to_vec()),
        })
    }
}

/// The file of a [`Held::message`], in the helper.
pub(crate) enum Source {
    File(BufReader<FromStart<File>>),
    Bytes(Cursor<Vec<u8>>),
}

impl Source {
    pub fn of(message: Message) -> io::Result<Self> {
        Ok(match message.file {
            Some(file) => Source::File(BufReader::new(FromStart::new(file, message.length))),
            None => Source::Bytes(Cursor::new(message.body)),
        })
    }

    /// All of it, when that is no more than `most` bytes.
    pub fn whole(self, most: u64) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        match self {
            Source::Bytes(bytes) => out = bytes.into_inner(),
            Source::File(file) => {
                file.take(most + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
            }
        }
        if out.len() as u64 > most { Err(nd_components::media::TOO_LARGE.to_owned()) } else { Ok(out) }
    }
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Source::File(file) => file.read(buf),
            Source::Bytes(bytes) => bytes.read(buf),
        }
    }
}

impl Seek for Source {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Source::File(file) => file.seek(to),
            Source::Bytes(bytes) => bytes.seek(to),
        }
    }
}
