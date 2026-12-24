//! Toasts, banners, alerts and status pages: what a window tells.

use nd_gpui::gpui::{
    AnyElement, Div, FontWeight, Hsla, ParentElement, Pixels, SharedString, Stateful, Styled, div, px,
};
use nd_theme::color::{legible, mix, with_alpha};
use nd_theme::{TextStyle, Theme};

use crate::button::{ButtonFills, ICON_BUTTON};
use crate::icon::{Glyph, glyph};
use crate::shadow;

pub const TOAST_HEIGHT: Pixels = px(46.);
/// A toast's distance to the window's bottom, and to its sides.
pub const TOAST_BOTTOM: Pixels = px(24.);
pub const TOAST_SIDE: Pixels = px(12.);
/// Seconds it takes to rise, on [`crate::ease::EASE`].
pub const TOAST_SECONDS: f64 = 0.3;

/// The fill of a toast, the ink on it, and the fills of its buttons.
#[derive(Clone, Copy, Debug)]
pub struct Osd {
    pub fill: Hsla,
    pub ink: Hsla,
}

impl Osd {
    pub fn of(theme: &Theme) -> Self {
        Self { fill: theme.surface.osd, ink: theme.text.on_osd }
    }

    /// A regular button's fills, or a flat one's.
    pub fn button(&self, flat: bool) -> ButtonFills {
        let tint = |share: f32| with_alpha(self.ink, self.ink.a * share);
        let [rest, hover, active] = if flat { [0., 0.07, 0.16] } else { [0.1, 0.15, 0.3] };
        ButtonFills { rest: tint(rest), hover: tint(hover), active: tint(active), ink: self.ink }
    }
}

/// AdwToast: a pill with its title in bold, then the buttons the caller adds.
pub fn toast(theme: &Theme, element: Stateful<Div>, title: SharedString, room: Pixels) -> Stateful<Div> {
    let osd = Osd::of(theme);
    element
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(TOAST_HEIGHT)
        .max_w((room - TOAST_SIDE * 2.).max(px(0.)))
        .p(px(6.))
        .pl(px(12.))
        .rounded_full()
        .bg(osd.fill)
        .shadow(shadow::card(theme.widget.shadow))
        .text_size(theme.type_scale.body)
        .text_color(osd.ink)
        .child(div().min_w_0().flex_1().px(px(6.)).truncate().font_weight(FontWeight::BOLD).child(title))
}

/// The face of a toast's or a banner's button, in the regular button's corners.
pub fn button(theme: &Theme, element: Stateful<Div>, label: SharedString) -> Stateful<Div> {
    element
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(ICON_BUTTON)
        .px(px(17.))
        .rounded(theme.radius.md)
        .font_weight(FontWeight::BOLD)
        .child(label)
}

/// The round close button of a toast.
pub fn close(element: Stateful<Div>, ink: Hsla) -> Stateful<Div> {
    element.flex().flex_shrink_0().items_center().justify_center().size(ICON_BUTTON).rounded_full().child(glyph(
        Glyph::Clear,
        px(16.),
        ink,
        crate::button::STROKE,
    ))
}

/// A banner's fill, `inactive` (0 to 1) of the way into the look of a window without focus.
pub fn banner_fill(theme: &Theme, inactive: f32) -> Hsla {
    mix(theme.surface.banner, theme.surface.banner_backdrop, inactive)
}

/// How much of a banner's content shows in a window without focus.
pub fn banner_content(inactive: f32) -> f32 {
    1. - 0.5 * inactive
}

/// AdwBanner: a neutral strip with its title bold and centred, then the button the caller adds.
pub fn banner(theme: &Theme, element: Stateful<Div>, title: SharedString, inactive: f32) -> Stateful<Div> {
    let title = div().flex_1().min_w_0().px(px(6.)).text_center().truncate().child(title);
    element
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .min_h(TOAST_HEIGHT)
        .gap(px(6.))
        .p(px(6.))
        .bg(banner_fill(theme, inactive))
        .text_color(legible(theme.text.primary, &[theme.surface.banner], 4.5))
        .text_size(theme.type_scale.body)
        .font_weight(FontWeight::BOLD)
        .child(title.opacity(banner_content(inactive)))
}

/// What a status page shows.
pub struct Status {
    pub icon: Option<Glyph>,
    pub title: SharedString,
    pub description: Option<SharedString>,
    /// `.compact`: a smaller icon and title, and tighter margins.
    pub compact: bool,
}

impl Status {
    pub fn icon_size(&self) -> Pixels {
        px(if self.compact { 64. } else { 128. })
    }

    pub fn title_style(&self) -> TextStyle {
        if self.compact { TextStyle::Title2 } else { TextStyle::Title1 }
    }
}

/// AdwStatusPage's header: a large dimmed icon, the title and the description, centred and no wider
/// than reads well.
pub fn status(theme: &Theme, page: Status) -> Div {
    let s = &theme.spacing;
    let line = |text: SharedString, style: TextStyle| {
        let style = theme.text_styles[style];
        div()
            .w_full()
            .text_size(style.size)
            .natural_line_height(style.line_height)
            .font_weight(style.weight)
            .text_color(theme.text.primary)
            .child(text)
    };
    let icon = page.icon.map(|icon| -> AnyElement {
        let side = page.icon_size();
        let stroke = crate::button::STROKE * (side / px(16.));
        glyph(icon, side, theme.text.tertiary, stroke)
    });
    let title = page.title_style();
    div()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .max_w(s.content_width)
        .px(s.md)
        .py(if page.compact { s.xl } else { s.xl + s.md })
        .gap(s.md)
        .text_center()
        .children(icon.map(|icon| div().flex_none().mb(if page.compact { s.md } else { s.xl }).child(icon)))
        .child(line(page.title, title))
        .children(page.description.map(|text| line(text, TextStyle::Body).font_weight(FontWeight::NORMAL)))
}
