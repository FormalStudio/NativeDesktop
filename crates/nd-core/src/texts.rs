//! The texts nd writes into an app's interface itself: menu bar items, dialog buttons, tooltips and
//! what a screen reader says for controls without a label of the app's. They are English until the
//! app sets a function that translates them:
//!
//! ```
//! fn dutch(text: &'static str) -> &'static str {
//!     match text {
//!         "Copy" => "Kopieer",
//!         "Quit {app}" => "Stop {app}",
//!         _ => text,
//!     }
//! }
//!
//! nd_core::texts::translate_with(dutch);
//! assert_eq!(nd_core::tr!("Copy"), "Kopieer");
//! assert_eq!(nd_core::tr!("Quit {app}", app = "Notes"), "Stop Notes");
//! ```

use std::fmt::{Display, Write};
use std::sync::OnceLock;

static TRANSLATE: OnceLock<fn(&'static str) -> &'static str> = OnceLock::new();

/// Has `translate` turn each text of [`ALL`] into the language of the interface. Call it before the
/// app starts: the first call counts, and a text already on screen stays as it is. nd calls
/// `translate` whenever it draws or builds a text, so it looks up and returns, with no lock and no
/// allocation. A text it does not know it returns as it came.
///
/// Words in braces (`{app}`) stand for a value nd fills in. A translation keeps the ones it needs, in
/// any order.
pub fn translate_with(translate: fn(&'static str) -> &'static str) {
    let _ = TRANSLATE.set(translate);
}

/// `text` in the language of the interface.
#[doc(hidden)]
pub fn translated(text: &'static str) -> &'static str {
    TRANSLATE.get().map_or(text, |translate| translate(text))
}

/// `text` with every `{name}` of `values` replaced, in one pass: a value that holds braces stays as
/// it is, and so does a name `values` lacks.
#[doc(hidden)]
pub fn filled(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let (before, from) = rest.split_at(open);
        out.push_str(before);
        let named = from.find('}').and_then(|end| {
            let (_, value) = values.iter().find(|(name, _)| *name == &from[1..end])?;
            Some((end, value))
        });
        rest = match named {
            Some((end, value)) => {
                let _ = write!(out, "{value}");
                &from[end + 1..]
            }
            None => {
                out.push('{');
                &from[1..]
            }
        };
    }
    out.push_str(rest);
    out
}

/// Fails the build for a text [`ALL`] lacks.
#[doc(hidden)]
pub const fn listed(text: &str) {
    let mut i = 0;
    while i < ALL.len() {
        if same(ALL[i].as_bytes(), text.as_bytes()) {
            return;
        }
        i += 1;
    }
    panic!("this text is not in nd_core::texts::ALL");
}

const fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// A text of nd's own in the language of the interface: `tr!("Copy")` is a `&'static str`,
/// `tr!("Quit {app}", app = name)` a `String`. The text is one of [`ALL`](crate::texts::ALL), or the
/// build fails.
#[macro_export]
macro_rules! tr {
    ($text:literal) => {{
        const _: () = $crate::texts::listed($text);
        $crate::texts::translated($text)
    }};
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        match ($(&$value,)+) {
            ($($name,)+) => {
                // The compiler checks here that the names are those of the text.
                let _ = || ::std::format!($text, $($name = $name),+);
                $crate::texts::filled($crate::tr!($text), &[$((::std::stringify!($name), $name)),+])
            }
        }
    };
}

/// Every text, in English, for a test that the app translates them all.
// docs:begin all
pub const ALL: &[&str] = &[
    // The menu bar.
    "About {app}",
    "Services",
    "Hide {app}",
    "Hide Others",
    "Show All",
    "Quit {app}",
    "Undo",
    "Redo",
    "Cut",
    "Copy",
    "Paste",
    "Select All",
    "Close",
    "Minimize",
    "Zoom",
    "Bring All to Front",
    "Enter Full Screen",
    "Show Sidebar",
    "Bold",
    "Italic",
    "Find",
    "Find…",
    "Find and Replace…",
    "Find Next",
    "Find Previous",
    "Use Selection for Find",
    "Quit",
    "File",
    "View",
    "Edit",
    "Window",
    "Help",
    "Toggle Sidebar",
    "Main Menu",
    "Show or Hide Sidebar",
    // Windows, tabs and dialogs.
    "Maximize",
    "Cancel",
    "OK",
    "About",
    "Version {version} ({build})",
    "Version {version}",
    "Close {title}",
    "Tabs",
    "New Tab",
    "Show All Tabs",
    "Views",
    "Tab Overview",
    "Settings",
    "Files",
    // Lists, toolbars and the command palette.
    "Search",
    "Command Palette",
    "Results",
    "Dismiss",
    "{percent}% used",
    // Fields and pickers.
    "Show password",
    "Clear",
    "Decrement",
    "Increment",
    "Later",
    "Earlier",
    "Mo",
    "Tu",
    "We",
    "Th",
    "Fr",
    "Sa",
    "Su",
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
    "Previous month",
    "{month} {year}",
    "Next month",
    "{month} {day}",
    "Hex",
    "Recently Used",
    "Smileys & Emotion",
    "People & Body",
    "Animals & Nature",
    "Food & Drink",
    "Travel & Places",
    "Activities",
    "Objects",
    "Symbols",
    "Flags",
    "Search Emoji",
    "Skin Tone",
    "Search Results",
    "No Recent Emoji",
    "No Emoji Found",
    "Emoji",
    "Light Skin Tone",
    "Medium-Light Skin Tone",
    "Medium Skin Tone",
    "Medium-Dark Skin Tone",
    "Dark Skin Tone",
    "Default Skin Tone",
    // The settings form.
    "Set in your Nix configuration: {option}",
    "Set in your fspec spec: {option}",
    "Overridden by {source}",
    "command line",
    "environment ({variables})",
    "Takes effect after a restart.",
    "Edit in config.toml",
    // Keys, as a menu names them.
    "Cmd",
    "Win",
    "Super",
    "Ctrl",
    "Alt",
    "Shift",
    "BackSpace",
    "Delete",
    "Escape",
    "Return",
    "Page Up",
    "Page Down",
    "Backspace",
    "Del",
    "Esc",
    "Enter",
    "Space",
    "Tab",
    "Up",
    "Down",
    "Left",
    "Right",
    // Media and chat.
    "{position} of {duration}",
    "{at} of {of}",
    "Playback position",
    "Pause",
    "Play",
    "Next",
    "Previous",
    "Unmute",
    "Mute",
    "Volume",
    "{title}, open player",
    "More",
    "Now playing",
    "Paused",
    "Lyrics",
    "No lyrics for this song.",
    "Follow playback",
    "Follow the song",
    "Back",
    "Forward",
    "Scroll back",
    "Scroll forward",
    "Sent",
    "Received",
    "{a} and {b}",
    "{a}, {b} and {count} more",
    "Pasted image.{extension}",
    "Message",
    "Send",
    "Remove {name}",
    "Attach Files",
    // The preview.
    "This file can’t be opened",
    "This file is too large to show",
    "This kind of file isn’t supported",
    "This file is damaged",
    "This file is locked with a password",
    "This file took too long to read",
    "Something went wrong while reading this file",
    "Couldn’t load",
    "Try again",
    "Loading",
    "Rotate left",
    "Rotate right",
    "Zoom out",
    "Zoom in",
    "Rendered",
    "Source",
    "Show",
    "Save…",
    "Open",
    "Open with {app}",
    "Leave fullscreen",
    "Fullscreen",
    "and {count} more",
    "Page {number}",
    "Done",
    "Not done",
    // Web pages and extensions.
    "The address could not be loaded.",
    "The page says",
    "Confirm",
    "The page is asking for input",
    "Changes you made may not be saved.",
    "Leave this page?",
    "Leave",
    "Reload this page?",
    "Reload",
    "Developer Tools",
    "{app} DevTools",
    "Read your browsing history",
    "Read and change your browsing history",
    "Read a list of your most frequently visited websites",
    "Read and change your bookmarks",
    "Manage your downloads",
    "Communicate with cooperating native applications",
    "Display notifications",
    "Read data you copy and paste",
    "Modify data you copy and paste",
    "Change your privacy-related settings",
    "Manage your apps, extensions, and themes",
    "Block content on any page",
    "Detect your physical location",
    "Change your settings that control websites' access to features",
    "Read and change all your data on all websites",
    "Access the page debugger backend",
    "Capture content of your screen",
    "Read and change your data on {host}",
    "Read and change your data on {hosts} and {last}",
    "Read and change your data on a number of websites",
];
// docs:end all
