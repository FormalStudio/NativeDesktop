use nd_components::media::{FileStamp, ImagePipeline, NOT_OPENED, OpenedFile};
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
use crate::text::TextFile;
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
    /// The state the file was in when it was read, which need not be the one that was asked for.
    /// `None` for bytes, and for a file that was not opened.
    pub stamp: Option<FileStamp>,
    /// The file that was read. A picture of it ([`ImageSource::Opened`]) is decoded from this one for as
    /// long as it is kept, and later from its path if that still leads to the same version.
    pub file: Option<OpenedFile>,
}

/// Reads what to show of `data`, a file called `name` of type `mime` (empty when unknown). It
/// blocks, for a thread that is not the UI's, until it is done or `cancel` ends it. A system call that
/// hangs on a dead disk or server is not ended.
pub fn read(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Loaded {
    reader::serve();
    let held = match cancel.check().and_then(|()| Held::open(data).map_err(not_opened)) {
        Ok(Some(held)) => held,
        Ok(None) => {
            // A folder.
            let stamp = data.path().and_then(FileStamp::at);
            return Loaded { content: Ok(Content::Nothing), stamp, file: None };
        }
        Err(error) => return Loaded { content: Err(Trouble::of(&error)), stamp: None, file: None },
    };
    let file = if let Held::File(file) = &held { Some(file.clone()) } else { None };
    let content = guarded(|| content(data, held, name, mime, cancel)).map_err(|error| Trouble::of(&error));
    Loaded { content, stamp: file.as_ref().map(OpenedFile::stamp), file }
}

/// [`read`] for who only wants the content.
pub fn load(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Result<Content, Trouble> {
    read(data, name, mime, cancel).content
}

fn not_opened(error: std::io::Error) -> String {
    format!("{NOT_OPENED}: {error}")
}

fn content(data: &Data, held: Held, name: &str, mime: &str, cancel: &Cancel) -> Result<Content, String> {
    let (head, _) = held.head(8192).map_err(not_opened)?;
    let on_disk = || OnDisk::of(&held, name).map_err(not_opened);
    let kind = kind_of(name, mime, &head);
    let key = held.key(data);
    Ok(match kind {
        Kind::Image => {
            let source = match &held {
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
            writing::read(&held, kind, name, data.path().and_then(|path| path.parent()), cancel)?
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
