use std::cell::Cell;
use std::path::Path;

use nd_components::media::{FileStamp, ImagePipeline, OpenedFile, not_read};
use nd_components::{ImageSource, guarded};

use crate::archive::Listing;
use crate::audio::{self, Tags};
use crate::data::{Data, OnDisk};
use crate::font::Specimen;
use crate::input::{Cancel, Held};
use crate::kind::{Kind, kind_of};
use crate::markdown::Markdown;
use crate::pdf::Pages;
use crate::reader;
use crate::table::Table;
use crate::text::{self, TextFile};
use crate::trouble::Trouble;
use crate::writing;

/// What there is to show of a file.
#[derive(Clone, Debug)]
pub enum Content {
    Image(ImageSource),
    /// The platform's player shows it.
    Video(OnDisk),
    Audio(Tags, OnDisk),
    Pdf(Pages),
    /// The document and its source.
    Markdown(Markdown, TextFile),
    Text(TextFile),
    /// The rows and their source.
    Table(Table, TextFile),
    Archive(Listing),
    Font(Specimen),
    /// Only its icon and facts.
    Nothing,
}

/// What [`read`] found, and of what.
#[derive(Debug)]
pub struct Loaded {
    pub content: Result<Content, Trouble>,
    /// The state the file was in when it was opened, which need not be the one that was asked for.
    /// `None` for bytes, and for a file that was not opened.
    pub stamp: Option<FileStamp>,
    /// The file was written each time it was read, so this is as it was found, and maybe not of one state.
    /// No more of it was read than it had when it was opened.
    pub is_changing: bool,
    /// The file that was read. A picture of it ([`ImageSource::Opened`]) is decoded from this one for as
    /// long as it is kept, and later from its path if that still leads to the same version.
    pub file: Option<OpenedFile>,
}

/// How often a file is read that is written meanwhile, before it is taken as it comes.
pub(crate) const TRIES: u32 = 3;

/// Reads what to show of `data`, a file called `name` of type `mime` (empty when unknown). It
/// blocks, for a thread that is not the UI's, until it is done or `cancel` ends it. A system call that
/// hangs on a dead disk or server is not ended.
pub fn read(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Loaded {
    for _ in 1..TRIES {
        let loaded = read_once(data, name, mime, cancel, false);
        if !loaded.is_changing || cancel.is_cancelled() {
            return loaded;
        }
    }
    read_changing(data, name, mime, cancel)
}

/// [`read`] for a file that is known to be written all the time: it is taken as it comes. That a
/// picture is one shows when it is decoded, after `read`.
pub fn read_changing(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Loaded {
    read_once(data, name, mime, cancel, true)
}

fn read_once(data: &Data, name: &str, mime: &str, cancel: &Cancel, as_it_comes: bool) -> Loaded {
    reader::serve();
    let nothing = |content, stamp| Loaded { content, stamp, is_changing: false, file: None };
    let held = match cancel.check().and_then(|()| Held::open(data).map_err(|e| not_opened(data, &e))) {
        Ok(Some(held)) => held,
        // A folder.
        Ok(None) => return nothing(Ok(Content::Nothing), data.path().and_then(FileStamp::at)),
        Err(error) => return nothing(Err(Trouble::of(&error)), None),
    };
    let file = if let Held::File(file) = &held { Some(file.clone()) } else { None };
    // Where the bytes are here before the rest is done with them.
    let is_changing = Cell::new(None);
    let content = guarded(|| content(data, held, name, mime, cancel, as_it_comes, &is_changing));
    let is_changing = is_changing.get().unwrap_or_else(|| file.as_ref().is_some_and(has_changed));
    Loaded {
        content: content.map_err(|error| Trouble::of(&error)),
        stamp: file.as_ref().map(OpenedFile::stamp),
        is_changing,
        file,
    }
}

pub(crate) fn has_changed(file: &OpenedFile) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return file.check().is_err();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = file;
        false
    }
}

/// [`read`] for who only wants the content.
pub fn load(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Result<Content, Trouble> {
    read(data, name, mime, cancel).content
}

fn not_opened(data: &Data, error: &std::io::Error) -> String {
    not_read(data.path().unwrap_or(Path::new("")), error)
}

fn content(
    data: &Data,
    held: Held,
    name: &str,
    mime: &str,
    cancel: &Cancel,
    as_it_comes: bool,
    is_changing: &Cell<Option<bool>>,
) -> Result<Content, String> {
    let not_opened = |e: std::io::Error| not_opened(data, &e);
    let (head, _) = held.head(8192).map_err(not_opened)?;
    let on_disk = || OnDisk::of(&held, data, name).map_err(not_opened);
    let kind = kind_of(name, mime, &head);
    let key = held.key(data);
    Ok(match kind {
        Kind::Image => {
            let source = match &held {
                Held::File(file) if as_it_comes => {
                    is_changing.set(Some(true));
                    ImageSource::Opened(file.version_of_changing())
                }
                Held::File(file) => ImageSource::Opened(file.version()),
                Held::Bytes(bytes) => ImageSource::bytes(key, bytes.clone()),
            };
            // Its view asks for it on the UI thread, where no file is read.
            ImagePipeline::global().intrinsic_size(&source);
            Content::Image(source)
        }
        Kind::Video => Content::Video(on_disk()?),
        Kind::Audio => Content::Audio(audio::read(&held, &key, cancel).unwrap_or_default(), on_disk()?),
        Kind::Pdf => Content::Pdf(Pages::open(held, key, cancel)?),
        Kind::Font => Content::Font(Specimen::open(held, key, cancel)?),
        Kind::Archive => reader::listing(&held, name, cancel)?.map_or(Content::Nothing, Content::Archive),
        Kind::Markdown | Kind::Table | Kind::Text => {
            let text = held.head(text::MAX_BYTES).map_err(not_opened)?;
            if let Held::File(file) = &held {
                is_changing.set(Some(has_changed(file)));
            }
            writing::read(text, kind, name, data.path().and_then(|path| path.parent()), cancel)?
        }
        Kind::Other => Content::Nothing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_cancelled_is_not_read() {
        let cancel = Cancel::default();
        cancel.cancel();
        let data = Data::Bytes { key: "a".into(), bytes: b"text".to_vec().into() };
        assert!(load(&data, "a.txt", "", &cancel).is_err());
        assert!(load(&data, "a.txt", "", &Cancel::default()).is_ok());
    }
}
