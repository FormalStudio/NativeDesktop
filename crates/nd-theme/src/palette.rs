//! The base colours every theme derives from: sixteen keys per scheme, and optional keys a
//! source sets only where it has the real colour, named like the tokens they feed
//! (ARCHITECTURE.md 4). Sources fill them in order (`theme.toml`, matugen
//! `theme.json`, the OS, the baked-in palettes) and the first source to set a key wins.

use nd_gpui::gpui::Hsla;

use crate::color::parse_hex;

/// Light or dark, resolved. [`crate::Appearance`] is the preference that resolves to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scheme {
    #[default]
    Light,
    Dark,
}

impl Scheme {
    pub fn is_dark(self) -> bool {
        self == Scheme::Dark
    }

    pub fn name(self) -> &'static str {
        match self {
            Scheme::Light => "light",
            Scheme::Dark => "dark",
        }
    }
}

macro_rules! palette {
    ($($field:ident = $key:literal),* ; optional $($opt:ident = $okey:literal $(of $parent:ident)?),* $(,)?) => {
        /// One scheme's base colours. An optional key left unset derives its token from the
        /// required keys.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Palette {
            $(pub $field: Hsla,)*
            $(pub $opt: Option<Hsla>,)*
        }

        /// A partial [`Palette`]: what one source sets.
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        pub struct PaletteRefinement {
            $(pub $field: Option<Hsla>,)*
            $(pub $opt: Option<Hsla>,)*
        }

        /// The rest of a baked palette, which names every required key itself.
        const REST: Palette = {
            const CLEAR: Hsla = Hsla { h: 0., s: 0., l: 0., a: 0. };
            Palette { $($field: CLEAR,)* $($opt: None,)* }
        };

        /// The token name of every key, as `theme.toml` spells it.
        pub const KEYS: &[&str] = &[$($key,)* $($okey,)*];

        impl PaletteRefinement {
            /// Keys this refinement sets, by token name.
            pub fn keys(&self) -> Vec<&'static str> {
                let mut keys = Vec::new();
                $(if self.$field.is_some() { keys.push($key); })*
                $(if self.$opt.is_some() { keys.push($okey); })*
                keys
            }

            pub fn is_empty(&self) -> bool {
                $(self.$field.is_none())&&* $(&& self.$opt.is_none())*
            }

            /// Sets `key` (a token name) to `color`. False for an unknown key.
            pub fn set(&mut self, key: &str, color: Hsla) -> bool {
                match key {
                    $($key => self.$field = Some(color),)*
                    $($okey => self.$opt = Some(color),)*
                    _ => return false,
                }
                true
            }

            pub fn get(&self, key: &str) -> Option<Hsla> {
                match key {
                    $($key => self.$field,)*
                    $($okey => self.$opt,)*
                    _ => None,
                }
            }

            /// Keys set here win over `below`. A key `of` another belongs to that one's colour, so a
            /// source that replaces the one without the other leaves the other to be derived.
            pub fn over(self, below: PaletteRefinement) -> PaletteRefinement {
                PaletteRefinement {
                    $($field: self.$field.or(below.$field),)*
                    $($opt: self.$opt.or($(if self.$parent.is_some() { None } else)? { below.$opt }),)*
                }
            }

            /// Fills every unset key from `base`.
            pub fn complete(self, base: &Palette) -> Palette {
                Palette {
                    $($field: self.$field.unwrap_or(base.$field),)*
                    $($opt: self.$opt.or($(if self.$parent.is_some() { None } else)? { base.$opt }),)*
                }
            }
        }

        impl Palette {
            /// Calls `f` with every colour of `a` and the same one of `b`. An optional key only one
            /// of them sets is left alone.
            pub(crate) fn each_color(a: &mut Palette, b: &mut Palette, f: &mut impl FnMut(&mut Hsla, &mut Hsla)) {
                $(f(&mut a.$field, &mut b.$field);)*
                $(if let (Some(a), Some(b)) = (&mut a.$opt, &mut b.$opt) { f(a, b); })*
            }
        }

        impl From<Palette> for PaletteRefinement {
            fn from(p: Palette) -> Self {
                PaletteRefinement { $($field: Some(p.$field),)* $($opt: p.$opt,)* }
            }
        }
    };
}

palette! {
    surface = "surface.base",
    surface_sidebar = "surface.sidebar",
    surface_raised = "surface.raised",
    surface_overlay = "surface.overlay",
    text_primary = "text.primary",
    text_secondary = "text.secondary",
    text_tertiary = "text.tertiary",
    accent = "accent",
    on_accent = "text.on_accent",
    accent_container = "accent.container",
    on_accent_container = "accent.on_container",
    separator = "separator",
    selection = "selection",
    danger = "danger",
    success = "success",
    warning = "warning";
    optional
    // Link text, where the system names its own shade instead of the derived one.
    accent_text = "accent.text",
    // libadwaita's named colours for each region of a window.
    surface_view = "surface.view" of surface,
    surface_header = "surface.header" of surface,
    surface_header_backdrop = "surface.header_backdrop" of surface,
    surface_sidebar_backdrop = "surface.sidebar_backdrop" of surface_sidebar,
    surface_secondary_sidebar = "surface.secondary_sidebar" of surface_sidebar,
    surface_secondary_sidebar_backdrop = "surface.secondary_sidebar_backdrop" of surface_sidebar,
    surface_dialog = "surface.dialog" of surface_overlay,
    surface_thumbnail = "surface.thumbnail" of surface_raised,
    text_on_view = "text.on_view" of text_primary,
    text_on_sidebar = "text.on_sidebar" of text_primary,
    text_on_secondary_sidebar = "text.on_secondary_sidebar" of text_primary,
    text_on_raised = "text.on_raised" of text_primary,
    text_on_overlay = "text.on_overlay" of text_primary,
    text_on_dialog = "text.on_dialog" of text_primary,
    border_sidebar = "border.sidebar" of surface_sidebar,
    border_secondary_sidebar = "border.secondary_sidebar" of surface_sidebar,
    shade = "shade.base",
    shade_header = "shade.header",
    shade_sidebar = "shade.sidebar",
    shade_secondary_sidebar = "shade.secondary_sidebar",
    shade_raised = "shade.raised",
    shade_overlay = "shade.overlay",
    scrollbar_outline = "scrollbar.outline",
    // Toasts and other panels that float over any window.
    surface_osd = "surface.osd",
    text_on_osd = "text.on_osd",
    // Drop shadows. Each control takes a share of it.
    shadow = "shadow.base",
}

fn hex(text: &str) -> Hsla {
    parse_hex(text).expect("baked palettes use valid hex")
}

impl Palette {
    /// The baked-in palette of `preset`: Fluent's are WinUI 3's theme resources (Mica base
    /// under the sidebar, the layer fill under content, cards, the default accent, the system
    /// fill colours), so the Windows skin reads as Windows where the OS gives no colour and
    /// where it is drawn off Windows (`ND_PRESET=fluent`). Every other preset takes [`Palette::baked`].
    pub fn baked_for(preset: crate::Preset, scheme: Scheme) -> Palette {
        match (preset, scheme) {
            (crate::Preset::Fluent, Scheme::Light) => Palette {
                surface: hex("#f9f9f9"),
                surface_sidebar: hex("#f3f3f3"),
                // CardBackgroundFillColorDefault (#B3FFFFFF) over the layer, as cards sit.
                surface_raised: hex("#fdfdfd"),
                // AcrylicInAppFillColorDefault's FallbackColor when the renderer cannot blur.
                surface_overlay: hex("#f9f9f9"),
                text_primary: hex("#000000e4"),
                text_secondary: hex("#0000009e"),
                text_tertiary: hex("#00000072"),
                accent: hex("#005fb8"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#cce4f6"),
                on_accent_container: hex("#003e73"),
                // AccentTextFillColorPrimary: the accent's Dark2.
                accent_text: Some(hex("#004a83")),
                separator: hex("#0000000f"),
                selection: hex("#cce4f6"),
                danger: hex("#c42b1c"),
                success: hex("#0f7b0f"),
                warning: hex("#9d5d00"),
                ..REST
            },
            (crate::Preset::Fluent, Scheme::Dark) => Palette {
                surface: hex("#272727"),
                surface_sidebar: hex("#202020"),
                // CardBackgroundFillColorDefault (#0DFFFFFF) over the layer.
                surface_raised: hex("#323232"),
                surface_overlay: hex("#2c2c2c"),
                text_primary: hex("#ffffff"),
                text_secondary: hex("#ffffffc5"),
                text_tertiary: hex("#ffffff87"),
                accent: hex("#60cdff"),
                on_accent: hex("#000000"),
                accent_container: hex("#004a83"),
                on_accent_container: hex("#ffffff"),
                // AccentTextFillColorPrimary: the accent's Light3.
                accent_text: Some(hex("#99ebff")),
                separator: hex("#ffffff15"),
                selection: hex("#004a83"),
                danger: hex("#ff99a4"),
                success: hex("#6ccb5f"),
                warning: hex("#fce100"),
                ..REST
            },
            // libadwaita's own named colours (`_colors.scss`): window, sidebar, card and popover
            // backgrounds, the window foreground and its 55% dimmed label, the default blue
            // accent, the selection's 25% of it, and the destructive, success and warning fills.
            // The header bar's backdrop is the window colour, whichever source sets that.
            (crate::Preset::Adwaita, Scheme::Light) => Palette {
                surface: hex("#fafafb"),
                surface_sidebar: hex("#ebebed"),
                surface_raised: hex("#ffffff"),
                surface_overlay: hex("#ffffff"),
                text_primary: hex("#000006cc"),
                text_secondary: hex("#00000670"),
                text_tertiary: hex("#0000064d"),
                accent: hex("#3584e4"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#cce0f8"),
                on_accent_container: hex("#000006cc"),
                separator: hex("#00000626"),
                selection: hex("#3584e440"),
                danger: hex("#e01b24"),
                success: hex("#2ec27e"),
                warning: hex("#e5a50a"),
                surface_view: Some(hex("#ffffff")),
                surface_header: Some(hex("#ffffff")),
                surface_sidebar_backdrop: Some(hex("#f2f2f4")),
                surface_secondary_sidebar: Some(hex("#f3f3f5")),
                surface_secondary_sidebar_backdrop: Some(hex("#f6f6fa")),
                surface_dialog: Some(hex("#fafafb")),
                surface_thumbnail: Some(hex("#ffffff")),
                border_sidebar: Some(hex("#00000612")),
                border_secondary_sidebar: Some(hex("#00000612")),
                shade: Some(hex("#00000612")),
                shade_header: Some(hex("#0000061f")),
                shade_sidebar: Some(hex("#00000612")),
                shade_secondary_sidebar: Some(hex("#00000612")),
                shade_raised: Some(hex("#00000612")),
                shade_overlay: Some(hex("#00000612")),
                scrollbar_outline: Some(hex("#ffffff")),
                ..REST
            },
            (crate::Preset::Adwaita, Scheme::Dark) => Palette {
                surface: hex("#222226"),
                surface_sidebar: hex("#2e2e32"),
                surface_raised: hex("#ffffff14"),
                surface_overlay: hex("#36363a"),
                text_primary: hex("#ffffff"),
                text_secondary: hex("#ffffff8c"),
                text_tertiary: hex("#ffffff4d"),
                accent: hex("#3584e4"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#233751"),
                on_accent_container: hex("#ffffff"),
                separator: hex("#ffffff26"),
                selection: hex("#3584e466"),
                danger: hex("#c01c28"),
                success: hex("#26a269"),
                warning: hex("#cd9309"),
                surface_view: Some(hex("#1d1d20")),
                surface_header: Some(hex("#2e2e32")),
                surface_sidebar_backdrop: Some(hex("#28282c")),
                surface_secondary_sidebar: Some(hex("#28282c")),
                surface_secondary_sidebar_backdrop: Some(hex("#252529")),
                surface_dialog: Some(hex("#36363a")),
                surface_thumbnail: Some(hex("#39393d")),
                border_sidebar: Some(hex("#0000065c")),
                border_secondary_sidebar: Some(hex("#0000065c")),
                shade: Some(hex("#00000640")),
                shade_header: Some(hex("#0000065c")),
                shade_sidebar: Some(hex("#00000640")),
                shade_secondary_sidebar: Some(hex("#00000640")),
                shade_raised: Some(hex("#0000065c")),
                shade_overlay: Some(hex("#00000640")),
                scrollbar_outline: Some(hex("#00000cf2")),
                ..REST
            },
            _ => Palette::baked(scheme),
        }
    }

    /// The baked-in palette: the last source in the chain, used where nothing else answers.
    pub fn baked(scheme: Scheme) -> Palette {
        match scheme {
            Scheme::Light => Palette {
                surface: hex("#fafafa"),
                surface_sidebar: hex("#f0f0f2"),
                surface_raised: hex("#ffffff"),
                surface_overlay: hex("#ffffff"),
                text_primary: hex("#000000d9"),
                text_secondary: hex("#00000080"),
                text_tertiary: hex("#00000042"),
                accent: hex("#2f6fed"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#d9e5ff"),
                on_accent_container: hex("#0b2a66"),
                separator: hex("#0000001a"),
                selection: hex("#cfdfff"),
                danger: hex("#d93025"),
                success: hex("#1e8e3e"),
                warning: hex("#c98a00"),
                ..REST
            },
            Scheme::Dark => Palette {
                surface: hex("#1e1e20"),
                surface_sidebar: hex("#252528"),
                surface_raised: hex("#2b2b2e"),
                surface_overlay: hex("#333336"),
                text_primary: hex("#ffffffd9"),
                text_secondary: hex("#ffffff8c"),
                text_tertiary: hex("#ffffff42"),
                accent: hex("#4c8dff"),
                // White on this accent is 3.2:1; the accent has to stay this light to read as
                // text on the dark surfaces, so what sits on it is dark, as Material's is.
                on_accent: hex("#0b1a33"),
                accent_container: hex("#1f3a6e"),
                on_accent_container: hex("#d9e5ff"),
                separator: hex("#ffffff1f"),
                selection: hex("#2c4a80"),
                danger: hex("#ff6b5e"),
                success: hex("#4cc46a"),
                warning: hex("#ffbf3c"),
                ..REST
            },
        }
    }
}

/// A source's palettes for both schemes. A key set for one scheme only applies to that one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SchemePalettes {
    pub light: PaletteRefinement,
    pub dark: PaletteRefinement,
}

impl SchemePalettes {
    pub fn get(&self, scheme: Scheme) -> &PaletteRefinement {
        match scheme {
            Scheme::Light => &self.light,
            Scheme::Dark => &self.dark,
        }
    }

    pub fn get_mut(&mut self, scheme: Scheme) -> &mut PaletteRefinement {
        match scheme {
            Scheme::Light => &mut self.light,
            Scheme::Dark => &mut self.dark,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.light.is_empty() && self.dark.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refinement_layers_first_wins() {
        let mut top = PaletteRefinement::default();
        top.set("accent", hex("#ff0000"));
        let mut below = PaletteRefinement::default();
        below.set("accent", hex("#00ff00"));
        below.set("danger", hex("#0000ff"));
        let merged = top.over(below).complete(&Palette::baked(Scheme::Light));
        assert_eq!(merged.accent, hex("#ff0000"));
        assert_eq!(merged.danger, hex("#0000ff"));
        assert_eq!(merged.surface, Palette::baked(Scheme::Light).surface);
    }

    #[test]
    fn a_replaced_surface_drops_the_colours_that_belonged_to_the_old_one() {
        let stock = Palette::baked_for(crate::Preset::Adwaita, Scheme::Dark);
        let mut source = PaletteRefinement::default();
        source.set("surface.base", hex("#101014"));
        let palette = source.complete(&stock);
        assert_eq!(palette.surface_view, None, "libadwaita's view is not the source's");
        assert_eq!(palette.surface_sidebar_backdrop, stock.surface_sidebar_backdrop, "its sidebar still stands");
        source.set("surface.view", hex("#1c1b1a"));
        assert_eq!(source.complete(&stock).surface_view, Some(hex("#1c1b1a")));
        assert_eq!(PaletteRefinement::default().over(source).surface_view, Some(hex("#1c1b1a")));
    }

    #[test]
    fn baked_palettes_name_every_required_key() {
        for preset in [crate::Preset::Adwaita, crate::Preset::Fluent, crate::Preset::MacOs] {
            for scheme in [Scheme::Light, Scheme::Dark] {
                let p = Palette::baked_for(preset, scheme);
                for color in [
                    p.surface,
                    p.surface_sidebar,
                    p.surface_raised,
                    p.surface_overlay,
                    p.text_primary,
                    p.text_secondary,
                    p.text_tertiary,
                    p.accent,
                    p.on_accent,
                    p.accent_container,
                    p.on_accent_container,
                    p.separator,
                    p.selection,
                    p.danger,
                    p.success,
                    p.warning,
                ] {
                    assert!(color.a > 0., "{preset:?} {scheme:?}");
                }
            }
        }
    }

    #[test]
    fn every_key_is_settable() {
        let mut r = PaletteRefinement::default();
        for key in KEYS {
            assert!(r.set(key, hex("#123456")), "{key}");
        }
        assert_eq!(r.keys().len(), KEYS.len());
        assert!(!r.set("nope", hex("#123456")));
    }
}
