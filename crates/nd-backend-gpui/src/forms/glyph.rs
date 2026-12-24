//! Icons as the shared crate draws them (symbolic theme masks on Adwaita, Lucide otherwise), but from
//! Segoe Fluent Icons on Windows.

use std::f32::consts::PI;

use nd_components::Icon;
use nd_gpui::gpui::{AnyElement, Hsla, IntoElement, Pixels};

pub(crate) use nd_adwaita::icon::{Glyph, arc};

/// [`glyph`] turned `turn` radians clockwise about its centre: a disclosure chevron mid-turn.
/// Segoe Fluent Icons' glyphs are text and do not turn: past halfway they show `then`.
pub(crate) fn turned_glyph(
    glyph: Glyph,
    then: Glyph,
    turn: f32,
    size: Pixels,
    color: Hsla,
    width: Pixels,
) -> AnyElement {
    if ICON_FONT.get() {
        return self::glyph(if turn.abs() < PI / 2. { glyph } else { then }, size, color, width);
    }
    nd_adwaita::icon::turned_glyph(glyph, turn, size, color, width)
}

/// `icon` drawn as [`glyph`] draws it, for chrome outside this crate (the OS hooks' window
/// controls).
pub fn icon_glyph(icon: Icon, symbolic: &'static str, size: Pixels, color: Hsla, width: Pixels) -> AnyElement {
    glyph(Glyph::symbolic(icon, symbolic), size, color, width)
}

/// `glyph` in a `size` square.
pub(crate) fn glyph(glyph: Glyph, size: Pixels, color: Hsla, width: Pixels) -> AnyElement {
    if ICON_FONT.get()
        && let Some(code) = glyph.icon().segoe_fluent()
    {
        return crate::fluent_icons::glyph(code, size, color).into_any_element();
    }
    nd_adwaita::glyph(glyph, size, color, width)
}

thread_local! {
    /// Whether [`glyph`] draws from Segoe Fluent Icons, for the window being built: the
    /// Fluent preset on Windows, the one OS that ships the font.
    static ICON_FONT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `symbolic` is the app's choice for the windows in the Adwaita look.
pub(crate) fn set_icon_font(theme: &nd_theme::Theme, symbolic: bool) {
    nd_adwaita::icon::use_symbolic(symbolic && theme.preset == nd_theme::Preset::Adwaita);
    ICON_FONT.set(cfg!(target_os = "windows") && theme.preset == nd_theme::Preset::Fluent);
}
