//! The emoji picker as a popover an app opens itself: a reaction on a message, a page's icon.
//! Text areas open their own at the caret (`text_area(..).emoji_picker(..)`).
//!
//! GPUI backends draw it in the look's own layout, GNOME's emoji chooser or the Windows emoji
//! panel, with search, categories, the emoji used last and skin tones, all of it on the keyboard.
//! macOS opens the system Character Viewer.

use nd_ui::prelude::SharedString;
use nd_ui::{App, Placement, Window};

/// What an [`EmojiPicker`] opens at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmojiAnchor {
    /// The element with this `.id(..)`. Platforms look it up on a later turn: inside an action
    /// listener the window's tree is out.
    Element(SharedString),
    /// Where the window's last menu was, for an action chosen from it.
    Menu,
}

/// Told the emoji picked, skin tone applied, or `None` when the picker closed without one.
pub type EmojiCallback = Box<dyn FnOnce(Option<SharedString>, &mut App)>;

/// Whether `text` is one emoji and nothing else, for telling what a system picker inserts from
/// what is typed.
pub fn is_emoji(text: &str) -> bool {
    // Mac keyboards type these as letters; the emoji are the ones with a variation selector.
    if matches!(text, "\u{a9}" | "\u{ae}" | "\u{2122}") {
        return false;
    }
    !text.is_ascii() && (emojis::get(text).is_some() || emojis::get(&format!("{text}\u{fe0f}")).is_some())
}

/// An emoji picker to open; see [`emoji_picker`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use = "`open` shows it"]
pub struct EmojiPicker {
    anchor: EmojiAnchor,
    placement: Placement,
}

/// An emoji picker anchored to the element with `.id(anchor)`, under it unless `.placement(..)`
/// says otherwise.
pub fn emoji_picker(anchor: impl Into<SharedString>) -> EmojiPicker {
    EmojiPicker { anchor: EmojiAnchor::Element(anchor.into()), placement: Placement::Below }
}

/// An emoji picker in place of the menu whose item the app is answering: the "more" button at
/// the end of a [`crate::MenuItem::Buttons`] row opens it from the action it dispatches.
pub fn emoji_picker_at_menu() -> EmojiPicker {
    EmojiPicker { anchor: EmojiAnchor::Menu, placement: Placement::Below }
}

impl EmojiPicker {
    pub fn placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Opens it in `window`. It takes the keyboard until it closes: on a pick, on Escape, on a
    /// press outside, or when another one opens. `done` runs once either way, with `None` when
    /// no element has the anchor's id.
    pub fn open(self, window: &Window, cx: &mut App, done: impl FnOnce(Option<SharedString>, &mut App) + 'static) {
        crate::services::emoji_picker(cx, window.id(), self.anchor, self.placement, Box::new(done));
    }
}

#[cfg(test)]
mod tests {
    use super::is_emoji;

    #[test]
    fn only_a_whole_emoji_is_one() {
        for emoji in
            ["\u{1f389}", "\u{2764}\u{fe0f}", "\u{2764}", "\u{1f44d}\u{1f3fd}", "\u{1f1ea}\u{1f1f8}", "\u{a9}\u{fe0f}"]
        {
            assert!(is_emoji(emoji), "{emoji:?}");
        }
        for typed in
            ["a", "7", "x", "", "\u{e9}", "\u{f1}", "\u{df}", "\u{4f60}\u{597d}", "\u{a9}", "\u{2122}", "\u{1f389}!"]
        {
            assert!(!is_emoji(typed), "{typed:?}");
        }
    }
}
