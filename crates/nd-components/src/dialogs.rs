//! Alerts, the about panel and file pickers. Each backend shows the platform's own (`NSAlert`,
//! the standard about panel and `NSOpenPanel` on macOS; task dialogs and `IFileDialog` on
//! Windows; a drawn libadwaita alert dialog and the portal on Linux); results come back through
//! a callback run outside every native callback (ARCHITECTURE.md 3.13).

use std::path::PathBuf;

use nd_gpui::gpui::SharedString;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AlertStyle {
    #[default]
    Informational,
    Warning,
    Critical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonRole {
    #[default]
    Default,
    Cancel,
    Destructive,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlertButton {
    pub label: SharedString,
    pub role: ButtonRole,
}

/// Where an alert shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AlertPresentation {
    /// Attached to its window: a sheet on macOS, a dialog over a scrim in the window elsewhere.
    /// Only that window waits for the answer.
    #[default]
    Sheet,
    /// Its own window in front of the app, which waits for the answer.
    Modal,
}

/// An alert. Return presses [`Alert::default_index`]; with no buttons, the platform's OK is shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Alert {
    pub title: SharedString,
    pub message: Option<SharedString>,
    pub style: AlertStyle,
    pub buttons: Vec<AlertButton>,
    /// The button Return presses, by its index in `buttons`, where the app chose one.
    pub default: Option<usize>,
    pub presentation: AlertPresentation,
}

impl Alert {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self { title: title.into(), ..Self::default() }
    }

    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn style(mut self, style: AlertStyle) -> Self {
        self.style = style;
        self
    }

    pub fn button(mut self, label: impl Into<SharedString>) -> Self {
        self.buttons.push(AlertButton { label: label.into(), role: ButtonRole::Default });
        self
    }

    pub fn cancel(mut self, label: impl Into<SharedString>) -> Self {
        self.buttons.push(AlertButton { label: label.into(), role: ButtonRole::Cancel });
        self
    }

    pub fn destructive(mut self, label: impl Into<SharedString>) -> Self {
        self.buttons.push(AlertButton { label: label.into(), role: ButtonRole::Destructive });
        self
    }

    /// Makes the button at `index` the one Return presses. A destructive button is never that
    /// unless it is named here.
    pub fn default_button(mut self, index: usize) -> Self {
        self.default = Some(index);
        self
    }

    /// Shows the alert in front of the whole app instead of attached to its window.
    pub fn modal(mut self) -> Self {
        self.presentation = AlertPresentation::Modal;
        self
    }

    /// Asks before a destructive action: `action` styled destructive (red on macOS, the theme's
    /// danger colour elsewhere) and a Cancel that Return and Esc press. The action is button 0,
    /// Cancel is button 1.
    pub fn confirm(title: impl Into<SharedString>, action: impl Into<SharedString>) -> Self {
        Self::new(title).style(AlertStyle::Warning).destructive(action).cancel("Cancel")
    }

    /// The index of the button Return presses: the one the app chose with
    /// [`Alert::default_button`], else the first plain one, else the first that is not destructive.
    /// `None` when every button is destructive: then Return presses nothing until the user moves
    /// to one.
    pub fn default_index(&self) -> Option<usize> {
        let first = |wanted: fn(ButtonRole) -> bool| self.buttons.iter().position(|b| wanted(b.role));
        if self.buttons.is_empty() {
            return Some(0);
        }
        self.default
            .filter(|&i| i < self.buttons.len())
            .or_else(|| first(|role| role == ButtonRole::Default))
            .or_else(|| first(|role| role != ButtonRole::Destructive))
    }

    /// The index of the button Esc presses: the cancel button, else the only one that is not
    /// destructive. `None` when there is no such button or more than one, as with Save and Don't
    /// Save: then Esc does nothing.
    pub fn cancel_index(&self) -> Option<usize> {
        if self.buttons.is_empty() {
            return Some(0);
        }
        let cancel = self.buttons.iter().position(|b| b.role == ButtonRole::Cancel);
        cancel.or_else(|| {
            let mut safe = (0..self.buttons.len()).filter(|&i| self.buttons[i].role != ButtonRole::Destructive);
            safe.next().filter(|_| safe.next().is_none())
        })
    }
}

/// What the about panel shows. Fields left empty come from the app's bundle (macOS) or its
/// package metadata.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AboutPanel {
    pub name: Option<SharedString>,
    pub version: Option<SharedString>,
    /// The build, shown after the version in parentheses on macOS.
    pub build: Option<SharedString>,
    pub copyright: Option<SharedString>,
    /// A line or two under the version: credits, a tagline.
    pub credits: Option<SharedString>,
    pub website: Option<SharedString>,
}

impl AboutPanel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn version(mut self, version: impl Into<SharedString>) -> Self {
        self.version = Some(version.into());
        self
    }

    pub fn build(mut self, build: impl Into<SharedString>) -> Self {
        self.build = Some(build.into());
        self
    }

    pub fn copyright(mut self, copyright: impl Into<SharedString>) -> Self {
        self.copyright = Some(copyright.into());
        self
    }

    pub fn credits(mut self, credits: impl Into<SharedString>) -> Self {
        self.credits = Some(credits.into());
        self
    }

    pub fn website(mut self, website: impl Into<SharedString>) -> Self {
        self.website = Some(website.into());
        self
    }
}

/// How an alert ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertResponse {
    /// The user pressed the button at this index in [`Alert::buttons`], or the OK (0) of an alert
    /// without buttons.
    Button(usize),
    /// It ended without a press: its window closed, or there was nothing to show it on.
    Dismissed,
}

impl AlertResponse {
    /// The index of the button the user pressed.
    pub fn button(self) -> Option<usize> {
        match self {
            Self::Button(index) => Some(index),
            Self::Dismissed => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpenDialog {
    pub title: Option<SharedString>,
    pub prompt: Option<SharedString>,
    pub directory: Option<PathBuf>,
    pub files: bool,
    pub directories: bool,
    pub multiple: bool,
    /// File extensions without the dot. Without these and [`types`](Self::types) every file is allowed.
    pub extensions: Vec<SharedString>,
    /// MIME types, such as `application/pdf` or `image/*`, whose files are allowed too. Linux
    /// and the web know them. The other dialogs show what the extensions allow.
    pub types: Vec<SharedString>,
    /// The user can ask for every file as well. The web's dialog always lets them.
    pub offers_all_files: bool,
}

impl OpenDialog {
    /// Picks one file.
    pub fn file() -> Self {
        Self { files: true, ..Self::default() }
    }

    /// Picks one directory.
    #[nd_macros::unavailable(web)]
    pub fn directory() -> Self {
        Self { directories: true, ..Self::default() }
    }

    pub fn multiple(mut self) -> Self {
        self.multiple = true;
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn prompt(mut self, prompt: impl Into<SharedString>) -> Self {
        self.prompt = Some(prompt.into());
        self
    }

    pub fn starting_in(mut self, dir: impl Into<PathBuf>) -> Self {
        self.directory = Some(dir.into());
        self
    }

    pub fn extensions(mut self, exts: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.extensions = exts.into_iter().map(Into::into).collect();
        self
    }

    /// MIME types to allow beside the [`extensions`](Self::extensions), in place of those set before.
    pub fn types(mut self, types: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.types = types.into_iter().map(Into::into).collect();
        self
    }

    /// Lets the user ask for every file too.
    pub fn or_all_files(mut self) -> Self {
        self.offers_all_files = true;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaveDialog {
    pub title: Option<SharedString>,
    pub prompt: Option<SharedString>,
    pub directory: Option<PathBuf>,
    pub file_name: Option<SharedString>,
    pub extensions: Vec<SharedString>,
}

impl SaveDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn file_name(mut self, name: impl Into<SharedString>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn starting_in(mut self, dir: impl Into<PathBuf>) -> Self {
        self.directory = Some(dir.into());
        self
    }

    pub fn extensions(mut self, exts: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.extensions = exts.into_iter().map(Into::into).collect();
        self
    }
}
