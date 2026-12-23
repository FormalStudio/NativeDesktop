//! The platform's UI fonts, read from the OS (ARCHITECTURE.md 3.10): the families every text
//! role uses and, where the OS publishes them, the text styles. Backends put the result in
//! [`crate::OsTheme::fonts`] at launch; [`crate::Metrics::with_fonts`] lays it over the preset.
//!
//! - macOS: the system font and its monospaced and rounded designs, as `NSFont` names them, and
//!   every `NSFont.TextStyle` with the line height `NSLayoutManager` gives it.
//! - Linux: the desktop's interface fonts (`org.gnome.desktop.interface` in dconf, GTK's
//!   `settings.ini`, then the GSettings default), else fontconfig's `sans-serif` and
//!   `monospace`. A family fontconfig cannot find is skipped.
//! - Windows: Segoe UI Variable and Cascadia Mono.
//! - The web has no system fonts: the preset's bundled ones stand.

use nd_gpui::gpui::SharedString;

use crate::preset::TextStyles;

/// What the OS names. Unset fields keep the preset's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemFonts {
    pub body: Option<SharedString>,
    /// Falls back to `body` where the OS has no rounded design.
    pub rounded: Option<SharedString>,
    pub mono: Option<SharedString>,
    pub text_styles: Option<TextStyles>,
}

#[cfg(target_os = "macos")]
pub use mac::resolve;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use desktop::{desktop_fonts, resolve};

/// Segoe UI Variable's text optical size, the WinUI 3 body font.
#[cfg(windows)]
pub fn resolve() -> SystemFonts {
    SystemFonts {
        body: Some("Segoe UI Variable Text".into()),
        rounded: None,
        mono: Some("Cascadia Mono".into()),
        text_styles: None,
    }
}

/// Nothing: the preset's fonts stand.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd", windows)))]
pub fn resolve() -> SystemFonts {
    SystemFonts::default()
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSFont, NSFontDescriptorSystemDesignRounded, NSFontTextStyle, NSFontTextStyleBody, NSFontTextStyleCallout,
        NSFontTextStyleCaption1, NSFontTextStyleCaption2, NSFontTextStyleFootnote, NSFontTextStyleHeadline,
        NSFontTextStyleLargeTitle, NSFontTextStyleSubheadline, NSFontTextStyleTitle1, NSFontTextStyleTitle2,
        NSFontTextStyleTitle3, NSFontWeightRegular,
    };
    use objc2_core_text::CTFont;
    use objc2_foundation::{NSDictionary, NSNumber};

    use super::SystemFonts;
    use crate::preset::{TextStyle, TextStyles};

    /// `'wght'`, the variation axis SF's weights sit on.
    const WEIGHT_AXIS: u32 = u32::from_be_bytes(*b"wght");

    pub fn resolve() -> SystemFonts {
        let family = |font: &NSFont| font.familyName().map(|f| f.to_string().into());
        let system = NSFont::systemFontOfSize(NSFont::systemFontSize());
        let mono = NSFont::monospacedSystemFontOfSize_weight(NSFont::systemFontSize(), unsafe { NSFontWeightRegular });
        let rounded = system
            .fontDescriptor()
            .fontDescriptorWithDesign(unsafe { NSFontDescriptorSystemDesignRounded })
            .and_then(|d| NSFont::fontWithDescriptor_size(&d, system.pointSize()));
        let rows = TextStyle::ALL.map(|style| {
            let font = unsafe { NSFont::preferredFontForTextStyle_options(text_style(style), &NSDictionary::new()) };
            // What `NSLayoutManager.defaultLineHeight(for:)` returns for SF.
            let line = (font.ascender() - font.descender() + font.leading()).round();
            (font.pointSize() as f32, weight(&font), line as f32)
        });
        SystemFonts {
            body: family(&system),
            rounded: rounded.as_deref().and_then(family),
            mono: family(&mono),
            text_styles: Some(TextStyles::from_rows(rows)),
        }
    }

    fn text_style(style: TextStyle) -> &'static NSFontTextStyle {
        unsafe {
            match style {
                TextStyle::LargeTitle => NSFontTextStyleLargeTitle,
                TextStyle::Title1 => NSFontTextStyleTitle1,
                TextStyle::Title2 => NSFontTextStyleTitle2,
                TextStyle::Title3 => NSFontTextStyleTitle3,
                TextStyle::Headline => NSFontTextStyleHeadline,
                TextStyle::Subheadline => NSFontTextStyleSubheadline,
                TextStyle::Body => NSFontTextStyleBody,
                TextStyle::Callout => NSFontTextStyleCallout,
                TextStyle::Footnote => NSFontTextStyleFootnote,
                TextStyle::Caption1 => NSFontTextStyleCaption1,
                TextStyle::Caption2 => NSFontTextStyleCaption2,
            }
        }
    }

    /// The font's CSS weight. A text style's font is an instance of SF's variable font whose
    /// weight trait reads 0 for Medium, so the weight axis is read first.
    fn weight(font: &Retained<NSFont>) -> f32 {
        // NSFont is toll-free bridged to CTFont, and CTFont's variation dictionary to
        // NSDictionary.
        let ct = unsafe { &*(Retained::as_ptr(font).cast::<CTFont>()) };
        let axis = unsafe { ct.variation() }.and_then(|variation| {
            let variation = unsafe {
                &*(objc2_core_foundation::CFRetained::as_ptr(&variation).as_ptr()
                    as *const NSDictionary<NSNumber, NSNumber>)
            };
            variation.objectForKey(&NSNumber::numberWithUnsignedInt(WEIGHT_AXIS))
        });
        match axis {
            Some(w) => w.doubleValue() as f32,
            None if font
                .fontDescriptor()
                .symbolicTraits()
                .contains(objc2_app_kit::NSFontDescriptorSymbolicTraits::TraitBold) =>
            {
                700.
            }
            None => 400.,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod desktop {
    use std::path::PathBuf;
    use std::process::Command;

    use super::SystemFonts;

    pub fn resolve() -> SystemFonts {
        desktop_fonts(None, None, None, false)
    }

    /// The portal's Pango descriptions, with the local desktop as fallback.
    /// `whole` counts ascent and descent in whole pixels, as GTK does under `font-rendering=manual`.
    pub fn desktop_fonts(body: Option<&str>, mono: Option<&str>, scale: Option<f32>, whole: bool) -> SystemFonts {
        use std::sync::LazyLock;
        static BODY: LazyLock<Option<String>> = LazyLock::new(|| {
            dconf("font-name").or_else(|| settings_ini("gtk-font-name")).or_else(|| gsettings("font-name"))
        });
        static MONO: LazyLock<Option<String>> =
            LazyLock::new(|| dconf("monospace-font-name").or_else(|| gsettings("monospace-font-name")));
        let body = body.or_else(|| BODY.as_deref());
        let mono = mono.or_else(|| MONO.as_deref());
        let matched = fontconfig::resolve(body.and_then(pango_family), "sans-serif");
        let metrics = matched.line_metrics();
        let text_styles = scale.map(|s| {
            let mut styles = scaled_styles(body, s, metrics.map(|[ascent, descent]| ascent + descent));
            if whole && let Some(metrics) = metrics {
                let body = &mut styles[crate::TextStyle::Body];
                body.line_height = metrics.map(|metric| (body.size * metric).ceil()).into_iter().sum();
            }
            styles
        });
        SystemFonts {
            body: matched.family.map(Into::into),
            rounded: None,
            mono: fontconfig::resolve(mono.and_then(pango_family), "monospace").family.map(Into::into),
            text_styles,
        }
    }

    fn pango_description(description: &str) -> &str {
        description.split(" @").next().unwrap_or_default().split(" #").next().unwrap_or_default()
    }

    pub(super) fn scaled_styles(description: Option<&str>, scale: f32, line_ratio: Option<f32>) -> crate::TextStyles {
        use crate::{Metrics, Preset, TextStyle};
        let mut styles = Metrics::preset(Preset::Adwaita).text_styles;
        let base = styles[TextStyle::Body].size.as_f32();
        let size = description
            .and_then(|s| pango_description(s).split_whitespace().next_back())
            .and_then(|s| {
                if let Some(px) = s.strip_suffix("px") {
                    px.parse::<f32>().ok()
                } else {
                    s.parse::<f32>().ok().map(|pt| pt * 96. / 72.)
                }
            })
            .filter(|s| s.is_finite() && *s > 0.)
            .unwrap_or(crate::preset::ADWAITA_BODY_PX);
        let factor = size / base * if scale.is_finite() && scale > 0. { scale } else { 1. };
        for style in TextStyle::ALL {
            styles[style].size *= factor;
            styles[style].line_height *= factor;
        }
        if let Some(ratio) = line_ratio {
            let body = &mut styles[TextStyle::Body];
            let height = body.size * ratio;
            body.line_height = (height - height * (4. * f32::EPSILON)).ceil();
        }
        styles
    }

    /// A GVariant string as `gsettings` and `dconf` print it: `'Adwaita Sans 11'`.
    fn unquote(output: std::process::Output) -> Option<String> {
        let text = String::from_utf8(output.stdout).ok().filter(|_| output.status.success())?;
        let text = text.trim().trim_matches('\'');
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// A value the user set: dconf prints nothing for a key left at its default.
    fn dconf(key: &str) -> Option<String> {
        Command::new("dconf")
            .args(["read", &format!("/org/gnome/desktop/interface/{key}")])
            .output()
            .ok()
            .and_then(unquote)
    }

    /// The user's value or the desktop's default for it.
    fn gsettings(key: &str) -> Option<String> {
        Command::new("gsettings").args(["get", "org.gnome.desktop.interface", key]).output().ok().and_then(unquote)
    }

    /// GTK 4's `settings.ini`, then GTK 3's.
    fn settings_ini(key: &str) -> Option<String> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        ["gtk-4.0", "gtk-3.0"].iter().find_map(|dir| {
            let text = std::fs::read_to_string(config.join(dir).join("settings.ini")).ok()?;
            text.lines().find_map(|line| {
                let (k, v) = line.split_once('=')?;
                (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty())
            })
        })
    }

    /// Pango's style, weight, stretch and variant words, which follow the family in a font
    /// description.
    const STYLE_WORDS: &[&str] = &[
        "Normal",
        "Roman",
        "Oblique",
        "Italic",
        "Small-Caps",
        "All-Small-Caps",
        "Petite-Caps",
        "All-Petite-Caps",
        "Unicase",
        "Title-Caps",
        "Thin",
        "Ultra-Light",
        "Extra-Light",
        "Light",
        "Semi-Light",
        "Demi-Light",
        "Book",
        "Regular",
        "Medium",
        "Semi-Bold",
        "Demi-Bold",
        "Bold",
        "Ultra-Bold",
        "Extra-Bold",
        "Heavy",
        "Ultra-Heavy",
        "Extra-Heavy",
        "Ultra-Condensed",
        "Extra-Condensed",
        "Condensed",
        "Semi-Condensed",
        "Semi-Expanded",
        "Expanded",
        "Extra-Expanded",
        "Ultra-Expanded",
    ];

    /// The family of a Pango font description (`Adwaita Sans Bold 11`): the size and style
    /// words dropped, the first of a comma-separated list kept.
    pub(super) fn pango_family(description: &str) -> Option<String> {
        let family = pango_description(description).split(',').next()?;
        let mut words: Vec<&str> = family.split_whitespace().collect();
        if words.last().is_some_and(|w| w.trim_end_matches("px").parse::<f32>().is_ok()) {
            words.pop();
        }
        while words.len() > 1 && words.last().is_some_and(|w| STYLE_WORDS.iter().any(|s| s.eq_ignore_ascii_case(w))) {
            words.pop();
        }
        let family = words.join(" ");
        (!family.is_empty()).then_some(family)
    }

    mod fontconfig {
        use std::ffi::{CStr, CString, OsStr};
        use std::os::unix::ffi::OsStrExt;
        use std::path::PathBuf;

        use fontconfig_sys::constants::{FC_FAMILY, FC_FILE, FC_INDEX};
        use fontconfig_sys::{
            FcChar8, FcConfigSubstitute, FcDefaultSubstitute, FcFontMatch, FcMatchPattern, FcPatternAddString,
            FcPatternCreate, FcPatternDestroy, FcPatternGetInteger, FcPatternGetString, FcResultMatch, FcResultNoMatch,
        };

        #[derive(Default)]
        pub(super) struct Match {
            pub family: Option<String>,
            file: Option<PathBuf>,
            index: u32,
        }

        impl Match {
            /// The face's ascent and descent as shares of the text size.
            pub fn line_metrics(&self) -> Option<[f32; 2]> {
                let data = std::fs::read(self.file.as_ref()?).ok()?;
                let face = ttf_parser::Face::parse(&data, self.index).ok()?;
                let metrics = [face.ascender(), -face.descender()].map(f32::from);
                (metrics.iter().sum::<f32>() > 0.).then(|| metrics.map(|m| m / f32::from(face.units_per_em())))
            }
        }

        pub fn resolve(family: Option<String>, generic: &str) -> Match {
            if let Some(family) = family
                && let Some(font) = matched(&family, true)
            {
                return font;
            }
            matched(generic, false).unwrap_or_default()
        }

        fn matched(family: &str, exact: bool) -> Option<Match> {
            let name = CString::new(family).ok()?;
            unsafe {
                let pattern = FcPatternCreate();
                if pattern.is_null() {
                    return None;
                }
                FcPatternAddString(pattern, FC_FAMILY.as_ptr(), name.as_ptr().cast::<FcChar8>());
                FcConfigSubstitute(std::ptr::null_mut(), pattern, FcMatchPattern);
                FcDefaultSubstitute(pattern);
                let mut result = FcResultNoMatch;
                let font = FcFontMatch(std::ptr::null_mut(), pattern, &mut result);
                FcPatternDestroy(pattern);
                if font.is_null() {
                    return None;
                }
                let mut value: *mut FcChar8 = std::ptr::null_mut();
                let mut found = Match::default();
                let mut index = 0;
                while FcPatternGetString(font, FC_FAMILY.as_ptr(), index, &mut value) == FcResultMatch {
                    let actual = CStr::from_ptr(value.cast()).to_string_lossy();
                    if !exact || actual.eq_ignore_ascii_case(family) {
                        found.family = Some(if exact { family.to_owned() } else { actual.into_owned() });
                        break;
                    }
                    index += 1;
                }
                if FcPatternGetString(font, FC_FILE.as_ptr(), 0, &mut value) == FcResultMatch {
                    let path = CStr::from_ptr(value.cast()).to_bytes();
                    found.file = Some(OsStr::from_bytes(path).into());
                    // FreeType stores the named instance above the collection's face index.
                    let mut face = 0;
                    FcPatternGetInteger(font, FC_INDEX.as_ptr(), 0, &mut face);
                    found.index = face as u32 & 0xffff;
                }
                FcPatternDestroy(font);
                found.family.is_some().then_some(found)
            }
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "freebsd")))]
mod tests {
    use super::desktop::{pango_family, scaled_styles};

    #[test]
    fn gnome_points_and_pixels_scale_every_role_and_its_leading() {
        use crate::TextStyle::*;
        let styles = scaled_styles(Some("Geist 11"), 1.5, None);
        assert!((styles[Body].size.as_f32() - 22.).abs() < 0.001);
        assert!(styles[Caption1].size.as_f32() > 18.);
        assert!(styles[Body].line_height.as_f32() > 30.);
        assert_eq!(scaled_styles(Some("Geist 14px"), 1., None)[Body].size.as_f32(), 14.);
    }

    #[test]
    fn integral_body_line_height_does_not_gain_a_pixel() {
        use crate::{Metrics, Preset, TextStyle::Body};
        for (font, scale, ratio, line) in [("Sans 13", 1.25, 1.2, 26.), ("Sans 22", 1.2, 1.25, 44.)] {
            let styles = scaled_styles(Some(font), scale, Some(ratio));
            assert_eq!(styles[Body].line_height.as_f32(), line);
            let mut metrics = Metrics::preset(Preset::Adwaita);
            metrics.scale_adwaita_controls(styles);
            assert_eq!(metrics.control.regular.as_f32(), line + 10.);
        }
    }

    #[test]
    fn fractional_body_line_height_rounds_up() {
        use crate::TextStyle::Body;
        let styles = scaled_styles(Some("Sans 22px"), 1., Some(1.2));
        assert_eq!(styles[Body].line_height.as_f32(), 27.);
    }

    #[test]
    fn desktop_body_uses_the_installed_faces_line_height() {
        use crate::TextStyle::Body;
        for (family, lines) in [("Adwaita Sans", [18., 23., 27.]), ("Geist", [20., 24., 29.])] {
            for (scale, line) in [1., 1.25, 1.5].into_iter().zip(lines) {
                let fonts =
                    super::desktop_fonts(Some(&format!("{family} 11")), Some("Monospace 11"), Some(scale), false);
                if fonts.body.as_deref() == Some(family) {
                    assert_eq!(fonts.text_styles.unwrap()[Body].line_height.as_f32(), line, "{family} at {scale}");
                }
            }
        }
        let whole = super::desktop_fonts(Some("Adwaita Sans 11"), Some("Monospace 11"), Some(1.), true);
        if whole.body.as_deref() == Some("Adwaita Sans") {
            assert_eq!(whole.text_styles.unwrap()[Body].line_height.as_f32(), 19.);
        }
    }

    #[test]
    fn fallback_queries_run_once_across_settings_changes() {
        use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};

        if let Some(log) = env::var_os("ND_FONT_QUERY_LOG") {
            super::desktop_fonts(None, None, Some(1.), false);
            let first = fs::read_to_string(&log).unwrap();
            assert!(first.contains("font-name") && first.contains("monospace-font-name"));
            super::desktop_fonts(None, None, Some(1.25), false);
            assert_eq!(fs::read_to_string(log).unwrap(), first);
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        for name in ["dconf", "gsettings"] {
            let bin = dir.path().join(name);
            fs::write(&bin, "#!/bin/sh\necho \"$@\" >> \"$ND_FONT_QUERY_LOG\"\n").unwrap();
            fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let status = Command::new(env::current_exe().unwrap())
            .arg("fallback_queries_run_once_across_settings_changes")
            .env("ND_FONT_QUERY_LOG", dir.path().join("queries"))
            .env("PATH", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn pango_variations_and_features_follow_the_size() {
        for suffix in [" @wght=400", " #ss01=1", " @wght=400,wdth=90 #liga=0"] {
            let description = format!("Inter Variable 11{suffix}");
            assert_eq!(pango_family(&description).as_deref(), Some("Inter Variable"));
            assert_eq!(scaled_styles(Some(&description), 1., None), scaled_styles(Some("Inter Variable 11"), 1., None));
        }
    }

    #[test]
    fn pango_descriptions_give_their_family() {
        assert_eq!(pango_family("Adwaita Sans 11").as_deref(), Some("Adwaita Sans"));
        assert_eq!(pango_family("GeistMono Nerd Font 11").as_deref(), Some("GeistMono Nerd Font"));
        assert_eq!(pango_family("Cantarell Bold Italic 10.5").as_deref(), Some("Cantarell"));
        assert_eq!(pango_family("Inter, Noto Sans 12px").as_deref(), Some("Inter"));
        assert_eq!(pango_family("Monospace").as_deref(), Some("Monospace"));
        assert_eq!(pango_family("11"), None);
    }
}
