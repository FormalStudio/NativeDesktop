//! GNOME's look, drawn with GPUI: libadwaita's controls for windows, and GNOME Shell's for a
//! desktop's own surfaces ([`shell`]). One crate, so an app and the desktop it runs on cannot
//! drift apart.
//!
//! What is here draws. It holds no state between frames, knows no app and sends no event: a caller
//! gives it a [`Look`], what the control shows and where the pointer is ([`Pointer`]), and adds the
//! roles, the clicks and the keys to the element it gets back.
//!
//! - Every colour is one of the theme's ([`nd_theme::Theme`]), so a palette made from a wallpaper
//!   reaches all of it.
//! - Every length that has to be even on the screen goes through a [`Grid`].
//! - A ring is a border, never a spread shadow ([`ring`]).
//!
//! The measures are read from libadwaita's and GNOME Shell's own pictures; no style sheet or code of
//! theirs is copied. `docs/dev/adwaita.md` has the list of what GTK, libadwaita and St draw badly and
//! what is done here instead.

pub mod button;
pub mod check;
pub mod ease;
pub mod fade;
pub mod field;
pub mod group;
pub mod icon;
pub mod list;
pub mod look;
pub mod menu;
pub mod morph;
pub mod notice;
pub mod pixel;
pub mod pointer;
pub mod range;
pub mod ring;
pub mod scroll;
pub mod selection;
pub mod shadow;
pub mod shell;
pub mod surface;
pub mod text;
pub mod tone;

pub use button::{Button, ButtonFills};
pub use fade::Fades;
pub use icon::{Glyph, glyph};
pub use look::Look;
pub use morph::{Sign, morph};
pub use pixel::Grid;
pub use pointer::{Pointer, State};
