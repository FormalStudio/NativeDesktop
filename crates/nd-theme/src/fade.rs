//! A theme on its way from one palette to another: every colour between the two, every metric
//! already the new one, so nothing is laid out twice. [`crate::ThemeRegistry::replace`] starts
//! one and [`crate::ThemeRegistry::tick`] moves it on.

use std::sync::Arc;

use nd_gpui::gpui::Hsla;

use crate::color::mix;
use crate::palette::Palette;
use crate::tokens::{
    AccentContainer, BorderTokens, RoleFills, SurfaceTokens, TerminalTokens, TextTokens, Theme, WidgetTokens,
};

/// The two themes a fading one is between.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Between {
    pub from: Theme,
    pub to: Theme,
    pub t: f32,
}

impl Theme {
    /// The theme `t` of the way (0 to 1) from `from` to `to`.
    pub(crate) fn between(from: Theme, to: Theme, t: f32) -> Theme {
        let mut shown = to.clone();
        shown.fading = None;
        let mut start = from.clone();
        shown.each_color(&mut start, &mut |to, from| *to = if t <= 0. { *from } else { mix(*from, *to, t) });
        shown.fading = Some(Arc::new(Between { from, to, t }));
        shown
    }

    /// Whether the theme is between two palettes.
    pub fn is_fading(&self) -> bool {
        self.fading.is_some()
    }

    /// `color` as this theme shows it: a colour an app took from the theme it is fading to comes
    /// back as the colour that token has right now. Any other colour, and every colour of a theme
    /// at rest, is its own.
    pub fn shown(&self, color: Hsla) -> Hsla {
        let Some(between) = self.fading.as_deref() else { return color };
        let (mut to, mut shown) = (between.to.clone(), self.clone());
        let mut found = None;
        to.each_color(&mut shown, &mut |to, shown| {
            if found.is_none() && *to == color {
                found = Some(*shown);
            }
        });
        found.unwrap_or(color)
    }

    /// Calls `f` with every colour of this theme and the same one of `other`. The patterns name
    /// every field, so a new token does not compile until it is in here.
    fn each_color(&mut self, other: &mut Theme, f: &mut impl FnMut(&mut Hsla, &mut Hsla)) {
        macro_rules! pairs {
            ($kind:ident, $a:expr, $b:expr, [$($field:ident)*]) => {{
                let $kind { $($field),* } = $a;
                let theirs = $b;
                $(f($field, &mut theirs.$field);)*
            }};
        }
        let Theme {
            preset: _,
            scheme: _,
            surface,
            border,
            separator,
            text,
            accent,
            accent_fill,
            accent_container,
            role_fills,
            selection,
            danger,
            success,
            warning,
            focus_ring,
            scrim,
            shade,
            shade_header,
            scrollbar_outline,
            widget,
            spacing: _,
            radius: _,
            radius_scale: _,
            control: _,
            type_scale: _,
            text_styles: _,
            fonts: _,
            motion: _,
            materials: _,
            terminal: TerminalTokens { ansi },
            palette,
            fading: _,
        } = self;
        pairs!(SurfaceTokens, surface, &mut other.surface, [
            base view header header_backdrop sidebar sidebar_backdrop secondary_sidebar secondary_sidebar_backdrop
            raised raised_hover overlay dialog thumbnail banner banner_backdrop layer osd
        ]);
        pairs!(BorderTokens, border, &mut other.border, [subtle strong sidebar secondary_sidebar]);
        pairs!(TextTokens, text, &mut other.text, [
            primary secondary tertiary on_accent on_osd danger accent success warning
        ]);
        pairs!(AccentContainer, accent_container, &mut other.accent_container, [bg fg]);
        pairs!(RoleFills, role_fills, &mut other.role_fills, [success warning danger]);
        pairs!(WidgetTokens, widget, &mut other.widget, [
            on on_ink knob knob_lit knob_on raised shadow outline tip on_tip
        ]);
        f(separator, &mut other.separator);
        f(accent, &mut other.accent);
        f(accent_fill, &mut other.accent_fill);
        f(selection, &mut other.selection);
        f(danger, &mut other.danger);
        f(success, &mut other.success);
        f(warning, &mut other.warning);
        f(focus_ring, &mut other.focus_ring);
        f(scrim, &mut other.scrim);
        f(shade, &mut other.shade);
        f(shade_header, &mut other.shade_header);
        f(scrollbar_outline, &mut other.scrollbar_outline);
        for (a, b) in ansi.iter_mut().zip(&mut other.terminal.ansi) {
            f(a, b);
        }
        Palette::each_color(palette, &mut other.palette, f);
    }
}

#[cfg(test)]
mod tests {
    use crate::color::{mix, parse_hex};
    use crate::{Ground, Metrics, Palette, Preset, Scheme, Theme};

    fn theme(scheme: Scheme) -> Theme {
        let preset = Preset::Adwaita;
        Theme::derive(preset, scheme, Palette::baked_for(preset, scheme), Metrics::preset(preset), 1.)
    }

    #[test]
    fn a_fading_theme_starts_as_the_old_one_and_ends_as_the_new_one_on_every_ground() {
        let (from, to) = (theme(Scheme::Light), theme(Scheme::Dark));
        for ground in Ground::ALL {
            let (a, b) = (from.on(ground), to.on(ground));
            let start = Theme::between(from.clone(), to.clone(), 0.).on_over(ground, from.surface.base);
            let end = Theme::between(from.clone(), to.clone(), 1.).on(ground);
            assert!(crate::color::close(start.surface.base, a.surface.base), "{ground:?}");
            assert!(crate::color::close(start.text.primary, a.text.primary), "{ground:?}");
            assert!(crate::color::close(end.surface.base, b.surface.base), "{ground:?}");
            assert!(crate::color::close(end.widget.knob, b.widget.knob), "{ground:?}");
        }
    }

    #[test]
    fn a_colour_an_app_took_from_the_theme_fades_with_it() {
        let (from, to) = (theme(Scheme::Light), theme(Scheme::Dark));
        let half = Theme::between(from.clone(), to.clone(), 0.5);
        assert_eq!(half.shown(to.surface.base), mix(from.surface.base, to.surface.base, 0.5));
        let own = parse_hex("#123456").unwrap();
        assert_eq!(half.shown(own), own, "a colour of the app's own stays");
        assert_eq!(to.shown(to.surface.base), to.surface.base, "at rest nothing moves");
    }
}
