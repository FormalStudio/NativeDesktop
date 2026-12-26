use nd_components::media::{CHANGED, NO_PICTURE, NOT_OPENED, TOO_LARGE};

/// Why there is nothing to show of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It is gone, or may not be read.
    NotOpened,
    /// It is no longer in the state it was to be read in, and too large to be read unasked.
    Changed,
    TooLarge,
    /// No reader here takes its format.
    Unsupported,
    Damaged,
    /// It opens with a password.
    Locked,
    TooLong,
    /// What read it ended, by the file's doing or not.
    Ended,
}

pub(crate) const LOCKED: &str = "locked with a password";

impl Trouble {
    /// What the error of a picture or a reader is about.
    pub fn of(error: &str) -> Self {
        match error {
            TOO_LARGE => Trouble::TooLarge,
            NO_PICTURE => Trouble::Unsupported,
            LOCKED => Trouble::Locked,
            nd_helper::TOO_LONG => Trouble::TooLong,
            nd_helper::ENDED_LATE => Trouble::Ended,
            e if nd_helper::is_lost(e) => Trouble::Ended,
            e if e.starts_with(NOT_OPENED) && e.ends_with(CHANGED) => Trouble::Changed,
            e if e.starts_with(NOT_OPENED) => Trouble::NotOpened,
            _ => Trouble::Damaged,
        }
    }

    /// Whether the same file may do better the next time.
    pub fn may_pass(self) -> bool {
        matches!(self, Trouble::NotOpened | Trouble::Changed | Trouble::TooLong | Trouble::Ended)
    }
}
