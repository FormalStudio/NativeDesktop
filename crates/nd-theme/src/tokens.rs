//! The token set apps read with `cx.theme()` (ARCHITECTURE.md 4). Built from one scheme's
//! [`Palette`] and the platform [`Metrics`]; derived tokens (hover, pressed, disabled, focus
//! ring, scrim, strong border) are computed here from the base keys, never read from a source.

use nd_gpui::gpui::{Font, Hsla, Pixels};

use crate::color::{contrast, is_dark, legible, mix, over, with_alpha};
use crate::palette::{Palette, Scheme};
use crate::preset::{ControlHeights, Materials, Metrics, Motion, Preset, Radii, Spacing, TextStyles, TypeScale};

#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceTokens {
    /// The window background; in a theme from [`Theme::on`], the ground's own colour.
    pub base: Hsla,
    /// Lists, grids, tables and document content. libadwaita paints these apart from the window
    /// around them; the window's colour on the other looks.
    pub view: Hsla,
    /// A raised bar over the content, and the same bar in an inactive window. libadwaita's header
    /// bars lie flat on their pane unless content is meant to pass under them.
    pub header: Hsla,
    pub header_backdrop: Hsla,
    pub sidebar: Hsla,
    /// The sidebar of an inactive window.
    pub sidebar_backdrop: Hsla,
    /// A side pane next to another one (the inspector of a window with a sidebar).
    pub secondary_sidebar: Hsla,
    pub secondary_sidebar_backdrop: Hsla,
    /// Cards, wells and anything one step above the base. A card colour the source gives as
    /// translucent (libadwaita's dark one) is composited over `base`.
    pub raised: Hsla,
    pub raised_hover: Hsla,
    /// Popovers, menus and sheets drawn by nd.
    pub overlay: Hsla,
    /// Alerts and other dialogs drawn in the window.
    pub dialog: Hsla,
    /// The cards of a tab overview.
    pub thumbnail: Hsla,
    /// A banner across the content or, on a sidebar's ground, across that sidebar, and the same
    /// banner in an inactive window.
    pub banner: Hsla,
    pub banner_backdrop: Hsla,
    /// LayerFillColorDefault composited over the Mica fallback for contrast checks and
    /// opaque windows (`#272727` dark, `#f9f9f9` light).
    pub layer: Hsla,
    /// Toasts and tooltips: libadwaita's dark grey (`#505053`) under white text in both
    /// schemes; the overlay surface on the other looks.
    pub osd: Hsla,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BorderTokens {
    pub subtle: Hsla,
    pub strong: Hsla,
    /// The line between a sidebar and what is beside it.
    pub sidebar: Hsla,
    pub secondary_sidebar: Hsla,
}

/// The surface a part of the window sits on, for [`Theme::on`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Ground {
    #[default]
    Window,
    View,
    Sidebar,
    SecondarySidebar,
    /// Cards and boxed lists.
    Raised,
    /// Popovers and menus.
    Overlay,
    Dialog,
}

impl Ground {
    pub const ALL: [Ground; 7] = [
        Ground::Window,
        Ground::View,
        Ground::Sidebar,
        Ground::SecondarySidebar,
        Ground::Raised,
        Ground::Overlay,
        Ground::Dialog,
    ];
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextTokens {
    pub primary: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub on_accent: Hsla,
    /// Text on `surface.osd`.
    pub on_osd: Hsla,
    /// Error text: `danger`, darkened or lightened until it reads at 4.5:1 on `surface.base`,
    /// and off libadwaita on every surface.
    pub danger: Hsla,
    /// Links and mentions: `accent.text` where a source sets it, otherwise the accent made
    /// legible the same way.
    pub accent: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
}

/// See [`Theme::role_fills`].
#[derive(Clone, Debug, PartialEq)]
pub struct RoleFills {
    pub success: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
}

/// What GNOME's controls paint besides the text colour and the accent. The other looks read the
/// few they share.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetTokens {
    /// The fill of what is on (a checked box, a switch, a slider up to its knob): the accent, moved
    /// just far enough to stand 3:1 off the ground it is on.
    pub on: Hsla,
    /// The mark on `on`, at 3:1.
    pub on_ink: Hsla,
    /// The knob of a switch that is off and of a slider, and either under the pointer.
    pub knob: Hsla,
    pub knob_lit: Hsla,
    /// The knob of a switch that is on, at 3:1 on `on`.
    pub knob_on: Hsla,
    /// The active toggle of a group, raised off it.
    pub raised: Hsla,
    /// What a drop shadow is made of. Each control takes a share of it.
    pub shadow: Hsla,
    /// The line round a popover.
    pub outline: Hsla,
    /// Tooltips, and their text.
    pub tip: Hsla,
    pub on_tip: Hsla,
}

/// What a filled surface means, which picks its fill and the ink on it from the theme. Apps
/// name the role; the colour is always a token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillRole {
    /// The raised surface with primary text: a received message.
    Neutral,
    /// The accent: a sent message.
    #[default]
    Accent,
    /// `success`: an SMS message's green.
    Success,
    Warning,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccentContainer {
    pub bg: Hsla,
    pub fg: Hsla,
}

/// Fonts by role. `body` is what text uses when it names none.
pub type FontTokens = crate::preset::Fonts;

/// The 16 ANSI colours a terminal draws program output with, black through bright white. The
/// hues are the semantic tokens (red `danger`, green `success`, yellow `warning`, blue `accent`;
/// magenta and cyan turn the accent's hue), each made legible as text on the base surface.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalTokens {
    pub ansi: [Hsla; 16],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub preset: Preset,
    pub scheme: Scheme,
    pub surface: SurfaceTokens,
    pub border: BorderTokens,
    pub separator: Hsla,
    pub text: TextTokens,
    pub accent: Hsla,
    /// The accent as a fill that carries `text.on_accent` (a sent chat bubble): moved just
    /// far enough from the accent for that text to read at 4.5:1. macOS's systemBlue under
    /// white text is 4.0:1.
    pub accent_fill: Hsla,
    pub accent_container: AccentContainer,
    /// `success`, `warning` and `danger` as fills carrying `text.on_accent`, as
    /// [`Theme::accent_fill`] is for the accent: an SMS bubble's green, a destructive badge.
    pub role_fills: RoleFills,
    pub selection: Hsla,
    pub danger: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub focus_ring: Hsla,
    pub scrim: Hsla,
    /// The shadow at a scroll view's edge while more content waits past it.
    pub shade: Hsla,
    /// The shadow a raised bar throws on the content under it.
    pub shade_header: Hsla,
    /// The line around an overlay scrollbar's thumb.
    pub scrollbar_outline: Hsla,
    pub widget: WidgetTokens,
    pub spacing: Spacing,
    pub radius: Radii,
    /// Multiplies every radius nd draws, including the radii apps set with `.rounded_*()`.
    pub radius_scale: f32,
    pub control: ControlHeights,
    pub type_scale: TypeScale,
    pub text_styles: TextStyles,
    pub fonts: FontTokens,
    pub motion: Motion,
    pub materials: Materials,
    pub terminal: TerminalTokens,
    /// The base colours this theme was derived from.
    pub palette: Palette,
    /// The themes this one is between while a change of colours arrives.
    pub(crate) fading: Option<std::sync::Arc<crate::fade::Between>>,
}

impl Theme {
    /// Derives every token from `palette` for `scheme`, with `metrics` from the preset.
    pub fn derive(preset: Preset, scheme: Scheme, palette: Palette, metrics: Metrics, radius_scale: f32) -> Theme {
        let adwaita = preset == Preset::Adwaita;
        let dark = scheme.is_dark();
        let p = if adwaita { solid(palette, scheme) } else { palette };
        // The ink derived states lean towards: the text colour, which is dark on light schemes.
        let ink = with_alpha(p.text_primary, 1.);
        let raised_hover = raised_hover(p.surface_raised, ink, dark);
        let (text, border, separator) = inks(preset, scheme, &p, p.surface);
        let terminal = terminal_tokens(scheme, &p, text.primary);
        let stock = |dark_alpha: f32, light_alpha: f32| {
            with_alpha(nd_gpui::gpui::rgb(0x000006).into(), if dark { dark_alpha } else { light_alpha })
        };
        // Where a source leaves a region out: libadwaita's own palette puts the backdrop of a
        // sidebar halfway to the window, the second sidebar there too and its backdrop halfway
        // again.
        let sidebar_backdrop = p.surface_sidebar_backdrop.unwrap_or_else(|| mix(p.surface_sidebar, p.surface, 0.5));
        let secondary_sidebar = p
            .surface_secondary_sidebar
            .unwrap_or_else(|| if adwaita { mix(p.surface_sidebar, p.surface, 0.5) } else { p.surface_sidebar });
        let shade = p.shade.unwrap_or_else(|| stock(0.25, 0.07));
        let [banner, banner_backdrop] = banners([p.surface; 2]);
        let (widget, focus_ring) = widgets(preset, scheme, &p, p.surface, text.primary);
        Theme {
            preset,
            scheme,
            surface: SurfaceTokens {
                base: palette.surface,
                view: p.surface_view.unwrap_or(p.surface),
                header: p.surface_header.unwrap_or(p.surface),
                header_backdrop: p.surface_header_backdrop.unwrap_or(p.surface),
                sidebar: p.surface_sidebar,
                sidebar_backdrop,
                secondary_sidebar,
                secondary_sidebar_backdrop: p
                    .surface_secondary_sidebar_backdrop
                    .unwrap_or_else(|| mix(secondary_sidebar, p.surface, 0.5)),
                raised: p.surface_raised,
                raised_hover,
                overlay: palette.surface_overlay,
                dialog: palette.surface_dialog.unwrap_or(if adwaita && !dark {
                    p.surface
                } else {
                    palette.surface_overlay
                }),
                thumbnail: p.surface_thumbnail.unwrap_or(p.surface_raised),
                banner,
                banner_backdrop,
                layer: nd_gpui::gpui::rgb(if scheme.is_dark() { 0x272727 } else { 0xf9f9f9 }).into(),
                osd: p.surface_osd.unwrap_or(if adwaita {
                    nd_gpui::gpui::rgb(0x505053).into()
                } else {
                    p.surface_overlay
                }),
            },
            border,
            separator,
            text,
            accent: p.accent,
            accent_fill: fill_under(p.accent, p.on_accent, 4.5),
            accent_container: AccentContainer { bg: p.accent_container, fg: p.on_accent_container },
            role_fills: RoleFills {
                success: fill_under(p.success, p.on_accent, 4.5),
                warning: fill_under(p.warning, p.on_accent, 4.5),
                danger: fill_under(p.danger, p.on_accent, 4.5),
            },
            selection: p.selection,
            danger: p.danger,
            success: p.success,
            warning: p.warning,
            focus_ring,
            // libadwaita dims behind a dialog with twice its shade.
            scrim: if adwaita {
                with_alpha(shade, (shade.a * 2.).min(1.))
            } else {
                with_alpha(nd_gpui::gpui::black(), if dark { 0.4 } else { 0.15 })
            },
            shade,
            shade_header: p.shade_header.unwrap_or_else(|| stock(0.36, 0.12)),
            scrollbar_outline: p.scrollbar_outline.unwrap_or_else(|| {
                if dark { with_alpha(nd_gpui::gpui::rgb(0x00000c).into(), 0.95) } else { nd_gpui::gpui::white() }
            }),
            widget,
            spacing: metrics.spacing,
            radius: metrics.radius.scaled(radius_scale),
            radius_scale,
            control: metrics.control,
            type_scale: metrics.type_scale,
            text_styles: metrics.text_styles,
            fonts: metrics.fonts,
            motion: metrics.motion,
            materials: metrics.materials,
            terminal,
            palette,
            fading: None,
        }
    }

    pub fn is_dark(&self) -> bool {
        self.scheme.is_dark()
    }

    /// The fill for `role` and the ink that reads on it at 4.5:1.
    pub fn fill(&self, role: FillRole) -> (Hsla, Hsla) {
        match role {
            FillRole::Neutral => (self.surface.raised_hover, self.text.primary),
            FillRole::Accent => (self.accent_fill, self.text.on_accent),
            FillRole::Success => (self.role_fills.success, self.text.on_accent),
            FillRole::Warning => (self.role_fills.warning, self.text.on_accent),
            FillRole::Danger => (self.role_fills.danger, self.text.on_accent),
        }
    }

    /// The theme of what sits on `ground` in the window: its colour as `surface.base`, and the
    /// text, borders and shade a source sets for it. libadwaita names a foreground and a shade for
    /// each region.
    pub fn on(&self, ground: Ground) -> Theme {
        self.on_over(ground, self.surface.base)
    }

    /// [`Theme::on`] where `ground` lies over the colour `under`, which a translucent card,
    /// popover or dialog shows.
    pub fn on_over(&self, ground: Ground, under: Hsla) -> Theme {
        if let Some(between) = self.fading.as_deref().filter(|_| ground != Ground::Window) {
            let (from, to) = (between.from.on_over(ground, under), between.to.on_over(ground, under));
            return Theme::between(from, to, between.t);
        }
        let adwaita = self.preset == Preset::Adwaita;
        let (card, s) = (self.palette.surface_raised, &self.surface);
        let p = &if adwaita { solid(self.palette, self.scheme) } else { self.palette };
        let (base, ink, shade) = match ground {
            Ground::Window => return self.clone(),
            Ground::View => (s.view, p.text_on_view, None),
            Ground::Sidebar => (s.sidebar, p.text_on_sidebar, p.shade_sidebar),
            Ground::SecondarySidebar => (s.secondary_sidebar, p.text_on_secondary_sidebar, p.shade_secondary_sidebar),
            Ground::Raised => (over(card, under), p.text_on_raised, p.shade_raised),
            Ground::Overlay => (over(s.overlay, under), p.text_on_overlay, p.shade_overlay),
            Ground::Dialog => (over(s.dialog, under), p.text_on_dialog, None),
        };
        let mut theme = self.clone();
        theme.surface.base = base;
        theme.shade = shade.unwrap_or(self.shade);
        let mut own = *p;
        if let Some(ink) = ink.filter(|ink| *ink != p.text_primary) {
            // Dimmer text keeps its share of the colour it dims.
            let dim = |c: Hsla| with_alpha(ink, ink.a * (c.a / p.text_primary.a).min(1.));
            own.text_primary = ink;
            own.text_secondary = dim(p.text_secondary);
            own.text_tertiary = dim(p.text_tertiary);
        }
        if adwaita || own != *p {
            (theme.text, theme.border, theme.separator) = inks(self.preset, self.scheme, &own, base);
        }
        if adwaita {
            (theme.widget, theme.focus_ring) = widgets(self.preset, self.scheme, &own, base, theme.text.primary);
            theme.surface.raised = over(card, base);
            theme.surface.raised_hover =
                raised_hover(theme.surface.raised, with_alpha(own.text_primary, 1.), self.is_dark());
            // libadwaita mixes the grey into the sidebar's colour as gtk.css gives it, and paints the
            // result on the sidebar: a translucent colour lands twice.
            let sidebar = match ground {
                Ground::Sidebar => Some((self.palette.surface_sidebar, s.sidebar_backdrop)),
                Ground::SecondarySidebar => {
                    Some((self.palette.surface_secondary_sidebar.unwrap_or(base), s.secondary_sidebar_backdrop))
                }
                _ => None,
            };
            if let Some((color, backdrop)) = sidebar {
                [theme.surface.banner, theme.surface.banner_backdrop] =
                    banners([base, backdrop].map(|b| over(color, b)));
            }
        }
        theme
    }

    /// `color` under the pointer.
    pub fn hover(&self, color: Hsla) -> Hsla {
        self.shift(color, 0.08)
    }

    /// `color` while pressed.
    pub fn pressed(&self, color: Hsla) -> Hsla {
        self.shift(color, 0.16)
    }

    /// `color` on a disabled control.
    pub fn disabled(&self, color: Hsla) -> Hsla {
        with_alpha(color, color.a * 0.4)
    }

    /// Text that reads on `background`: the scheme's on-accent colour on dark fills, primary
    /// text on light ones.
    pub fn text_on(&self, background: Hsla) -> Hsla {
        let opaque = over(background, self.surface.base);
        if is_dark(opaque) == self.is_dark() {
            self.text.primary
        } else if is_dark(opaque) {
            self.text.on_accent
        } else {
            with_alpha(nd_gpui::gpui::black(), 0.85)
        }
    }

    /// The radius an element asked for, scaled by the theme's radius scale.
    pub fn scale_radius(&self, radius: Pixels) -> Pixels {
        radius * self.radius_scale
    }

    pub fn body_font(&self) -> &Font {
        &self.fonts.body
    }

    /// Light states darken towards the ink on light schemes and lighten on dark ones.
    fn shift(&self, color: Hsla, amount: f32) -> Hsla {
        let towards =
            if is_dark(over(color, self.surface.base)) { nd_gpui::gpui::white() } else { nd_gpui::gpui::black() };
        mix(color, with_alpha(towards, color.a), amount)
    }
}

/// `p` with what its translucent surfaces and fills look like in the window. The window itself is
/// taken over black or white, whichever its scheme is closer to.
fn solid(p: Palette, scheme: Scheme) -> Palette {
    let surface = over(p.surface, if scheme.is_dark() { nd_gpui::gpui::black() } else { nd_gpui::gpui::white() });
    let flat = |c: Hsla| over(c, surface);
    Palette {
        surface,
        surface_sidebar: flat(p.surface_sidebar),
        surface_raised: flat(p.surface_raised),
        surface_overlay: flat(p.surface_overlay),
        surface_view: p.surface_view.map(flat),
        surface_header: p.surface_header.map(flat),
        surface_header_backdrop: p.surface_header_backdrop.map(flat),
        surface_sidebar_backdrop: p.surface_sidebar_backdrop.map(flat),
        surface_secondary_sidebar: p.surface_secondary_sidebar.map(flat),
        surface_secondary_sidebar_backdrop: p.surface_secondary_sidebar_backdrop.map(flat),
        surface_dialog: p.surface_dialog.map(flat),
        surface_thumbnail: p.surface_thumbnail.map(flat),
        accent: flat(p.accent),
        danger: flat(p.danger),
        success: flat(p.success),
        warning: flat(p.warning),
        ..p
    }
}

fn raised_hover(raised: Hsla, ink: Hsla, dark: bool) -> Hsla {
    mix(raised, ink, if dark { 0.08 } else { 0.05 })
}

/// libadwaita's `--banner-color` over the active and the inactive `ground`.
fn banners([active, backdrop]: [Hsla; 2]) -> [Hsla; 2] {
    [(active, 0.3), (backdrop, 0.15)].map(|(ground, share)| mix(ground, nd_gpui::gpui::rgb(0x7d7d83).into(), share))
}

/// The controls' colours on `ground`, and the focus ring there.
fn widgets(preset: Preset, scheme: Scheme, p: &Palette, ground: Hsla, text: Hsla) -> (WidgetTokens, Hsla) {
    let (white, black) = (nd_gpui::gpui::white(), nd_gpui::gpui::black());
    let adwaita = preset == Preset::Adwaita;
    let on = if adwaita { legible(p.accent, &[ground], 3.) } else { p.accent };
    // Whichever of the colours meant for the accent stands off it, and black or white where a
    // source's own do not.
    let mark = |first: Hsla| {
        let reads = |c: &Hsla| contrast(over(*c, on), on) >= 3.;
        if !adwaita {
            return first;
        }
        [first, p.on_accent, white, black].into_iter().find(reads).unwrap_or(first)
    };
    // libadwaita's outline is half of its standalone accent, the one links have.
    let ring =
        if adwaita { crate::color::standalone_tint(p.accent, scheme.is_dark(), 0.5) } else { with_alpha(on, 0.5) };
    let shadow = p.shadow.unwrap_or_else(|| nd_gpui::gpui::rgb(0x000006).into());
    let widget = WidgetTokens {
        on,
        on_ink: mark(p.on_accent),
        // libadwaita's knob: 80% white over the view, white under the pointer and on the accent.
        knob: mix(p.surface_view.unwrap_or(p.surface), white, 0.8),
        knob_lit: white,
        knob_on: mark(white),
        raised: if !adwaita {
            p.surface_raised
        } else if scheme.is_dark() {
            with_alpha(text, text.a * 0.2)
        } else {
            white
        },
        shadow,
        outline: with_alpha(black, 0.14),
        tip: if adwaita { with_alpha(shadow, 0.8) } else { p.surface_overlay },
        on_tip: if adwaita { white } else { text },
    };
    (widget, if adwaita { legible(ring, &[ground], 3.) } else { ring })
}

/// The text colours, borders and separator that follow from `p`'s text colour, on `ground`.
fn inks(preset: Preset, scheme: Scheme, p: &Palette, ground: Hsla) -> (TextTokens, BorderTokens, Hsla) {
    let adwaita = preset == Preset::Adwaita;
    let strong = with_alpha(p.text_tertiary, (p.text_tertiary.a * 1.2).min(1.));
    // Body text keeps WCAG AA (4.5:1) on every surface it sits on, whatever the source says:
    // a source's secondary label can fall short (Adwaita's 50% black, macOS's
    // secondaryLabelColor on white). libadwaita's regions each have a text colour of their own,
    // so there it is the ground alone.
    let all = [p.surface, p.surface_view.unwrap_or(p.surface), p.surface_sidebar, p.surface_raised];
    let own = [ground];
    let surfaces: &[Hsla] = if adwaita { &own } else { &all };
    // libadwaita's rows and flat buttons fill with up to 16% of the text colour under their text.
    let lit = [ground, over(with_alpha(p.text_primary, p.text_primary.a * 0.16), ground)];
    let primary = legible(p.text_primary, if adwaita { &lit } else { surfaces }, 4.5);
    let secondary = legible(p.text_secondary, surfaces, 4.5);
    // Coloured text: libadwaita's standalone colours on its own look (lightened or darkened
    // only as far as 4.5:1 on a 15% tint of themselves, the destructive button), elsewhere
    // the colour made legible on every surface.
    let role_text = |c: Hsla| {
        if adwaita {
            let ink = crate::color::standalone(c, scheme.is_dark());
            legible(ink, &[over(with_alpha(ink, 0.15), ground)], 4.5)
        } else {
            legible(c, surfaces, 4.5)
        }
    };
    // libadwaita draws borders and separators as 15% of the text colour over what is under
    // them (`--border-color`). A source that gives an opaque line (matugen's outline_variant)
    // would read as a hard grey rule on the Linux look, so it takes libadwaita's instead.
    let separator = if adwaita && p.separator.a >= 0.99 { with_alpha(p.text_primary, 0.15) } else { p.separator };
    let side = |line: Option<Hsla>| {
        line.unwrap_or_else(|| {
            if adwaita {
                with_alpha(nd_gpui::gpui::rgb(0x000006).into(), if scheme.is_dark() { 0.36 } else { 0.07 })
            } else {
                separator
            }
        })
    };
    let text = TextTokens {
        primary,
        secondary,
        tertiary: p.text_tertiary,
        on_accent: p.on_accent,
        on_osd: match (p.surface_osd, p.text_on_osd) {
            (Some(osd), Some(ink)) => legible(ink, &[over(osd, ground)], 4.5),
            _ if adwaita => nd_gpui::gpui::white(),
            _ => primary,
        },
        danger: role_text(p.danger),
        // Links, mentions and search matches sit inside body text, so a derived link keeps a
        // step of lightness from it: a pastel accent lifted for legibility otherwise
        // reads as the text itself.
        accent: p.accent_text.unwrap_or_else(|| crate::color::apart_from(role_text(p.accent), primary, surfaces, 1.6)),
        success: role_text(p.success),
        warning: role_text(p.warning),
    };
    let border = BorderTokens {
        subtle: separator,
        strong,
        sidebar: side(p.border_sidebar),
        secondary_sidebar: side(p.border_secondary_sidebar),
    };
    (text, border, separator)
}

/// See [`TerminalTokens`]. Black and white swap ends with the scheme, as every light terminal
/// theme does: black is the colour farthest from the background, white the nearest.
fn terminal_tokens(scheme: Scheme, p: &Palette, text: Hsla) -> TerminalTokens {
    let base = with_alpha(p.surface, 1.);
    let fg = over(text, base);
    let dark = scheme.is_dark();
    let text_on = |c: Hsla| legible(over(c, base), &[base], 4.5);
    let accent = over(p.accent, base);
    let turn = |degrees: f32| Hsla { h: (accent.h + degrees / 360.).rem_euclid(1.), ..accent };
    let hues = [p.danger, p.success, p.warning, p.accent, turn(80.), turn(-40.)].map(text_on);
    let bright = hues.map(|c| text_on(mix(c, fg, if dark { 0.25 } else { 0.2 })));
    let (black, white) = if dark { (mix(base, fg, 0.18), mix(base, fg, 0.78)) } else { (fg, mix(fg, base, 0.82)) };
    let (bright_black, bright_white) =
        if dark { (text_on(mix(base, fg, 0.55)), fg) } else { (text_on(mix(fg, base, 0.4)), mix(fg, base, 0.92)) };
    TerminalTokens {
        ansi: [
            black,
            hues[0],
            hues[1],
            hues[2],
            hues[3],
            hues[4],
            hues[5],
            white,
            bright_black,
            bright[0],
            bright[1],
            bright[2],
            bright[3],
            bright[4],
            bright[5],
            bright_white,
        ],
    }
}

/// `fill` moved towards black (or white, under dark text) until `text` reads on it at `ratio`.
fn fill_under(fill: Hsla, text: Hsla, ratio: f32) -> Hsla {
    let text = over(text, fill);
    if contrast(text, fill) >= ratio {
        return fill;
    }
    let ink = if is_dark(text) { nd_gpui::gpui::white() } else { nd_gpui::gpui::black() };
    for step in 1..=60 {
        let candidate = mix(fill, with_alpha(ink, fill.a), step as f32 / 100.);
        if contrast(over(text, candidate), candidate) >= ratio {
            return candidate;
        }
    }
    mix(fill, with_alpha(ink, fill.a), 0.6)
}

#[cfg(test)]
mod tests {
    use super::fill_under;
    use crate::color::{contrast, parse_hex};

    #[test]
    fn an_opaque_separator_is_softened_to_libadwaitas_border_on_the_linux_look() {
        use crate::palette::{Palette, Scheme};
        use crate::preset::{Metrics, Preset};
        use crate::tokens::Theme;
        let mut palette = Palette::baked(Scheme::Dark);
        palette.separator = parse_hex("#44474f").unwrap();
        let adwaita = Theme::derive(Preset::Adwaita, Scheme::Dark, palette, Metrics::preset(Preset::Adwaita), 1.);
        assert!((adwaita.separator.a - 0.15).abs() < 0.001, "15% of the text colour, as libadwaita's border");
        assert_eq!(adwaita.border.subtle, adwaita.separator);
        let mac = Theme::derive(Preset::MacOs, Scheme::Dark, palette, Metrics::preset(Preset::MacOs), 1.);
        assert_eq!(mac.separator, palette.separator, "other looks keep the source's line");
    }

    fn adwaita(scheme: crate::Scheme, keys: &[(&str, &str)]) -> crate::Theme {
        let mut source = crate::PaletteRefinement::default();
        for (key, color) in keys {
            assert!(source.set(key, parse_hex(color).unwrap()), "{key}");
        }
        let preset = crate::Preset::Adwaita;
        let palette = source.complete(&crate::Palette::baked_for(preset, scheme));
        crate::Theme::derive(preset, scheme, palette, crate::preset::Metrics::preset(preset), 1.)
    }

    #[test]
    fn a_translucent_card_is_the_colour_it_makes_on_its_ground() {
        use crate::color::{close, over, to_hex};
        use crate::tokens::Ground;
        let theme = adwaita(
            crate::Scheme::Dark,
            &[
                ("surface.base", "#1e1e2e"),
                ("surface.view", "#181825"),
                ("surface.sidebar", "#181825"),
                ("surface.raised", "#ffffff14"),
                ("surface.overlay", "#313244"),
                ("text.primary", "#cdd6f4"),
                ("text.secondary", "#cdd6f4b3"),
            ],
        );
        assert_eq!(to_hex(theme.text.primary), "#cdd6f4", "it reads as it is");
        assert_eq!(to_hex(theme.surface.raised), "#30303e");
        let view = theme.on(Ground::View);
        assert_eq!(to_hex(view.surface.raised), "#2a2a36");
        assert!(close(view.on_over(Ground::Raised, view.surface.base).surface.base, view.surface.raised));
        for ground in Ground::ALL {
            let t = theme.on(ground);
            let base = t.surface.base;
            assert_eq!(base.a, 1., "{ground:?}");
            for text in [t.text.primary, t.text.secondary, t.text.accent, t.text.danger, t.text.success, t.text.warning]
            {
                assert!(contrast(over(text, base), base) >= 4.5, "{ground:?} {} on {}", to_hex(text), to_hex(base));
            }
        }
    }

    #[test]
    fn text_is_measured_against_its_own_region() {
        use crate::color::to_hex;
        use crate::tokens::Ground;
        let theme = adwaita(
            crate::Scheme::Light,
            &[
                ("surface.base", "#ffffff"),
                ("text.primary", "#222222"),
                ("surface.sidebar", "#2e3440"),
                ("text.on_sidebar", "#eceff4"),
                ("surface.overlay", "#101010"),
                ("text.on_overlay", "#eeeeee"),
            ],
        );
        assert_eq!(to_hex(theme.text.primary), "#222222");
        assert_eq!(to_hex(theme.on(Ground::Sidebar).text.primary), "#eceff4");
        assert_eq!(to_hex(theme.on(Ground::Overlay).text.primary), "#eeeeee");
    }

    #[test]
    fn a_banner_mixes_into_the_sidebar_it_is_in() {
        use crate::color::mix;
        use crate::tokens::Ground;
        let theme = adwaita(crate::Scheme::Dark, &[]);
        let grey = parse_hex("#7d7d83").unwrap();
        for (ground, under) in [
            (Ground::Window, theme.surface.base),
            (Ground::View, theme.surface.base),
            (Ground::Sidebar, theme.surface.sidebar),
            (Ground::SecondarySidebar, theme.surface.secondary_sidebar),
        ] {
            let s = theme.on(ground).surface;
            assert_eq!((s.banner, s.banner_backdrop), (mix(under, grey, 0.3), mix(under, grey, 0.15)), "{ground:?}");
        }
        let glass = adwaita(
            crate::Scheme::Dark,
            &[
                ("surface.base", "#1e1e2e"),
                ("surface.sidebar", "#ffffff0d"),
                ("surface.sidebar_backdrop", "#ffffff08"),
                ("text.primary", "#cdd6f4"),
            ],
        );
        let s = glass.on(Ground::Sidebar).surface;
        assert_eq!([s.banner, s.banner_backdrop].map(crate::color::to_hex), ["#4a4a56", "#3c3c49"]);
    }

    #[test]
    fn a_fill_under_white_text_darkens_until_the_text_reads() {
        let blue = parse_hex("#007aff").unwrap();
        let white = parse_hex("#ffffff").unwrap();
        assert!(contrast(white, blue) < 4.5);
        let fill = fill_under(blue, white, 4.5);
        assert!(contrast(white, fill) >= 4.5);
        let dark = parse_hex("#1c4fa0").unwrap();
        assert_eq!(fill_under(dark, white, 4.5), dark, "a fill that already passes is left alone");
    }

    #[test]
    fn every_role_fill_carries_its_ink_and_role_text_reads_on_every_surface() {
        use crate::palette::{Palette, Scheme};
        use crate::preset::{Metrics, Preset};
        use crate::tokens::{FillRole, Theme};
        for scheme in [Scheme::Light, Scheme::Dark] {
            for preset in [Preset::MacOs, Preset::Adwaita] {
                let theme = Theme::derive(preset, scheme, Palette::baked(scheme), Metrics::preset(preset), 1.);
                for role in
                    [FillRole::Neutral, FillRole::Accent, FillRole::Success, FillRole::Warning, FillRole::Danger]
                {
                    let (fill, ink) = theme.fill(role);
                    let fill = crate::color::over(fill, theme.surface.base);
                    assert!(contrast(ink, fill) >= 4.5, "{scheme:?} {preset:?} {role:?}");
                }
                assert_ne!(
                    theme.fill(FillRole::Success).0,
                    theme.fill(FillRole::Accent).0,
                    "an SMS bubble is not blue"
                );
                for text in [theme.text.accent, theme.text.success, theme.text.warning] {
                    for surface in [theme.surface.base, theme.surface.raised, theme.surface.sidebar] {
                        assert!(contrast(text, surface) >= 4.5, "{scheme:?} {preset:?}");
                    }
                }
            }
        }
    }
}
