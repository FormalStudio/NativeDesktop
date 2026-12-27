//! Drawn `select`: a pop-up button with a menu for `Automatic`/`PopUp`, a toggle group for
//! `Segmented`, radio buttons for `Radio`. Every pick reports [`SelectChanged`]; the selected
//! option shown is the prop's.

use nd_adwaita::check;
use nd_adwaita::selection::{track, underline};
use nd_adwaita::{Pointer, group};
use nd_components::Mapping;
use nd_components::forms::*;
use nd_core::NodeId;
use nd_gpui::gpui::{
    self, App, ElementId, InteractiveElement, IntoElement, KeyDownEvent, MouseDownEvent, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use nd_theme::color::with_alpha;

use nd_gpui::gpui::prelude::FluentBuilder as _;

use super::glyph::{Glyph, glyph};
use super::text::{menu_item, popover};
use super::toggle::{check_label_gap, elevation_edge, focus_visual, pressable, ring, words};
use super::{Ctl, FormLook, Sink, with_style};
use crate::render::Build;

/// The pop-up's menu while open.
#[derive(Default)]
pub(crate) struct Menu {
    open: bool,
    highlight: Option<usize>,
    /// Return or Space picked from the open menu; GPUI still reports the key as a click on
    /// the button, which must not open the menu again.
    picked_by_key: bool,
}

pub(crate) fn select(b: &Build, id: NodeId, p: &SelectProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    match p.mapping {
        Mapping::Automatic | Mapping::PopUp => popup(b, id, p, window, cx),
        Mapping::Segmented => segmented(b, id, p, window, cx),
        Mapping::Radio => radio(b, id, p, window, cx),
    }
}

/// Arrow keys step the selection, wrapping at the ends.
fn arrows(sink: Sink, selected: usize, count: usize) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
        sink.keyboard();
        window.refresh();
        let step = match event.keystroke.key.as_str() {
            "left" | "up" => count - 1,
            "right" | "down" => 1,
            _ => return,
        };
        if count == 0 || event.keystroke.modifiers.modified() {
            return;
        }
        sink.send(SelectChanged { index: (selected.min(count - 1) + step) % count }, cx);
        cx.stop_propagation();
    }
}

/// Focusable, and walked with the arrow keys.
fn walked(element: gpui::Stateful<gpui::Div>, ctl: &Ctl, p: &SelectProps) -> gpui::Stateful<gpui::Div> {
    pressable(element, ctl).on_key_down(arrows(ctl.sink.clone(), p.selected, p.options.len()))
}

fn name(p: &SelectProps) -> gpui::SharedString {
    p.label.clone().or_else(|| p.tooltip.clone()).unwrap_or_default()
}

/// The select's button, whose press its elevation edge shows.
const SELECT_GROUP: &str = "nd-select";

fn popup(b: &Build, id: NodeId, p: &SelectProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, menu) = b.ctl(id, p.enabled, window, cx, Menu::default);
    let look = ctl.look;
    if !ctl.focused {
        menu.borrow_mut().open = false;
    }
    let open = menu.borrow().open && p.enabled;
    let title = p.options.get(p.selected).cloned().unwrap_or_default();
    let mut button = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::ComboBox)
        .aria_label(name(p))
        .aria_value(title.clone())
        .aria_expanded(open)
        .flex()
        .flex_row()
        .items_center()
        .gap(look.gap)
        .h(look.control_height)
        .px(look.padding_x)
        .rounded(look.radius)
        .bg(look.fill)
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .text_color(look.text)
        .whitespace_nowrap()
        .child(div().flex_1().child(title))
        .child(glyph(Glyph::ChevronDown, look.chevron_size, look.chevron_color, look.glyph_stroke));
    button = match elevation_edge(look, look.radius) {
        // ComboBoxBorderBrushPressed is ControlStrokeColorDefault alone. The edge's press state
        // needs the hitbox GPUI gives only with a hover style.
        Some(edge) => button
            .relative()
            .group(SELECT_GROUP)
            .border_1()
            .border_color(look.border)
            .child(
                edge.id("edge")
                    .group_hover(SELECT_GROUP, |s| s)
                    .group_active(SELECT_GROUP, |s| s.border_color(gpui::transparent_black())),
            )
            .when(ctl.ring(), |b| b.child(focus_visual(look, look.radius))),
        None => button.border_2().border_color(if ctl.ring() { look.focus_ring } else { gpui::transparent_black() }),
    };
    if !p.enabled {
        return with_style(button.opacity(look.disabled_opacity), &p.style).into_any_element();
    }
    let count = p.options.len();
    let pick = {
        let (menu, sink) = (menu.clone(), ctl.sink.clone());
        std::rc::Rc::new(move |index: usize, window: &mut Window, cx: &mut App| {
            *menu.borrow_mut() = Menu::default();
            sink.send(SelectChanged { index }, cx);
            window.refresh();
        })
    };
    let keys = {
        let (menu, pick, selected) = (menu.clone(), pick.clone(), p.selected);
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let mut m = menu.borrow_mut();
            let key = event.keystroke.key.as_str();
            if !m.open {
                if key == "down" && count > 0 {
                    *m = Menu { open: true, highlight: Some(selected.min(count - 1)), picked_by_key: false };
                    cx.stop_propagation();
                }
                return;
            }
            match key {
                "up" | "down" if count > 0 => {
                    let at = m.highlight.unwrap_or(selected).min(count - 1);
                    m.highlight = Some(if key == "up" { at.saturating_sub(1) } else { (at + 1).min(count - 1) });
                }
                "enter" | "space" => {
                    let index = m.highlight.unwrap_or(selected);
                    drop(m);
                    window.prevent_default();
                    cx.stop_propagation();
                    pick(index, window, cx);
                    menu.borrow_mut().picked_by_key = true;
                    return;
                }
                "escape" => *m = Menu::default(),
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
        }
    };
    let toggle = {
        let (menu, sink, selected) = (menu.clone(), ctl.sink.clone(), p.selected);
        move |event: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            if !matches!(event, gpui::ClickEvent::Keyboard(_)) {
                sink.take_focus(window, cx);
            }
            let mut m = menu.borrow_mut();
            if std::mem::take(&mut m.picked_by_key) && matches!(event, gpui::ClickEvent::Keyboard(_)) {
                return;
            }
            *m = if m.open {
                Menu::default()
            } else {
                Menu { open: true, highlight: Some(selected), picked_by_key: false }
            };
            drop(m);
            window.refresh();
        }
    };
    button = pressable(button, &ctl)
        .hover(move |s| s.bg(look.fill_hover))
        .active(move |s| s.bg(look.fill_active))
        .on_key_down(keys)
        .on_click(toggle);
    let mut root = div().flex().flex_col().child(with_style(button, &p.style));
    if open {
        let look = b.popover_look();
        let highlight = menu.borrow().highlight;
        let close = {
            let menu = menu.clone();
            move |_: &MouseDownEvent, window: &mut Window, _: &mut App| {
                *menu.borrow_mut() = Menu::default();
                window.refresh();
            }
        };
        let items = p.options.iter().enumerate().map(|(index, option)| {
            let pick = pick.clone();
            menu_item(look, index, option.clone(), highlight == Some(index), index == p.selected)
                .on_click(move |_, window, cx| pick(index, window, cx))
        });
        // Over the button with the current item on it (WinUI), or below it.
        let (lift, width) = if look.menu_over {
            let row = look.menu_row_height + look.item_gap;
            let lift = look.control_height + px(4.) + px(1.) + look.popover_pad.1 + row * p.selected as f32;
            (lift, ctl.bounds.borrow().get(&id).map(|r| px(r.size.width)))
        } else {
            (px(0.), None)
        };
        root = root.child(popover(b, id, window, look, close, items, lift, width));
        // Return picks from it while the focus stays on the button.
        root = root.child(crate::held_keys::takes_return(id, 0));
    }
    root.into_any_element()
}

/// A segment's face: its icon where it has one nd can draw, else its title.
fn face(p: &SelectProps, index: usize, color: gpui::Hsla) -> gpui::AnyElement {
    match p.icons.get(index).copied().flatten().filter(|i| i.shape().is_some()) {
        Some(icon) => glyph(Glyph::of(icon), px(16.), color, px(1.5)),
        None => p.options[index].clone().into_any_element(),
    }
}

/// An icon segment shows its title on hover.
fn titled<E: StatefulInteractiveElement + ParentElement>(
    segment: E,
    p: &SelectProps,
    index: usize,
    theme: &nd_theme::Theme,
) -> E {
    if p.icons.get(index).copied().flatten().is_none() {
        return segment;
    }
    crate::overlay::hover_tip(segment, theme, p.options[index].clone())
}

/// One item of WinUI's SelectorBar: transparent, padded 12,10,12,7 inside a 2 px focus ring's
/// room, the selected one marked by a 16x3 accent pill along its bottom edge. Also the view
/// switcher's tabs under the Fluent preset.
pub(crate) fn selector_item(
    id: ElementId,
    face: impl IntoElement,
    enabled: bool,
    look: &FormLook,
) -> gpui::Stateful<gpui::Div> {
    let mut item = div()
        .id(id)
        .relative()
        .pl(px(12.))
        .pr(px(12.))
        .pt(px(10.))
        .pb(px(7.))
        .rounded(look.radius)
        .border_2()
        .border_color(gpui::transparent_black())
        .whitespace_nowrap()
        .child(face);
    if enabled {
        let (hover, pressed) = (look.secondary_text, with_alpha(look.secondary_text, look.secondary_text.a * 0.75));
        item = item.cursor(look.cursor).hover(move |s| s.text_color(hover)).active(move |s| s.text_color(pressed));
    }
    item
}

/// WinUI's SelectorBar: [`selector_item`]s on 8 px spacing.
fn selector_bar(id: NodeId, p: &SelectProps, ctl: Ctl, b: &Build) -> gpui::AnyElement {
    let look = ctl.look;
    let mut bar =
        track((p.selected < p.options.len()).then_some(p.selected), underline(look.accent, px(2.)), b.selection_time())
            .id(ElementId::Integer(id.0))
            .role(gpui::Role::RadioGroup)
            .aria_label(name(p))
            .flex()
            .flex_row()
            .gap(px(8.))
            .py(px(4.))
            .text_size(look.text_size)
            .natural_line_height(look.line_height)
            .text_color(look.text);
    for (index, option) in p.options.iter().enumerate() {
        let selected = index == p.selected;
        let mut item = selector_item(ElementId::Integer(index as u64), face(p, index, look.text), p.enabled, &look)
            .role(gpui::Role::RadioButton)
            .aria_label(option.clone())
            .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
            .when(ctl.ring() && selected, |i| i.border_color(look.focus_ring));
        item = titled(item, p, index, &b.theme());
        if p.enabled {
            let sink = ctl.sink.clone();
            item = item.on_click(move |_, window, cx| {
                sink.take_focus(window, cx);
                sink.send(SelectChanged { index }, cx);
            });
        }
        bar = bar.child(item);
    }
    let bar = if p.enabled { walked(bar, &ctl, p) } else { bar.opacity(look.disabled_opacity) };
    with_style(bar, &p.style).into_any_element()
}

fn segmented(b: &Build, id: NodeId, p: &SelectProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, _) = b.ctl(id, p.enabled, window, cx, || ());
    let look = ctl.look;
    if look.preset == nd_theme::Preset::Fluent {
        return selector_bar(id, p, ctl, b);
    }
    // AdwToggleGroup nests its toggles inside its own 9 px corners; elsewhere the group grows
    // around the control radius.
    let adwaita = look.preset == nd_theme::Preset::Adwaita;
    let (inset, edge) = (group::inset(&look), look.grid.snap(px(2.)));
    let raised = if adwaita {
        group::active(&look)
    } else {
        div().rounded(look.radius).bg(look.raised).shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.12),
            offset: gpui::point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: false,
        }])
    };
    let index = if adwaita { p.selected.saturating_mul(2) } else { p.selected };
    let bar = track((p.selected < p.options.len()).then_some(index), raised, b.selection_time());
    let mut group = group::track(&look, bar)
        .when(!adwaita, |g| g.rounded(look.radius + inset))
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::RadioGroup)
        .aria_label(name(p))
        .p(inset - edge)
        .border(edge)
        .border_color(if ctl.ring() { look.focus_ring } else { gpui::transparent_black() });
    for (index, option) in p.options.iter().enumerate() {
        let selected = index == p.selected;
        let mut segment = div()
            .id(ElementId::Integer(index as u64))
            .role(gpui::Role::RadioButton)
            .aria_label(option.clone())
            .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
            .child(face(p, index, look.text));
        segment = titled(segment, p, index, &b.theme());
        segment = if adwaita {
            group::toggle(&look, segment)
        } else {
            segment
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .px(look.padding_x)
                .rounded(look.radius)
                .whitespace_nowrap()
        };
        if p.enabled {
            let sink = ctl.sink.clone();
            let (hover, pressed) = group::toggle_fills(&look);
            let hover = if adwaita { hover } else { look.fill_hover };
            if adwaita && !selected {
                segment = segment.active(move |s| s.bg(pressed));
            }
            segment = segment.cursor(look.cursor).when_hover_bg(!selected, hover).on_click(move |_, window, cx| {
                sink.take_focus(window, cx);
                sink.send(SelectChanged { index }, cx);
            });
        }
        // A hairline between two unchecked toggles, 6 px short of the group's edges.
        if adwaita && index > 0 {
            group = group.child(group::divider(&look, !selected && index - 1 != p.selected));
        }
        group = group.child(segment);
    }
    let group = if p.enabled { walked(group, &ctl, p) } else { group.opacity(look.disabled_opacity) };
    with_style(group, &p.style).into_any_element()
}

fn radio(b: &Build, id: NodeId, p: &SelectProps, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let (ctl, _) = b.ctl(id, p.enabled, window, cx, || ());
    let (look, opacity) = if p.enabled { (ctl.look, 1.) } else { ctl.look.faint(b.backdrop()) };
    let mut group = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::RadioGroup)
        .aria_label(name(p))
        .flex()
        .gap(if p.horizontal { look.radio_spacing.1 } else { look.radio_spacing.0 })
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .text_color(look.text);
    group = if p.horizontal { group.flex_row().flex_wrap() } else { group.flex_col() };
    // RadioButtonCheckGlyphFillDisabled is TextOnAccentFillColorPrimary, not its disabled shade.
    let ink = if p.enabled { look.on_accent } else { FormLook::of(&b.theme()).on_accent };
    for (index, option) in p.options.iter().enumerate() {
        let selected = index == p.selected;
        let hover_group = format!("nd-radio-{index}");
        let pointer = if p.enabled { Pointer::over(hover_group.clone()) } else { Pointer::REST };
        let dot = match look.radio_mark {
            Some(sizes) => fluent_radio(&look, selected, sizes, ink, &pointer),
            None if selected => look.ticked(check::radio(&look, true, &pointer)),
            None => check::radio(&look, false, &pointer),
        };
        let mut item = div()
            .id(ElementId::Integer(index as u64))
            .group(hover_group)
            .role(gpui::Role::RadioButton)
            .aria_label(option.clone())
            .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
            .flex()
            .flex_row()
            .items_center()
            .min_h(look.toggle_row)
            .gap(check_label_gap(&look))
            .child(ring(look, selected && ctl.ring(), look.check_size / 2., dot))
            .child(words(&look, option.clone(), p.enabled, opacity));
        if p.enabled {
            let sink = ctl.sink.clone();
            item = item.cursor(look.cursor).on_click(move |_, window, cx| {
                sink.take_focus(window, cx);
                sink.send(SelectChanged { index }, cx);
            });
        }
        group = group.child(item);
    }
    let group = if p.enabled { walked(group, &ctl, p) } else { group.opacity(opacity) };
    with_style(group, &p.style).into_any_element()
}

/// WinUI's radio button, its mark `sizes` across at rest, hovered and pressed. The mark grows under
/// the pointer and shrinks while pressed; an unselected button shows only its fill under the
/// pointer, and the pressed mark on the pressed fill inside a fainter ring while pressed.
fn fluent_radio(
    look: &FormLook,
    selected: bool,
    [rest, hover, pressed]: [Pixels; 3],
    ink: gpui::Hsla,
    pointer: &Pointer,
) -> gpui::Stateful<gpui::Div> {
    let [fill, fill_hover, fill_active] =
        if selected { [look.accent, look.accent_hover, look.accent_active] } else { look.check_fill };
    // An unselected button's mark is there at no size, for the press to grow.
    let mark = div().id("mark").size(if selected { rest } else { px(0.) }).rounded_full().bg(ink);
    let mark = pointer.style(mark, move |s| if selected { s.size(hover) } else { s }, move |s| s.size(pressed));
    let ring = look.check_stroke_active.unwrap_or(look.check_stroke);
    let dot = div()
        .id("dot")
        .size(look.check_size)
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border(look.check_stroke_width)
        .border_color(if selected { look.accent } else { look.check_stroke })
        .bg(fill)
        .child(mark);
    pointer.style(
        dot,
        move |s| s.bg(fill_hover),
        move |s| if selected { s.bg(fill_active) } else { s.bg(fill_active).border_color(ring) },
    )
}

/// A hover fill only where `on`, for segments other than the selected one.
trait WhenHoverBg: StatefulInteractiveElement + Sized {
    fn when_hover_bg(self, on: bool, color: gpui::Hsla) -> Self {
        if on { self.hover(move |s| s.bg(color)) } else { self }
    }
}

impl<T: StatefulInteractiveElement> WhenHoverBg for T {}
