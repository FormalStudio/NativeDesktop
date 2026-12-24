use nd_components::{ImageSource, guarded};

use crate::archive::Listing;
use crate::audio::{self, Tags};
use crate::data::{Data, OnDisk};
use crate::font::Specimen;
use crate::input::{Cancel, Input};
use crate::kind::{Kind, kind_of};
use crate::markdown::Markdown;
use crate::pdf::Pages;
use crate::reader;
use crate::table::Table;
use crate::text::{self, TextFile};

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
pub fn load(data: &Data, name: &str, mime: &str, cancel: &Cancel) -> Result<Content, String> {
    loaded(data, || read(Input { data, cancel }, name, mime))
}

fn loaded(data: &Data, read: impl FnOnce() -> Result<Content, String>) -> Result<Content, String> {
    if let Data::Path(path) = data
        && !std::fs::metadata(path).map_err(|e| e.to_string())?.is_file()
    {
        return Ok(Content::Nothing);
    }
    guarded(read)
}

fn read(input: Input<'_>, name: &str, mime: &str) -> Result<Content, String> {
    let Input { data, cancel } = input;
    let (head, _) = input.head(8192).map_err(|e| e.to_string())?;
    let source = || -> Result<Option<(String, bool)>, String> {
        let (bytes, cut) = input.head(text::MAX_BYTES).map_err(|e| e.to_string())?;
        cancel.check()?;
        Ok(text::decode(&bytes, cut).map(|text| (text, cut)))
    };
    let on_disk = || data.on_disk(name).map_err(|e| e.to_string());
    let kind = kind_of(name, mime, &head);
    Ok(match kind {
        Kind::Image => Content::Image(data.image()),
        Kind::Video => Content::Video(on_disk()?),
        Kind::Audio => Content::Audio(audio::read(input).unwrap_or_default(), on_disk()?),
        Kind::Pdf => Content::Pdf(Pages::open(input)?),
        Kind::Font => Content::Font(Specimen::open(input)?),
        Kind::Archive => reader::listing(data, name, cancel).map_or(Content::Nothing, Content::Archive),
        Kind::Markdown | Kind::Table | Kind::Text => {
            let Some((text, cut)) = source()? else { return Ok(Content::Nothing) };
            let file = |text: &str| TextFile::new(text, name, cut);
            match kind {
                Kind::Markdown => {
                    let folder = match data {
                        Data::Path(path) => path.parent(),
                        Data::Bytes { .. } => None,
                    };
                    let mut document = Markdown::parse(&text, folder, cancel);
                    cancel.check()?;
                    document.cut |= cut;
                    Content::Markdown(document, file(&text))
                }
                Kind::Table => match Table::read(&text, cut) {
                    Some(table) => Content::Table(table, file(&text)),
                    None => Content::Text(file(&text)),
                },
                _ if text.trim_start().starts_with(['{', '[']) => {
                    Content::Text(file(text::reindent_json(&text).as_deref().unwrap_or(&text)))
                }
                _ => Content::Text(file(&text)),
            }
        }
        Kind::Other => Content::Nothing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_that_panics_is_an_error() {
        let data = Data::Bytes { key: "a".into(), bytes: Vec::new().into() };
        assert!(loaded(&data, || panic!("a bad file")).is_err());
    }

    #[test]
    fn what_is_cancelled_is_not_read() {
        let cancel = Cancel::default();
        cancel.cancel();
        let data = Data::Bytes { key: "a".into(), bytes: b"text".to_vec().into() };
        assert!(load(&data, "a.txt", "", &cancel).is_err());
        assert!(load(&data, "a.txt", "", &Cancel::default()).is_ok());
    }
}
