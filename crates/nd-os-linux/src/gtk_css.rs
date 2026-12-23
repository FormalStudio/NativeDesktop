//! The colours of the user's `gtk.css`: the names libadwaita's stylesheet reads (`_colors.scss`),
//! as `@define-color` or as the CSS variable of the same name on `:root`.

use std::collections::HashMap;

use nd_gpui::gpui::{self, Hsla, Rgba};
use nd_theme::color::{is_dark, mix, parse_hex, with_alpha};
use nd_theme::{Palette, PaletteRefinement, Preset, Scheme, SchemePalettes};

/// libadwaita's name and the token it sets.
const NAMES: &[(&str, &str)] = &[
    ("window_bg_color", "surface.base"),
    ("view_bg_color", "surface.view"),
    ("headerbar_bg_color", "surface.header"),
    ("headerbar_backdrop_color", "surface.header_backdrop"),
    ("sidebar_bg_color", "surface.sidebar"),
    ("sidebar_backdrop_color", "surface.sidebar_backdrop"),
    ("secondary_sidebar_bg_color", "surface.secondary_sidebar"),
    ("secondary_sidebar_backdrop_color", "surface.secondary_sidebar_backdrop"),
    ("card_bg_color", "surface.raised"),
    ("popover_bg_color", "surface.overlay"),
    ("dialog_bg_color", "surface.dialog"),
    ("thumbnail_bg_color", "surface.thumbnail"),
    ("window_fg_color", "text.primary"),
    ("view_fg_color", "text.on_view"),
    ("headerbar_fg_color", "text.on_header"),
    ("sidebar_fg_color", "text.on_sidebar"),
    ("secondary_sidebar_fg_color", "text.on_secondary_sidebar"),
    ("card_fg_color", "text.on_raised"),
    ("popover_fg_color", "text.on_overlay"),
    ("dialog_fg_color", "text.on_dialog"),
    ("thumbnail_fg_color", "text.on_thumbnail"),
    ("headerbar_border_color", "border.header"),
    ("sidebar_border_color", "border.sidebar"),
    ("secondary_sidebar_border_color", "border.secondary_sidebar"),
    ("shade_color", "shade.base"),
    ("headerbar_shade_color", "shade.header"),
    ("sidebar_shade_color", "shade.sidebar"),
    ("secondary_sidebar_shade_color", "shade.secondary_sidebar"),
    ("card_shade_color", "shade.raised"),
    ("popover_shade_color", "shade.overlay"),
    ("scrollbar_outline_color", "scrollbar.outline"),
];

/// Fills that mean the same in both schemes.
const FILLS: &[(&str, &str)] = &[
    ("accent_bg_color", "accent"),
    ("accent_fg_color", "text.on_accent"),
    ("destructive_bg_color", "danger"),
    ("success_bg_color", "success"),
    ("warning_bg_color", "warning"),
];

type Definitions = HashMap<String, String>;

/// What `css` sets for each scheme. The regions of a file that sets the window background apply to
/// the scheme that colour belongs to; without one they apply to both, as in libadwaita.
pub(crate) fn palettes(css: &str) -> SchemePalettes {
    let mut palettes = SchemePalettes::default();
    for scheme in [Scheme::Light, Scheme::Dark] {
        *palettes.get_mut(scheme) = palette(&definitions(css, scheme), scheme);
    }
    palettes
}

fn palette(names: &Definitions, scheme: Scheme) -> PaletteRefinement {
    let mut p = PaletteRefinement::default();
    let mut read = |table: &[(&str, &str)]| {
        for (name, key) in table {
            if let Some(color) = names.get(*name).and_then(|value| resolve(value, names, 0)) {
                p.set(key, color);
            }
        }
    };
    read(FILLS);
    let applies = names
        .get("window_bg_color")
        .is_none_or(|v| resolve(v, names, 0).is_some_and(|c| is_dark(c) == scheme.is_dark()));
    if applies {
        read(NAMES);
    }
    if names.contains_key("accent_bg_color") && p.accent.is_none() {
        p.on_accent = None;
    }
    if NAMES.iter().all(|(_, key)| p.get(key).is_none()) {
        return p;
    }
    p.surface_header_backdrop = p.surface_header_backdrop.or(p.surface);
    let dimmed = p.text_primary;
    // A name the file leaves out keeps libadwaita's own value, whatever the file sets beside it.
    let stock = Palette::baked_for(Preset::Adwaita, scheme);
    let defaults = PaletteRefinement::from(stock);
    for (_, key) in NAMES {
        let region_text = key.starts_with("text.on_").then_some(stock.text_primary);
        if p.get(key).is_none()
            && let Some(color) = defaults.get(key).or(region_text)
        {
            p.set(key, color);
        }
    }
    p.text_secondary = dimmed.map(|c| with_alpha(c, c.a * 0.7));
    p.text_tertiary = dimmed.map(|c| with_alpha(c, c.a * 0.5));
    p
}

/// Every colour `css` defines for `scheme`, unresolved, by libadwaita's name. The last definition
/// wins, and a variable wins over the named colour it defaults to.
fn definitions(css: &str, scheme: Scheme) -> Definitions {
    let (mut named, mut variables) = (Definitions::new(), Definitions::new());
    let mut blocks: Vec<String> = Vec::new();
    let mut statement = String::new();
    for c in without_comments(css).chars() {
        if !matches!(c, '{' | '}' | ';') {
            statement.push(c);
            continue;
        }
        let text = std::mem::take(&mut statement);
        let text = text.trim();
        if c == '{' {
            blocks.push(text.to_ascii_lowercase());
            continue;
        }
        if blocks.iter().all(|block| applies(block, scheme)) {
            if let Some((name, value)) =
                text.strip_prefix("@define-color").and_then(|s| s.trim_start().split_once(char::is_whitespace))
            {
                named.insert(name.into(), value.trim().into());
            } else if let Some((name, value)) = text.strip_prefix("--").and_then(|s| s.split_once(':')) {
                variables.insert(name.trim().replace('-', "_"), value.trim().into());
            }
        }
        if c == '}' {
            blocks.pop();
        }
    }
    named.extend(variables);
    named
}

fn applies(block: &str, scheme: Scheme) -> bool {
    match block.strip_prefix("@media") {
        Some(query) => query.replace(' ', "") == format!("(prefers-color-scheme:{})", scheme.name()),
        None => block == ":root",
    }
}

fn without_comments(mut css: &str) -> String {
    let mut source = String::new();
    while let Some((before, comment)) = css.split_once("/*") {
        source.push_str(before);
        source.push(' ');
        css = comment.split_once("*/").map_or("", |(_, after)| after);
    }
    source + css
}

/// A colour as GTK's CSS writes it: hex, `rgb()`, `@name`, `var()`, the black, white and
/// transparent keywords, and GTK's own `alpha()`, `shade()` and `mix()`. `None` for the rest, and
/// for names that lead back to themselves.
fn resolve(value: &str, names: &Definitions, depth: usize) -> Option<Hsla> {
    let value = value.trim();
    let color = |text: &str| resolve(text, names, depth + 1);
    if depth > names.len() {
        return None;
    }
    if let Some(name) = value.strip_prefix('@') {
        return color(names.get(name)?);
    }
    if let Some(hex) = value.strip_prefix('#') {
        return match hex.len() {
            3 | 4 => parse_hex(&hex.chars().flat_map(|c| [c, c]).collect::<String>()),
            _ => parse_hex(hex),
        };
    }
    match value.to_ascii_lowercase().as_str() {
        "black" => return Some(gpui::black()),
        "white" => return Some(gpui::white()),
        "transparent" => return Some(gpui::transparent_black()),
        _ => {}
    }
    let (function, rest) = value.split_once('(')?;
    let inside = rest.strip_suffix(')')?;
    let args = arguments(inside);
    let number = |i: usize| args.get(i)?.trim().parse::<f32>().ok();
    match function.trim().to_ascii_lowercase().as_str() {
        "rgb" | "rgba" => rgb(inside),
        "var" => color(names.get(&args.first()?.trim().strip_prefix("--")?.replace('-', "_"))?),
        "alpha" => color(args.first()?).zip(number(1)).map(|(c, a)| with_alpha(c, (c.a * a).clamp(0., 1.))),
        "mix" => Some(mix(color(args.first()?)?, color(args.get(1)?)?, number(2)?)),
        "shade" => {
            let (c, factor) = (color(args.first()?)?, number(1)?);
            Some(Hsla { s: (c.s * factor).clamp(0., 1.), l: (c.l * factor).clamp(0., 1.), ..c })
        }
        _ => None,
    }
}

/// `text` split at its top-level commas.
fn arguments(text: &str) -> Vec<&str> {
    let mut depth = 0;
    text.split(|c: char| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        c == ',' && depth == 0
    })
    .collect()
}

/// `r, g, b, a` or `r g b / a`, each a number or a percentage.
fn rgb(text: &str) -> Option<Hsla> {
    let part = |part: &str, whole: f32| match part.strip_suffix('%') {
        Some(share) => share.parse::<f32>().ok().map(|v| v / 100.),
        None => part.parse::<f32>().ok().map(|v| v / whole),
    };
    let parts: Vec<&str> =
        text.split(|c: char| c == ',' || c == '/' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
    let (channels, alpha) = match parts.as_slice() {
        [r, g, b] => ([r, g, b], 1.),
        [r, g, b, a] => ([r, g, b], part(a, 1.)?),
        _ => return None,
    };
    let [r, g, b] = channels.map(|c| part(c, 255.).map(|v| v.clamp(0., 1.)));
    Some(Rgba { r: r?, g: g?, b: b?, a: alpha.clamp(0., 1.) }.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A theme generator's file that sets every colour with a value of its own.
    const THEME: &str = "
        @define-color accent_color #4385be;
        @define-color accent_bg_color #4385be;
        @define-color accent_fg_color #100f0f;
        @define-color window_bg_color #100f0f;
        @define-color window_fg_color #cecdc3;
        @define-color view_bg_color #1c1b1a;
        @define-color view_fg_color #cecdc4;
        @define-color headerbar_bg_color #282721;
        @define-color headerbar_fg_color #cecdc5;
        @define-color headerbar_border_color #403e31;
        @define-color headerbar_backdrop_color @window_bg_color;
        @define-color headerbar_shade_color rgba(0, 0, 0, 0.36);
        @define-color card_bg_color #282722;
        @define-color card_fg_color #cecdc6;
        @define-color card_shade_color rgba(0, 0, 0, 0.24);
        @define-color dialog_bg_color #282723;
        @define-color dialog_fg_color #cecdc7;
        @define-color popover_bg_color #282724;
        @define-color popover_fg_color #cecdc8;
        @define-color popover_shade_color rgba(0, 0, 0, 0.23);
        @define-color sidebar_bg_color #282726;
        @define-color sidebar_fg_color #cecdc9;
        @define-color sidebar_border_color #403e3c;
        @define-color sidebar_backdrop_color #100f0e;
        @define-color sidebar_shade_color rgba(0, 0, 0, 0.22);
        @define-color secondary_sidebar_bg_color #282725;
        @define-color secondary_sidebar_fg_color #cecdca;
        @define-color secondary_sidebar_border_color #403e3d;
        @define-color secondary_sidebar_backdrop_color #100f0d;
        @define-color secondary_sidebar_shade_color rgba(0, 0, 0, 0.21);
        @define-color thumbnail_bg_color @view_bg_color;
        @define-color thumbnail_fg_color @view_fg_color;
        @define-color shade_color rgba(0, 0, 0, 0.25);
        @define-color scrollbar_outline_color #403e3e;";

    fn hex(text: &str) -> Option<Hsla> {
        Some(parse_hex(text).unwrap())
    }

    #[test]
    fn every_name_reaches_its_token() {
        let dark = palettes(THEME).dark;
        let shade = |a: f32| Some(with_alpha(gpui::black(), a));
        for (key, want) in [
            ("surface.base", hex("#100f0f")),
            ("surface.view", hex("#1c1b1a")),
            ("surface.header", hex("#282721")),
            ("surface.header_backdrop", hex("#100f0f")),
            ("surface.raised", hex("#282722")),
            ("surface.dialog", hex("#282723")),
            ("surface.overlay", hex("#282724")),
            ("surface.sidebar", hex("#282726")),
            ("surface.sidebar_backdrop", hex("#100f0e")),
            ("surface.secondary_sidebar", hex("#282725")),
            ("surface.secondary_sidebar_backdrop", hex("#100f0d")),
            ("surface.thumbnail", hex("#1c1b1a")),
            ("text.primary", hex("#cecdc3")),
            ("text.on_view", hex("#cecdc4")),
            ("text.on_header", hex("#cecdc5")),
            ("text.on_raised", hex("#cecdc6")),
            ("text.on_dialog", hex("#cecdc7")),
            ("text.on_overlay", hex("#cecdc8")),
            ("text.on_sidebar", hex("#cecdc9")),
            ("text.on_secondary_sidebar", hex("#cecdca")),
            ("text.on_thumbnail", hex("#cecdc4")),
            ("border.header", hex("#403e31")),
            ("border.sidebar", hex("#403e3c")),
            ("border.secondary_sidebar", hex("#403e3d")),
            ("scrollbar.outline", hex("#403e3e")),
            ("shade.base", shade(0.25)),
            ("shade.header", shade(0.36)),
            ("shade.raised", shade(0.24)),
            ("shade.overlay", shade(0.23)),
            ("shade.sidebar", shade(0.22)),
            ("shade.secondary_sidebar", shade(0.21)),
            ("accent", hex("#4385be")),
            ("text.on_accent", hex("#100f0f")),
        ] {
            assert_eq!(dark.get(key), want, "{key}");
        }
        for (_, key) in NAMES {
            assert!(dark.get(key).is_some(), "{key} is read");
        }
    }

    #[test]
    fn the_regions_stay_out_of_the_other_scheme() {
        let light = palettes(THEME).light;
        assert_eq!(light.accent, hex("#4385be"));
        for (_, key) in NAMES {
            assert_eq!(light.get(key), None, "{key}");
        }
    }

    #[test]
    fn a_name_left_out_keeps_libadwaitas_value() {
        let dark = palettes("@define-color window_bg_color #100f0f; @define-color window_fg_color #ccc;").dark;
        let stock = Palette::baked_for(Preset::Adwaita, Scheme::Dark);
        assert_eq!(dark.surface_view, stock.surface_view);
        assert_eq!(dark.surface_sidebar, Some(stock.surface_sidebar));
        assert_eq!(dark.surface_sidebar_backdrop, stock.surface_sidebar_backdrop);
        assert_eq!(dark.surface_header_backdrop, hex("#100f0f"), "the header's backdrop is the window colour");
        assert_eq!(dark.text_on_sidebar, Some(stock.text_primary));
    }

    #[test]
    fn a_file_without_a_window_background_sets_both_schemes() {
        let p = palettes("@define-color sidebar_bg_color #112233;");
        for (scheme, p) in [(Scheme::Light, p.light), (Scheme::Dark, p.dark)] {
            let stock = Palette::baked_for(Preset::Adwaita, scheme);
            assert_eq!(p.surface_sidebar, hex("#112233"));
            assert_eq!(p.surface, Some(stock.surface));
            assert_eq!(p.surface_sidebar_backdrop, stock.surface_sidebar_backdrop);
            assert_eq!(p.text_primary, Some(stock.text_primary));
        }
        assert_eq!(palettes("window { color: red; }"), SchemePalettes::default());
    }

    #[test]
    fn values_resolve_as_gtk_writes_them() {
        let names = definitions(
            "@define-color a @b; @define-color b #123; @define-color loop @pool; @define-color pool @loop;",
            Scheme::Dark,
        );
        let color = |value: &str| resolve(value, &names, 0);
        assert_eq!(color("@a"), hex("#112233"));
        assert_eq!(color("@loop"), None);
        assert_eq!(color("@missing"), None);
        assert_eq!(color("#1234"), hex("#11223344"));
        assert_eq!(color("#11223344"), hex("#11223344"));
        assert_eq!(color("rgb(17, 34, 51)"), hex("#112233"));
        assert_eq!(color("RGB(0 0 6 / 25%)"), Some(with_alpha(parse_hex("#000006").unwrap(), 0.25)));
        assert_eq!(color("rgba(0,0,0,.36)"), Some(with_alpha(gpui::black(), 0.36)));
        assert_eq!(color("alpha(@a, 0.5)"), Some(with_alpha(parse_hex("#112233").unwrap(), 0.5)));
        assert_eq!(color("mix(rgb(0, 0, 0), white, 0.5)").map(|c| c.l), Some(0.5));
        assert_eq!(color("var(--b)"), hex("#112233"));
        assert_eq!(color("oklab(from @a l a b)"), None);
        assert_eq!(color("é("), None);
    }

    #[test]
    fn comments_shared_lines_and_later_definitions() {
        let p = palettes(
            "/* old theme
            @define-color accent_bg_color #123456;
            */ @define-color window_bg_color #abc; @define-color window_fg_color /* ink */ #123;
            @define-color view_bg_color #fff; @define-color view_bg_color #eee;",
        )
        .light;
        assert_eq!(p.accent, None);
        assert_eq!(p.surface, hex("#aabbcc"));
        assert_eq!(p.text_primary, hex("#112233"));
        assert_eq!(p.surface_view, hex("#eeeeee"));
    }

    #[test]
    fn a_file_can_name_both_schemes() {
        let p = palettes(
            "@define-color window_bg_color #fff;
            :root { --view-bg-color: #fefefe; }
            button { --view-bg-color: #f00; }
            @media (prefers-color-scheme: dark) {
                @define-color window_bg_color #111;
                :root { --view-bg-color: #222; --card-bg-color: var(--view-bg-color) }
            }",
        );
        assert_eq!((p.light.surface, p.light.surface_view), (hex("#ffffff"), hex("#fefefe")));
        assert_eq!((p.dark.surface, p.dark.surface_view), (hex("#111111"), hex("#222222")));
        assert_eq!(p.dark.surface_raised, hex("#222222"));
    }

    #[test]
    fn a_window_background_nd_cannot_read_drops_the_regions() {
        for bg in ["@define-color window_bg_color @dark;", "@define-color window_bg_color oklab(from red l a b);"] {
            let p = palettes(&format!(
                "{bg}
                @define-color window_fg_color #fff;
                @define-color sidebar_bg_color #111;
                @define-color view_bg_color #222;
                @define-color accent_bg_color #4385be;"
            ));
            for p in [p.light, p.dark] {
                assert_eq!((p.surface_sidebar, p.surface_view, p.text_primary, p.text_secondary), Default::default());
                assert_eq!(p.accent, hex("#4385be"));
            }
        }
        let p = palettes("@define-color accent_bg_color @dark; @define-color accent_fg_color #fff;").dark;
        assert_eq!(p.on_accent, None, "no text colour for an accent that was not read");
    }
}
