//! Colour helpers the token derivation uses: sRGB mixing, alpha and hex parsing.

use nd_gpui::gpui::{Hsla, Rgba, black, white};

/// `#rrggbb` or `#rrggbbaa`, with or without the `#`. `None` for anything else.
pub fn parse_hex(text: &str) -> Option<Hsla> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| f32::from(v) / 255.);
    let (r, g, b, a) = match hex.len() {
        6 => (channel(0)?, channel(2)?, channel(4)?, 1.),
        8 => (channel(0)?, channel(2)?, channel(4)?, channel(6)?),
        _ => return None,
    };
    Some(Rgba { r, g, b, a }.into())
}

/// `#rrggbb`, or `#rrggbbaa` when not opaque.
pub fn to_hex(color: Hsla) -> String {
    let c = color.to_rgb();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    if byte(c.a) == 255 {
        format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b), byte(c.a))
    }
}

/// `a` moved towards `b` by `amount` (0 is `a`, 1 is `b`), in sRGB, alpha included.
pub fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let t = amount.clamp(0., 1.);
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: lerp(a.r, b.r), g: lerp(a.g, b.g), b: lerp(a.b, b.b), a: lerp(a.a, b.a) }.into()
}

/// The same colour at `alpha`.
pub fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha.clamp(0., 1.), ..color }
}

/// `color` composited over an opaque `base`.
pub fn over(color: Hsla, base: Hsla) -> Hsla {
    if color.a >= 1. {
        return color;
    }
    let alpha = color.a;
    with_alpha(mix(base, with_alpha(color, 1.), alpha), 1.)
}

/// Relative luminance (WCAG), of the colour composited over itself as opaque.
pub fn luminance(color: Hsla) -> f32 {
    let c = color.to_rgb();
    let lin = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio of two colours, each composited over itself as opaque.
pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// `color` made just strong enough to reach `ratio` against every opaque colour in `under`:
/// a translucent colour gains alpha, an opaque one moves towards black or white. Colours that
/// already pass come back unchanged.
pub fn legible(color: Hsla, under: &[Hsla], ratio: f32) -> Hsla {
    let passes = |c: Hsla| under.iter().all(|b| contrast(over(c, *b), *b) >= ratio);
    if passes(color) {
        return color;
    }
    let towards = with_alpha(color, 1.);
    // Whichever still reads best on the colour it reads worst on: two fills of one control can lie
    // on both sides of the middle.
    let worst = |ink: Hsla| under.iter().map(|b| contrast(ink, *b)).fold(f32::MAX, f32::min);
    let ink = if worst(white()) >= worst(black()) { white() } else { black() };
    for step in 1..=100 {
        let t = step as f32 / 100.;
        let candidate =
            if color.a < 1. { with_alpha(color, color.a + (1. - color.a) * t) } else { mix(towards, ink, t) };
        if passes(candidate) {
            return candidate;
        }
    }
    with_alpha(ink, 1.)
}

/// libadwaita's standalone colour of a background colour (`--accent-color` from
/// `--accent-bg-color`): its OKLab lightness capped at 0.5 on a light window, raised to at
/// least 0.85 on a dark one, hue and chroma kept.
pub fn standalone(color: Hsla, dark: bool) -> Hsla {
    with_lightness(color, |l| if dark { l.max(0.85) } else { l.min(0.5) })
}

/// [`standalone`] at `share` of its alpha, as it blends. A light accent on a dark window is brighter
/// in one channel than sRGB can show, which only a blend brings back into it: the alpha carries
/// what the cut colour would lose, and with it the hue.
pub fn standalone_tint(color: Hsla, dark: bool, share: f32) -> Hsla {
    let [lightness, a, b] = to_oklab(color);
    let lightness = if dark { lightness.max(0.85) } else { lightness.min(0.5) };
    let [r, g, b] = oklab_channels([lightness, a, b]).map(|v| v.max(0.));
    let most = r.max(g).max(b).max(1.);
    let alpha = (share * most).min(1.);
    Rgba { r: r / most, g: g / most, b: b / most, a: color.a * alpha }.into()
}

/// `color` with its OKLab lightness passed through `f`, hue and chroma kept.
pub fn with_lightness(color: Hsla, f: impl Fn(f32) -> f32) -> Hsla {
    let [lightness, a, b] = to_oklab(color);
    from_oklab([f(lightness), a, b], color.a)
}

/// The OKLab lightness, a and b of `color`.
pub fn to_oklab(color: Hsla) -> [f32; 3] {
    let c = color.to_rgb();
    let lin = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let (r, g, b) = (lin(c.r), lin(c.g), lin(c.b));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// The colour at an OKLab lightness, a and b, cut to what sRGB can show.
pub fn from_oklab(lab: [f32; 3], alpha: f32) -> Hsla {
    let [r, g, b] = oklab_channels(lab).map(|v| v.clamp(0., 1.));
    Rgba { r, g, b, a: alpha }.into()
}

/// The sRGB channels of an OKLab colour, past 0 and 1 where sRGB cannot show it.
fn oklab_channels([lightness, a, b]: [f32; 3]) -> [f32; 3] {
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let gamma = |v: f32| if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
    [
        gamma(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
        gamma(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s),
        gamma(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s),
    ]
}

/// `color` moved away from `text` in OKLab lightness, hue and chroma kept, until the two are
/// `ratio` apart, as far as it stays 4.5:1 on every colour in `under`. Colours already that far
/// apart come back unchanged.
pub fn apart_from(color: Hsla, text: Hsla, under: &[Hsla], ratio: f32) -> Hsla {
    if contrast(color, text) >= ratio {
        return color;
    }
    let darker = luminance(text) > luminance(color);
    let legible = |c: Hsla| under.iter().all(|b| contrast(over(c, *b), *b) >= 4.5);
    let mut best = color;
    for step in 1..=100 {
        let by = step as f32 / 200.;
        let candidate = with_lightness(color, |l| if darker { l - by } else { l + by });
        if !legible(candidate) {
            break;
        }
        best = candidate;
        if contrast(candidate, text) >= ratio {
            break;
        }
    }
    best
}

/// True for colours that read as dark (text on them should be light).
pub fn is_dark(color: Hsla) -> bool {
    luminance(color) < 0.18
}

/// Approximate equality, for tests and change detection after round trips through `f32`.
pub fn close(a: Hsla, b: Hsla) -> bool {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let d = |x: f32, y: f32| (x - y).abs() < 1.5 / 255.;
    d(a.r, b.r) && d(a.g, b.g) && d(a.b, b.b) && d(a.a, b.a)
}

#[cfg(test)]
mod tests {
    #[test]
    fn standalone_colours_match_libadwaitas() {
        use super::{parse_hex, standalone, to_hex};
        let hex = |s: &str| parse_hex(s).unwrap();
        assert_eq!(to_hex(standalone(hex("#e01b24"), false)), "#c30000");
        assert_eq!(to_hex(standalone(hex("#c01c28"), true)), "#ff938c");
        assert_eq!(to_hex(standalone(hex("#3584e4"), false)), "#0461be");
        assert_eq!(to_hex(standalone(hex("#3584e4"), true)), "#81d0ff");
        // Half of it over a dark window, as libadwaita 1.10 draws its focus ring there.
        let ring = super::over(super::standalone_tint(hex("#3584e4"), true, 0.5), hex("#222226"));
        let off = |a: f32, b: f32| (a - b).abs() * 255.;
        let (ring, want) = (ring.to_rgb(), hex("#5179ae").to_rgb());
        assert!(off(ring.r, want.r) < 6. && off(ring.g, want.g) < 6. && off(ring.b, want.b) < 6., "{ring:?}");
    }

    use super::*;

    #[test]
    fn a_pastel_accent_moves_apart_from_the_text_and_stays_legible() {
        let (text, base) = (parse_hex("#e5e1e9").unwrap(), parse_hex("#141318").unwrap());
        let pastel = standalone(parse_hex("#c8bfff").unwrap(), true);
        assert!(contrast(pastel, text) < 1.5, "the pastel starts too close to the text");
        let apart = apart_from(pastel, text, &[base], 1.6);
        assert!(contrast(apart, text) >= 1.6, "{}", to_hex(apart));
        assert!(contrast(apart, base) >= 4.5, "{}", to_hex(apart));
        let blue = parse_hex("#81d0ff").unwrap();
        assert!(close(apart_from(blue, parse_hex("#ffffff").unwrap(), &[base], 1.6), blue), "far enough already");
    }

    #[test]
    fn hex_round_trips() {
        for hex in ["#3d6bff", "#000000", "#ffffff", "#ff8a3d33"] {
            assert_eq!(to_hex(parse_hex(hex).unwrap()), hex);
        }
        assert!(parse_hex("#12345").is_none());
        assert!(parse_hex("rgb(1,2,3)").is_none());
    }

    #[test]
    fn mix_ends_are_inputs() {
        let a = parse_hex("#102030").unwrap();
        let b = parse_hex("#f0e0d0").unwrap();
        assert!(close(mix(a, b, 0.), a));
        assert!(close(mix(a, b, 1.), b));
    }
}
