//! What a preview shows of a file, read off the UI thread: `nd::preview` draws it. [`load`] takes
//! a file or its bytes and returns a [`Content`]: a picture or a PDF page as an [`ImageSource`],
//! text with its syntax marked, Markdown as blocks, a table, an archive's names, a song's tags.
//!
//! Files come from anywhere, so every reader is bounded in bytes and time, and one that panics
//! on a file ends as an error. A PDF, a font and an archive are read in a helper process
//! ([`nd_helper`]), which an app gets by calling [`serve`] before [`nd_helper::enter`];
//! `nd::Application::run` does.

mod archive;
mod audio;
mod data;
mod document;
mod font;
mod highlight;
mod input;
mod kind;
mod markdown;
mod pdf;
mod reader;
mod table;
mod text;

pub use archive::Listing;
pub use audio::Tags;
pub use data::{Data, OnDisk};
pub use document::{Content, load};
pub use font::Specimen;
pub use highlight::{Line, Run, Token, highlight};
pub use input::Cancel;
pub use kind::{Kind, kind_of, mime_of};
pub use markdown::{After, Align, Leaf, Markdown, Marker, Picture, Row, Space, Style, Within, Words, beside};
pub use nd_components::ImageSource;
pub use pdf::Pages;
pub use reader::serve;
pub use table::Table;
pub use text::{TextFile, reindent_json};
