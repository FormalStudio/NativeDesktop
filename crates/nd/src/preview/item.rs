//! What an app hands a preview, and what it hears back.

use nd_core::time::Duration;
use nd_preview::Data;

use crate::prelude::*;

/// A file to preview. `id` tells it from the app's other items for as long as it is shown.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: SharedString,
    pub name: SharedString,
    /// Empty when unknown: the name and the first bytes tell.
    pub mime: SharedString,
    pub content: Content,
    /// Which state of its content this is, for an app that can tell one from another. What was read
    /// belongs to the item in that state alone, and another version is read anew.
    pub version: u64,
    /// A picture's or a video's size, so its place is there before it is.
    pub pixels: Option<(u32, u32)>,
    pub duration: Option<Duration>,
    /// Shown until the content is: a thumbnail, a video's poster.
    pub stand_in: Option<ImageSource>,
    /// Shown for a file with nothing else to show. The icon of its type without one.
    pub icon: Option<ItemIcon>,
    /// Its kind, size and dates as the app words them.
    pub facts: Vec<SharedString>,
}

/// What stands for a file: the system's picture for its type, or an icon.
#[derive(Clone, Debug)]
pub enum ItemIcon {
    Picture(ImageSource),
    Icon(Icon),
}

impl From<ImageSource> for ItemIcon {
    fn from(picture: ImageSource) -> Self {
        ItemIcon::Picture(picture)
    }
}

impl From<Icon> for ItemIcon {
    fn from(icon: Icon) -> Self {
        ItemIcon::Icon(icon)
    }
}

/// Where an item's content is.
#[derive(Clone, Debug, Default)]
pub enum Content {
    /// Not here, and nobody is fetching it.
    #[default]
    Absent,
    /// On its way, with how much has come where that is known, from 0 to 1.
    Loading(Option<f32>),
    /// It did not come. The preview says why and offers another try.
    Failed(SharedString),
    Ready(Data),
}

impl Item {
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>, content: Content) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            mime: SharedString::default(),
            content,
            version: 0,
            pixels: None,
            duration: None,
            stand_in: None,
            icon: None,
            facts: Vec::new(),
        }
    }

    /// The file at `path`, which is its id too.
    pub fn file(path: impl Into<std::path::PathBuf>) -> Self {
        let path = path.into();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Self::new(path.to_string_lossy().into_owned(), name, Content::Ready(Data::Path(path)))
    }

    pub fn mime(mut self, mime: impl Into<SharedString>) -> Self {
        self.mime = mime.into();
        self
    }

    pub fn version(mut self, version: u64) -> Self {
        self.version = version;
        self
    }

    pub fn pixels(mut self, width: u32, height: u32) -> Self {
        self.pixels = Some((width, height));
        self
    }

    pub fn duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    pub fn stand_in(mut self, picture: impl Into<ImageSource>) -> Self {
        self.stand_in = Some(picture.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<ItemIcon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn facts(mut self, facts: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.facts = facts.into_iter().map(Into::into).collect();
        self
    }

    pub(super) fn data(&self) -> Option<&Data> {
        if let Content::Ready(data) = &self.content { Some(data) } else { None }
    }
}

/// Something the app does with the current item: a button in the preview's header and an entry
/// in its context menu. The preview reports the press as [`Event::Action`].
#[derive(Clone, Debug, PartialEq)]
pub struct ItemAction {
    pub id: SharedString,
    pub label: SharedString,
    /// The button shows the label without one.
    pub icon: Option<Icon>,
    /// Works on an item whose content is not here.
    pub any_state: bool,
}

/// The id of [`ItemAction::copy`], which the copy shortcut runs.
pub const COPY: &str = "copy";
/// The id of [`ItemAction::save`], which the save shortcut runs.
pub const SAVE: &str = "save";
/// The id of [`ItemAction::open`], which Return runs.
pub const OPEN: &str = "open";

impl ItemAction {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), icon: None, any_state: false }
    }

    pub fn copy() -> Self {
        Self::new(COPY, "Copy").icon(Icon::Copy)
    }

    pub fn save() -> Self {
        Self::new(SAVE, "Save\u{2026}").icon(Icon::Download)
    }

    /// Opens the item in `app`, the name of its default app.
    pub fn open(app: Option<&str>) -> Self {
        Self::new(OPEN, app.map_or("Open".to_owned(), |app| format!("Open with {app}")))
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn any_state(mut self) -> Self {
        self.any_state = true;
        self
    }
}

/// Where an arrow key points, or the arrow key that a swipe stands for: a swipe to the next item is
/// [`Arrow::Right`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

/// What a preview tells its app. It arrives after the update that caused it, so its handler may
/// change the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// This item is the one shown now: the time to fetch its content.
    Current(SharedString),
    /// Another try at an item whose content failed.
    Retry(SharedString),
    /// The [`ItemAction`] called `action` was pressed for `item`.
    Action { item: SharedString, action: SharedString },
    /// An arrow key or a swipe to the side, for an app that turned on [`Preview::set_arrows_ask`](super::Preview::set_arrows_ask).
    Arrow(Arrow),
    /// The platform has no way to play this item.
    CannotPlay(SharedString),
    /// The preview's window closed, or a preview over a window's content asks to be taken away.
    Close,
}
