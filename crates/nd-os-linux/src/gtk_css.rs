//! The colours of the user's `gtk.css`: the names libadwaita's stylesheet reads (`_colors.scss`),
//! as `@define-color` or as the CSS variable of the same name on `:root`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use nd_gpui::gpui::{self, Hsla};
use nd_theme::color::{is_dark, over, with_alpha};
use nd_theme::{PaletteRefinement, Scheme, SchemePalettes};

mod color;

use color::{Color, Miss, evaluate, split};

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
    ("sidebar_fg_color", "text.on_sidebar"),
    ("secondary_sidebar_fg_color", "text.on_secondary_sidebar"),
    ("card_fg_color", "text.on_raised"),
    ("popover_fg_color", "text.on_overlay"),
    ("dialog_fg_color", "text.on_dialog"),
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

/// What libadwaita defines before the user's file does.
static STOCK: LazyLock<Sheet> = LazyLock::new(|| Sheet::of(include_str!("libadwaita.css")));

/// The colours of the file at `path` for each scheme, and the files they depend on: itself and
/// everything it imports, whether it is there or not.
pub(crate) fn read(path: &Path) -> (SchemePalettes, Vec<PathBuf>) {
    let mut sheet = Sheet::default();
    sheet.import(path, &mut Vec::new());
    (palettes(&sheet), sheet.files)
}

/// What `sheet` sets for each scheme. The regions of a file that sets the window background apply to
/// the scheme that colour belongs to; without one they apply to both, as in libadwaita.
fn palettes(sheet: &Sheet) -> SchemePalettes {
    let mut palettes = SchemePalettes::default();
    for scheme in [Scheme::Light, Scheme::Dark] {
        *palettes.get_mut(scheme) = palette(sheet, scheme);
    }
    palettes
}

#[cfg(test)]
pub(crate) fn parse(css: &str) -> SchemePalettes {
    palettes(&Sheet::of(css))
}

fn palette(sheet: &Sheet, scheme: Scheme) -> PaletteRefinement {
    let (own, stock) = (Names::of(sheet, scheme), Names::of(&STOCK, scheme));
    let mut names = stock.clone();
    let stock_window = names.color("window_bg_color").expect("libadwaita names its window");
    names.named.extend(own.named.clone());
    names.variables.extend(own.variables.clone());

    let mut p = PaletteRefinement::default();
    for (name, key) in FILLS {
        if own.sets(name)
            && let Ok(color) = names.color(name)
        {
            p.set(key, color);
        }
    }
    if own.sets("accent_bg_color") && p.accent.is_none() {
        p.on_accent = None;
    }
    let applies = names.color("window_bg_color").is_ok_and(|c| is_dark(over(c, stock_window)) == scheme.is_dark());
    if !applies || !NAMES.iter().any(|(name, _)| own.sets(name)) {
        return p;
    }
    // A name the file leaves out keeps libadwaita's own value, whatever the file sets beside it.
    for (name, key) in NAMES {
        let color = match names.color(name) {
            // GTK paints nothing for a background it cannot resolve.
            Err(Miss::Invalid) => key.starts_with("surface.").then(gpui::transparent_black),
            Err(Miss::Unread) => stock.color(name).ok(),
            Ok(color) => Some(color),
        };
        if let Some(color) = color {
            p.set(key, color);
        }
    }
    if own.sets("window_fg_color") {
        p.text_secondary = p.text_primary.map(|c| with_alpha(c, c.a * 0.7));
        p.text_tertiary = p.text_primary.map(|c| with_alpha(c, c.a * 0.5));
    }
    p
}

/// The statements of a style sheet and its imports, in order, each with the blocks around it.
#[derive(Default)]
struct Sheet {
    statements: Vec<(Vec<String>, String)>,
    files: Vec<PathBuf>,
}

impl Sheet {
    fn of(css: &str) -> Self {
        let mut sheet = Self::default();
        sheet.parse(css, None, &mut Vec::new());
        sheet
    }

    /// Adds the file at `path`. `open` holds the files that are importing it.
    fn import(&mut self, path: &Path, open: &mut Vec<PathBuf>) {
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        if open.contains(&real) {
            return;
        }
        self.files.push(path.into());
        let Ok(css) = std::fs::read(path) else { return };
        open.push(real);
        self.parse(&String::from_utf8_lossy(&css), path.parent(), open);
        open.pop();
    }

    fn parse(&mut self, css: &str, dir: Option<&Path>, open: &mut Vec<PathBuf>) {
        let mut blocks: Vec<String> = Vec::new();
        let mut statement = String::new();
        let mut chars = css.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    let mut star = false;
                    for c in chars.by_ref() {
                        if star && c == '/' {
                            break;
                        }
                        star = c == '*';
                    }
                    statement.push(' ');
                }
                '"' | '\'' => {
                    statement.push(c);
                    while let Some(inside) = chars.next() {
                        statement.push(inside);
                        if inside == '\\' {
                            statement.extend(chars.next());
                        } else if inside == c || inside == '\n' {
                            break;
                        }
                    }
                }
                '\\' => {
                    statement.push(c);
                    statement.extend(chars.next());
                }
                '(' => {
                    let url = statement.len().checked_sub(3).and_then(|at| statement.get(at..));
                    let url = url.is_some_and(|name| name.eq_ignore_ascii_case("url"));
                    statement.push(c);
                    if url && !matches!(chars.peek(), Some('"' | '\'')) {
                        while let Some(c) = chars.next_if(|c| *c != ')') {
                            statement.push(c);
                        }
                    }
                }
                '{' => blocks.push(std::mem::take(&mut statement).trim().to_ascii_lowercase()),
                ';' | '}' => {
                    let text = std::mem::take(&mut statement);
                    let text = text.trim();
                    // Only a declaration may leave out the semicolon before its block ends.
                    if text.starts_with("--") || (c == ';' && text.starts_with('@')) {
                        match import_target(text) {
                            Some(target) if blocks.is_empty() => {
                                if let Some(dir) = dir {
                                    self.import(&dir.join(target), open);
                                }
                            }
                            _ => self.statements.push((blocks.clone(), text.into())),
                        }
                    }
                    if c == '}' {
                        blocks.pop();
                    }
                }
                _ => statement.push(c),
            }
        }
    }
}

/// `text` without the keyword it starts with, in any case.
fn keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let (start, rest) = text.split_at_checked(keyword.len())?;
    start.eq_ignore_ascii_case(keyword).then_some(rest)
}

/// The file an `@import` names. GTK reads its own `resource://` ones, which hold no user colours.
fn import_target(text: &str) -> Option<&str> {
    let rest = keyword(text, "@import")?.trim();
    let target = match keyword(rest, "url(") {
        Some(inside) => inside.strip_suffix(')')?.trim(),
        None => rest,
    };
    let quoted = ['"', '\''].iter().find_map(|q| target.strip_prefix(*q)?.strip_suffix(*q));
    let target = quoted.unwrap_or(target);
    let target = target.strip_prefix("file://").unwrap_or(target);
    (!target.is_empty() && !target.contains("://") && !target.contains(['"', '\''])).then_some(target)
}

/// The colours a sheet defines for one scheme: `@define-color`'s, and the variables a window's
/// widgets see, which win over the named colour they default to. A variable takes any text, so what
/// it means is only known where it is used.
#[derive(Clone)]
struct Names {
    named: HashMap<String, Color>,
    variables: HashMap<String, (Rank, String)>,
}

/// What decides between two rules: whether every widget matches, which beats what it inherits from
/// the window, then the classes and the types in the selector.
type Rank = (bool, u32, u32);

impl Names {
    /// The last definition GTK can read wins.
    fn of(sheet: &Sheet, scheme: Scheme) -> Self {
        let mut names = Self { named: HashMap::new(), variables: HashMap::new() };
        for (blocks, text) in &sheet.statements {
            let is_media = |block: &String| block.strip_prefix("@media").is_some_and(|query| media(query, scheme));
            if let Some(rest) = keyword(text, "@define-color") {
                if blocks.iter().all(is_media)
                    && let Some((name, value)) = rest.trim_start().split_once(char::is_whitespace)
                    && let Some(color) = Color::parse(value)
                {
                    names.named.insert(name.into(), color);
                }
            } else if let Some((name, value)) = text.strip_prefix("--").and_then(|s| s.split_once(':'))
                && let Some((selectors, around)) = blocks.split_last()
                && let Some(rank) = split(selectors, |c| c == ',').into_iter().filter_map(rank).max()
                && around.iter().all(is_media)
                && names.variables.get(name.trim()).is_none_or(|(before, _)| rank >= *before)
            {
                names.variables.insert(name.trim().into(), (rank, value.trim().into()));
            }
        }
        names
    }

    fn sets(&self, name: &str) -> bool {
        self.named.contains_key(name) || self.variables.contains_key(&name.replace('_', "-"))
    }

    /// What libadwaita draws with for `name`.
    fn color(&self, name: &str) -> Result<Hsla, Miss> {
        let region = ["_bg_color", "_backdrop_color", "_border_color", "_shade_color"]
            .iter()
            .find_map(|end| name.strip_suffix(end))
            .map(|region| format!("{region}_fg_color"));
        let window = "window_fg_color".to_owned();
        let text = region.filter(|text| self.named.contains_key(text)).unwrap_or(window);
        let current = if text == name { None } else { self.variable(&text, None).ok() };
        self.variable(name, current)
    }

    /// `current` is the text colour of the region.
    fn variable(&self, name: &str, current: Option<Hsla>) -> Result<Hsla, Miss> {
        self.value(&format!("var(--{})", name.replace('_', "-")), current)
    }

    fn value(&self, text: &str, current: Option<Hsla>) -> Result<Hsla, Miss> {
        let text = self.substitute(text, &mut Vec::new()).ok_or(Miss::Invalid)?;
        self.resolve(&Color::parse(&text).ok_or(Miss::Invalid)?, current, &mut Vec::new())
    }

    /// `text` with the value of each variable in place of its `var()`. `None` when one has no value
    /// and no fallback. `within` holds the variables that `text` is part of, which it may not lead
    /// back to.
    fn substitute(&self, text: &str, within: &mut Vec<String>) -> Option<String> {
        let (mut made, mut rest) = (String::new(), text);
        while let Some(at) = rest.to_ascii_lowercase().find("var(") {
            let (before, var) = rest.split_at(at);
            let mut depth = 0;
            let end = var.find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                c == ')' && depth == 0
            })?;
            let (name, fallback) = match var[4..end].split_once(',') {
                Some((name, fallback)) => (name, Some(fallback)),
                None => (&var[4..end], None),
            };
            let name = name.trim().strip_prefix("--")?.to_owned();
            let own = self.variables.get(&name).filter(|_| !within.contains(&name)).and_then(|(_, value)| {
                within.push(name);
                let value = self.substitute(value, within);
                within.pop();
                value
            });
            made += before;
            made += &own.or_else(|| self.substitute(fallback?, within))?;
            rest = &var[end + 1..];
        }
        Some(made + rest)
    }

    /// `within` holds the named colours that `color` is part of.
    fn resolve<'a>(&'a self, color: &'a Color, current: Option<Hsla>, within: &mut Vec<&'a str>) -> Result<Hsla, Miss> {
        match color {
            Color::Is(color) => Ok(*color),
            Color::Current => current.ok_or(Miss::Invalid),
            Color::Unread => Err(Miss::Unread),
            Color::Named(name) => {
                let named = self.named.get(name).filter(|_| !within.contains(&name.as_str())).ok_or(Miss::Invalid)?;
                within.push(name);
                let color = self.resolve(named, current, within);
                within.pop();
                color
            }
            Color::Alpha(color, by) => {
                let color = self.resolve(color, current, within)?;
                Ok(with_alpha(color, color.a * by))
            }
            Color::Shade(color, by) => {
                let color = self.resolve(color, current, within)?;
                Ok(Hsla { s: (color.s * by).clamp(0., 1.), l: (color.l * by).clamp(0., 1.), ..color })
            }
            Color::Mix(space, hue, a, b, share, alpha) => {
                let (a, b) = (self.resolve(a, current, within)?, self.resolve(b, current, within)?);
                let mixed = space.mix(*hue, a, b, *share);
                Ok(with_alpha(mixed, mixed.a * alpha))
            }
            Color::From(space, color, values) => {
                evaluate(*space, Some(self.resolve(color, current, within)?), values, false)
            }
        }
    }
}

/// How `selector` ranks if it matches a window or, as `*` does, every widget in it.
fn rank(selector: &str) -> Option<Rank> {
    if selector == "*" {
        return Some((true, 0, 0));
    }
    let (mut classes, mut types) = (0, 0);
    let mut rest = selector;
    while !rest.is_empty() {
        let starts = |c| matches!(c, ':' | '.' | '#' | '*' | '[');
        let end = rest.char_indices().skip(1).find(|(_, c)| starts(*c)).map_or(rest.len(), |(at, _)| at);
        let end = if rest.starts_with(":not(") { rest.find(')')? + 1 } else { end };
        let (part, after) = rest.split_at(end);
        match part {
            "*" => {}
            "window" => types += 1,
            ":root" | ".background" | ".csd" => classes += 1,
            _ => {
                let without = part.strip_prefix(":not(")?.strip_suffix(')')?.trim();
                if rank(without).is_some() {
                    return None;
                }
                let named = without.starts_with(|c: char| c.is_alphabetic());
                (classes, types) = if named { (classes, types + 1) } else { (classes + 1, types) };
            }
        }
        rest = after;
    }
    Some((false, classes, types))
}

/// Whether a media query holds: `not`, `and`, `or` and brackets over the user's preferences. nd
/// reads no colours at high contrast, so contrast is always the normal one here.
fn media(query: &str, scheme: Scheme) -> bool {
    let (mut holds, mut negate, mut either) = (None, false, false);
    for word in split(query, char::is_whitespace) {
        match word {
            "not" => negate = true,
            "and" => either = false,
            "or" => either = true,
            _ => {
                let Some(inside) = word.strip_prefix('(').and_then(|w| w.strip_suffix(')')) else { return false };
                let term = match inside.split_once(':') {
                    Some((feature, value)) if !feature.contains('(') => match (feature.trim(), value.trim()) {
                        ("prefers-color-scheme", value) => value == scheme.name(),
                        (_, value) => value == "no-preference",
                    },
                    _ => media(inside, scheme),
                };
                let term = term != std::mem::take(&mut negate);
                holds = Some(match holds {
                    None => term,
                    Some(before) if either => before || term,
                    Some(before) => before && term,
                });
            }
        }
    }
    holds.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_theme::color::parse_hex;
    use nd_theme::{Palette, Preset};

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
        let dark = parse(THEME).dark;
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
            ("text.on_raised", hex("#cecdc6")),
            ("text.on_dialog", hex("#cecdc7")),
            ("text.on_overlay", hex("#cecdc8")),
            ("text.on_sidebar", hex("#cecdc9")),
            ("text.on_secondary_sidebar", hex("#cecdca")),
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
        let light = parse(THEME).light;
        assert_eq!(light.accent, hex("#4385be"));
        for (_, key) in NAMES {
            assert_eq!(light.get(key), None, "{key}");
        }
    }

    #[test]
    fn a_name_left_out_keeps_libadwaitas_value() {
        let dark = parse("@define-color window_bg_color #100f0f; @define-color window_fg_color #ccc;").dark;
        let stock = Palette::baked_for(Preset::Adwaita, Scheme::Dark);
        assert_eq!(dark.surface_view, stock.surface_view);
        assert_eq!(dark.surface_sidebar, Some(stock.surface_sidebar));
        assert_eq!(dark.surface_sidebar_backdrop, stock.surface_sidebar_backdrop);
        assert_eq!(dark.surface_header_backdrop, hex("#100f0f"), "the header's backdrop is the window colour");
        assert_eq!(dark.text_on_sidebar, Some(stock.text_primary));
    }

    #[test]
    fn a_file_without_a_window_background_sets_both_schemes() {
        let p = parse("@define-color sidebar_bg_color #112233;");
        for (scheme, p) in [(Scheme::Light, p.light), (Scheme::Dark, p.dark)] {
            let stock = Palette::baked_for(Preset::Adwaita, scheme);
            assert_eq!(p.surface_sidebar, hex("#112233"));
            assert_eq!(p.surface, Some(stock.surface));
            assert_eq!(p.surface_sidebar_backdrop, stock.surface_sidebar_backdrop);
            assert_eq!(p.text_primary, Some(stock.text_primary));
        }
        assert_eq!(parse("window { color: red; }"), SchemePalettes::default());
    }

    #[test]
    fn values_resolve_as_gtk_writes_them() {
        let sheet = Sheet::of(
            "@define-color a @b; @define-color b #123; @define-color loop @pool; @define-color pool @loop;
            :root { --mine: @a; --broken: 12px; }",
        );
        let names = Names::of(&sheet, Scheme::Dark);
        let color = |value: &str| names.value(value, hex("#445566")).ok();
        let blue = parse_hex("#112233").unwrap();
        for (value, want) in [
            ("@a", hex("#112233")),
            ("@loop", None),
            ("@missing", None),
            ("#1234", hex("#11223344")),
            ("#11223344", hex("#11223344")),
            ("#12345", None),
            ("rgb(17, 34, 51)", hex("#112233")),
            ("RGB(0 0 6 / 25%)", Some(with_alpha(parse_hex("#000006").unwrap(), 0.25))),
            ("rgba(0,0,0,.36)", Some(with_alpha(gpui::black(), 0.36))),
            ("alpha(@a, 0.5)", Some(with_alpha(blue, 0.5))),
            ("alpha(@a, 50%)", None),
            ("mix(rgb(0, 0, 0), white, 0.5)", Some(gpui::hsla(0., 0., 0.5, 1.))),
            ("var(--b)", None),
            ("currentColor", hex("#445566")),
            ("rgb(from currentColor b g r)", hex("#665544")),
            ("var(--mine)", hex("#112233")),
            ("var(--missing, @a)", hex("#112233")),
            ("var(--broken)", None),
            ("Tomato", hex("#ff6347")),
            ("hsl(210deg 50% 20% / 50%)", Some(gpui::hsla(210. / 360., 0.5, 0.2, 0.5))),
            ("color-mix(in srgb, red, blue 25%)", hex("#bf0040")),
            ("color-mix(in srgb, red 20%, blue 20%)", hex("#80008066")),
            ("color-mix(in srgb, white 8%, transparent)", hex("#ffffff14")),
            ("color-mix(in oklab, white, black)", hex("#636363")),
            ("color-mix(in lab, white, black)", None),
            ("oklab(from #3584e4 min(l, 0.5) a b)", hex("#0461be")),
            ("rgb(from @a calc(r * 2) g b)", hex("#222233")),
            ("é(", None),
        ] {
            let got = color(value);
            let equal = match (got, want) {
                (Some(got), Some(want)) => nd_theme::color::close(got, want),
                _ => got == want,
            };
            assert!(equal, "{value}: {got:?}, not {want:?}");
        }
    }

    #[test]
    fn a_colour_that_only_gtk_reads_leaves_libadwaitas_own() {
        for value in ["color(display-p3 0 0 1)", "color-mix(in xyz, red, blue)", "rgb(round(1.5) 2 3)"] {
            let css = format!("@define-color popover_bg_color {value}; @define-color card_bg_color @popover_bg_color;");
            for scheme in [Scheme::Light, Scheme::Dark] {
                let (p, stock) = (*parse(&css).get(scheme), Palette::baked_for(Preset::Adwaita, scheme));
                assert_eq!(p.surface_overlay, Some(stock.surface_overlay), "{value}");
                assert!(nd_theme::color::close(p.surface_raised.unwrap(), stock.surface_raised), "{value}");
            }
        }
        let missing = parse("@define-color popover_bg_color @nope;").light;
        assert_eq!(missing.surface_overlay, Some(gpui::transparent_black()));
    }

    #[test]
    fn current_color_is_the_text_of_the_region() {
        let p = parse(
            ":root { --sidebar-fg-color: #336699; --sidebar-bg-color: color-mix(in srgb, currentColor, black);
                --sidebar-border-color: currentColor; --card-bg-color: currentColor; --window-fg-color: #abcdef; }",
        )
        .dark;
        assert!(nd_theme::color::close(p.surface_sidebar.unwrap(), parse_hex("#1a334d").unwrap()));
        assert_eq!(p.border_sidebar, hex("#336699"));
        assert_eq!(p.surface_raised, p.text_on_raised);
    }

    #[test]
    fn libadwaitas_own_names_are_the_baked_palette() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let names = Names::of(&STOCK, scheme);
            let baked = PaletteRefinement::from(Palette::baked_for(Preset::Adwaita, scheme));
            for (name, key) in NAMES.iter().chain(FILLS) {
                let Some(baked) = baked.get(key) else { continue };
                let stock = names.color(name).unwrap();
                assert!(nd_theme::color::close(stock, baked), "{scheme:?} {name}: {stock:?}, not {baked:?}");
            }
        }
    }

    /// `tests/gtk_css/truth.txt` is what GTK 4 with libadwaita computes for every file beside it.
    /// It reads each name through the `color` property, which falls back to white or the text
    /// colour for a name that resolves to nothing, where a background falls back to none.
    #[test]
    fn every_file_reads_as_gtk_reads_it() {
        const BROKEN: [(&str, &str); 6] = [
            ("14_missing_ref", "sidebar_bg_color"),
            ("15_cycle", "sidebar_bg_color"),
            ("15_cycle", "card_bg_color"),
            ("24_vardef_over", "sidebar_bg_color"),
            ("35_var_defined_bad", "sidebar_bg_color"),
            ("46_important", "sidebar_bg_color"),
        ];
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gtk_css");
        let truth = std::fs::read_to_string(dir.join("truth.txt")).unwrap();
        let mut wrong = Vec::new();
        for line in truth.lines() {
            let mut words = line.split(' ');
            let (file, scheme) = (words.next().unwrap(), words.next().unwrap());
            let scheme = if scheme == "dark" { Scheme::Dark } else { Scheme::Light };
            let path = dir.join(format!("{file}.css"));
            let mut sheet = Sheet::default();
            sheet.import(&path, &mut Vec::new());
            let (palettes, stock) = (palettes(&sheet), Names::of(&STOCK, scheme));
            let palette = palettes.get(scheme);
            let truth: HashMap<&str, &str> = words.map(|word| word.split_once('=').unwrap()).collect();
            let regions = is_dark(parse_hex(truth["window_bg_color"]).unwrap()) == scheme.is_dark();
            for (name, want) in truth {
                let key = NAMES.iter().chain(FILLS).find(|(n, _)| *n == name).unwrap().1;
                let stock = stock.color(name).unwrap();
                let got = palette.get(key).unwrap_or(stock);
                // The regions of a file for the other scheme are not this one's.
                let want = if !regions && name != "accent_bg_color" {
                    stock
                } else if BROKEN.contains(&(file, name)) {
                    gpui::transparent_black()
                } else {
                    parse_hex(want).unwrap()
                };
                if !nd_theme::color::close(got, want) {
                    wrong.push(format!("{file} {scheme:?} {name}: {got:?}, not {want:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn role_fills_reach_their_tokens() {
        let css = "@define-color destructive_bg_color #a11111; @define-color success_bg_color #11a111;
            :root { --warning-bg-color: #a1a111; }";
        for p in [parse(css).light, parse(css).dark] {
            assert_eq!((p.danger, p.success, p.warning), (hex("#a11111"), hex("#11a111"), hex("#a1a111")));
            assert_eq!(p.keys(), ["danger", "success", "warning"]);
        }
    }

    #[test]
    fn a_file_that_is_not_utf8_and_one_that_imports_itself_are_read() {
        let dir = std::env::temp_dir().join(format!("nd-gtk-css-latin1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gtk.css");
        std::fs::write(&path, b"/* th\xe8me */ @import 'gtk.css'; @define-color sidebar_bg_color #112233;").unwrap();
        let (palettes, files) = read(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(palettes.dark.surface_sidebar, hex("#112233"));
        assert_eq!(files, [path]);
    }

    #[test]
    fn comments_shared_lines_and_later_definitions() {
        let p = parse(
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
        let p = parse(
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
        for bg in ["@define-color window_bg_color @dark;", "@define-color window_bg_color color(xyz 0 0 0);"] {
            let p = parse(&format!(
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
        let p = parse("@define-color accent_bg_color @dark; @define-color accent_fg_color #fff;").dark;
        assert_eq!(p.on_accent, None, "no text colour for an accent that was not read");
    }
}
