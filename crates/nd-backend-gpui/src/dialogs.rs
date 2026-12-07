//! Drawn alerts and the about panel on GPUI, in libadwaita's `AdwAlertDialog` and
//! `AdwAboutDialog` look, or WinUI 3's `ContentDialog` under the Fluent preset, in the window's
//! deferred layer over the theme's scrim.
//!
//! A sheet alert covers its own window; a modal one covers every window of the app, its card on
//! the window that asked and a bare scrim on the others, and each covered window takes no input
//! but the dialog's. Every covered window's layer holds GPUI focus, so keys reach the dialog: Tab
//! and Shift-Tab move between the buttons, Return and Space press the focused one (the default
//! when it opens), Esc answers [`Alert::cancel_index`]. The answer reaches the app through
//! [`GpuiBackend::defer`], so `done` runs once, from the host's pump, never inside the GPUI
//! event that chose it.
//!
//! The view builders are pure, as in [`crate::nav`]: goldens render them as they are.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use nd_components::forms::TextStyle;
use nd_components::services::AlertCallback;
use nd_components::{AboutPanel, Alert, AlertPresentation, AlertResponse, ButtonRole};
use nd_core::semantic::{Role, SemanticNode};
use nd_core::{NodeId, Rect, WindowId};
use nd_gpui::gpui::prelude::FluentBuilder;
use nd_gpui::gpui::{
    self, AnyElement, BoxShadow, ElementId, FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement, Keystroke,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, anchored, deferred, div, point, px,
};
use nd_theme::Theme;
use nd_theme::color::with_alpha;
use nd_ui::semantics::part_id;

use crate::backend::GpuiBackend;
use crate::forms::FormLook;
use crate::forms::glyph::{Glyph, glyph};
use crate::nav::{ButtonBounds, Marks, OnInput};
use crate::render::Build;

/// Above every overlay and panel, under only the context menu.
const DIALOG_PRIORITY: usize = usize::MAX - 1;
/// AdwAlertDialog's and AdwAboutDialog's widths, which the theme has no token for.
const ALERT_WIDTH: f32 = 372.;
const ABOUT_WIDTH: f32 = 360.;
/// The shadow under a floating dialog.
const SHADOW_RADIUS: f32 = 24.;
const SHADOW_OPACITY: f32 = 0.25;
/// ContentDialogMinWidth and ContentDialogMaxWidth; the dialog sizes to its text between them.
const CONTENT_DIALOG_MIN: f32 = 320.;
const CONTENT_DIALOG_MAX: f32 = 548.;
/// SmokeFillColorDefault, WinUI's scrim behind a ContentDialog in both themes.
const SMOKE_OPACITY: f32 = 0.3;

fn fluent(theme: &Theme) -> bool {
    theme.preset == nd_theme::Preset::Fluent
}

fn scrim(theme: &Theme) -> Hsla {
    if fluent(theme) { gpui::black().opacity(SMOKE_OPACITY) } else { theme.scrim }
}

/// What a key means to a dialog. `None` leaves it alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKey {
    Next,
    Previous,
    Activate,
    Cancel,
}

pub fn dialog_key(keystroke: &Keystroke) -> Option<DialogKey> {
    match keystroke.key.as_str() {
        "tab" if keystroke.modifiers.shift => Some(DialogKey::Previous),
        "tab" => Some(DialogKey::Next),
        "enter" | "space" => Some(DialogKey::Activate),
        "escape" => Some(DialogKey::Cancel),
        _ => None,
    }
}

/// Input a drawn dialog turns into an answer.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogInput {
    Key(DialogKey),
    /// A click on the alert button at this index of [`Alert::buttons`].
    Press(usize),
    /// The about panel's close button.
    Close,
    Open(SharedString),
    /// A press on the scrim, outside the card.
    Backdrop,
}

/// The buttons an alert shows, by their index in [`Alert::buttons`]: the platform's OK when it
/// has none.
fn buttons(alert: &Alert) -> Vec<(SharedString, ButtonRole)> {
    if alert.buttons.is_empty() {
        return vec![("OK".into(), ButtonRole::Default)];
    }
    alert.buttons.iter().map(|b| (b.label.clone(), b.role)).collect()
}

/// The button Return presses when the alert opens: the first default one, else the first.
pub fn default_button(alert: &Alert) -> usize {
    alert.buttons.iter().position(|b| b.role == ButtonRole::Default).unwrap_or(0)
}

fn shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui::black().opacity(SHADOW_OPACITY),
        offset: point(px(0.), px(0.)),
        blur_radius: px(SHADOW_RADIUS),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// The scrim over a whole window, holding `content` centred; it takes every press.
fn layer(
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    content: Option<AnyElement>,
    marks: &Marks,
) -> AnyElement {
    let fill = scrim(theme);
    marks.fill("dialog scrim", fill, &[]);
    let mut scrim = div()
        .id("nd-dialog-scrim")
        .w(viewport.width)
        .h(viewport.height)
        .flex()
        .items_center()
        .justify_center()
        .p(theme.spacing.md)
        .bg(fill)
        .occlude()
        .children(content);
    if let Some(focus) = focus {
        scrim = scrim.track_focus(focus);
    }
    if let Some(on_input) = on_input {
        let keys = on_input.clone();
        scrim = scrim
            .on_any_mouse_down(move |_, window, cx| {
                cx.stop_propagation();
                on_input(DialogInput::Backdrop, window, cx);
            })
            .on_key_down(move |event, window, cx| {
                if let Some(key) = dialog_key(&event.keystroke) {
                    cx.stop_propagation();
                    keys(DialogInput::Key(key), window, cx);
                }
            });
    }
    deferred(anchored().position(point(px(0.), px(0.))).child(crate::occlusion::Occluding::surface(scrim)))
        .with_priority(DIALOG_PRIORITY)
        .into_any_element()
}

/// A dialog's card: the overlay surface, rounded, over the scrim.
fn card(
    theme: &Theme,
    width: f32,
    viewport: gpui::Size<gpui::Pixels>,
    label: SharedString,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("nd-dialog")
        .role(gpui::Role::AlertDialog)
        .aria_label(label)
        .relative()
        .flex()
        .flex_col()
        .w(px(width.min(viewport.width.as_f32() - 2. * theme.spacing.md.as_f32()).max(0.)))
        .map(|card| {
            if theme.preset == nd_theme::Preset::Adwaita {
                adw_sheet(card, theme).rounded(theme.radius.xl)
            } else {
                card.bg(theme.surface.overlay)
                    .border_1()
                    .border_color(theme.border.subtle)
                    .rounded(theme.radius.xl)
                    .shadow(shadow())
            }
        })
        .text_color(theme.text.primary)
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}

/// `--dialog-bg-color`: the window colour in light, the popover colour in dark.
fn adw_dialog_bg(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.surface.overlay } else { theme.surface.base }
}

/// `floating-sheet > sheet`: the dialog colour under three tight shadows, with the window
/// outline (7% white, inside the edge) only showing in dark.
fn adw_sheet<E: Styled + FluentBuilder>(card: E, theme: &Theme) -> E {
    let shade = |a: f32| gpui::hsla(240. / 360., 1., 0.012, a);
    let layer = |color: Hsla, blur: f32, spread: f32| BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    card.bg(adw_dialog_bg(theme))
        .shadow(vec![
            layer(shade(0.03), 14., 2.),
            layer(shade(0.1), 5., 2.),
            layer(gpui::black().opacity(0.05), 0., 1.),
        ])
        .when(theme.is_dark(), |card| card.border_1().border_color(with_alpha(gpui::white(), 0.07)))
}

/// A centred, wrapping line of text in `style`.
fn line(text: SharedString, style: TextStyle, color: Hsla, look: &FormLook) -> gpui::Div {
    let (size, weight, height) = look.type_of(style);
    div().w_full().text_center().text_size(size).line_height(height).font_weight(weight).text_color(color).child(text)
}

/// The alert: heading, message, and its buttons, the first trailing in a row of two, or
/// stacked first on top when there are more. `focused` is the button showing the keyboard ring.
pub fn alert_view(
    alert: &Alert,
    focused: Option<usize>,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    if fluent(theme) {
        return content_dialog_alert(alert, focused, theme, viewport, focus, on_input, marks);
    }
    if theme.preset == nd_theme::Preset::Adwaita {
        return adw_alert(alert, focused, theme, viewport, focus, on_input, marks);
    }
    if crate::forms::look::is_phone(theme.preset) {
        return phone_alert(alert, focused, theme, viewport, focus, on_input, marks);
    }
    let look = FormLook::of(theme);
    let s = &theme.spacing;
    let surface = theme.surface.overlay;
    let under = [theme.scrim, surface];
    marks.fill("alert", surface, &[theme.scrim]);
    let (title_size, title_weight, _) = look.type_of(TextStyle::Title2);
    marks.text(&alert.title, theme.text.primary, &under, title_size, title_weight);
    let mut message = div().flex().flex_col().gap(s.md).px(s.xl).pt(s.xl).pb(s.xl).child(line(
        alert.title.clone(),
        TextStyle::Title2,
        theme.text.primary,
        &look,
    ));
    if let Some(text) = &alert.message {
        let (size, weight, _) = look.type_of(TextStyle::Body);
        marks.text(text, theme.text.primary, &under, size, weight);
        message = message.child(line(text.clone(), TextStyle::Body, theme.text.primary, &look));
    }

    let default = default_button(alert);
    let labels = buttons(alert);
    let stacked = labels.len() > 2;
    let mut row = div().flex().gap(s.md).px(s.xl).pb(s.xl);
    row = if stacked { row.flex_col() } else { row.flex_row() };
    let mut items: Vec<AnyElement> = Vec::new();
    for (i, (label, role)) in labels.iter().enumerate() {
        let (fill, text, what) = match role {
            ButtonRole::Destructive => (theme.danger, theme.text_on(theme.danger), "destructive button"),
            _ if i == default => (theme.accent, theme.text.on_accent, "suggested button"),
            // libadwaita's plain button: a tint of the card, which `surface.raised` is not on
            // a light overlay.
            _ => (theme.hover(surface), theme.text.primary, "button"),
        };
        marks.fill(what, fill, &under);
        marks.text(label, text, &[theme.scrim, surface, fill], look.text_size, FontWeight::SEMIBOLD);
        let ring = if focused == Some(i) { theme.focus_ring } else { gpui::transparent_black() };
        let hover = theme.hover(fill);
        let pressed = theme.pressed(fill);
        let mut button = div()
            .id(ElementId::NamedInteger("nd-alert-button".into(), i as u64))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .flex()
            .items_center()
            .justify_center()
            .min_h(theme.control.large)
            .px(s.md)
            .rounded(theme.radius.lg)
            .border_2()
            .border_color(ring)
            .bg(fill)
            .text_color(text)
            .text_size(look.text_size)
            .font_weight(FontWeight::SEMIBOLD)
            .hover(move |st| st.bg(hover))
            .active(move |st| st.bg(pressed))
            .child(label.clone());
        button = if stacked { button.w_full() } else { button.flex_1().min_w_0() };
        if let Some(on_input) = on_input.clone() {
            button = button.on_click(move |_, window, cx| on_input(DialogInput::Press(i), window, cx));
        }
        items.push(button.into_any_element());
    }
    // AdwAlertDialog and NSAlert both put the first (affirmative) response trailing in a row.
    let mut order: Vec<usize> = (0..items.len()).collect();
    if !stacked {
        items.reverse();
        order.reverse();
    }
    let row = marks.button_row(row, order);
    let card = card(theme, ALERT_WIDTH, viewport, alert.title.clone()).child(message).child(row.children(items));
    layer(theme, viewport, focus, on_input, Some(card.into_any_element()), marks)
}

/// The surface and scrim of a phone look's dialogs. Material's (md.comp.dialog) is
/// surfaceContainerHigh over the scrim at 32%; iOS 26's alert is regular glass.
fn phone_dialog_surface(theme: &Theme) -> (Hsla, Hsla) {
    match theme.preset {
        nd_theme::Preset::Material => {
            let hex = if theme.is_dark() { "#2b2930" } else { "#ece6f0" };
            (nd_theme::color::parse_hex(hex).expect("hex"), gpui::black().opacity(0.32))
        }
        _ => (theme.surface.overlay, theme.scrim),
    }
}

/// A phone look's alert. Material 3's basic dialog (md.comp.dialog): 28 dp corners and 24 dp
/// padding, a Headline Small title over Body Medium supporting text in onSurfaceVariant, both
/// leading, and text buttons in the primary colour 8 dp apart at the trailing end. iOS 26's alert: a glass card at the extra-large radius with its title and message
/// leading, over capsule buttons side by side, the default one prominent in the tint, the rest
/// on the fill, destructive ones in red; three or more stack.
fn phone_alert(
    alert: &Alert,
    focused: Option<usize>,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    let look = FormLook::of(theme);
    let material = theme.preset == nd_theme::Preset::Material;
    let (surface, scrim) = phone_dialog_surface(theme);
    let under = [scrim, surface];
    marks.fill("alert", surface, &[scrim]);
    let (title_size, title_weight, title_line) =
        if material { (px(24.), FontWeight::NORMAL, px(32.)) } else { (px(17.), FontWeight::SEMIBOLD, px(22.)) };
    let (body_size, body_line) = if material { (px(14.), px(20.)) } else { (px(15.), px(20.)) };
    let body_ink = if material { theme.text.secondary } else { theme.text.primary };
    marks.text(&alert.title, theme.text.primary, &under, title_size, title_weight);
    let pad = if material { px(24.) } else { px(22.) };
    let mut message = div().flex().flex_col().gap(if material { px(16.) } else { px(6.) }).px(pad).pt(pad).child(
        div()
            .text_size(title_size)
            .line_height(title_line)
            .font_weight(title_weight)
            .text_color(theme.text.primary)
            .child(alert.title.clone()),
    );
    if let Some(text) = &alert.message {
        marks.text(text, body_ink, &under, body_size, FontWeight::NORMAL);
        message =
            message.child(div().text_size(body_size).line_height(body_line).text_color(body_ink).child(text.clone()));
    }
    let default = default_button(alert);
    let labels = buttons(alert);
    let stacked = labels.len() > 2;
    let mut row = div().flex().px(pad).pb(pad).pt(if material { px(24.) } else { px(18.) });
    row = match (stacked, material) {
        (true, true) => row.flex_col().items_end().gap(px(8.)),
        (true, false) => row.flex_col().gap(px(8.)),
        (false, true) => row.flex_row().justify_end().gap(px(8.)),
        (false, false) => row.flex_row().gap(px(8.)),
    };
    let mut items: Vec<AnyElement> = Vec::new();
    for (i, (label, role)) in labels.iter().enumerate() {
        let destructive = *role == ButtonRole::Destructive;
        let (fill, ink, weight, what) = if material {
            let ink = if destructive { theme.text.danger } else { theme.text.accent };
            (gpui::transparent_black(), ink, FontWeight::MEDIUM, "button")
        } else if destructive {
            (look.fill, theme.danger, FontWeight::NORMAL, "destructive button")
        } else if i == default {
            (theme.accent, theme.text.on_accent, FontWeight::SEMIBOLD, "suggested button")
        } else {
            (look.fill, theme.text.primary, FontWeight::NORMAL, "button")
        };
        if fill.a > 0. {
            marks.fill(what, fill, &under);
        }
        let size = if material { px(14.) } else { px(17.) };
        marks.text(label, ink, &[scrim, surface, fill], size, weight);
        let layer = |share: f32| {
            if material { with_alpha(ink, ink.a * share) } else { with_alpha(fill, fill.a * (1. - share * 3.)) }
        };
        let (hover, pressed) = (if material { layer(0.08) } else { fill }, layer(0.1));
        let mut button = div()
            .id(ElementId::NamedInteger("nd-alert-button".into(), i as u64))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h(if material { px(40.) } else { px(48.) })
            .px(if material { px(12.) } else { px(16.) })
            .rounded_full()
            .bg(fill)
            .text_color(ink)
            .text_size(size)
            .font_weight(weight)
            .hover(move |st| st.bg(hover))
            .active(move |st| st.bg(pressed))
            .child(label.clone());
        button = match (stacked, material) {
            (true, false) => button.w_full(),
            (false, false) => button.flex_1().min_w_0(),
            _ => button,
        };
        if let Some(on_input) = on_input.clone() {
            button = button.on_click(move |_, window, cx| on_input(DialogInput::Press(i), window, cx));
        }
        if focused == Some(i) && material {
            button = button.child(crate::forms::focus_outline(theme.focus_ring, px(20.), px(2.), false));
        }
        items.push(button.into_any_element());
    }
    let mut order: Vec<usize> = (0..items.len()).collect();
    if !stacked {
        items.reverse();
        order.reverse();
    }
    let row = marks.button_row(row, order);
    // Material's dialogs size to their content between 280 and 560 dp; a short alert sits near
    // the narrow end.
    let (width, radius): (f32, _) = if material { (312., px(28.)) } else { (300., theme.radius.xl) };
    let card = div()
        .id("nd-dialog")
        .role(gpui::Role::AlertDialog)
        .aria_label(alert.title.clone())
        .relative()
        .flex()
        .flex_col()
        .w(px(width.min(viewport.width.as_f32() - 2. * theme.spacing.md.as_f32()).max(0.)))
        .rounded(radius)
        .text_color(theme.text.primary)
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(message)
        .child(row.children(items));
    let card = if material {
        card.bg(surface)
    } else {
        let glass = crate::drawn::glass_backdrop(nd_theme::GlassVariant::Regular, None, theme.is_dark(), surface);
        nd_gpui::backdrop::apply(card, glass).shadow(shadow())
    };
    phone_layer(theme, scrim, viewport, focus, on_input, card.into_any_element(), marks)
}

/// [`layer`] over a phone look's own scrim.
fn phone_layer(
    theme: &Theme,
    scrim: Hsla,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    content: AnyElement,
    marks: &Marks,
) -> AnyElement {
    let mut scrimmed = theme.clone();
    scrimmed.scrim = scrim;
    layer(&scrimmed, viewport, focus, on_input, Some(content), marks)
}

/// AdwAlertDialog (`_message-dialog.scss`): the dialog colour at radius 18 under libadwaita's
/// dialog shadow, a `title-2` heading 32 px from the top with the body 10 px under it, 24 px
/// sides, 9 px under the message and 12 px over the responses, and 44 px responses at radius 12,
/// 12 px apart: plain responses as regular buttons, the default as a suggested one, destructive
/// ones as red text on a red tint.
fn adw_alert(
    alert: &Alert,
    focused: Option<usize>,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    use crate::forms::look::AdwButton;
    let look = FormLook::of(theme);
    let surface = adw_dialog_bg(theme);
    let under = [theme.scrim, surface];
    marks.fill("alert", surface, &[theme.scrim]);
    let (title_size, title_weight, _) = look.type_of(TextStyle::Title1);
    marks.text(&alert.title, theme.text.primary, &under, title_size, title_weight);
    let mut message = div().flex().flex_col().gap(px(10.)).px(px(24.)).pt(px(32.)).pb(px(9.)).child(line(
        alert.title.clone(),
        TextStyle::Title1,
        theme.text.primary,
        &look,
    ));
    if let Some(text) = &alert.message {
        let (size, weight, _) = look.type_of(TextStyle::Body);
        marks.text(text, theme.text.primary, &under, size, weight);
        message = message.child(line(text.clone(), TextStyle::Body, theme.text.primary, &look));
    }
    let default = default_button(alert);
    let labels = buttons(alert);
    let stacked = labels.len() > 2;
    let mut row = div().flex().gap(px(12.)).px(px(24.)).pt(px(12.)).pb(px(24.));
    row = if stacked { row.flex_col() } else { row.flex_row() };
    let mut items: Vec<AnyElement> = Vec::new();
    for (i, (label, role)) in labels.iter().enumerate() {
        let (kind, what) = match role {
            ButtonRole::Destructive => (AdwButton::Destructive, "destructive button"),
            _ if i == default => (AdwButton::Suggested, "suggested button"),
            _ => (AdwButton::Regular, "button"),
        };
        let fills = kind.fills(theme);
        marks.fill(what, fills.rest, &under);
        marks.text(label, fills.ink, &[theme.scrim, surface, fills.rest], look.text_size, FontWeight::BOLD);
        let (hover, active) = (fills.hover, fills.active);
        let mut button = div()
            .id(ElementId::NamedInteger("nd-alert-button".into(), i as u64))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .min_h(px(44.))
            .px(px(20.))
            .rounded(px(12.))
            .bg(fills.rest)
            .text_color(fills.ink)
            .text_size(look.text_size)
            .font_weight(FontWeight::BOLD)
            .hover(move |st| st.bg(hover))
            .active(move |st| st.bg(active))
            .child(label.clone());
        button = if stacked { button.w_full() } else { button.flex_1().min_w_0() };
        if let Some(on_input) = on_input.clone() {
            button = button.on_click(move |_, window, cx| on_input(DialogInput::Press(i), window, cx));
        }
        if focused == Some(i) {
            button = button.child(crate::forms::focus_outline(theme.focus_ring, px(12.), px(0.), false));
        }
        items.push(button.into_any_element());
    }
    let mut order: Vec<usize> = (0..items.len()).collect();
    if !stacked {
        items.reverse();
        order.reverse();
    }
    let row = marks.button_row(row, order);
    let card = div()
        .id("nd-dialog")
        .role(gpui::Role::AlertDialog)
        .aria_label(alert.title.clone())
        .relative()
        .flex()
        .flex_col()
        .w(px(ALERT_WIDTH.min(viewport.width.as_f32() - 2. * theme.spacing.md.as_f32()).max(0.)))
        .rounded(px(18.))
        .map(|card| adw_sheet(card, theme))
        .text_color(theme.text.primary)
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(message)
        .child(row.children(items));
    layer(theme, viewport, focus, on_input, Some(card.into_any_element()), marks)
}

/// The about panel: name, version, credits, the website and the copyright, with a close button.
pub fn about_view(
    about: &AboutPanel,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    if fluent(theme) {
        return content_dialog_about(about, theme, viewport, focus, on_input, marks);
    }
    let look = FormLook::of(theme);
    let s = &theme.spacing;
    let adwaita = theme.preset == nd_theme::Preset::Adwaita;
    let surface = if adwaita { adw_dialog_bg(theme) } else { theme.surface.overlay };
    let under = [theme.scrim, surface];
    marks.fill("about", surface, &[theme.scrim]);
    let mut column = div().flex().flex_col().items_center().gap(s.md).px(s.xl).pt(s.xl + s.md).pb(s.xl);
    let name = about.name.clone().unwrap_or_default();
    if !name.is_empty() {
        let (size, weight, _) = look.type_of(TextStyle::Title1);
        marks.text(&name, theme.text.primary, &under, size, weight);
        column = column.child(line(name.clone(), TextStyle::Title1, theme.text.primary, &look));
    }
    if let Some(version) = &about.version {
        let text: SharedString = match &about.build {
            Some(build) => format!("{version} ({build})").into(),
            None => version.clone(),
        };
        // AdwAboutDialog's `.app-version`: a regular pill button, accent text, 3 px by 18 px.
        let (bg, fg, weight, (px_x, px_y)) = if adwaita {
            let fills = crate::forms::look::AdwButton::Regular.fills(theme);
            (fills.rest, theme.text.accent, FontWeight::BOLD, (px(18.), px(3.)))
        } else {
            (theme.accent_container.bg, theme.accent_container.fg, FontWeight::SEMIBOLD, (s.md, s.xs))
        };
        marks.fill("version", bg, &under);
        marks.text(&text, fg, &[theme.scrim, surface, bg], look.text_size, weight);
        column = column.child(
            div()
                .px(px_x)
                .py(px_y)
                .rounded(if adwaita { px(999.) } else { theme.radius.xl })
                .bg(bg)
                .text_color(fg)
                .text_size(look.text_size)
                .font_weight(weight)
                .child(text),
        );
    }
    if let Some(credits) = &about.credits {
        let (size, weight, _) = look.type_of(TextStyle::Body);
        marks.text(credits, theme.text.primary, &under, size, weight);
        column = column.child(line(credits.clone(), TextStyle::Body, theme.text.primary, &look));
    }
    if let Some(website) = &about.website {
        let fill = theme.hover(surface);
        marks.fill("website", fill, &under);
        marks.text(website, theme.text.primary, &[theme.scrim, surface, fill], look.text_size, FontWeight::NORMAL);
        let hover = theme.hover(fill);
        let mut link = div()
            .id("nd-about-website")
            .role(gpui::Role::Link)
            .aria_label(website.clone())
            .w_full()
            .min_h(theme.control.regular)
            .flex()
            .items_center()
            .justify_center()
            .px(s.md)
            .rounded(theme.radius.lg)
            .bg(fill)
            .text_size(look.text_size)
            .hover(move |st| st.bg(hover))
            .child(website.clone());
        if let Some(on_input) = on_input.clone() {
            let url = website.clone();
            link = link.on_click(move |_, window, cx| on_input(DialogInput::Open(url.clone()), window, cx));
        }
        column = column.child(link);
    }
    if let Some(copyright) = &about.copyright {
        let (size, weight, _) = look.type_of(TextStyle::Footnote);
        marks.text(copyright, theme.text.secondary, &under, size, weight);
        column = column.child(line(copyright.clone(), TextStyle::Footnote, theme.text.secondary, &look));
    }

    let side = theme.control.regular;
    let mut close = div()
        .id("nd-about-close")
        .role(gpui::Role::Button)
        .aria_label("Close")
        .absolute()
        .size(side)
        .flex()
        .items_center()
        .justify_center()
        .rounded_full();
    close = if adwaita {
        // The dialog header bar's close button: a 24 px circle of the regular button fills,
        // 34 px wide, centred in a 47 px header bar 6 px in from the edge.
        let fills = crate::forms::look::AdwButton::Regular.fills(theme);
        let (hover, active) = (fills.hover, fills.active);
        close.top(px(6.5)).right(px(6.)).group("nd-about-close").child(
            div()
                .id("nd-about-close-circle")
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(fills.rest)
                .group_hover("nd-about-close", move |st| st.bg(hover))
                .group_active("nd-about-close", move |st| st.bg(active))
                .child(glyph(Glyph::Clear, look.icon_size, theme.text.primary, look.glyph_stroke)),
        )
    } else {
        let hover = theme.hover(surface);
        close.top(s.sm).right(s.sm).hover(move |st| st.bg(hover)).child(glyph(
            Glyph::Clear,
            look.icon_size,
            theme.text.primary,
            look.glyph_stroke,
        ))
    };
    marks.fill("close", theme.text.primary, &under);
    if let Some(on_input) = on_input.clone() {
        close = close.on_click(move |_, window, cx| on_input(DialogInput::Close, window, cx));
    }
    let label: SharedString = if name.is_empty() { "About".into() } else { format!("About {name}").into() };
    let card = card(theme, ABOUT_WIDTH, viewport, label).role(gpui::Role::Dialog).child(column).child(close);
    layer(theme, viewport, focus, on_input, Some(card.into_any_element()), marks)
}

/// A ContentDialog's parts: the content area on LayerFillColorAlt over the
/// command area on SolidBackgroundFillColorBase (the Mica base), a CardStroke line between
/// them, 24 px padding in both, 8 px corners.
struct ContentDialog {
    top: Hsla,
    bottom: Hsla,
    scrim: Hsla,
}

impl ContentDialog {
    fn of(theme: &Theme) -> Self {
        // LayerFillColorAlt: white in light, #0DFFFFFF over the base in dark.
        let top = if theme.is_dark() {
            nd_theme::color::over(nd_theme::color::with_alpha(gpui::white(), 0.051), theme.surface.sidebar)
        } else {
            gpui::white()
        };
        Self { top, bottom: theme.surface.sidebar, scrim: scrim(theme) }
    }

    fn card(
        &self,
        theme: &Theme,
        viewport: gpui::Size<gpui::Pixels>,
        label: SharedString,
        content: gpui::Div,
        commands: gpui::Div,
    ) -> gpui::Stateful<gpui::Div> {
        let s = &theme.spacing;
        let room = (viewport.width.as_f32() - 2. * s.md.as_f32()).max(0.);
        div()
            .id("nd-dialog")
            .role(gpui::Role::AlertDialog)
            .aria_label(label)
            .flex()
            .flex_col()
            .min_w(px(CONTENT_DIALOG_MIN.min(room)))
            .max_w(px(CONTENT_DIALOG_MAX.min(room)))
            // SurfaceStrokeColorDefault over the smoke: the fills sit inside the border
            // (InnerBorderEdge), so the card itself has none.
            .border_1()
            .border_color(gpui::rgba(0x75757566))
            .rounded(theme.radius.lg)
            .shadow(shadow())
            .text_color(theme.text.primary)
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(s.md)
                    .p(s.xl)
                    .bg(self.top)
                    // GPUI clips children to the card's rectangle, not its corners; inside the
                    // 1 px border the corners are 1 px tighter.
                    .rounded_t(theme.radius.lg - px(1.))
                    .border_b_1()
                    .border_color(nd_theme::color::over(crate::drawn::card_stroke(theme), self.bottom))
                    .child(content),
            )
            .child(commands.flex().gap(s.sm).p(s.xl).bg(self.bottom).rounded_b(theme.radius.lg - px(1.)))
    }

    /// A WinUI button in the command row: AccentButton when `accent`, else the standard button
    /// (ControlFillColorDefault with its stroke); each takes an equal share of the row.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        theme: &Theme,
        look: &FormLook,
        id: ElementId,
        label: &SharedString,
        accent: bool,
        focused: bool,
        stacked: bool,
        marks: &Marks,
    ) -> gpui::Stateful<gpui::Div> {
        let under = [self.scrim, self.bottom];
        let (fill, text, what) = if accent {
            (theme.accent, theme.text.on_accent, "suggested button")
        } else {
            (look.fill, theme.text.primary, "button")
        };
        marks.fill(what, fill, &under);
        marks.text(label, text, &[self.scrim, self.bottom, fill], look.text_size, FontWeight::NORMAL);
        let (hover, pressed) =
            if accent { (with_alpha(fill, 0.9), with_alpha(fill, 0.8)) } else { (look.fill_hover, look.fill_active) };
        let button = div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .flex()
            .items_center()
            .justify_center()
            .h(look.control_height)
            .px(look.padding_x)
            .rounded(look.radius);
        let button = crate::render::fluent_bezel(button, look, accent, true, fill, look.radius, theme.is_dark())
            .text_color(text)
            .text_size(look.text_size)
            .line_height(look.line_height)
            .hover(move |st| st.bg(hover))
            .active(move |st| st.bg(pressed))
            .when(focused, |b| b.border_2().border_color(theme.focus_ring))
            .child(label.clone());
        if stacked { button.w_full() } else { button.flex_1().min_w_0() }
    }
}

fn left_line(text: SharedString, style: TextStyle, color: Hsla, look: &FormLook) -> gpui::Div {
    let (size, weight, height) = look.type_of(style);
    div().text_size(size).line_height(height).font_weight(weight).text_color(color).child(text)
}

/// The alert as a ContentDialog: title and message left aligned, the buttons in their own
/// order (primary first) sharing the command row, the default one in the accent. WinUI has no
/// destructive style, so a destructive default is the accent button too.
fn content_dialog_alert(
    alert: &Alert,
    focused: Option<usize>,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    let look = FormLook::of(theme);
    let dialog = ContentDialog::of(theme);
    let under = [dialog.scrim, dialog.top];
    marks.fill("alert", dialog.top, &[dialog.scrim]);
    let (size, weight, _) = look.type_of(TextStyle::Title2);
    marks.text(&alert.title, theme.text.primary, &under, size, weight);
    let mut content = div().flex().flex_col().gap(theme.spacing.md).child(left_line(
        alert.title.clone(),
        TextStyle::Title2,
        theme.text.primary,
        &look,
    ));
    if let Some(text) = &alert.message {
        let (size, weight, _) = look.type_of(TextStyle::Body);
        marks.text(text, theme.text.primary, &under, size, weight);
        content = content.child(left_line(text.clone(), TextStyle::Body, theme.text.primary, &look));
    }
    let default = default_button(alert);
    let labels = buttons(alert);
    let stacked = labels.len() > 3;
    let mut row = div();
    row = if stacked { row.flex_col() } else { row.flex_row() };
    for (i, (label, _)) in labels.iter().enumerate() {
        let id = ElementId::NamedInteger("nd-alert-button".into(), i as u64);
        let mut button = dialog.button(theme, &look, id, label, i == default, focused == Some(i), stacked, marks);
        if let Some(on_input) = on_input.clone() {
            button = button.on_click(move |_, window, cx| on_input(DialogInput::Press(i), window, cx));
        }
        row = row.child(button);
    }
    let row = marks.button_row(row, (0..labels.len()).collect());
    let card = dialog.card(theme, viewport, alert.title.clone(), content, row);
    layer(theme, viewport, focus, on_input, Some(card.into_any_element()), marks)
}

/// The about panel as a ContentDialog: "About" and the name as its title, the version, credits,
/// website (a hyperlink button) and copyright as its content, and one Close button.
fn content_dialog_about(
    about: &AboutPanel,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    let look = FormLook::of(theme);
    let dialog = ContentDialog::of(theme);
    let under = [dialog.scrim, dialog.top];
    marks.fill("about", dialog.top, &[dialog.scrim]);
    let name = about.name.clone().unwrap_or_default();
    let label: SharedString = if name.is_empty() { "About".into() } else { format!("About {name}").into() };
    let (size, weight, _) = look.type_of(TextStyle::Title2);
    marks.text(&label, theme.text.primary, &under, size, weight);
    let mut content = div().flex().flex_col().gap(theme.spacing.sm).child(left_line(
        label.clone(),
        TextStyle::Title2,
        theme.text.primary,
        &look,
    ));
    if let Some(version) = &about.version {
        let text: SharedString = match &about.build {
            Some(build) => format!("Version {version} ({build})").into(),
            None => format!("Version {version}").into(),
        };
        let (size, weight, _) = look.type_of(TextStyle::Body);
        marks.text(&text, theme.text.secondary, &under, size, weight);
        content = content.child(left_line(text, TextStyle::Body, theme.text.secondary, &look));
    }
    if let Some(credits) = &about.credits {
        let (size, weight, _) = look.type_of(TextStyle::Body);
        marks.text(credits, theme.text.primary, &under, size, weight);
        content = content.child(left_line(credits.clone(), TextStyle::Body, theme.text.primary, &look));
    }
    if let Some(website) = &about.website {
        marks.text(website, theme.accent, &under, look.text_size, FontWeight::NORMAL);
        let hover = look.fill_hover;
        let mut link = div()
            .id("nd-about-website")
            .role(gpui::Role::Link)
            .aria_label(website.clone())
            .flex()
            .items_center()
            .h(look.control_height)
            .px(look.padding_x)
            .ml(-look.padding_x)
            .rounded(look.radius)
            .text_color(theme.accent)
            .text_size(look.text_size)
            .hover(move |st| st.bg(hover))
            .child(website.clone());
        if let Some(on_input) = on_input.clone() {
            let url = website.clone();
            link = link.on_click(move |_, window, cx| on_input(DialogInput::Open(url.clone()), window, cx));
        }
        content = content.child(div().flex().child(link));
    }
    if let Some(copyright) = &about.copyright {
        let (size, weight, _) = look.type_of(TextStyle::Footnote);
        marks.text(copyright, theme.text.secondary, &under, size, weight);
        content = content.child(left_line(copyright.clone(), TextStyle::Footnote, theme.text.secondary, &look));
    }
    let mut close =
        dialog.button(theme, &look, "nd-about-close".into(), &SharedString::from("Close"), false, false, false, marks);
    if let Some(on_input) = on_input.clone() {
        close = close.on_click(move |_, window, cx| on_input(DialogInput::Close, window, cx));
    }
    let card = dialog.card(theme, viewport, label, content, div().flex_row().child(close)).role(gpui::Role::Dialog);
    layer(theme, viewport, focus, on_input, Some(card.into_any_element()), marks)
}

/// The scrim a modal alert lays over the app's other windows.
pub fn modal_scrim_view(
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<DialogInput>>,
    marks: &Marks,
) -> AnyElement {
    layer(theme, viewport, focus, on_input, None, marks)
}

enum Content {
    Alert {
        alert: Alert,
        done: Option<AlertCallback>,
        focused: usize,
        /// Tab moved the focus, so the ring shows.
        keyboard: bool,
    },
    About(AboutPanel),
}

struct Shown {
    owner: WindowId,
    content: Content,
}

#[derive(Default)]
pub(crate) struct DialogState {
    /// Each window's dialogs, topmost last.
    sheets: HashMap<WindowId, Vec<Shown>>,
    modal: Option<Shown>,
    /// The handle each covered window's layer tracks, and what had focus before it.
    focus: HashMap<WindowId, FocusHandle>,
    previous: HashMap<WindowId, Option<FocusHandle>>,
    /// Where the alert drawn on each window last put its buttons.
    buttons: HashMap<WindowId, ButtonBounds>,
}

impl DialogState {
    fn covers(&self, window: WindowId) -> bool {
        self.modal.is_some() || self.sheets.get(&window).is_some_and(|s| !s.is_empty())
    }

    /// The dialog input in `window` goes to, and whether its card shows there.
    fn top_mut(&mut self, window: WindowId) -> Option<&mut Shown> {
        match &mut self.modal {
            Some(modal) => Some(modal),
            None => self.sheets.get_mut(&window)?.last_mut(),
        }
    }

    fn top(&self, window: WindowId) -> Option<&Shown> {
        match &self.modal {
            Some(modal) => Some(modal).filter(|m| m.owner == window),
            None => self.sheets.get(&window)?.last(),
        }
    }

    /// Takes the dialog input in `window` goes to, and whether it was the app's modal one.
    fn take_top(&mut self, window: WindowId) -> Option<(Shown, bool)> {
        if let Some(modal) = self.modal.take() {
            return Some((modal, true));
        }
        Some((self.sheets.get_mut(&window)?.pop()?, false))
    }
}

pub(crate) type Dialogs = Rc<RefCell<DialogState>>;

impl GpuiBackend {
    fn mark_dirty(&self, windows: impl IntoIterator<Item = WindowId>) {
        let mut state = self.state.borrow_mut();
        state.dirty.extend(windows);
    }

    fn all_windows(&self) -> Vec<WindowId> {
        self.state.borrow().windows.keys().copied().collect()
    }

    fn answer(&self, done: Option<AlertCallback>, index: usize) {
        if let Some(done) = done {
            self.defer(move |app| done(AlertResponse(index), app));
        }
    }

    pub(crate) fn show_alert(&self, window: WindowId, alert: Alert, done: AlertCallback) {
        if !self.state.borrow().windows.contains_key(&window) {
            let cancel = alert.cancel_index();
            return self.answer(Some(done), cancel);
        }
        let modal = alert.presentation == AlertPresentation::Modal;
        let shown = Shown {
            owner: window,
            content: Content::Alert { focused: default_button(&alert), alert, done: Some(done), keyboard: false },
        };
        let replaced = {
            let mut d = self.dialogs.borrow_mut();
            if modal {
                d.modal.replace(shown)
            } else {
                d.sheets.entry(window).or_default().push(shown);
                None
            }
        };
        // `services::alert` shows one modal alert at a time; an earlier one still up is dismissed.
        if let Some(Shown { content: Content::Alert { alert, done, .. }, .. }) = replaced {
            self.answer(done, alert.cancel_index());
        }
        let windows = if modal { self.all_windows() } else { vec![window] };
        self.mark_dirty(windows);
    }

    pub(crate) fn show_about(&self, window: Option<WindowId>, about: AboutPanel) {
        let window = window.or_else(|| {
            let state = self.state.borrow();
            state.windows.iter().filter(|(_, r)| r.root.is_some()).map(|(id, _)| *id).min()
        });
        let Some(window) = window else { return };
        {
            let mut d = self.dialogs.borrow_mut();
            let sheets = d.sheets.entry(window).or_default();
            if sheets.last().is_some_and(|s| matches!(s.content, Content::About(_))) {
                return;
            }
            sheets.push(Shown { owner: window, content: Content::About(about) });
        }
        self.mark_dirty([window]);
    }

    /// The window closed: its alerts answer as dismissed, and a modal one it asked for too.
    pub(crate) fn forget_dialogs(&self, window: WindowId) {
        let mut answers = Vec::new();
        {
            let mut d = self.dialogs.borrow_mut();
            for shown in d.sheets.remove(&window).unwrap_or_default() {
                answers.push(shown);
            }
            if d.modal.as_ref().is_some_and(|m| m.owner == window) {
                answers.extend(d.modal.take());
            }
            d.focus.remove(&window);
            d.previous.remove(&window);
        }
        for shown in answers {
            if let Content::Alert { alert, done, .. } = shown.content {
                self.answer(done, alert.cancel_index());
            }
        }
        let others = self.all_windows();
        self.mark_dirty(others);
    }

    /// Whether a dialog covers `window`: nd's gesture recognizers under it see nothing.
    pub(crate) fn dialog_covers(&self, window: WindowId) -> bool {
        self.dialogs.borrow().covers(window)
    }

    /// A covered window takes every key without the secondary modifier, so menu accelerators
    /// still work (ARCHITECTURE.md 6.2) and nothing else reaches the app under the dialog.
    pub(crate) fn dialog_claims_key(&self, keystroke: &Keystroke, window: &gpui::Window) -> bool {
        let m = &keystroke.modifiers;
        if m.platform || m.control {
            return false;
        }
        self.window_for(window.window_handle()).is_some_and(|w| self.dialog_covers(w))
    }

    /// The title of the alert, or the name in the about panel, showing on `window`.
    pub fn showing_dialog(&self, window: WindowId) -> Option<SharedString> {
        let d = self.dialogs.borrow();
        Some(match &d.top(window)?.content {
            Content::Alert { alert, .. } => alert.title.clone(),
            Content::About(about) => about.name.clone().unwrap_or_else(|| "About".into()),
        })
    }

    /// The dialog drawn on `window` as a semantic node under its root, with the alert's buttons
    /// where they were last laid out. Part ids of the root name them: the root has no parts.
    pub(crate) fn dialog_node(&self, window: WindowId, root: NodeId) -> Option<SemanticNode> {
        let title = self.showing_dialog(window)?;
        let d = self.dialogs.borrow();
        let labels = match d.top(window).map(|s| &s.content) {
            Some(Content::Alert { alert, .. }) => buttons(alert),
            _ => Vec::new(),
        };
        let laid = d.buttons.get(&window).map(|b| b.borrow().clone()).unwrap_or_default();
        let node = |id, role, kind: &str, name: String, bounds: Option<Rect>, children| SemanticNode {
            id,
            role,
            kind: kind.into(),
            name,
            value: None,
            test_id: None,
            placeholder: None,
            enabled: true,
            focused: false,
            checked: None,
            selected: None,
            expanded: None,
            bounds,
            visible: bounds.is_some(),
            children,
        };
        let children = laid
            .iter()
            .filter_map(|(i, rect)| {
                let (label, _) = labels.get(*i)?;
                Some(node(part_id(root, i + 1), Role::Button, "Button", label.to_string(), Some(*rect), Vec::new()))
            })
            .collect();
        Some(node(part_id(root, 0), Role::Dialog, "Alert", title.to_string(), self.bounds(root), children))
    }

    /// Gives a covered window's layer GPUI focus, remembering what had it, and hands focus back
    /// once nothing covers the window. Before the window builds.
    pub(crate) fn prepare_dialogs(&self, window_id: WindowId, window: &mut gpui::Window, cx: &mut gpui::App) {
        let mut d = self.dialogs.borrow_mut();
        if d.covers(window_id) {
            let focus = d.focus.entry(window_id).or_insert_with(|| cx.focus_handle()).clone();
            if !focus.is_focused(window) {
                d.previous.entry(window_id).or_insert_with(|| window.focused(cx));
                drop(d);
                focus.focus(window, cx);
            }
        } else if let Some(previous) = d.previous.remove(&window_id) {
            drop(d);
            if let Some(previous) = previous {
                previous.focus(window, cx);
            }
        }
    }

    fn dialog_input(&self, window_id: WindowId, input: DialogInput, window: &mut gpui::Window, cx: &mut gpui::App) {
        enum Then {
            Nothing,
            Answer(usize),
            Close,
        }
        match &input {
            DialogInput::Backdrop => {
                self.swallow_release(window_id);
                let focus = self.dialogs.borrow().focus.get(&window_id).cloned();
                if let Some(focus) = focus {
                    focus.focus(window, cx);
                }
                return;
            }
            DialogInput::Open(url) => return cx.open_url(url),
            _ => {}
        }
        let then = {
            let mut d = self.dialogs.borrow_mut();
            let Some(top) = d.top_mut(window_id) else { return };
            match (&mut top.content, input) {
                (Content::Alert { alert, focused, keyboard, .. }, DialogInput::Key(key)) => {
                    let count = buttons(alert).len();
                    match key {
                        DialogKey::Next => {
                            *focused = (*focused + 1) % count;
                            *keyboard = true;
                            Then::Nothing
                        }
                        DialogKey::Previous => {
                            *focused = (*focused + count - 1) % count;
                            *keyboard = true;
                            Then::Nothing
                        }
                        DialogKey::Activate => Then::Answer(*focused),
                        DialogKey::Cancel => Then::Answer(alert.cancel_index()),
                    }
                }
                (Content::Alert { .. }, DialogInput::Press(i)) => Then::Answer(i),
                (Content::About(_), DialogInput::Key(DialogKey::Cancel) | DialogInput::Close) => Then::Close,
                _ => Then::Nothing,
            }
        };
        let covered = match then {
            Then::Nothing => vec![window_id],
            Then::Answer(_) | Then::Close => {
                let Some((shown, modal)) = self.dialogs.borrow_mut().take_top(window_id) else { return };
                if let (Then::Answer(i), Content::Alert { done, .. }) = (then, shown.content) {
                    self.answer(done, i);
                }
                if modal { self.all_windows() } else { vec![window_id] }
            }
        };
        self.mark_dirty(covered);
        window.refresh();
        if let Some(wake) = self.wake_fn() {
            wake(cx);
        }
    }
}

impl Build<'_> {
    /// The dialog covering this window, if any, for the root to draw above its content.
    pub(crate) fn dialog_layer(&self, root: NodeId, window: &mut gpui::Window) -> Option<AnyElement> {
        let window_id = self.window_id;
        let backend = self.backend.clone();
        let on_input: OnInput<DialogInput> =
            Rc::new(move |input, window, cx| backend.dialog_input(window_id, input, window, cx));
        let d = self.backend.dialogs.borrow();
        if !d.covers(window_id) {
            return None;
        }
        let focus = d.focus.get(&window_id);
        let theme = self.theme();
        let viewport = window.viewport_size();
        let marks = Marks::default();
        let element = match d.top(window_id).map(|s| &s.content) {
            Some(Content::Alert { alert, focused, keyboard, .. }) => {
                let ring = keyboard.then_some(*focused);
                alert_view(alert, ring, &theme, viewport, focus, Some(on_input), &marks)
            }
            Some(Content::About(about)) => about_view(about, &theme, viewport, focus, Some(on_input), &marks),
            None => modal_scrim_view(&theme, viewport, focus, Some(on_input), &marks),
        };
        drop(d);
        self.backend.dialogs.borrow_mut().buttons.insert(window_id, marks.button_bounds());
        self.record_marks(root, marks.take());
        Some(element)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_the_first_default_button() {
        let confirm = Alert::confirm("Delete?", "Delete");
        assert_eq!((default_button(&confirm), confirm.cancel_index()), (0, 1));
        let save = Alert::new("Save?").cancel("Cancel").button("Save");
        assert_eq!((default_button(&save), save.cancel_index()), (1, 0));
        assert_eq!(buttons(&Alert::new("Done")).len(), 1);
    }

    #[test]
    fn keys_map_to_dialog_keys() {
        let key = |k: &'static str| dialog_key(&Keystroke::parse(k).expect("keystroke"));
        assert_eq!(key("tab"), Some(DialogKey::Next));
        assert_eq!(key("shift-tab"), Some(DialogKey::Previous));
        assert_eq!(key("enter"), Some(DialogKey::Activate));
        assert_eq!(key("escape"), Some(DialogKey::Cancel));
        assert_eq!(key("a"), None);
    }
}
