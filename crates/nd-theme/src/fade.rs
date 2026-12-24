//! A theme on its way from one palette to another: every colour between the two, every metric
//! already the new one, so nothing is laid out twice. [`crate::ThemeRegistry::replace`] starts
//! one and [`crate::ThemeRegistry::tick`] moves it on.

use std::sync::Arc;

use nd_gpui::gpui::Hsla;

use crate::color::{close, mix};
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

    /// A fill or a line an app gave the colour of a token, as this theme shows that token now.
    /// `None` when it is no token's colour, or the theme is at rest: it stays as it is.
    ///
    /// Tokens can share a colour, white above all. A surface comes first, then one that is the
    /// same in both palettes, so a white badge does not turn dark on its way to white.
    pub fn shown_fill(&self, color: Hsla) -> Option<Hsla> {
        let between = self.fading.as_deref()?;
        if let Some(shown) = matching(&between.to.surfaces(), &self.surfaces(), color) {
            return Some(shown);
        }
        let (mut to, mut shown) = (between.to.clone(), self.clone());
        let mut found: Option<Hsla> = None;
        to.each_color(&mut shown, &mut |to, shown| {
            if *to == color && (found.is_none() || close(*shown, color)) {
                found = Some(*shown);
            }
        });
        found
    }

    /// [`Theme::shown_fill`] for text or an icon. `over` is the opaque fill the app put under it, as
    /// the app wrote it: on a surface or straight on the window it is the text's colour that is
    /// meant, on an accent the one that goes on it, and on a colour of the app's own it stays.
    pub fn shown_ink(&self, color: Hsla, over: Option<Hsla>) -> Option<Hsla> {
        let to = &self.fading.as_deref()?.to;
        let text = |t: &Theme| {
            let t = &t.text;
            [t.primary, t.secondary, t.tertiary, t.danger, t.accent, t.success, t.warning]
        };
        let marks = |t: &Theme| {
            let w = &t.widget;
            [t.text.on_accent, t.text.on_osd, t.accent_container.fg, w.on_ink, w.knob_on, w.on_tip]
        };
        let text = || matching(&text(to), &text(self), color);
        let marks = || matching(&marks(to), &marks(self), color);
        match over {
            Some(fill) if !to.surfaces().contains(&fill) => {
                self.shown_fill(fill)?;
                marks().or_else(text)
            }
            _ => text().or_else(marks),
        }
        .or_else(|| self.shown_fill(color))
    }

    /// What text in the text's own colours lies on. In light a card and a view are the same white: a
    /// card is what apps fill themselves, a view mostly comes with its pane.
    fn surfaces(&self) -> [Hsla; 16] {
        let s = &self.surface;
        [
            s.base,
            s.raised,
            s.view,
            s.header,
            s.header_backdrop,
            s.sidebar,
            s.sidebar_backdrop,
            s.secondary_sidebar,
            s.secondary_sidebar_backdrop,
            s.raised_hover,
            s.overlay,
            s.dialog,
            s.thumbnail,
            s.banner,
            s.banner_backdrop,
            s.layer,
        ]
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

/// The colour in `shown` at the place `color` has in `to`.
fn matching(to: &[Hsla], shown: &[Hsla], color: Hsla) -> Option<Hsla> {
    to.iter().zip(shown).find(|(to, _)| **to == color).map(|(_, shown)| *shown)
}

#[cfg(test)]
mod tests {
    use nd_gpui::gpui::white;

    use crate::color::{close, mix, parse_hex};
    use crate::{Ground, Metrics, Palette, Preset, Scheme, Theme};
    use nd_gpui::gpui::Hsla;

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
        assert_eq!(half.shown_fill(to.surface.base), Some(mix(from.surface.base, to.surface.base, 0.5)));
        let own = parse_hex("#123456").unwrap();
        assert_eq!(half.shown_fill(own), None, "a colour of the app's own stays");
        assert_eq!(half.shown_ink(own, None), None);
        assert_eq!(to.shown_fill(to.surface.base), None, "at rest nothing moves");
    }

    /// White is the text's colour in the dark, a view's in the light and an accent's label in both.
    #[test]
    fn a_colour_several_tokens_have_fades_as_the_one_it_is_used_for() {
        let (light, dark) = (theme(Scheme::Light), theme(Scheme::Dark));
        let white = white();
        assert!(dark.text.primary == white && light.surface.view == white && light.text.on_accent == white);
        for (from, to) in [(&light, &dark), (&dark, &light)] {
            let start = Theme::between(from.clone(), to.clone(), 0.);
            let same = |a: Option<Hsla>, b: Hsla| assert!(close(a.unwrap(), b), "{a:?} is not {b:?}");
            same(start.shown_ink(white, Some(to.accent)), white);
            same(start.shown_ink(to.text.primary, None), from.text.primary);
            for surface in [to.surface.base, to.surface.sidebar, to.surface.raised] {
                same(start.shown_ink(to.text.primary, Some(surface)), from.text.primary);
            }
            let own = parse_hex("#f4e2b8").unwrap();
            assert_eq!(start.shown_ink(to.text.primary, Some(own)), None, "its ground does not fade either");
        }
        let start = Theme::between(dark.clone(), light.clone(), 0.);
        assert!(close(start.shown_fill(light.surface.raised).unwrap(), dark.surface.raised), "a card, not a view");
        let start = Theme::between(light.clone(), dark, 0.);
        assert!(close(start.shown_fill(white).unwrap(), white), "a white badge stays white");
    }
}
