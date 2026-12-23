//! The colours of the user's `gtk.css`: the names libadwaita's stylesheet reads (`_colors.scss`),
//! as `@define-color` or as the CSS variable of the same name on `:root`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use nd_gpui::gpui::{self, Hsla, Rgba};
use nd_theme::color::{from_oklab, is_dark, mix, over, parse_hex, to_oklab, with_alpha};
use nd_theme::{PaletteRefinement, Scheme, SchemePalettes};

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
    let own = Names::of(sheet, scheme);
    let mut names = Names::of(&STOCK, scheme);
    let stock_window = names.color("window_bg_color").expect("libadwaita names its window");
    names.named.extend(own.named.clone());
    names.variables.extend(own.variables.clone());

    let mut p = PaletteRefinement::default();
    for (name, key) in FILLS {
        if own.sets(name)
            && let Some(color) = names.color(name)
        {
            p.set(key, color);
        }
    }
    if own.sets("accent_bg_color") && p.accent.is_none() {
        p.on_accent = None;
    }
    let applies = names.color("window_bg_color").is_some_and(|c| is_dark(over(c, stock_window)) == scheme.is_dark());
    if !applies || !NAMES.iter().any(|(name, _)| own.sets(name)) {
        return p;
    }
    // A name the file leaves out keeps libadwaita's own value, whatever the file sets beside it.
    for (name, key) in NAMES {
        if let Some(color) = names.color(name) {
            p.set(key, color);
        } else if key.starts_with("surface.") {
            // GTK paints nothing for a background it cannot resolve.
            p.set(key, gpui::transparent_black());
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

/// The colours a sheet defines for one scheme, by name: `@define-color`'s, and the variables on the
/// root, which win over the named colour they default to. A variable takes any text, so what it
/// means is only known where it is used.
struct Names {
    named: HashMap<String, Color>,
    variables: HashMap<String, String>,
}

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
                && selectors.split(',').any(|s| matches!(s.trim(), ":root" | "*"))
                && around.iter().all(is_media)
            {
                names.variables.insert(name.trim().replace('-', "_"), value.trim().into());
            }
        }
        names
    }

    fn sets(&self, name: &str) -> bool {
        self.named.contains_key(name) || self.variables.contains_key(name)
    }

    /// What libadwaita draws with for `name`. `None` when nothing GTK can draw comes of it.
    fn color(&self, name: &str) -> Option<Hsla> {
        self.resolve(&Color::Variable(name.into(), None), &mut Vec::new())
    }

    /// `within` holds the names `color` is part of, which it may not lead back to.
    fn resolve(&self, color: &Color, within: &mut Vec<String>) -> Option<Hsla> {
        match color {
            Color::Is(color) => Some(*color),
            Color::Unread => None,
            Color::Named(name) => {
                self.enter(format!("@{name}"), within, |within| self.resolve(self.named.get(name)?, within))
            }
            Color::Variable(name, fallback) => self.enter(format!("--{name}"), within, |within| {
                let own = match self.variables.get(name) {
                    Some(value) => self.resolve(&Color::parse(value)?, within),
                    None => self.named.get(name).and_then(|_| self.resolve(&Color::Named(name.clone()), within)),
                };
                own.or_else(|| self.resolve(fallback.as_deref()?, within))
            }),
            Color::Alpha(color, by) => {
                let color = self.resolve(color, within)?;
                Some(with_alpha(color, color.a * by))
            }
            Color::Shade(color, by) => {
                let color = self.resolve(color, within)?;
                Some(Hsla { s: (color.s * by).clamp(0., 1.), l: (color.l * by).clamp(0., 1.), ..color })
            }
            Color::Mix(a, b, share) => Some(mix(self.resolve(a, within)?, self.resolve(b, within)?, *share)),
            Color::Blend(space, a, b, share, alpha) => {
                let mixed = space.mix(self.resolve(a, within)?, self.resolve(b, within)?, *share);
                Some(with_alpha(mixed, mixed.a * alpha))
            }
            Color::From(color, channels) => {
                let color = self.resolve(color, within)?;
                let lab = to_oklab(color);
                let [Some(l), Some(a), Some(b)] = channels.each_ref().map(|text| channel(text, lab)) else {
                    return None;
                };
                Some(from_oklab([l, a, b], color.a))
            }
        }
    }

    fn enter(
        &self,
        name: String,
        within: &mut Vec<String>,
        inside: impl FnOnce(&mut Vec<String>) -> Option<Hsla>,
    ) -> Option<Hsla> {
        if within.contains(&name) {
            return None;
        }
        within.push(name);
        let color = inside(within);
        within.pop();
        color
    }
}

/// Whether a media query holds: `not`, `and`, `or` and brackets over the user's preferences. nd
/// reads no colours at high contrast, so contrast is always the normal one here.
fn media(query: &str, scheme: Scheme) -> bool {
    let (mut holds, mut negate, mut either) = (None, false, false);
    for word in split(query, |c| c.is_whitespace()) {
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

/// A colour as GTK's CSS writes it.
#[derive(Clone, Debug)]
enum Color {
    Is(Hsla),
    /// `@name`.
    Named(String),
    /// `var(--name, fallback)`.
    Variable(String, Option<Box<Color>>),
    Alpha(Box<Color>, f32),
    Shade(Box<Color>, f32),
    /// `mix()`: the share of the second colour.
    Mix(Box<Color>, Box<Color>, f32),
    /// `color-mix()`: the share of the second colour, and the alpha both together have.
    Blend(Space, Box<Color>, Box<Color>, f32, f32),
    /// `oklab(from colour l a b)`.
    From(Box<Color>, [String; 3]),
    /// Valid in GTK, but not read here.
    Unread,
}

impl Color {
    /// `None` for what GTK rejects.
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let boxed = |text: &str| Self::parse(text).map(Box::new);
        if let Some(name) = value.strip_prefix('@') {
            return is_name(name).then(|| Self::Named(name.into()));
        }
        if let Some(hex) = value.strip_prefix('#') {
            return match hex.len() {
                3 | 4 => parse_hex(&hex.chars().flat_map(|c| [c, c]).collect::<String>()),
                6 | 8 => parse_hex(hex),
                _ => None,
            }
            .map(Self::Is);
        }
        let Some((function, rest)) = value.split_once('(') else {
            return match value.to_ascii_lowercase().as_str() {
                "transparent" => Some(Self::Is(gpui::transparent_black())),
                "currentcolor" => Some(Self::Unread),
                name if name.bytes().all(|b| b.is_ascii_alphabetic()) => {
                    let c: svgtypes::Color = name.parse().ok()?;
                    Some(Self::Is(gpui::rgb(u32::from_be_bytes([0, c.red, c.green, c.blue])).into()))
                }
                _ => None,
            };
        };
        let function = function.to_ascii_lowercase();
        let inside = rest.strip_suffix(')')?.trim();
        let args: Vec<&str> = split(inside, |c| c == ',');
        match (function.as_str(), args.as_slice()) {
            ("var", [name, fallback @ ..]) => {
                let name = name.trim().strip_prefix("--").filter(|name| is_name(name))?.replace('-', "_");
                Some(Self::Variable(name, fallback.first().and_then(|text| boxed(text))))
            }
            ("alpha", [color, by]) => Some(Self::Alpha(boxed(color)?, number(by)?)),
            ("shade", [color, by]) => Some(Self::Shade(boxed(color)?, number(by)?)),
            ("lighter", [color]) => Some(Self::Shade(boxed(color)?, 1.3)),
            ("darker", [color]) => Some(Self::Shade(boxed(color)?, 0.7)),
            ("mix", [a, b, share]) => Some(Self::Mix(boxed(a)?, boxed(b)?, number(share)?)),
            ("color-mix", [space, a, b]) => {
                let Some(space) = Space::parse(space) else { return Some(Self::Unread) };
                let ((a, first), (b, second)) = (shared(a)?, shared(b)?);
                let (first, second) = match (first, second) {
                    (Some(a), Some(b)) => (a, b),
                    (Some(a), None) => (a, 1. - a),
                    (None, Some(b)) => (1. - b, b),
                    (None, None) => (0.5, 0.5),
                };
                let sum = first + second;
                (sum > 0.).then(|| Self::Blend(space, Box::new(a), Box::new(b), second / sum, sum.min(1.)))
            }
            ("oklab", [from]) if keyword(from, "from ").is_some() => {
                let words = split(from, |c| c.is_whitespace());
                let [_, color, l, a, b] = words.as_slice() else { return Some(Self::Unread) };
                Some(Self::From(boxed(color)?, [l, a, b].map(|text| text.to_ascii_lowercase())))
            }
            ("rgb" | "rgba" | "hsl" | "hsla" | "oklab" | "oklch", _)
                if keyword(inside, "from ").is_some() || inside.contains('(') =>
            {
                Some(Self::Unread)
            }
            ("hwb" | "color", _) => Some(Self::Unread),
            (function, _) => channels(function, inside).map(Self::Is),
        }
    }
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

/// `text` split outside brackets where `at` says, without the empty parts.
fn split(text: &str, at: impl Fn(char) -> bool) -> Vec<&str> {
    let mut depth = 0;
    text.split(|c: char| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        depth == 0 && at(c)
    })
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .collect()
}

fn number(text: &str) -> Option<f32> {
    text.trim().parse::<f32>().ok().filter(|n| n.is_finite())
}

/// A number, or a percentage of `whole`.
fn share(text: &str, whole: f32) -> Option<f32> {
    match text.strip_suffix('%') {
        Some(percent) => number(percent).map(|v| v / 100. * whole),
        None => number(text),
    }
}

/// A colour of `color-mix()` and its percentage, which may come first.
fn shared(text: &str) -> Option<(Color, Option<f32>)> {
    let percent = |word: &str| share(word.strip_suffix('%').map(|_| word)?, 1.).filter(|p| (0.0..=1.).contains(p));
    match split(text, |c| c.is_whitespace()).as_slice() {
        [color] => Some((Color::parse(color)?, None)),
        [first, second] => match percent(second) {
            Some(p) => Some((Color::parse(first)?, Some(p))),
            None => Some((Color::parse(second)?, Some(percent(first)?))),
        },
        _ => None,
    }
}

/// `rgb()`, `hsl()`, `oklab()` and `oklch()`: three channels and an alpha, parted by commas or by
/// spaces and a slash.
fn channels(function: &str, text: &str) -> Option<Hsla> {
    let parts: Vec<&str> =
        text.split(|c: char| c == ',' || c == '/' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
    let (x, y, z, alpha) = match parts.as_slice() {
        [x, y, z] => (*x, *y, *z, 1.),
        [x, y, z, a] => (*x, *y, *z, share(a, 1.)?.clamp(0., 1.)),
        _ => return None,
    };
    let degrees = |text: &str| number(text.strip_suffix("deg").unwrap_or(text)).map(|d| (d / 360.).rem_euclid(1.));
    match function {
        "rgb" | "rgba" => {
            let part = |text: &str| share(text, 255.).map(|v| (v / 255.).clamp(0., 1.));
            Some(Rgba { r: part(x)?, g: part(y)?, b: part(z)?, a: alpha }.into())
        }
        "hsl" | "hsla" => {
            let part = |text: &str| share(text, 100.).map(|v| (v / 100.).clamp(0., 1.));
            Some(Hsla { h: degrees(x)?, s: part(y)?, l: part(z)?, a: alpha })
        }
        "oklab" => Some(from_oklab([share(x, 1.)?, share(y, 0.4)?, share(z, 0.4)?], alpha)),
        "oklch" => Some(from_oklab(polar([share(x, 1.)?, share(y, 0.4)?, degrees(z)?]), alpha)),
        _ => None,
    }
}

/// A channel of `oklab(from ..)`: one of the colour's own, a number, or the `min()` or `max()` of
/// two.
fn channel(text: &str, lab: [f32; 3]) -> Option<f32> {
    if let Some((function, rest)) = text.split_once('(') {
        let args = split(rest.strip_suffix(')')?, |c| c == ',');
        let [a, b] = args.as_slice() else { return None };
        let (a, b) = (channel(a, lab)?, channel(b, lab)?);
        return match function {
            "min" => Some(a.min(b)),
            "max" => Some(a.max(b)),
            _ => None,
        };
    }
    match text {
        "l" => Some(lab[0]),
        "a" => Some(lab[1]),
        "b" => Some(lab[2]),
        _ => number(text),
    }
}

/// OKLCH, its hue in turns, as OKLab.
fn polar([l, c, h]: [f32; 3]) -> [f32; 3] {
    let (sin, cos) = (h * std::f32::consts::TAU).sin_cos();
    [l, c * cos, c * sin]
}

/// The space `color-mix()` mixes in.
#[derive(Clone, Copy, Debug)]
enum Space {
    Srgb,
    Linear,
    Hsl,
    Oklab,
    Oklch,
}

impl Space {
    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().as_slice() {
            ["in", "srgb"] => Some(Self::Srgb),
            ["in", "srgb-linear"] => Some(Self::Linear),
            ["in", "hsl"] | ["in", "hsl", "shorter", "hue"] => Some(Self::Hsl),
            ["in", "oklab"] => Some(Self::Oklab),
            ["in", "oklch"] | ["in", "oklch", "shorter", "hue"] => Some(Self::Oklch),
            _ => None,
        }
    }

    /// `a` moved towards `b` by `share`, with each weighed by its alpha.
    fn mix(self, a: Hsla, b: Hsla, share: f32) -> Hsla {
        let alpha = a.a * (1. - share) + b.a * share;
        if alpha <= 0. {
            return gpui::transparent_black();
        }
        let toward = b.a * share / alpha;
        let lerp = |x: f32, y: f32| x + (y - x) * toward;
        let mixed = |x: [f32; 3], y: [f32; 3]| [lerp(x[0], y[0]), lerp(x[1], y[1]), lerp(x[2], y[2])];
        // Hues take the short way round, and are not weighed. A grey has none of its own.
        let hue = |x: f32, y: f32, grey: (bool, bool)| match grey {
            (true, _) => y,
            (_, true) => x,
            _ => (x + ((y - x + 0.5).rem_euclid(1.) - 0.5) * share).rem_euclid(1.),
        };
        let rgb = |c: Hsla| {
            let c = c.to_rgb();
            [c.r, c.g, c.b]
        };
        let of = |[r, g, b]: [f32; 3]| Hsla::from(Rgba { r, g, b, a: alpha });
        match self {
            Self::Srgb => of(mixed(rgb(a), rgb(b))),
            Self::Linear => {
                let lin = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
                let gamma = |v: f32| if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
                of(mixed(rgb(a).map(lin), rgb(b).map(lin)).map(gamma))
            }
            Self::Hsl => {
                let h = hue(a.h, b.h, (a.s < 0.001, b.s < 0.001));
                Hsla { h, s: lerp(a.s, b.s), l: lerp(a.l, b.l), a: alpha }
            }
            Self::Oklab => from_oklab(mixed(to_oklab(a), to_oklab(b)), alpha),
            Self::Oklch => {
                let lch = |c: Hsla| {
                    let [l, a, b] = to_oklab(c);
                    [l, a.hypot(b), (b.atan2(a) / std::f32::consts::TAU).rem_euclid(1.)]
                };
                let (x, y) = (lch(a), lch(b));
                let h = hue(x[2], y[2], (x[1] < 0.001, y[1] < 0.001));
                from_oklab(polar([lerp(x[0], y[0]), lerp(x[1], y[1]), h]), alpha)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let color = |value: &str| names.resolve(&Color::parse(value)?, &mut Vec::new());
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
            ("var(--b)", hex("#112233")),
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
            ("oklab(from @a calc(l * 2) a b)", None),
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
        const BROKEN: [(&str, &str); 4] = [
            ("14_missing_ref", "sidebar_bg_color"),
            ("15_cycle", "sidebar_bg_color"),
            ("15_cycle", "card_bg_color"),
            ("24_vardef_over", "sidebar_bg_color"),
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
            let (palettes, own) = (palettes(&sheet), Names::of(&sheet, scheme));
            let palette = palettes.get(scheme);
            let truth: HashMap<&str, &str> = words.map(|word| word.split_once('=').unwrap()).collect();
            let regions = is_dark(parse_hex(truth["window_bg_color"]).unwrap()) == scheme.is_dark();
            for (name, want) in truth {
                let key = NAMES.iter().chain(FILLS).find(|(n, _)| *n == name).unwrap().1;
                let got = palette.get(key);
                let want = if name == "accent_bg_color" {
                    own.sets(name).then_some(want)
                } else {
                    (regions && !palette.keys().iter().all(|k| *k == "accent" || *k == "text.on_accent"))
                        .then_some(want)
                };
                let want = want.map(|want| match BROKEN.contains(&(file, name)) {
                    true => gpui::transparent_black(),
                    // Outside sRGB: GTK clips the red as it draws.
                    false if want == "#-59565dff" => parse_hex("#00565d").unwrap(),
                    false => parse_hex(want).unwrap(),
                });
                let equal = match (got, want) {
                    (Some(got), Some(want)) => nd_theme::color::close(got, want),
                    _ => got == want,
                };
                if !equal {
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
        for bg in ["@define-color window_bg_color @dark;", "@define-color window_bg_color hwb(0 10% 90%);"] {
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
