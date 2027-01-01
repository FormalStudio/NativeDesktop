//! Drawn display controls: `progress` (bar, spinner, circular; indeterminate ones animate on the
//! window's frame clock), `label` (text styles on the skin's type scale, tone colours) and
//! `link` (accent text, underlined at rest on Adwaita and under the pointer elsewhere, a
//! HyperlinkButton on Fluent, reporting [`LinkActivated`]).

use std::f32::consts::PI;

use nd_adwaita::{Grid, range};
use nd_components::forms::*;
use nd_core::NodeId;
use nd_gpui::gpui::{
    self, App, CursorStyle, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use nd_gpui::gpui::prelude::FluentBuilder as _;

use super::glyph::arc;
use super::toggle::{pressable, ring};
use super::{FormLook, with_style};
use crate::render::Build;

/// Position in a repeating cycle of `seconds`, 0 to 1.
fn phase(time: f64, seconds: f64) -> f32 {
    (time / seconds).rem_euclid(1.) as f32
}

pub(crate) fn progress(b: &Build, id: NodeId, p: &ProgressProps, window: &mut Window) -> gpui::AnyElement {
    let look = FormLook::of(&b.theme()).on_grid(Grid::of(window));
    let adwaita = look.preset == nd_theme::Preset::Adwaita;
    let value = p.value.map(|v| v.clamp(0., 1.));
    let animated = value.is_none() || p.presentation == ProgressStyle::Spinner;
    if animated && p.enabled {
        window.request_animation_frame();
    }
    let indicator = match p.presentation {
        ProgressStyle::Bar => {
            let at = phase(b.time, look.indeterminate_seconds);
            match look.progress_rail {
                Some(thickness) => fluent_bar(&look, thickness, value, at).into_any_element(),
                None if adwaita => range::progress_bar(&look, value, at).into_any_element(),
                None => bar(&look, look.progress_thickness)
                    .rounded_full()
                    .bg(look.track)
                    .child(bar_fill(&look, value, at))
                    .into_any_element(),
            }
        }
        ProgressStyle::Spinner => {
            // WinUI's ProgressRing is the accent arc alone; libadwaita's spinner is grey.
            let color = if look.spinner_track { look.secondary_text } else { look.accent };
            range::spinner(&look, phase(b.time, look.spinner_seconds), color)
        }
        ProgressStyle::Circular => {
            let turn = phase(b.time, look.spinner_seconds);
            let circle = range::circular(&look, value, turn, look.spinner_track && adwaita);
            if look.spinner_track && !adwaita {
                let track = arc(look.spinner_size, 0., 2. * PI, look.track, look.spinner_stroke);
                div().relative().child(div().absolute().child(track)).child(circle).into_any_element()
            } else {
                circle.into_any_element()
            }
        }
    };
    let name = p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default();
    let mut element = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::ProgressIndicator)
        .aria_label(name)
        .flex()
        .items_center()
        .child(indicator);
    if let (Some(v), false) = (value, p.presentation == ProgressStyle::Spinner) {
        element =
            element.aria_numeric_value(f64::from(v) * 100.).aria_min_numeric_value(0.).aria_max_numeric_value(100.);
    }
    if !p.enabled {
        element = element.opacity(look.disabled_opacity);
    }
    with_style(element, &p.style).into_any_element()
}

/// The box of a progress bar `thickness` high.
fn bar(look: &FormLook, thickness: Pixels) -> gpui::Div {
    div().relative().overflow_hidden().h(thickness).min_w(look.slider_min_length)
}

/// The part of a [`bar`] that is done, or the segment `at` of the way through its pass.
fn bar_fill(look: &FormLook, value: Option<f32>, at: f32) -> gpui::Div {
    let fill = div().absolute().top_0().bottom_0().rounded_full().bg(look.accent);
    match value {
        Some(v) => fill.left_0().w(relative(v)),
        None => {
            let segment = look.indeterminate_segment;
            fill.left(relative(at * (1. + segment) - segment)).w(relative(segment))
        }
    }
}

/// WinUI's progress bar: a thin rail centred under a thicker bar; an indeterminate bar runs with no
/// rail.
fn fluent_bar(look: &FormLook, (rail, thick): (Pixels, Pixels), value: Option<f32>, at: f32) -> gpui::Div {
    bar(look, thick)
        .when(value.is_some(), |d| {
            d.child(div().absolute().left_0().right_0().top((thick - rail) / 2.).h(rail).bg(look.track))
        })
        .child(bar_fill(look, value, at))
}

pub(crate) fn label(b: &Build, id: NodeId, p: &LabelProps) -> gpui::AnyElement {
    let look = FormLook::of(&b.theme());
    let (size, weight, line_height) = look.type_of(p.text_style);
    let color = match p.tone {
        LabelTone::Primary => look.text,
        LabelTone::Secondary => look.secondary_text,
        LabelTone::Danger => look.danger,
    };
    let color = p.style.text.color.unwrap_or(color);
    if let Some(rich) = &p.rich {
        let theme = b.theme();
        let leading = line_height.as_f32() / size.as_f32();
        let base = crate::rich::Base {
            theme: &theme,
            size: p.style.text.font_size.map_or(size, |s| s.to_pixels(px(crate::render::REM))),
            leading,
            weight: weight.0,
            color,
            ink: None,
        };
        b.rich_runs(id, rich, &base, None);
        let on_link = rich.has_links().then(|| b.link_handler(id, p.opens_links));
        let mut text =
            div().font_weight(weight).child(crate::rich::element(ElementId::Integer(id.0), rich, &base, on_link));
        if !p.enabled {
            text = text.opacity(look.disabled_opacity);
        }
        return with_style(text, &p.style).into_any_element();
    }
    let (title, ink) = b.tile_label(p.text.clone(), color);
    b.text_run(id, &p.text, crate::render::Run { size: size.as_f32(), weight: weight.0 }, Some(ink), None);
    let mut text =
        div().text_size(size).natural_line_height(line_height).font_weight(weight).text_color(color).child(title);
    match (p.wraps, p.max_lines) {
        (false, _) => text = text.truncate(),
        (true, Some(lines)) => text = clamped_label(text, lines),
        (true, None) => {}
    }
    if !p.enabled {
        text = text.opacity(look.disabled_opacity);
    }
    with_style(text, &p.style).into_any_element()
}

fn clamped_label(text: gpui::Div, lines: u16) -> gpui::Div {
    if lines == 1 { text.truncate() } else { text.line_clamp(usize::from(lines)).text_ellipsis() }
}

#[test]
fn clamped_label_marks_the_last_visible_line() {
    let mut label = clamped_label(div(), 2);
    assert_eq!(label.text_style().line_clamp, Some(2));
    assert!(matches!(label.text_style().text_overflow, Some(gpui::TextOverflow::Truncate(_))));
}

pub(crate) fn link(b: &Build, id: NodeId, p: &LinkProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, _) = b.ctl(id, p.enabled, window, cx, || ());
    let look = ctl.look;
    let mut text = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::Link)
        .aria_label(p.title.clone())
        .map(|d| ctl.noted(d))
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .text_color(look.accent_text)
        .whitespace_nowrap()
        // libadwaita underlines a link at rest; WinUI's HyperlinkButton is never underlined.
        .when(look.preset == nd_theme::Preset::Adwaita, |d| d.underline().text_decoration_color(look.accent_text))
        .child(p.title.clone());
    if let Some(url) = &p.url {
        text = text.aria_value(url.clone());
    }
    // HyperlinkButton's padding (11,5,11,6).
    if look.link_button {
        text = text.px(look.padding_x).pt(px(5.)).pb(px(6.)).rounded(look.radius);
    }
    if !p.enabled {
        return with_style(text.opacity(look.disabled_opacity), &p.style).into_any_element();
    }
    let (sink, url, external) = (ctl.sink.clone(), p.url.clone(), p.open_external);
    text = pressable(text, &ctl).cursor(CursorStyle::PointingHand);
    if look.link_button {
        // HyperlinkButton: SubtleFillColorSecondary and AccentTextFillColorSecondary under the
        // pointer (the accent's Dark3 in light, the rest colour Light3 in dark), Tertiary
        // and AccentTextFillColorTertiary (the accent fill's shade) while pressed.
        let hover = if b.theme().is_dark() { look.accent_text } else { b.theme().accent_container.fg };
        let pressed = look.accent;
        text = text
            .hover(move |s| s.bg(look.subtle_hover).text_color(hover))
            .active(move |s| s.bg(look.subtle_active).text_color(pressed));
    } else if look.preset != nd_theme::Preset::Adwaita {
        text = text.hover(move |s| s.underline().text_decoration_color(look.accent_text));
    }
    text = text.on_click(move |event, window, cx| {
        if !matches!(event, gpui::ClickEvent::Keyboard(_)) {
            sink.take_focus(window, cx);
        }
        sink.send(LinkActivated { url: url.clone() }, cx);
        if external && let Some(url) = &url {
            cx.open_url(url);
        }
    });
    let link = div().flex_none().child(ring(look, ctl.ring(), look.radius, with_style(text, &p.style)));
    link.into_any_element()
}
