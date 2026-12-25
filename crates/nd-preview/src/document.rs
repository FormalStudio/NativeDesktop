use nd_components::media::{ImagePipeline, NOT_OPENED};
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

/// Reads what to show of `data`, a file called `name` of type `mime` (empty when unknown). It
/// blocks, for a thread that is not the UI's, until it is done or `cancel` ends it.
pub fn load(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Result<Content, Trouble> {
    guarded(|| read(data, name, mime, cancel)).map_err(|error| Trouble::of(&error))
}

fn read(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Result<Content, String> {
    reader::serve();
    cancel.check()?;
    let not_opened = |e: std::io::Error| format!("{NOT_OPENED}: {e}");
    let Some(held) = Held::open(data).map_err(not_opened)? else { return Ok(Content::Nothing) };
    let (head, _) = held.head(8192).map_err(not_opened)?;
    let on_disk = || data.on_disk(name).map_err(not_opened);
    let kind = kind_of(name, mime, &head);
    Ok(match kind {
        Kind::Image => {
            let source = data.image();
            // Its view asks for it on the UI thread, where no file is read.
            ImagePipeline::global().intrinsic_size(&source);
            Content::Image(source)
        }
        Kind::Video => Content::Video(on_disk()?),
        Kind::Audio => Content::Audio(audio::read(&held, &data.key(), cancel).unwrap_or_default(), on_disk()?),
        Kind::Pdf => Content::Pdf(Pages::open(held, data.key(), cancel)?),
        Kind::Font => Content::Font(Specimen::open(held, data.key(), cancel)?),
        Kind::Archive => reader::listing(&held, name, cancel)?.map_or(Content::Nothing, Content::Archive),
        Kind::Markdown | Kind::Table | Kind::Text => {
            let folder = match data {
                Data::Path(path) => path.parent(),
                Data::Bytes { .. } => None,
            };
            writing::read(&held, kind, name, folder, cancel)?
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
