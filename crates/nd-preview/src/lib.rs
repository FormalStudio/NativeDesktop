//! What a preview shows of a file, read off the UI thread: `nd::preview` draws it. [`read`] takes
//! a file or its bytes and returns a [`Content`] with the version of the file it is of: a picture
//! or a PDF page as an [`ImageSource`], text with its syntax marked, Markdown as blocks, a table, an
//! archive's names, a song's tags.
//!
//! Files come from anywhere, so nothing in this process parses one. The app looks at a file's
//! name and at its first bytes to tell its [`Kind`], and hands the file, opened, to a helper
//! process ([`nd_helper`]) that can do nothing but read it and answer: PDF, fonts, archives,
//! songs' tags, text of every sort, one picture of a video ([`poster()`]), and through
//! [`nd_components::media`] pictures. What comes back is checked for its sizes and counts before it
//! is used. An app gets the helper by calling [`serve`] before [`nd_helper::enter`]; `nd::Application::new` does.
//!
//! Two things stay in the app. Video and audio are played by the platform's player, which has
//! its own process where the platform gives it one. And a Markdown document's pictures are found
//! by their names, in its folder and nowhere else.

mod archive;
mod audio;
mod data;
mod document;
mod font;
mod highlight;
mod input;
mod kind;
#[cfg(any(unix, windows))]
mod libarchive;
mod markdown;
mod pdf;
mod poster;
mod reader;
mod table;
mod text;
mod trouble;
mod writing;

pub use archive::Listing;
pub use audio::Tags;
pub use data::{Data, OnDisk};
pub use document::{Content, Loaded, load, read, read_changing};
pub use font::Specimen;
pub use highlight::{Line, Run, Token};
pub use input::Cancel;
pub use kind::{Kind, kind_of, mime_of};
pub use markdown::{After, Align, Leaf, Markdown, Marker, Picture, Row, Space, Style, Within, Words, beside};
pub use nd_components::ImageSource;
pub use nd_components::media::{FileStamp, FileState, OpenedFile};
pub use pdf::Pages;
pub use poster::{Poster, poster};
pub use reader::serve;
pub use table::Table;
pub use text::TextFile;
pub use trouble::Trouble;
