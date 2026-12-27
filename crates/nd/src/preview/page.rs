//! What a preview asks for, reads and shows of one item. These are three things: a file can change
//! between any two of them.

use nd_core::time::Instant;
use nd_preview::{Cancel, Content as Shown, Data, FileStamp, OpenedFile, Trouble};

use super::document::Document;
use super::item::Item;
use crate::components::media::{ImageSource, ImageZoomed, ZoomTo};
use crate::prelude::*;

/// How often in a row a picture's file is found written when it is decoded, before it is taken as
/// it comes.
const TRIES: u32 = 2;

/// What an item asks to be read.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    pub data: Data,
    pub name: SharedString,
    pub mime: SharedString,
}

impl PartialEq for Asked {
    fn eq(&self, other: &Self) -> bool {
        self.is_called_as(other) && same(&self.data, &other.data)
    }
}

impl Asked {
    pub fn of(item: &Item) -> Option<Self> {
        Some(Self { data: item.data()?.clone(), name: item.name.clone(), mime: item.mime.clone() })
    }

    /// Its name and type have a say in what kind of file it is.
    fn is_called_as(&self, other: &Self) -> bool {
        self.name == other.name && self.mime == other.mime
    }

    /// Whether both ask for one file in the same way, in whatever state. Another path to a file is another
    /// one: what it links to is found from its folder.
    fn is_about(&self, other: &Self) -> bool {
        self.is_called_as(other)
            && match (&self.data, &other.data) {
                (Data::File { path: a, .. }, Data::File { path: b, .. }) => a == b,
                (a, b) => same(a, b),
            }
    }

    /// The most that is read of the file in another state.
    fn most(&self) -> Option<u64> {
        if let Data::File { state, .. } = &self.data { Some(state.most) } else { None }
    }

    /// Whether the file may be shown in the state `found`.
    pub fn allows(&self, found: Option<FileStamp>) -> bool {
        match &self.data {
            Data::File { state, .. } => found.is_some_and(|found| state.allows(found)),
            _ => true,
        }
    }
}

/// Whether what was read of `a` is of `b` too.
fn same(a: &Data, b: &Data) -> bool {
    match (a, b) {
        (Data::Bytes { key: a, .. }, Data::Bytes { key: b, .. }) => a == b,
        (Data::Bytes { .. }, _) | (_, Data::Bytes { .. }) => false,
        _ => a == b,
    }
}

/// Ends a read nobody waits for once nothing holds this.
pub(super) struct Reading(pub Cancel);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// What is read, from when it waits for a thread until its result is there. Another request puts
/// another one in its place, and the result of this one is dropped then.
pub(super) struct Read {
    pub turn: u64,
    pub cancel: Reading,
    /// Since when something waits to be read.
    pub since: Instant,
    pub begun: Option<Instant>,
    /// It was asked for by name, so what is on screen counts for nothing.
    pub is_forced: bool,
    /// It was asked for by name after it had begun, so another one follows it.
    pub is_due: bool,
    /// It took the place of one that took long and was due. This one is let finish, or a file that is asked
    /// for all the time would never show.
    pub is_second: bool,
}

/// What a thread has to read.
#[derive(Clone)]
pub(super) struct Job {
    pub asked: Asked,
    /// The file is known to be written all the time.
    pub is_changing: bool,
}

/// An item near the current one.
pub(super) struct Page {
    /// The newest request, and the item it came with.
    pub asked: Asked,
    pub item: Item,
    pub reading: Option<Read>,
    pub screen: Option<Screen>,
    /// How often in a row the picture's file was written when it was decoded.
    pub written: u32,
}

impl Page {
    pub fn new(item: Item, asked: Asked) -> Self {
        Self { asked, item, reading: None, screen: None, written: 0 }
    }

    /// The read `turn` begins, unless it has.
    pub fn begin(&mut self, turn: u64) -> Option<(Job, Cancel)> {
        let read = self.reading.as_mut().filter(|read| read.turn == turn && read.begun.is_none())?;
        read.begun = Some(Instant::now());
        let cancel = read.cancel.0.clone();
        Some((self.job(), cancel))
    }

    pub fn job(&self) -> Job {
        Job { asked: self.asked.clone(), is_changing: self.written >= TRIES }
    }
}

/// What is on screen of an item: the content with what it was read as, all of it replaced together.
pub(super) struct Screen {
    /// The item that asked for it, with its name and facts.
    pub item: Item,
    pub asked: Asked,
    /// The state that the file was read in.
    pub found: Option<FileStamp>,
    /// The file was written all the time that it was read.
    pub is_changing: bool,
    pub content: Result<Box<Shown>, Trouble>,
    /// The read it is from.
    pub turn: u64,
    /// The first of the reads that found this picture. Its view has no other one.
    pub drawing: u64,
    /// The file of a picture, open until that is drawn.
    pub file: Option<OpenedFile>,
    pub document: Option<Entity<Document>>,
    /// The source of Markdown or a table.
    pub source: Option<Entity<Document>>,
    pub quarters: i32,
    pub zoom: Option<(u64, ZoomTo)>,
    pub zoomed: Option<ImageZoomed>,
    /// A picture is drawn, so nothing stands in for it.
    pub is_drawn: bool,
    /// The picture that the user sees until this one is drawn, with all that was read of it.
    pub before: Option<Box<Screen>>,
}

impl Screen {
    pub fn content(&self) -> Option<&Shown> {
        self.content.as_deref().ok()
    }

    /// The item whose name and facts go with what the user sees.
    pub fn labelled(&self) -> &Item {
        self.before.as_ref().map_or(&self.item, |before| &before.item)
    }

    /// Whether it is what `asked` would find, as far as anybody knows without a look at the file.
    pub fn answers(&self, asked: &Asked) -> bool {
        match &asked.data {
            Data::File { state, .. } => self.is_of(asked, state.stamp),
            _ => self.is_steady() && *asked == self.asked,
        }
    }

    /// Whether it is what a read for `asked` finds in the state `found`. Two files that nothing is known of
    /// are not the same.
    pub fn is_of(&self, asked: &Asked, found: Option<FileStamp>) -> bool {
        self.is_steady()
            && asked.is_about(&self.asked)
            && asked.most() == self.asked.most()
            && found.is_some()
            && found == self.found
    }

    fn is_steady(&self) -> bool {
        !self.is_changing && !matches!(self.content, Err(Trouble::Changed))
    }

    /// Whether it may stay on screen while `asked` is read.
    pub fn fits(&self, asked: &Asked) -> bool {
        *asked == self.asked || self.content.is_ok() && asked.is_about(&self.asked) && asked.allows(self.found)
    }

    /// The picture it is, or none.
    pub fn picture(&self) -> Option<ImageSource> {
        picture(self.content()?, [0; 4])
    }

    /// This or the one before it, whichever is `drawing`.
    pub fn of(&mut self, drawing: u64) -> Option<&mut Self> {
        if self.drawing == drawing { Some(self) } else { self.before.as_deref_mut()?.of(drawing) }
    }

    /// Whether a player that opens this later may get another file than the one that was read.
    pub fn is_loose(&self) -> bool {
        matches!(self.content(), Some(Shown::Video(file) | Shown::Audio(_, file)) if !file.is_pinned())
    }
}

/// The picture that `content` is, a font's in `ink`.
pub(super) fn picture(content: &Shown, ink: [u8; 4]) -> Option<ImageSource> {
    match content {
        Shown::Image(source) => Some(source.clone()),
        Shown::Font(specimen) => Some(specimen.picture(ink)),
        _ => None,
    }
}
