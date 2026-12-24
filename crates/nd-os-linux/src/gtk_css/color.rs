//! Colours as GTK's CSS writes them, after `gtkcsscolorvalue.c` and `gtkcsscolor.c` of GTK 4.24.

use nd_gpui::gpui::{self, Hsla, Rgba};
use nd_theme::color::{from_oklab, parse_hex, to_oklab};

/// Why there is no colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Miss {
    /// GTK makes no colour of it either.
    Invalid,
    /// GTK reads it and nd does not.
    Unread,
}

#[derive(Clone, Debug)]
pub(super) enum Color {
    Is(Hsla),
    /// `currentColor`.
    Current,
    /// `@name`.
    Named(String),
    Alpha(Box<Color>, f32),
    Shade(Box<Color>, f32),
    /// `mix()` and `color-mix()`: the share of the second colour, and the alpha both together have.
    Mix(Space, Hue, Box<Color>, Box<Color>, f32, f32),
    /// `rgb(from colour r g b)`: the channels as text, since they can name the colour's own.
    From(Space, Box<Color>, Vec<String>),
    /// Valid in GTK, but not read here.
    Unread,
}

impl Color {
    /// `None` for what GTK rejects.
    pub(super) fn parse(value: &str) -> Option<Self> {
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
                "currentcolor" => Some(Self::Current),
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
            ("alpha", [color, by]) => Some(Self::Alpha(boxed(color)?, number(by)?)),
            ("shade", [color, by]) => Some(Self::Shade(boxed(color)?, number(by)?)),
            ("lighter", [color]) => Some(Self::Shade(boxed(color)?, 1.3)),
            ("darker", [color]) => Some(Self::Shade(boxed(color)?, 0.7)),
            ("mix", [a, b, share]) => {
                Some(Self::Mix(Space::Srgb, Hue::Shorter, boxed(a)?, boxed(b)?, number(share)?, 1.))
            }
            ("color-mix", [method, a, b]) => read(color_mix(method, a, b)),
            _ => read(channels(&function, inside)),
        }
    }
}

fn read(color: Result<Color, Miss>) -> Option<Color> {
    match color {
        Ok(color) => Some(color),
        Err(Miss::Unread) => Some(Color::Unread),
        Err(Miss::Invalid) => None,
    }
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

/// `text` split outside brackets where `at` says, without the empty parts.
pub(super) fn split(text: &str, at: impl Fn(char) -> bool) -> Vec<&str> {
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

fn color_mix(method: &str, a: &str, b: &str) -> Result<Color, Miss> {
    let method = method.to_ascii_lowercase();
    let words: Vec<&str> = method.split_whitespace().collect();
    let ["in", space, hue @ ..] = words.as_slice() else { return Err(Miss::Invalid) };
    let space = Space::named(space)?;
    let hue = match hue {
        [] => Hue::Shorter,
        [hue, "hue"] if space.hue().is_some() => match *hue {
            "shorter" => Hue::Shorter,
            "longer" => Hue::Longer,
            "increasing" => Hue::Increasing,
            "decreasing" => Hue::Decreasing,
            _ => return Err(Miss::Invalid),
        },
        _ => return Err(Miss::Invalid),
    };
    let ((a, first), (b, second)) = (shared(a)?, shared(b)?);
    let (first, second) = match (first, second) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, 1. - a),
        (None, Some(b)) => (1. - b, b),
        (None, None) => (0.5, 0.5),
    };
    let sum = first + second;
    if sum <= 0. {
        return Err(Miss::Invalid);
    }
    Ok(Color::Mix(space, hue, Box::new(a), Box::new(b), second / sum, sum.min(1.)))
}

/// A colour of `color-mix()` and its percentage, which may come first.
fn shared(text: &str) -> Result<(Color, Option<f32>), Miss> {
    let percent = |word: &str| match Math::read(word, &[], false)? {
        Amount { n: 0., percent: Some(p) } if (0. ..=1.).contains(&p) => Ok(p),
        _ => Err(Miss::Invalid),
    };
    match split(text, char::is_whitespace).as_slice() {
        [color] => Ok((Color::parse(color).ok_or(Miss::Invalid)?, None)),
        [first, second] => match Color::parse(first) {
            Some(color) => Ok((color, Some(percent(second)?))),
            None => Ok((Color::parse(second).ok_or(Miss::Invalid)?, Some(percent(first)?))),
        },
        _ => Err(Miss::Invalid),
    }
}

/// `rgb()`, `hsl()`, `hwb()`, `oklab()`, `oklch()` and `color()`: three channels and an alpha,
/// parted by spaces and a slash or, in the first two, by commas.
fn channels(function: &str, inside: &str) -> Result<Color, Miss> {
    let mut words = Vec::new();
    for word in split(inside, char::is_whitespace) {
        let mut parts = split(word, |c| c == '/').into_iter();
        if word.starts_with('/') {
            words.push("/");
        }
        words.extend(parts.next());
        for part in parts {
            words.extend(["/", part]);
        }
        if word.len() > 1 && word.ends_with('/') {
            words.push("/");
        }
    }
    let mut words = words.as_slice();
    let mut from = None;
    if let [first, color, rest @ ..] = words
        && first.eq_ignore_ascii_case("from")
    {
        from = Some(Color::parse(color).ok_or(Miss::Invalid)?);
        words = rest;
    }
    let space = match function {
        "rgb" | "rgba" => Space::Bytes,
        "hsl" | "hsla" => Space::Hsl,
        "hwb" => Space::Hwb,
        "oklab" => Space::Oklab,
        "oklch" => Space::Oklch,
        "color" => {
            let [name, rest @ ..] = words else { return Err(Miss::Invalid) };
            words = rest;
            match Space::named(&name.to_ascii_lowercase())? {
                space @ (Space::Srgb | Space::Linear) => space,
                _ => return Err(Miss::Invalid),
            }
        }
        _ => return Err(Miss::Invalid),
    };
    let commas = split(inside, |c| c == ',');
    let values: Vec<String> = if from.is_none() && commas.len() > 1 {
        let percent: Vec<bool> = commas.iter().map(|text| text.ends_with('%')).collect();
        let valid = match (function, percent.as_slice()) {
            ("rgb", [r, g, b]) | ("rgba", [r, g, b, false]) => r == g && g == b,
            ("hsl" | "hsla", [false, true, true] | [false, true, true, false]) => true,
            _ => false,
        };
        if !valid || commas.iter().any(|text| text.eq_ignore_ascii_case("none")) {
            return Err(Miss::Invalid);
        }
        commas.iter().map(|text| text.to_string()).collect()
    } else {
        match words {
            [x, y, z] => vec![x.to_string(), y.to_string(), z.to_string()],
            [x, y, z, "/", alpha] => [x, y, z, alpha].map(|text| text.to_string()).into(),
            _ => return Err(Miss::Invalid),
        }
    };
    match from {
        None => evaluate(space, None, &values, true).map(Color::Is),
        Some(Color::Is(color)) => evaluate(space, Some(color), &values, true).map(Color::Is),
        Some(color) => {
            evaluate(space, Some(gpui::black()), &values, false)?;
            Ok(Color::From(space, Box::new(color), values))
        }
    }
}

/// The colour that `values` make in `space`, where they can name the channels of `source`. GTK cuts
/// the channels to their range only when it knows them as it reads the file: `cut`.
pub(super) fn evaluate(space: Space, source: Option<Hsla>, values: &[String], cut: bool) -> Result<Hsla, Miss> {
    let mut names = Vec::new();
    if let Some(color) = source {
        names.extend(space.names().into_iter().zip(space.read(color)));
        names.push(("alpha", color.a));
    }
    let channel = |text: &str, range: Option<(f32, f32)>| {
        if text.eq_ignore_ascii_case("none") {
            return Ok(0.);
        }
        let value = match (Math::read(text, &names, range.is_none())?, range) {
            (Amount { n, percent: None }, _) => n,
            (Amount { n, percent: Some(p) }, Some((low, high))) => n + p * (high - low) + low,
            _ => return Err(Miss::Invalid),
        };
        if value.is_finite() { Ok(value) } else { Err(Miss::Unread) }
    };
    let mut made = [0.; 3];
    for (i, made) in made.iter_mut().enumerate() {
        *made = channel(&values[i], space.range(i))?;
        if cut {
            *made = space.cut(i, *made);
        }
    }
    let alpha = match values.get(3) {
        Some(text) => channel(text, Some((0., 1.)))?,
        None => source.map_or(1., |c| c.a),
    };
    Ok(space.write(made, alpha.clamp(0., 1.)))
}

/// The way round the colour wheel that a mix takes.
#[derive(Clone, Copy, Debug)]
pub(super) enum Hue {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Space {
    /// sRGB in 0 to 255, as `rgb()` counts.
    Bytes,
    Srgb,
    Linear,
    Hsl,
    Hwb,
    Oklab,
    Oklch,
}

impl Space {
    /// A space of `color()` and `color-mix()`.
    fn named(name: &str) -> Result<Self, Miss> {
        match name {
            "srgb" => Ok(Self::Srgb),
            "srgb-linear" => Ok(Self::Linear),
            "hsl" => Ok(Self::Hsl),
            "hwb" => Ok(Self::Hwb),
            "oklab" => Ok(Self::Oklab),
            "oklch" => Ok(Self::Oklch),
            "display-p3" | "xyz" | "rec2020" | "rec2100-pq" => Err(Miss::Unread),
            _ => Err(Miss::Invalid),
        }
    }

    fn names(self) -> [&'static str; 3] {
        match self {
            Self::Bytes | Self::Srgb | Self::Linear => ["r", "g", "b"],
            Self::Hsl => ["h", "s", "l"],
            Self::Hwb => ["h", "w", "b"],
            Self::Oklab => ["l", "a", "b"],
            Self::Oklch => ["l", "c", "h"],
        }
    }

    /// The channel that is a hue, in degrees.
    fn hue(self) -> Option<usize> {
        match self {
            Self::Hsl | Self::Hwb => Some(0),
            Self::Oklch => Some(2),
            _ => None,
        }
    }

    /// What 0% and 100% of a channel are. A hue takes no percentage.
    fn range(self, channel: usize) -> Option<(f32, f32)> {
        if self.hue() == Some(channel) {
            return None;
        }
        Some(match self {
            Self::Bytes => (0., 255.),
            Self::Hsl | Self::Hwb => (0., 100.),
            Self::Oklab if channel > 0 => (-0.4, 0.4),
            Self::Oklch if channel > 0 => (0., 0.4),
            _ => (0., 1.),
        })
    }

    fn cut(self, channel: usize, value: f32) -> f32 {
        match (self, channel) {
            (Self::Bytes, _) => value.clamp(0., 255.),
            (Self::Hsl | Self::Hwb, 1 | 2) => value.clamp(0., 100.),
            (Self::Oklab | Self::Oklch, 0) => value.clamp(0., 1.),
            (Self::Oklch, 1) => value.max(0.),
            _ => value,
        }
    }

    fn read(self, color: Hsla) -> [f32; 3] {
        let c = color.to_rgb();
        let rgb = [c.r, c.g, c.b];
        match self {
            Self::Bytes => rgb.map(|v| v * 255.),
            Self::Srgb => rgb,
            Self::Linear => rgb.map(|v| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }),
            Self::Hsl => [color.h * 360., color.s * 100., color.l * 100.],
            Self::Hwb => [color.h * 360., c.r.min(c.g).min(c.b) * 100., (1. - c.r.max(c.g).max(c.b)) * 100.],
            Self::Oklab => to_oklab(color),
            Self::Oklch => {
                let [l, a, b] = to_oklab(color);
                [l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.)]
            }
        }
    }

    fn write(self, [x, y, z]: [f32; 3], a: f32) -> Hsla {
        let of = |rgb: [f32; 3]| {
            let [r, g, b] = rgb.map(|v| v.clamp(0., 1.));
            Hsla::from(Rgba { r, g, b, a })
        };
        match self {
            Self::Bytes => of([x, y, z].map(|v| v / 255.)),
            Self::Srgb => of([x, y, z]),
            Self::Linear => {
                of([x, y, z].map(|v| if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1. / 2.4) - 0.055 }))
            }
            Self::Hsl => of(hsl(x, y / 100., z / 100.)),
            Self::Hwb => {
                let (white, black) = (y / 100., z / 100.);
                if white + black >= 1. {
                    return of([white / (white + black); 3]);
                }
                of(hsl(x, 1., 0.5).map(|v| v * (1. - white - black) + white))
            }
            Self::Oklab => from_oklab([x, y, z], a),
            Self::Oklch => {
                let (sin, cos) = z.to_radians().sin_cos();
                from_oklab([x, y * cos, y * sin], a)
            }
        }
    }

    /// `a` moved towards `b` by `share`, with each weighed by its alpha.
    pub(super) fn mix(self, hue: Hue, a: Hsla, b: Hsla, share: f32) -> Hsla {
        let alpha = (a.a * (1. - share) + b.a * share).clamp(0., 1.);
        if alpha <= 0. {
            return gpui::transparent_black();
        }
        let (mut x, mut y) = (self.read(a), self.read(b));
        if let Some(at) = self.hue() {
            let (x, y) = (&mut x[at], &mut y[at]);
            let by = *y - *x;
            match hue {
                Hue::Shorter if by > 180. => *x += 360.,
                Hue::Shorter if by < -180. => *y += 360.,
                Hue::Longer if 0. < by && by < 180. => *x += 360.,
                Hue::Longer if -180. < by && by <= 0. => *y += 360.,
                Hue::Increasing if by < 0. => *y += 360.,
                Hue::Decreasing if by > 0. => *x += 360.,
                _ => {}
            }
        }
        let mixed = std::array::from_fn(|i| {
            let toward = if self.hue() == Some(i) { share } else { b.a * share / alpha };
            x[i] + (y[i] - x[i]) * toward
        });
        self.write(mixed, alpha)
    }
}

/// sRGB of a hue in degrees, a saturation and a lightness.
fn hsl(hue: f32, saturation: f32, lightness: f32) -> [f32; 3] {
    let reach = saturation * lightness.min(1. - lightness);
    [0., 8., 4.].map(|n| {
        let k = (n + hue / 30.).rem_euclid(12.);
        lightness - reach * (k - 3.).min(9. - k).clamp(-1., 1.)
    })
}

/// A number, with the percentage added to it if there is one, 100% being 1.
#[derive(Clone, Copy, Debug)]
struct Amount {
    n: f32,
    percent: Option<f32>,
}

impl Amount {
    fn times(self, by: f32) -> Self {
        Self { n: self.n * by, percent: self.percent.map(|p| p * by) }
    }
}

/// Reads a number, an angle where `angles` allows one, a name, or `calc()`, `min()`, `max()` and
/// `clamp()` of them.
struct Math<'a> {
    rest: &'a str,
    names: &'a [(&'static str, f32)],
    angles: bool,
}

impl<'a> Math<'a> {
    fn read(text: &'a str, names: &'a [(&'static str, f32)], angles: bool) -> Result<Amount, Miss> {
        let mut math = Self { rest: text.trim(), names, angles };
        if math.rest.starts_with('(') {
            return Err(Miss::Invalid);
        }
        let value = math.value()?;
        if math.rest.is_empty() { Ok(value) } else { Err(Miss::Invalid) }
    }

    fn eat(&mut self, c: char) -> bool {
        self.rest = self.rest.trim_start();
        let rest = self.rest.strip_prefix(c);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn expect(&mut self, c: char) -> Result<(), Miss> {
        if self.eat(c) { Ok(()) } else { Err(Miss::Invalid) }
    }

    /// Takes what `inside` says from the front.
    fn take(&mut self, inside: impl Fn(char) -> bool) -> &'a str {
        let (taken, rest) = self.rest.split_at(self.rest.find(|c| !inside(c)).unwrap_or(self.rest.len()));
        self.rest = rest;
        taken
    }

    fn sum(&mut self) -> Result<Amount, Miss> {
        let mut sum = self.product()?;
        loop {
            self.rest = self.rest.trim_start();
            // `10 -5` is two numbers, `10 - 5` is one.
            let sign = self.rest.chars().next().filter(|c| matches!(c, '+' | '-'));
            let glued =
                self.rest[sign.map_or(0, char::len_utf8)..].starts_with(|c: char| c.is_alphanumeric() || c == '.');
            let Some(sign) = sign.filter(|_| !glued) else { return Ok(sum) };
            self.rest = &self.rest[1..];
            let next = self.product()?.times(if sign == '-' { -1. } else { 1. });
            sum = Amount {
                n: sum.n + next.n,
                percent: match (sum.percent, next.percent) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
                },
            };
        }
    }

    /// GTK reads all that follows an operator first: `a / b * c` is `a / (b * c)`.
    fn product(&mut self) -> Result<Amount, Miss> {
        let value = self.value()?;
        if self.eat('*') {
            let by = self.product()?;
            match (value.percent, by.percent) {
                (_, None) => Ok(value.times(by.n)),
                (None, Some(_)) => Ok(by.times(value.n)),
                _ => Err(Miss::Invalid),
            }
        } else if self.eat('/') {
            let by = self.product()?;
            if by.percent.is_none() { Ok(value.times(1. / by.n)) } else { Err(Miss::Invalid) }
        } else {
            Ok(value)
        }
    }

    fn value(&mut self) -> Result<Amount, Miss> {
        let plain = |n| Amount { n, percent: None };
        if self.eat('(') {
            let sum = self.sum()?;
            return self.expect(')').map(|()| sum);
        }
        let unsigned = self.rest.strip_prefix(['+', '-']).unwrap_or(self.rest);
        if unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            let n = self.digits().ok_or(Miss::Invalid)?;
            if let Some(rest) = self.rest.strip_prefix('%') {
                self.rest = rest;
                return Ok(Amount { n: 0., percent: Some(n / 100.) });
            }
            return match self.take(char::is_alphanumeric).to_ascii_lowercase().as_str() {
                "" => Ok(plain(n)),
                "deg" if self.angles => Ok(plain(n)),
                "grad" if self.angles => Ok(plain(n * 0.9)),
                "rad" if self.angles => Ok(plain(n.to_degrees())),
                "turn" if self.angles => Ok(plain(n * 360.)),
                _ => Err(Miss::Invalid),
            };
        }
        let name = self.take(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).to_ascii_lowercase();
        if !self.rest.starts_with('(') {
            return match (self.names.iter().find(|(own, _)| *own == name), name.as_str()) {
                (Some((_, value)), _) => Ok(plain(*value)),
                (None, "e") => Ok(plain(std::f32::consts::E)),
                (None, "pi") => Ok(plain(std::f32::consts::PI)),
                (None, "infinity" | "-infinity" | "nan") => Err(Miss::Unread),
                _ => Err(Miss::Invalid),
            };
        }
        self.rest = &self.rest[1..];
        let value = match name.as_str() {
            "calc" => self.sum()?,
            "min" | "max" => {
                let mut best = self.sum()?;
                while self.eat(',') {
                    let next = self.sum()?;
                    let above = compare(next, best)?.is_gt();
                    if above == (name == "max") {
                        best = next;
                    }
                }
                best
            }
            "clamp" => {
                let low = self.bound()?;
                self.expect(',')?;
                let mut value = self.sum()?;
                self.expect(',')?;
                let high = self.bound()?;
                if let Some(high) = high
                    && compare(value, high)?.is_gt()
                {
                    value = high;
                }
                if let Some(low) = low
                    && compare(value, low)?.is_lt()
                {
                    value = low;
                }
                value
            }
            "round" | "mod" | "rem" | "abs" | "sign" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "atan2"
            | "pow" | "sqrt" | "hypot" | "exp" | "log" => return Err(Miss::Unread),
            _ => return Err(Miss::Invalid),
        };
        self.expect(')').map(|()| value)
    }

    /// An end of `clamp()`, which can be `none`.
    fn bound(&mut self) -> Result<Option<Amount>, Miss> {
        self.rest = self.rest.trim_start();
        if self.rest.get(..4).is_some_and(|word| word.eq_ignore_ascii_case("none")) {
            self.rest = &self.rest[4..];
            return Ok(None);
        }
        self.sum().map(Some)
    }

    fn digits(&mut self) -> Option<f32> {
        let bytes = self.rest.as_bytes();
        let run = |mut at: usize| {
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            at
        };
        let mut end = run(usize::from(matches!(bytes[0], b'+' | b'-')));
        if bytes.get(end) == Some(&b'.') {
            end = run(end + 1);
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let digits = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
            if run(digits) > digits {
                end = run(digits);
            }
        }
        let (text, rest) = self.rest.split_at(end);
        self.rest = rest;
        number(text)
    }
}

/// Only like compares with like.
fn compare(a: Amount, b: Amount) -> Result<std::cmp::Ordering, Miss> {
    if a.percent.is_some() != b.percent.is_some() {
        return Err(Miss::Invalid);
    }
    let whole = |v: Amount| v.n + v.percent.unwrap_or(0.);
    Ok(whole(a).total_cmp(&whole(b)))
}
