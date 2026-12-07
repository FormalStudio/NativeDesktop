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
    ($($field:ident = $key:literal),* ; optional $($opt:ident = $okey:literal),* $(,)?) => {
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

            /// Keys set here win over `below`.
            pub fn over(self, below: PaletteRefinement) -> PaletteRefinement {
                PaletteRefinement {
                    $($field: self.$field.or(below.$field),)*
                    $($opt: self.$opt.or(below.$opt),)*
                }
            }

            /// Fills every unset key from `base`.
            pub fn complete(self, base: &Palette) -> Palette {
                Palette {
                    $($field: self.$field.unwrap_or(base.$field),)*
                    $($opt: self.$opt.or(base.$opt),)*
                }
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
}

fn hex(text: &str) -> Hsla {
    parse_hex(text).expect("baked palettes use valid hex")
}

impl Palette {
    /// The baked-in palette of `preset`: Fluent's are WinUI 3's theme resources (Mica base
    /// under the sidebar, the layer fill under content, cards, the default accent, the system
    /// fill colours), so the Windows skin reads as Windows where the OS gives no colour and
    /// where it is drawn off Windows (`ND_PRESET=fluent`). libadwaita, UIKit and Material 3 bake
    /// their own named colours the same way. Every other preset takes [`Palette::baked`].
    pub fn baked_for(preset: crate::Preset, scheme: Scheme) -> Palette {
        match (preset, scheme) {
            (crate::Preset::Fluent, Scheme::Light) => Palette {
                surface: hex("#f9f9f9"),
                surface_sidebar: hex("#f3f3f3"),
                // CardBackgroundFillColorDefault (#B3FFFFFF) over the layer, as cards sit.
                surface_raised: hex("#fdfdfd"),
                // AcrylicInAppFillColorDefault's FallbackColor: nd paints flyouts opaque, without
                // the blur its #FCFCFC tint goes over.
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
            },
            // libadwaita's own named colours (`_colors.scss`): window, sidebar, card and popover
            // backgrounds, the window foreground and its 55% dimmed label, the default blue
            // accent, the selection's 25% of it, and the destructive, success and warning fills.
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
                accent_text: None,
                separator: hex("#00000626"),
                selection: hex("#3584e440"),
                danger: hex("#e01b24"),
                success: hex("#2ec27e"),
                warning: hex("#e5a50a"),
            },
            (crate::Preset::Adwaita, Scheme::Dark) => Palette {
                surface: hex("#222226"),
                surface_sidebar: hex("#2e2e32"),
                // A card is 8% white over the window.
                surface_raised: hex("#343438"),
                surface_overlay: hex("#36363a"),
                text_primary: hex("#ffffff"),
                text_secondary: hex("#ffffff8c"),
                text_tertiary: hex("#ffffff4d"),
                accent: hex("#3584e4"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#233751"),
                on_accent_container: hex("#ffffff"),
                accent_text: None,
                separator: hex("#ffffff26"),
                selection: hex("#3584e466"),
                danger: hex("#c01c28"),
                success: hex("#26a269"),
                warning: hex("#cd9309"),
            },
            // UIKit's semantic colours: systemBackground under content, systemGroupedBackground
            // under the sidebar, secondarySystemBackground for what is layered on content, the
            // label, secondaryLabel and tertiaryLabel inks, separator, systemBlue, and
            // systemRed, systemGreen and systemOrange.
            (crate::Preset::Ios, Scheme::Light) => Palette {
                surface: hex("#ffffff"),
                surface_sidebar: hex("#f2f2f7"),
                surface_raised: hex("#f2f2f7"),
                surface_overlay: hex("#ffffff"),
                text_primary: hex("#000000"),
                text_secondary: hex("#3c3c4399"),
                text_tertiary: hex("#3c3c434c"),
                accent: hex("#007aff"),
                on_accent: hex("#ffffff"),
                // systemBlue at 15% over white, the tinted button's fill, under its
                // accessible dark variant.
                accent_container: hex("#d9ebff"),
                on_accent_container: hex("#0040dd"),
                accent_text: None,
                separator: hex("#3c3c434a"),
                selection: hex("#007aff33"),
                danger: hex("#ff3b30"),
                success: hex("#34c759"),
                warning: hex("#ff9500"),
            },
            (crate::Preset::Ios, Scheme::Dark) => Palette {
                surface: hex("#000000"),
                surface_sidebar: hex("#000000"),
                surface_raised: hex("#1c1c1e"),
                // tertiarySystemBackground: popovers and menus over secondary content.
                surface_overlay: hex("#2c2c2e"),
                text_primary: hex("#ffffff"),
                text_secondary: hex("#ebebf599"),
                text_tertiary: hex("#ebebf54c"),
                accent: hex("#0a84ff"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#002a52"),
                on_accent_container: hex("#ffffff"),
                accent_text: None,
                separator: hex("#54545899"),
                selection: hex("#0a84ff4d"),
                danger: hex("#ff453a"),
                success: hex("#30d158"),
                warning: hex("#ff9f0a"),
            },
            // Material 3's baseline scheme (material-color-utilities, Compose `ColorLightTokens`
            // and `ColorDarkTokens`): surface under content, surfaceContainer under the sidebar
            // and menus, surfaceContainerLow under cards, onSurface and onSurfaceVariant inks
            // with onSurface at 38% for disabled text, primary and primaryContainer,
            // outlineVariant for dividers, error. M3 has no success or warning role, so those
            // keep the baked palette's.
            (crate::Preset::Material, Scheme::Light) => Palette {
                surface: hex("#fef7ff"),
                surface_sidebar: hex("#f3edf7"),
                surface_raised: hex("#f7f2fa"),
                surface_overlay: hex("#f3edf7"),
                text_primary: hex("#1d1b20"),
                text_secondary: hex("#49454f"),
                text_tertiary: hex("#1d1b2061"),
                accent: hex("#6750a4"),
                on_accent: hex("#ffffff"),
                accent_container: hex("#eaddff"),
                on_accent_container: hex("#4f378b"),
                accent_text: None,
                separator: hex("#cac4d0"),
                // TextSelectionColors: the primary at 40%.
                selection: hex("#6750a466"),
                danger: hex("#b3261e"),
                success: hex("#1e8e3e"),
                warning: hex("#c98a00"),
            },
            (crate::Preset::Material, Scheme::Dark) => Palette {
                surface: hex("#141218"),
                surface_sidebar: hex("#211f26"),
                surface_raised: hex("#1d1b20"),
                surface_overlay: hex("#211f26"),
                text_primary: hex("#e6e0e9"),
                text_secondary: hex("#cac4d0"),
                text_tertiary: hex("#e6e0e961"),
                accent: hex("#d0bcff"),
                on_accent: hex("#381e72"),
                accent_container: hex("#4f378b"),
                on_accent_container: hex("#eaddff"),
                accent_text: None,
                separator: hex("#49454f"),
                selection: hex("#d0bcff66"),
                danger: hex("#f2b8b5"),
                success: hex("#4cc46a"),
                warning: hex("#ffbf3c"),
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
                accent_text: None,
                separator: hex("#0000001a"),
                selection: hex("#cfdfff"),
                danger: hex("#d93025"),
                success: hex("#1e8e3e"),
                warning: hex("#c98a00"),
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
                accent_text: None,
                separator: hex("#ffffff1f"),
                selection: hex("#2c4a80"),
                danger: hex("#ff6b5e"),
                success: hex("#4cc46a"),
                warning: hex("#ffbf3c"),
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
    fn every_key_is_settable() {
        let mut r = PaletteRefinement::default();
        for key in KEYS {
            assert!(r.set(key, hex("#123456")), "{key}");
        }
        assert_eq!(r.keys().len(), KEYS.len());
        assert!(!r.set("nope", hex("#123456")));
    }
}
