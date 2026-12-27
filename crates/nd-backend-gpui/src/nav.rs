//! The drawn command palette, source tree, toasts and banner: what the GPUI backends show for
//! the widgets AppKit maps to its own classes, in the Linux look (libadwaita metrics, the
//! matugen-ready palette). Behaviour is the shared model's ([`PaletteModel`], [`ToastQueue`],
//! [`SourceIndex`]); this module draws it and turns input into it.
//!
//! The view builders are pure: a model snapshot, a [`Theme`] and optional input handlers in, an
//! element out. The backend wires the handlers; goldens render the builders as they are.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use std::f32::consts::PI;

use crate::forms::glyph::{Glyph, glyph, turned_glyph};
use crate::render::{DropMark, MarkDrawn, Rest, Shown};
use crate::tree_motion::{RISE, Timing, drawer_rows, reveal};
pub use crate::tree_motion::{TreeFrame, TreeMotion};
use nd_adwaita::Pointer;
use nd_adwaita::button::{Button, filled};
use nd_adwaita::notice::{self, Osd};
use nd_components::{
    BANNER, BannerProps, CaretMove, CommandPaletteProps, DecodeRequest, FieldSelection, ImageFit, PALETTE, PaletteKey,
    PaletteModel, SourceIndex, SourceTreeProps, TOAST, Toast, ToastOverlayProps, ToastQueue,
};
use nd_core::paste::Held;
use nd_core::{NodeId, WindowId};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, Animation, AnimationExt, AnyElement, BoxShadow, ElementId, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, Keystroke, MouseButton, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled,
    anchored, deferred, div, point, px, relative,
};
use nd_theme::color::with_alpha;
use nd_theme::{Metrics, Palette, Preset, Scheme, Theme};

/// The baked theme for `scheme`, for rendering the builders outside an app. In an app they get
/// the window's resolved theme.
pub fn theme_for(scheme: Scheme) -> Theme {
    let preset = Preset::forced().unwrap_or(if cfg!(target_os = "windows") { Preset::Fluent } else { Preset::Adwaita });
    Theme::derive(preset, scheme, Palette::baked_for(preset, scheme), Metrics::preset(preset), 1.)
}

/// One colour a drawn widget paints at rest, for the backend's paint record (the appearance
/// audit reads it): `under` are the widget's own fills beneath it, innermost last.
#[derive(Clone, Debug)]
pub struct Mark {
    pub label: String,
    pub color: Hsla,
    pub under: Vec<Hsla>,
    /// Text size and CSS weight; `None` for a fill.
    pub text: Option<(f32, f32)>,
}

/// Where a drawn dialog's buttons landed in the window, by button index, once laid out.
pub(crate) type ButtonBounds = Rc<RefCell<Vec<(usize, nd_core::Rect)>>>;

/// Where the builders leave their [`Mark`]s, and where a dialog's buttons landed.
#[derive(Default)]
pub struct Marks {
    marks: RefCell<Vec<Mark>>,
    buttons: ButtonBounds,
    field: Rc<Cell<Option<nd_core::Rect>>>,
}

impl Marks {
    pub(crate) fn fill(&self, label: &str, color: Hsla, under: &[Hsla]) {
        self.marks.borrow_mut().push(Mark { label: label.into(), color, under: under.to_vec(), text: None });
    }

    pub(crate) fn text(&self, label: &str, color: Hsla, under: &[Hsla], size: Pixels, weight: FontWeight) {
        let text = Some((size.as_f32(), weight.0));
        self.marks.borrow_mut().push(Mark { label: label.into(), color, under: under.to_vec(), text });
    }

    pub fn take(&self) -> Vec<Mark> {
        self.marks.take()
    }

    /// Records where a row's children land at prepaint; `order` is each child's button index.
    pub(crate) fn button_row(&self, row: gpui::Div, order: Vec<usize>) -> gpui::Div {
        let buttons = self.buttons.clone();
        row.on_children_prepainted(move |bounds, _, _| {
            *buttons.borrow_mut() = order
                .iter()
                .zip(bounds)
                .map(|(i, b)| {
                    let rect = nd_core::Rect::new(
                        b.origin.x.as_f32(),
                        b.origin.y.as_f32(),
                        b.size.width.as_f32(),
                        b.size.height.as_f32(),
                    );
                    (*i, rect)
                })
                .collect();
        })
    }

    pub(crate) fn button_bounds(&self) -> ButtonBounds {
        self.buttons.clone()
    }
}

/// How the drawn field measures its text and remembers how far it is scrolled.
pub struct FieldScroll<'a> {
    /// The width of a run of the field's text, in pixels.
    pub measure: &'a dyn Fn(&str) -> f32,
    pub offset: &'a Cell<f32>,
}

/// Measures a run of the palette field's text in the window's font at the field's size.
pub fn field_measure(window: &gpui::Window) -> impl Fn(&str) -> f32 + use<> {
    let font = window.text_style().font();
    let text_system = window.text_system().clone();
    move |text: &str| {
        let run = gpui::TextRun {
            len: text.len(),
            font: font.clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        text_system.shape_line(text.to_owned().into(), px(PALETTE.field_font_size), &[run], None).width.as_f32()
    }
}

/// Input the drawn palette turns into model calls.
#[derive(Clone, Debug, PartialEq)]
pub enum PaletteInput {
    Key(PaletteKey),
    Insert(String),
    /// The clipboard's text, once its owner has answered. `repeat` is the key held down.
    Paste {
        repeat: bool,
    },
    Backspace,
    Delete,
    /// A caret key; `true` extends the selection (Shift).
    Caret(CaretMove, bool),
    SelectAll,
    Click(usize),
    /// A click outside the card.
    Cancel,
}

pub type OnInput<I> = Rc<dyn Fn(I, &mut gpui::Window, &mut gpui::App)>;

/// A banner's button handler.
pub type OnAction = Rc<dyn Fn(&mut gpui::App)>;

/// What a keystroke means to the palette's field. `None` leaves it to the window.
pub fn palette_input(keystroke: &Keystroke) -> Option<PaletteInput> {
    let m = &keystroke.modifiers;
    let key = |k| Some(PaletteInput::Key(k));
    let mac = cfg!(target_os = "macos");
    // Word moves are Option on macOS and Ctrl elsewhere; Cmd-Left and Cmd-Right go to the ends.
    let word = if mac { m.alt } else { m.control };
    let caret = |to| Some(PaletteInput::Caret(to, m.shift));
    match keystroke.key.as_str() {
        "up" => key(PaletteKey::Up),
        "down" => key(PaletteKey::Down),
        "pageup" => key(PaletteKey::FirstRow),
        "pagedown" => key(PaletteKey::LastRow),
        "home" => caret(CaretMove::Home),
        "end" => caret(CaretMove::End),
        "left" if mac && m.platform => caret(CaretMove::Home),
        "right" if mac && m.platform => caret(CaretMove::End),
        "left" if word => caret(CaretMove::WordLeft),
        "right" if word => caret(CaretMove::WordRight),
        "left" => caret(CaretMove::Left),
        "right" => caret(CaretMove::Right),
        "a" if (if mac { m.platform } else { m.control }) && !m.alt && !m.shift => Some(PaletteInput::SelectAll),
        "tab" if m.shift => key(PaletteKey::BackTab),
        "tab" => key(PaletteKey::Tab),
        "enter" if m.platform || m.control => key(PaletteKey::SecondaryReturn),
        "enter" => key(PaletteKey::Return),
        "escape" => key(PaletteKey::Escape),
        "backspace" => Some(PaletteInput::Backspace),
        "delete" => Some(PaletteInput::Delete),
        _ if m.control || m.platform => None,
        // A keystroke synthesized from its key name carries no typed character: a one-character
        // key name is that character.
        key => keystroke
            .key_char
            .clone()
            .or_else(|| (key.chars().count() == 1).then(|| if m.shift { key.to_uppercase() } else { key.to_owned() }))
            .filter(|c| !c.is_empty())
            .map(PaletteInput::Insert),
    }
}

/// Whether `keystroke` pastes into the palette's field.
fn pastes(keystroke: &Keystroke) -> bool {
    let m = &keystroke.modifiers;
    let shortcut = if cfg!(target_os = "macos") { m.platform } else { m.control };
    shortcut && !m.alt && keystroke.key == "v"
}

/// The glyph an icon slot draws, or `None` so the slot is not laid out at all.
pub(crate) fn icon_glyph(icon: Option<nd_components::Icon>) -> Option<Glyph> {
    icon.filter(|i| i.shape().is_some()).map(Glyph::of)
}

fn selection_colors(theme: &Theme, secondary: bool) -> (Hsla, Hsla) {
    if secondary {
        (theme.text.secondary, theme.accent_container.fg.opacity(0.8))
    } else {
        (theme.text.primary, theme.accent_container.fg)
    }
}

fn selection_labels(
    coverage: Option<&nd_adwaita::selection::Coverage>,
    theme: &Theme,
) -> impl Fn(SharedString, bool) -> AnyElement {
    move |text, secondary| {
        let Some(coverage) = coverage else { return text.into_any_element() };
        let (plain, accent) = selection_colors(theme, secondary);
        coverage.text(text, plain, accent)
    }
}

fn selection_icon(
    coverage: Option<&nd_adwaita::selection::Coverage>,
    theme: &Theme,
    secondary: bool,
    color: Hsla,
    render: impl Fn(Hsla) -> AnyElement,
) -> AnyElement {
    let Some(coverage) = coverage else { return render(color) };
    let (plain, accent) = selection_colors(theme, secondary);
    coverage.element(plain, accent, render)
}

fn palette_card_width(window_width: f32) -> f32 {
    PALETTE.width.min(window_width - 2. * PALETTE.margin).max(0.)
}

/// Where the palette's field strip sits in a window of `width` by `height`: the card's top band,
/// across the card.
fn palette_field_rect(width: f32, height: f32) -> nd_core::Rect {
    let m = PALETTE;
    let card_w = palette_card_width(width);
    let top = (height * m.top_fraction).max(m.margin).round();
    nd_core::Rect::new(((width - card_w) / 2.).round(), top, card_w, 1. + m.field_top + m.field_font_size * 1.25)
}

/// A result is another control when another item comes to its place.
fn palette_row(index: usize, item: &str) -> ElementId {
    ElementId::Name(format!("nd-palette-row-{index}-{item}").into())
}

/// The presented palette over a window of `viewport`: the scrim, the card, the field and the
/// rows. Nothing when the model is not presented.
pub fn palette_overlay(
    model: &PaletteModel,
    placeholder: Option<&str>,
    paint: Paint<'_>,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<PaletteInput>>,
    scroll: Option<FieldScroll<'_>>,
) -> AnyElement {
    palette_at(model, placeholder, paint, viewport, focus, on_input, scroll, None)
}

#[allow(clippy::too_many_arguments)]
fn palette_at(
    model: &PaletteModel,
    placeholder: Option<&str>,
    paint: Paint<'_>,
    viewport: gpui::Size<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    on_input: Option<OnInput<PaletteInput>>,
    scroll: Option<FieldScroll<'_>>,
    time: Option<f64>,
) -> AnyElement {
    let Paint { theme, marks } = paint;
    if !model.is_presented() {
        return div().into_any_element();
    }
    let m = PALETTE;
    let (w, h) = (viewport.width.as_f32(), viewport.height.as_f32());
    let card_w = palette_card_width(w);
    let field_strip = palette_field_rect(w, h);
    let line = m.field_font_size * 1.25;
    let rows = model.rows();
    let scrim = theme.scrim;
    marks.fill("palette scrim", scrim, &[]);
    marks.fill("palette card", theme.surface.overlay, &[scrim]);
    let card_under = [scrim, theme.surface.overlay];
    let field_size = px(m.field_font_size);
    let regular = FontWeight::NORMAL;

    // The field's own width: the card less its border, the glyph's inset, glyph and gap, and
    // the trailing room.
    let field_w = (card_w - 2. - m.search_icon_inset - m.search_icon - m.search_icon_gap - m.field_trailing).max(0.);
    let mut field = div()
        .id("nd-palette-field")
        .flex()
        .flex_row()
        .items_center()
        .min_w_0()
        .flex_1()
        .h(px(line))
        .overflow_hidden()
        .text_size(px(m.field_font_size));
    let text = model.field_text();
    let selected = [scrim, theme.surface.overlay, theme.selection];
    if text.is_empty() {
        // Secondary, not tertiary: a placeholder is read text and needs 4.5:1.
        let placeholder = placeholder.unwrap_or("");
        marks.text(placeholder, theme.text.secondary, &card_under, field_size, regular);
        field = field
            .child(caret(theme, line))
            .child(div().whitespace_nowrap().text_color(theme.text.secondary).child(placeholder.to_owned()));
    } else {
        let typed = model.typed().len();
        // The selected bytes, and where the caret is drawn (none over a selection).
        let (from, to, at) = match model.selection() {
            FieldSelection::All => (0, text.len(), None),
            FieldSelection::Caret(at) => (at, at, Some(at)),
            FieldSelection::Range(from, to) => (from, to, None),
            FieldSelection::Completion => (typed, text.len(), None),
        };
        // Select-all shows the start, as Chrome and Arc do; otherwise the caret's end stays in
        // view, moving the text only as far as it has to.
        let offset = scroll.map_or(0., |scroll| {
            let follow = match model.selection() {
                FieldSelection::All => None,
                FieldSelection::Completion => Some(text.len()),
                _ => Some(model.caret()),
            };
            let room = (field_w - 2.).max(0.);
            let max = ((scroll.measure)(&text) - room).max(0.);
            let next = match follow {
                None => 0.,
                Some(at) => {
                    let x = (scroll.measure)(&text[..at]);
                    scroll.offset.get().max(x - room).min(x)
                }
            };
            let next = next.clamp(0., max);
            scroll.offset.set(next);
            next
        });
        let piece = |part: &str| div().whitespace_nowrap().text_color(theme.text.primary).child(part.to_owned());
        let mut run = div().flex().flex_row().flex_none().items_center().ml(px(-offset));
        if from > 0 {
            marks.text(&text[..from], theme.text.primary, &card_under, field_size, regular);
            run = run.child(piece(&text[..from]));
        }
        if at.is_some() {
            run = run.child(caret(theme, line));
        }
        if to > from {
            marks.fill("field selection", theme.selection, &card_under);
            marks.text(&text[from..to], theme.text.primary, &selected, field_size, regular);
            run = run.child(piece(&text[from..to]).bg(theme.selection));
        }
        if to < text.len() {
            marks.text(&text[to..], theme.text.primary, &card_under, field_size, regular);
            run = run.child(piece(&text[to..]));
        }
        field = field.child(run);
    }

    let fluent = theme.preset == Preset::Fluent;
    let selected = if fluent {
        with_alpha(theme.text.primary, if theme.is_dark() { 0.059 } else { 0.035 })
    } else {
        theme.accent_container.bg
    };
    let face = div()
        .relative()
        .rounded(theme.radius.md)
        .bg(selected)
        .children(fluent.then(|| crate::forms::text::selection_pill(theme.accent, px(16.))));
    let list = div()
        .id("nd-palette-results")
        .role(gpui::Role::ListBox)
        .aria_label("Results")
        .flex()
        .flex_col()
        .max_h(px(m.max_list_height))
        .overflow_y_scroll()
        .px(theme.spacing.sm)
        .py(px(m.list_gap));
    let coverage = (!fluent && time.is_some()).then(nd_adwaita::selection::Coverage::default);
    let mut results = if let Some(index) = model.highlight() {
        nd_adwaita::selection::track_at(index, face, time, coverage.clone(), move |items| items.get(index).copied())
    } else {
        div()
    }
    .flex()
    .flex_col()
    .flex_shrink_0();
    let label = selection_labels(coverage.as_ref(), theme);
    for (i, item) in rows.iter().enumerate() {
        let highlighted = model.highlight() == Some(i);
        // WinUI's list selection: SubtleFillColorSecondary under an accent pill, the text as is.
        let (bg, fg, secondary) = if highlighted && fluent {
            (Some(selected), theme.text.primary, theme.text.secondary)
        } else if highlighted {
            (Some(theme.accent_container.bg), theme.accent_container.fg, theme.accent_container.fg.opacity(0.8))
        } else {
            (None, theme.text.primary, theme.text.secondary)
        };
        let mut under = card_under.to_vec();
        if let Some(bg) = bg {
            marks.fill("palette row", bg, &under);
            under.push(bg);
        }
        let body = theme.type_scale.body;
        marks.text(&item.title, fg, &under, body, regular);
        for quiet in item.subtitle.iter().chain(item.hint.iter()) {
            marks.text(quiet, secondary, &under, body, regular);
        }
        let mut row =
            div()
                .id(palette_row(i, &item.id))
                .role(gpui::Role::ListBoxOption)
                .aria_label(item.accessible_label())
                .aria_selected(highlighted)
                .flex()
                .flex_row()
                .items_center()
                .h(px(m.row_height))
                .px(px(m.cell_inset))
                .gap(px(m.cell_gap))
                .rounded(theme.radius.md)
                .text_size(theme.type_scale.body)
                .text_color(fg)
                // A row without an icon (or whose icon draws nothing) has no slot at all.
                .children(icon_glyph(item.icon).map(|g| {
                    selection_icon(coverage.as_ref(), theme, false, fg, |ink| glyph(g, px(m.icon_side), ink, px(1.5)))
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(m.subtitle_gap))
                        .child(
                            div()
                                .flex_shrink_0()
                                .max_w(relative(m.title_share))
                                .truncate()
                                .child(label(item.title.clone(), false)),
                        )
                        .children(
                            item.subtitle
                                .clone()
                                .map(|s| div().min_w_0().truncate().text_color(secondary).child(label(s, true))),
                        ),
                )
                .children(item.hint.clone().map(|hint| {
                    div().flex_shrink_0().pl(px(m.hint_gap)).text_color(secondary).child(label(hint, true))
                }));
        if !highlighted {
            let hover = theme.hover(theme.surface.overlay);
            row = row.hover(move |s| s.bg(hover));
        }
        if let Some(on_input) = on_input.clone() {
            row = row.on_click(move |_, window, cx| on_input(PaletteInput::Click(i), window, cx));
        }
        results = results.child(row);
    }
    let list = list.child(results);

    let mut card = div()
        .id("nd-palette-card")
        .role(gpui::Role::Dialog)
        .aria_label(placeholder.unwrap_or("Command Palette").to_owned())
        .absolute()
        .left(px(field_strip.origin.x))
        .top(px(field_strip.origin.y))
        .w(px(card_w))
        .flex()
        .flex_col()
        .bg(theme.surface.overlay)
        .border_1()
        .border_color(theme.border.subtle)
        .rounded(px(m.radius))
        .shadow(vec![BoxShadow {
            color: theme.widget.shadow.opacity(m.shadow_opacity),
            offset: point(px(0.), px(0.)),
            blur_radius: px(m.shadow_radius),
            spread_radius: px(0.),
            inset: false,
        }])
        .occlude()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .pt(px(m.field_top))
                .pl(px(m.search_icon_inset))
                .pr(px(m.field_trailing))
                .gap(px(m.search_icon_gap))
                .cursor(gpui::CursorStyle::IBeam)
                .child(glyph(Glyph::Search, px(m.search_icon), theme.text.secondary, px(1.75)))
                .child(field.role(gpui::Role::SearchInput).aria_value(model.field_text()))
                .on_children_prepainted({
                    let field = marks.field.clone();
                    move |bounds, _, _| {
                        field.set(bounds.last().map(|b| {
                            nd_core::Rect::new(
                                b.origin.x.as_f32(),
                                b.origin.y.as_f32(),
                                b.size.width.as_f32(),
                                b.size.height.as_f32(),
                            )
                        }));
                    }
                }),
        );
    if !rows.is_empty() {
        marks.fill("palette separator", theme.separator, &card_under);
    }
    if rows.is_empty() {
        card = card.child(div().h(px(m.separator_gap + 1. + m.list_gap)));
    } else {
        let list = list.mt(px(m.list_gap));
        #[cfg(target_os = "linux")]
        let list = if theme.preset == Preset::Adwaita {
            crate::gestures::PopupList {
                dark: theme.is_dark(),
                reduce: theme.motion.normal.is_zero(),
                handle: None,
                content: Box::new(move |handle| list.track_scroll(handle).into_any_element()),
            }
            .into_any_element()
        } else {
            list.into_any_element()
        };
        card = card.child(div().mt(px(m.separator_gap)).h(px(1.)).bg(theme.separator)).child(list);
    }
    if let Some(focus) = focus {
        card = card.track_focus(focus);
    }
    if let Some(on_input) = on_input.clone() {
        card = card.on_key_down(move |event, window, cx| {
            if pastes(&event.keystroke) {
                cx.stop_propagation();
                on_input(PaletteInput::Paste { repeat: event.is_held }, window, cx);
            } else if let Some(input) = palette_input(&event.keystroke) {
                cx.stop_propagation();
                on_input(input, window, cx);
            }
        });
    }

    let mut scrim = div()
        .id("nd-palette-backdrop")
        .size_full()
        .w(viewport.width)
        .h(viewport.height)
        .bg(scrim)
        .occlude()
        .child(card);
    if let Some(on_input) = on_input {
        scrim = scrim.on_mouse_down(MouseButton::Left, move |_, window, cx| on_input(PaletteInput::Cancel, window, cx));
    }
    deferred(anchored().position(point(px(0.), px(0.))).child(crate::occlusion::Occluding::surface(scrim)))
        .with_priority(crate::overlay::PANEL_PRIORITY)
        .into_any_element()
}

fn caret(theme: &Theme, line: f32) -> gpui::Div {
    div().w(px(1.)).h(px(line * 0.8)).bg(theme.accent)
}

/// Input on a drawn source tree.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeInput {
    Select(SharedString),
    Activate(SharedString),
    /// The disclosure: `true` asks to expand.
    Toggle(SharedString, bool),
    Action(SharedString, SharedString),
    /// The pointer came onto a row (`true`) or left it.
    Hover(SharedString, bool),
    /// A press on a row that drags, with its title and where in the window it landed.
    Press(nd_ui::DragItem, SharedString, gpui::Point<Pixels>),
    /// A row's bounds in the window, as just laid out, by its id.
    Row(SharedString, gpui::Bounds<Pixels>),
    /// A row's action button's bounds in the window, as just laid out: row id, action id.
    ActionAt(SharedString, SharedString, gpui::Bounds<Pixels>),
    /// A right click on a row, and where in the window it landed.
    Menu(SharedString, gpui::Point<Pixels>),
    Middle(SharedString),
}

/// What a drawn nav view paints with: the theme, and where it records its marks.
#[derive(Clone, Copy)]
pub struct Paint<'a> {
    pub theme: &'a Theme,
    pub marks: &'a Marks,
}

/// The drawn source tree: section headers, rows indented by depth with a disclosure, the
/// badge and the trailing actions, and the empty state when there are no rows. With `motion`
/// a folder opens and closes as a drawer, the selection slides between rows and the hover
/// fades; without it every row is drawn at rest.
#[allow(clippy::too_many_arguments)]
pub fn source_tree_view(
    id: NodeId,
    props: &SourceTreeProps,
    hovered: Option<&SharedString>,
    motion: Option<&TreeFrame>,
    compact: bool,
    on_input: Option<OnInput<TreeInput>>,
    art: &HashMap<SharedString, Arc<gpui::RenderImage>>,
    editor: Option<AnyElement>,
    paint: Paint<'_>,
) -> gpui::Stateful<gpui::Div> {
    let mut editor = editor;
    let Paint { theme, marks } = paint;
    let (body, footnote) = (theme.type_scale.body, theme.type_scale.footnote);
    // WinUI's NavigationView: an icon per item, a subtle fill with an accent pill on the selected
    // one, and an icon-only rail when the pane is compact.
    let fluent = theme.preset == Preset::Fluent;
    let adwaita = theme.preset == Preset::Adwaita;
    let look = crate::forms::FormLook::of(theme);
    let subtle = look.subtle_hover;
    let (regular, semibold) = (FontWeight::NORMAL, FontWeight::SEMIBOLD);
    let gap = if fluent {
        px(4.)
    } else if adwaita {
        px(2.)
    } else {
        px(1.)
    };
    // NavigationViewItem: 36 px rows 4 px in from the pane's edge, 4 px apart.
    let pad = if fluent { px(4.) } else { theme.spacing.sm };
    let mut list = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::Tree)
        .flex()
        .flex_col()
        .w_full()
        // A list that fits its rows takes their height and has nothing to scroll.
        .when(!props.fit_rows, |l| l.h_full().overflow_y_scroll())
        .p(pad)
        .gap(gap)
        .text_size(theme.type_scale.body);
    if props.nodes.is_empty() {
        if let Some(empty) = &props.empty {
            marks.text(&empty.title, theme.text.secondary, &[], body, semibold);
            if let Some(description) = &empty.description {
                marks.text(description, theme.text.secondary, &[], footnote, regular);
            }
            list = list.justify_center().items_center().gap(theme.spacing.xs).child(
                div().text_color(theme.text.secondary).font_weight(FontWeight::SEMIBOLD).child(empty.title.clone()),
            );
            if let Some(description) = &empty.description {
                list = list.child(
                    div()
                        .text_size(theme.type_scale.footnote)
                        .text_color(theme.text.secondary)
                        .child(description.clone()),
                );
            }
        }
        return list;
    }
    let index = SourceIndex::new(&props.nodes);
    let actions: HashMap<&SharedString, _> = props.actions.iter().map(|a| (&a.id, a)).collect();
    let visibility = props.action_visibility;
    // A still frame (goldens, a tree drawn without motion) draws the spinner at its start.
    let spin = motion.map_or(0., |m| (m.now() / look.spinner_seconds).rem_euclid(1.) as f32 * 2. * PI);
    let indent = theme.spacing.lg.as_f32();
    // Rows report where they are laid out, which a drag over the list places its slot by and
    // the semantic tree places each row's part by.
    let report = |id: &SharedString| {
        let on_input = on_input.clone()?;
        let id = id.clone();
        Some(
            gpui::canvas(
                move |bounds, window, cx| on_input(TreeInput::Row(id.clone(), bounds), window, cx),
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    };
    // libadwaita's sidebar rows: 36 px at the button radius.
    let row_height = if fluent {
        px(FLUENT_ROW)
    } else if adwaita {
        px(36.)
    } else {
        theme.control.regular
    };
    let pitch = (row_height + gap).as_f32();
    let selected_fill = if fluent {
        if hovered.is_some() && props.selected.as_ref() == hovered { look.subtle_active } else { subtle }
    } else if adwaita {
        with_alpha(theme.text.primary, theme.text.primary.a * 0.1)
    } else {
        theme.accent_container.bg
    };
    if let Some(m) = motion {
        let timing = Timing { fast: theme.motion.fast.as_secs_f64(), normal: theme.motion.normal.as_secs_f64() };
        for (i, node) in props.nodes.iter().enumerate() {
            if index.expandable(&props.nodes, i) {
                m.toggle(&node.id, node.expanded, drawer_rows(&index, &props.nodes, i), timing);
            }
        }
    }
    // A closing drawer keeps its rows until it has shut.
    let visible = index.visible_with(&props.nodes, |i| {
        props.nodes[i].expanded || motion.is_some_and(|m| m.in_flight(&props.nodes[i].id))
    });
    let held = rows_under(&visible);
    if let Some(m) = motion
        && props.selected.as_ref().is_some_and(|s| visible.iter().any(|&(i, _)| props.nodes[i].id == *s))
    {
        // The selection is one pill under the rows, so it can slide from row to row. Its canvas
        // is an empty point at the content's corner: GPUI scrolls a list as far as its children
        // reach, and a canvas over the padding would leave a list that fits something to scroll.
        let (m, radius) = (m.clone(), theme.radius.md);
        list = list.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| m.paint_pill(bounds, selected_fill, radius, window),
            )
            .absolute()
            .top(pad)
            .left(pad)
            .size_0(),
        );
    }
    let coverage = motion.filter(|_| !fluent && !adwaita).map(|m| &m.coverage);
    let row_label = selection_labels(coverage, theme);
    let mut blocks = Blocks::new(motion, gap, pitch);
    let mut first = true;
    for (at, &(i, depth)) in visible.iter().enumerate() {
        let node = &props.nodes[i];
        blocks.close_to(depth);
        if node.section && compact {
            continue;
        }
        if node.section && fluent {
            // NavigationViewItemHeader: body text, semibold, secondary, on a row's height.
            marks.text(&node.title, theme.text.secondary, &[], body, semibold);
            blocks.push(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(FLUENT_ROW))
                    .px(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text.secondary)
                    .relative()
                    .child(node.title.clone())
                    .children(report(&node.id))
                    .into_any_element(),
            );
            continue;
        }
        if node.section && adwaita {
            // AdwSidebar's section header: `.heading` (bold, body size) in the text colour,
            // 12 px in from the pane and 12 px above and below, no top margin on the first.
            marks.text(&node.title, theme.text.primary, &[], body, FontWeight::BOLD);
            blocks.push(
                div()
                    .flex_shrink_0()
                    .pt(if first { px(0.) } else { px(12.) })
                    .pb(px(10.))
                    .px(px(12.) - theme.spacing.sm)
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text.primary)
                    .relative()
                    .child(node.title.clone())
                    .children(report(&node.id))
                    .into_any_element(),
            );
            first = false;
            continue;
        }
        first = false;
        if node.section {
            marks.text(&node.title, theme.text.secondary, &[], footnote, semibold);
            blocks.push(
                div()
                    .flex_shrink_0()
                    .pt(theme.spacing.md)
                    .pb(theme.spacing.sm)
                    .px(theme.spacing.sm)
                    .text_size(theme.type_scale.footnote)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text.secondary)
                    .relative()
                    .child(node.title.clone())
                    .children(report(&node.id))
                    .into_any_element(),
            );
            continue;
        }
        let selected = props.selected.as_ref() == Some(&node.id);
        let expandable = index.expandable(&props.nodes, i);
        // libadwaita's navigation sidebar selects with a tenth of the text colour and keeps the
        // text as it is (`.navigation-sidebar > row:selected`).
        let tinted = !fluent && !adwaita;
        let (fg, secondary) = if selected && tinted {
            (theme.accent_container.fg, theme.accent_container.fg.opacity(0.8))
        } else {
            (theme.text.primary, theme.text.secondary)
        };
        // Dim text on a selected libadwaita row darkens just enough to keep 4.5:1 on the tint.
        let secondary = if selected && adwaita {
            let under = nd_theme::color::over(selected_fill, theme.surface.sidebar);
            nd_theme::color::legible(secondary, &[under], 4.5)
        } else {
            secondary
        };
        let mut under = Vec::new();
        if selected {
            marks.fill("selected row", selected_fill, &[]);
            under.push(selected_fill);
        }
        let show_actions = visibility.shows(hovered == Some(&node.id), selected);
        let dim = if node.dims() { nd_components::SOURCE_DIMMED } else { 1. };
        if expandable {
            marks.text(if node.expanded { "\u{25be}" } else { "\u{25b8}" }, secondary, &under, body, regular);
        }
        marks.text(&node.title, fg.opacity(dim), &under, body, regular);
        for quiet in node.caption.iter().chain(node.badge.iter()) {
            marks.text(quiet, secondary, &under, footnote, regular);
        }
        for action in node.actions.iter().filter_map(|a| actions.get(a)).filter(|_| show_actions) {
            if let Some(label) = &action.label {
                let color = if action.destructive { theme.danger } else { secondary };
                marks.text(label, color, &under, footnote, regular);
            }
        }
        let key = node.id.clone();
        // libadwaita's rows start 8 px in and keep no room for a disclosure they do not have.
        let disclosure_width = if adwaita && !expandable { px(0.) } else { theme.spacing.lg };
        // How far the disclosure has turned towards open: with the drawer while it moves.
        let turn = match motion {
            Some(m) => m.turn(&node.id, node.expanded),
            None if node.expanded => 1.,
            None => 0.,
        };
        let mut disclosure =
            div()
                .id(ElementId::Name(format!("{}-disclosure", node.id).into()))
                .flex_shrink_0()
                .w(disclosure_width)
                .text_color(secondary)
                .children(expandable.then(|| {
                    selection_icon(coverage, theme, true, secondary, |ink| disclosure_triangle(turn, body, ink))
                }));
        if fluent {
            // WinUI puts the expand chevron at the row's trailing edge, and turns it over to open.
            let chevron = turned_glyph(Glyph::ChevronDown, Glyph::ChevronUp, turn * PI, px(12.), secondary, px(1.));
            disclosure = div()
                .id(ElementId::Name(format!("{}-disclosure", node.id).into()))
                .flex_shrink_0()
                .ml(theme.spacing.sm)
                .children(expandable.then_some(chevron));
        }
        if expandable && let Some(on_input) = on_input.clone() {
            let (key, expand) = (key.clone(), !node.expanded);
            disclosure = disclosure.on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_input(TreeInput::Toggle(key.clone(), expand), window, cx);
            });
        }
        // Segoe Fluent Icons where Windows ships it, the icon's paths elsewhere.
        let icon = node
            .icon
            .filter(|_| fluent)
            .and_then(|icon| icon_glyph(Some(icon)))
            .map(|g| div().flex_none().child(glyph(g, px(16.), fg, px(1.5))));
        // At the item's indentation: a child's pill sits in from its parent's.
        let accent =
            (fluent && selected).then_some((point(px(32. * depth as f32), (row_height - px(16.)) / 2.), theme.accent));
        let pill = accent.filter(|_| motion.is_none()).map(|(offset, color)| {
            div().absolute().left(offset.x).top(offset.y).w(px(3.)).h(px(16.)).rounded(px(1.5)).bg(color)
        });
        let mut row = div()
            .id(ElementId::Name(node.id.clone()))
            .role(gpui::Role::TreeItem)
            .aria_label(node.title.clone())
            .aria_selected(selected)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .min_h(row_height)
            .rounded(theme.radius.md)
            .text_color(fg)
            .children(pill);
        // A cover in the icon's place, at the sidebar's icon size with Music's corners.
        let cover = art.get(&node.id).map(|image| {
            let mut corners = div().rounded(px(nd_components::SOURCE_ART_RADIUS));
            let corners = corners.style().clone();
            div().flex_none().size(px(nd_components::SOURCE_ART)).child(crate::media::image::picture(
                image.clone(),
                ImageFit::Cover,
                &corners,
            ))
        });
        if compact {
            row = row.justify_center().child(match cover {
                Some(cover) => cover.into_any_element(),
                None => icon
                    .unwrap_or_else(|| {
                        div().child(glyph(Glyph::of(nd_components::Icon::FileText), px(16.), fg, px(1.5)))
                    })
                    .into_any_element(),
            });
        } else {
            // WinUI: the icon 12 px in, the label 16 px past it, children indented to the label.
            // libadwaita: 8 px in from either edge.
            let (lead, indent, trail, icon_gap) = if fluent {
                (px(12.), px(32.), px(14.), px(16.))
            } else if adwaita {
                (px(8.), px(indent), px(8.), theme.spacing.md)
            } else {
                (px(0.), px(indent), theme.spacing.sm, theme.spacing.md)
            };
            let (leading, trailing) = match fluent {
                true => (None, expandable.then_some(disclosure)),
                false => (Some(disclosure), None),
            };
            let buttons: Vec<AnyElement> = node
                .actions
                .iter()
                .filter_map(|action_id| {
                    let action = actions.get(action_id)?;
                    let color = if action.destructive { theme.danger } else { secondary };
                    let button = div()
                        .id(ElementId::Name(format!("{}-{}", node.id, action.id).into()))
                        .role(gpui::Role::Button)
                        .aria_label(action.accessible_label())
                        .flex_shrink_0()
                        .ml(theme.spacing.xs)
                        .rounded(theme.radius.sm)
                        .text_color(color)
                        .opacity(if show_actions { 1. } else { 0. });
                    // The icon as a flat button, as a libadwaita row's suffix; a label stands in
                    // for it only where the app gave one.
                    let mut button = match (&action.label, icon_glyph(Some(action.icon))) {
                        (None, Some(g)) => {
                            let hover = with_alpha(theme.text.primary, theme.text.primary.a * 0.1);
                            button
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(move |s| s.bg(hover))
                                .child(selection_icon(
                                    coverage.filter(|_| !action.destructive),
                                    theme,
                                    true,
                                    color,
                                    |ink| glyph(g, px(16.), ink, px(1.5)),
                                ))
                        }
                        (label, _) => button.px(theme.spacing.xs).text_size(theme.type_scale.footnote).child({
                            let text = label.clone().unwrap_or_else(|| action.accessible_label());
                            if action.destructive { text.into_any_element() } else { row_label(text, true) }
                        }),
                    };
                    if matches!(theme.preset, Preset::Adwaita | Preset::Fluent)
                        && let Some(text) = action.tooltip.clone()
                    {
                        button = crate::overlay::hover_tip(button, theme, text);
                    }
                    if let Some(on_input) = on_input.clone() {
                        let (key, action) = (key.clone(), action.id.clone());
                        button = button.relative().child(
                            gpui::canvas(
                                move |bounds, window, cx| {
                                    on_input(TreeInput::ActionAt(key.clone(), action.clone(), bounds), window, cx)
                                },
                                |_, (), _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        );
                    }
                    if show_actions && let Some(on_input) = on_input.clone() {
                        let (key, action) = (key.clone(), action.id.clone());
                        button = button.on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            on_input(TreeInput::Action(key.clone(), action.clone()), window, cx);
                        });
                    }
                    Some(button.into_any_element())
                })
                .collect();
            // A busy row's spinner stands where its actions sit while they are hidden, and gives
            // way to them under the pointer.
            let buttons: Vec<AnyElement> = if node.busy && !show_actions {
                let spinner = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::forms::glyph::arc(look.spinner_size, spin, 1.5 * PI, secondary, look.spinner_stroke));
                vec![
                    div()
                        .id(ElementId::Name(format!("{}-busy", node.id).into()))
                        .role(gpui::Role::ProgressIndicator)
                        .relative()
                        .flex()
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .min_w(px(24.))
                        .min_h(px(24.))
                        .children(buttons)
                        .child(spinner)
                        .into_any_element(),
                ]
            } else {
                buttons
            };
            let badge = node.badge.clone().map(|b| {
                div()
                    .flex_shrink_0()
                    .pl(theme.spacing.sm)
                    .text_size(theme.type_scale.footnote)
                    .text_color(secondary)
                    .child(row_label(b, true))
                    .into_any_element()
            });
            // The app's editor, a rename field, stands in the title's place.
            let title = match editor.take_if(|_| props.editing.as_ref() == Some(&node.id)) {
                Some(editor) => div().flex().items_center().min_w_0().child(editor),
                None => div().truncate().child(row_label(node.title.clone(), false)),
            };
            let caption = node.caption.clone().map(|c| {
                div().truncate().text_size(theme.type_scale.footnote).text_color(secondary).child(row_label(c, true))
            });
            let text = div().flex().flex_col().flex_1().min_w_0();
            // A meter spans the whole text column, so every meter in the list is one length
            // whatever its title, badge and actions: those share the title's line instead.
            let (text, badge, buttons) = match node.meter {
                Some(f) => {
                    // Nearly full reads as a warning, as in Finder and Files.
                    let fill = if f >= 0.9 { theme.danger } else { theme.accent };
                    let meter = div()
                        .id(ElementId::Name(format!("{}-meter", node.id).into()))
                        .role(gpui::Role::ProgressIndicator)
                        .mt(px(3.))
                        .h(px(4.))
                        .w_full()
                        .rounded_full()
                        .bg(with_alpha(secondary, secondary.a * 0.25))
                        .child(div().h_full().w(gpui::relative(f)).rounded_full().bg(fill));
                    let line = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .min_w_0()
                        .child(title.flex_1().min_w_0())
                        .children(badge)
                        .children(buttons);
                    (text.child(line).children(caption).child(meter), None, Vec::new())
                }
                None => (text.child(title).children(caption), badge, buttons),
            };
            if node.separator {
                let rule = with_alpha(theme.text.primary, theme.text.primary.a * SEPARATOR_RULE);
                let name = (!node.title.is_empty()).then(|| {
                    div().min_w_0().truncate().text_size(footnote).text_color(secondary).child(node.title.clone())
                });
                row = row
                    .min_h(px(SEPARATOR_ROW))
                    .pl(lead + indent * depth as f32)
                    .pr(trail)
                    .gap(theme.spacing.sm)
                    .children(name)
                    .child(div().flex_1().min_w(px(12.)).h(px(1.)).bg(rule));
            } else {
                row = row
                    .pl(lead + indent * depth as f32)
                    .pr(trail)
                    .children(leading)
                    .children(
                        match (cover, icon) {
                            (Some(cover), _) => {
                                let gap = if fluent { icon_gap } else { theme.spacing.md };
                                Some(cover.mr(gap).into_any_element())
                            }
                            (None, Some(icon)) => Some(icon.mr(icon_gap).into_any_element()),
                            // A symbolic icon in the text colour, 12 px before the title on libadwaita.
                            (None, None) => icon_glyph(node.icon).map(|g| {
                                let (gap, ink) =
                                    if adwaita { (theme.spacing.md, fg) } else { (theme.spacing.sm, secondary) };
                                div().flex_shrink_0().pr(gap).child(glyph(g, px(16.), ink, px(1.5))).into_any_element()
                            }),
                        }
                        .map(|icon| div().flex_shrink_0().opacity(dim).child(icon)),
                    )
                    .child(text.opacity(dim))
                    .children(badge)
                    .children(trailing)
                    .children(buttons);
            }
        }
        if expandable {
            row = row.aria_expanded(node.expanded);
        }
        // A caption over a meter stacks three lines past the one-line pitch: the row grows
        // to them with room above and below, as a two-line libadwaita row keeps.
        if !compact && node.caption.is_some() && node.meter.is_some() {
            row = row.py(theme.spacing.xs + px(2.));
        }
        let pointer = hovered == Some(&node.id);
        // Live, the selection is the pill under the rows and the hover wash fades in and out.
        let wash = |row: gpui::Stateful<gpui::Div>, hover: Hsla, on: bool| match motion {
            Some(m) => {
                let shown = m.hover(&node.id, on);
                if shown > 0. { row.bg(with_alpha(hover, hover.a * shown)) } else { row }
            }
            None => row.hover(move |s| s.bg(hover)),
        };
        if selected {
            if motion.is_none() {
                row = row.bg(selected_fill);
            }
            if adwaita {
                // 13% over the pill's 10%.
                let hover = match motion {
                    Some(_) => with_alpha(theme.text.primary, theme.text.primary.a * 0.033),
                    None => with_alpha(theme.text.primary, theme.text.primary.a * 0.13),
                };
                row = wash(row, hover, pointer);
            }
        } else if !node.separator {
            let hover = if fluent {
                subtle
            } else if adwaita {
                with_alpha(theme.text.primary, theme.text.primary.a * 0.07)
            } else {
                theme.hover(theme.surface.sidebar)
            };
            row = wash(row, hover, pointer);
        }
        if fluent {
            let pressed = if selected { gpui::transparent_black() } else { look.subtle_active };
            let ink = theme.text.secondary;
            row = row.active(move |s| s.bg(pressed).text_color(ink));
        }
        if let Some(on_input) = on_input.clone() {
            let selectable = node.selectable;
            let click_key = key.clone();
            let on_click = on_input.clone();
            row = row.on_click(move |event, window, cx| {
                if event.click_count() >= 2 {
                    on_click(TreeInput::Activate(click_key.clone()), window, cx);
                } else if selectable {
                    on_click(TreeInput::Select(click_key.clone()), window, cx);
                }
            });
            if let Some(item) = props.drag_item(i) {
                let (on_press, title) = (on_input.clone(), node.title.clone());
                row = row.on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    on_press(TreeInput::Press(item.clone(), title.clone(), event.position), window, cx);
                });
            }
            if props.row_menus {
                let (on_menu, menu_key) = (on_input.clone(), key.clone());
                row = row.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    on_menu(TreeInput::Menu(menu_key.clone(), event.position), window, cx);
                    cx.stop_propagation();
                });
            }
            let (on_middle, middle_key) = (on_input.clone(), key.clone());
            row = row.on_mouse_up(MouseButton::Middle, move |_, window, cx| {
                on_middle(TreeInput::Middle(middle_key.clone()), window, cx);
            });
            if visibility != nd_components::ActionVisibility::Always || motion.is_some() {
                row = row.on_hover(move |inside, window, cx| {
                    on_input(TreeInput::Hover(key.clone(), *inside), window, cx);
                });
            }
        }
        let place = motion.map(|m| {
            let (m, id) = (m.clone(), node.id.clone());
            let shown = blocks.shown();
            gpui::canvas(
                move |bounds, window, _| m.place(id.clone(), bounds, crate::render::drawn_mask(window), shown, accent),
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        });
        let row = row.children(report(&node.id)).children(place);
        blocks.push_row(row);
        if let Some(m) = motion
            && let Some(shown) = m.drawer(&node.id)
            && held[at] > 0
        {
            blocks.open(node.id.clone(), depth, shown, m.height(&node.id).unwrap_or(held[at] as f32 * pitch));
        }
    }
    list.children(blocks.finish())
}

/// For each visible row, how many rows follow it at a greater depth: what its drawer holds.
fn rows_under(visible: &[(usize, usize)]) -> Vec<usize> {
    let mut under = vec![0; visible.len()];
    let mut open: Vec<usize> = Vec::new();
    for (at, &(_, depth)) in visible.iter().enumerate() {
        while let Some(&top) = open.last().filter(|&&top| visible[top].1 >= depth) {
            under[top] = at - top - 1;
            open.pop();
        }
        open.push(at);
    }
    for top in open {
        under[top] = visible.len() - top - 1;
    }
    under
}

/// The rows of a source tree as they are built, the rows of each drawer in flight gathered
/// into a box that clips them at its edge.
struct Blocks<'a> {
    motion: Option<&'a TreeFrame>,
    gap: Pixels,
    pitch: f32,
    rows: Vec<AnyElement>,
    open: Vec<Drawer>,
}

struct Drawer {
    owner: SharedString,
    depth: usize,
    /// How far open, 0 to 1.
    shown: f32,
    /// Its height fully open.
    height: f32,
    rows: Vec<AnyElement>,
    count: usize,
}

impl<'a> Blocks<'a> {
    fn new(motion: Option<&'a TreeFrame>, gap: Pixels, pitch: f32) -> Self {
        Self { motion, gap, pitch, rows: Vec::new(), open: Vec::new() }
    }

    fn reduce(&self) -> bool {
        self.motion.is_some_and(TreeFrame::reduce)
    }

    /// How far the next row has faded in: rows fade in as their drawer's edge passes them, and
    /// only fade with reduce motion.
    fn shown(&self) -> f32 {
        let reduce = self.reduce();
        self.open
            .iter()
            .map(|d| {
                if reduce {
                    d.shown
                } else {
                    let top = self.gap.as_f32() + d.count as f32 * self.pitch;
                    reveal(d.height * d.shown, top, self.pitch)
                }
            })
            .fold(1., f32::min)
    }

    fn push(&mut self, element: AnyElement) {
        for d in &mut self.open {
            d.count += 1;
        }
        match self.open.last_mut() {
            Some(d) => d.rows.push(element),
            None => self.rows.push(element),
        }
    }

    /// A row, faded in and risen to where its drawer's edge has got.
    fn push_row(&mut self, row: gpui::Stateful<gpui::Div>) {
        let shown = self.shown();
        if shown >= 1. {
            return self.push(row.into_any_element());
        }
        let row = row.opacity(shown).into_any_element();
        let row =
            if self.reduce() { row } else { crate::gestures::offset(row, point(px(0.), px(-RISE * (1. - shown)))) };
        self.push(row);
    }

    fn open(&mut self, owner: SharedString, depth: usize, shown: f32, height: f32) {
        self.open.push(Drawer { owner, depth, shown, height, rows: Vec::new(), count: 0 });
    }

    /// Shuts every drawer a row at `depth` is not inside.
    fn close_to(&mut self, depth: usize) {
        while self.open.last().is_some_and(|d| d.depth >= depth) {
            self.close();
        }
    }

    fn close(&mut self) {
        let Some(d) = self.open.pop() else { return };
        let gap = self.gap;
        let measure = self.motion.map(|m| {
            let (m, owner) = (m.clone(), d.owner.clone());
            gpui::canvas(move |bounds, _, _| m.set_height(owner.clone(), bounds.size.height.as_f32()), |_, (), _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full()
        });
        // The list's gap before the drawer moves inside it, so a shut drawer takes no room.
        let inner =
            div().relative().flex_shrink_0().flex().flex_col().pt(gap).gap(gap).children(d.rows).children(measure);
        let mut drawer = div().flex_shrink_0().flex().flex_col().overflow_hidden().mt(-gap);
        if !self.reduce() {
            drawer = drawer.h(px(d.height * d.shown));
        }
        let drawer = drawer.child(inner).into_any_element();
        match self.open.last_mut() {
            Some(outer) => outer.rows.push(drawer),
            None => self.rows.push(drawer),
        }
    }

    fn finish(mut self) -> Vec<AnyElement> {
        while !self.open.is_empty() {
            self.close();
        }
        self.rows
    }
}

/// The disclosure triangle, pointing right when shut and turned `turn` of the way to pointing
/// down, sized to sit where the body font's small triangle did.
fn disclosure_triangle(turn: f32, size: Pixels, color: Hsla) -> AnyElement {
    let size = size.as_f32();
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let center = point(bounds.origin.x + px(size * TRIANGLE_X), bounds.center().y);
            let (sin, cos) = (turn * PI / 2.).sin_cos();
            let at = |x: f32, y: f32| {
                let (x, y) = (x * size, y * size);
                center + point(px(x * cos - y * sin), px(x * sin + y * cos))
            };
            let (w, h) = (TRIANGLE_W / 2., TRIANGLE_H / 2.);
            let mut path = gpui::PathBuilder::fill();
            path.move_to(at(-w, -h));
            path.line_to(at(w, 0.));
            path.line_to(at(-w, h));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w_full()
    .h(px(size))
    .into_any_element()
}

/// The small right-pointing triangle, in ems: its width, height and centre from the left.
const TRIANGLE_W: f32 = 0.42;
const TRIANGLE_H: f32 = 0.48;
const TRIANGLE_X: f32 = 0.3;

/// Window-wide pointer listeners for a press on a row of a tree whose rows drag: past
/// [`DRAG_START`] the press becomes an nd drag ([`nd_ui::DragSource`]), which follows the pointer
/// out of the list and the window and ends on the release.
fn row_drag_listener(drawn: &Rc<RefCell<Drawn>>, emit: &Emit, wake: &crate::backend::Wake) -> AnyElement {
    let (moved, released) = (drawn.clone(), drawn.clone());
    let (emit_move, emit_up) = (emit.clone(), emit.clone());
    let (wake_move, wake_up) = (wake.clone(), wake.clone());
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let (drawn, emit, wake) = (moved.clone(), emit_move.clone(), wake_move.clone());
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture {
                    return;
                }
                let Drawn::Tree(t) = &mut *drawn.borrow_mut() else { return };
                let Some(press) = t.press.as_mut() else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    if press.dragging {
                        emit.emit(drag_source(&press.item, nd_ui::GesturePhase::Ended, press.at, &event.modifiers));
                        wake(cx);
                    }
                    t.press = None;
                    t.drop = None;
                    window.refresh();
                    return;
                }
                press.at = event.position;
                let moved = press.at - press.start;
                if !press.dragging && moved.x.as_f32().hypot(moved.y.as_f32()) < DRAG_START {
                    return;
                }
                if !press.dragging {
                    press.dragging = true;
                    emit.emit(drag_source(&press.item, nd_ui::GesturePhase::Began, press.start, &event.modifiers));
                }
                emit.emit(drag_source(&press.item, nd_ui::GesturePhase::Changed, press.at, &event.modifiers));
                wake(cx);
                window.refresh();
            });
            let (drawn, emit, wake) = (released.clone(), emit_up.clone(), wake_up.clone());
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture || event.button != MouseButton::Left {
                    return;
                }
                let Drawn::Tree(t) = &mut *drawn.borrow_mut() else { return };
                let Some(press) = t.press.take() else { return };
                t.drop = None;
                if press.dragging {
                    emit.emit(drag_source(&press.item, nd_ui::GesturePhase::Ended, event.position, &event.modifiers));
                    wake(cx);
                    // The release ends the drag, not a click on the row under it.
                    cx.stop_propagation();
                    window.refresh();
                }
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

/// NavigationViewItem's height in the pane.
const FLUENT_ROW: f32 = 36.;

/// Input on a drawn toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastInput {
    Body,
    Action,
}

/// The toast on screen, bottom-centre over a window of `viewport`, sliding up as it fades in. Files let
/// go on it reach none of the drop targets under it but those it lies `within`.
pub fn toast_view(
    toast: Option<&Toast>,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    animate: bool,
    on_input: Option<OnInput<ToastInput>>,
    within: Vec<NodeId>,
    marks: &Marks,
) -> AnyElement {
    let Some(toast) = toast else { return div().into_any_element() };
    if theme.preset == Preset::Adwaita {
        return adw_toast(toast, theme, viewport, animate, on_input, within, marks);
    }
    let t = TOAST;
    let under = [theme.surface.overlay];
    marks.fill("toast", theme.surface.overlay, &[]);
    marks.text(&toast.title, theme.text.primary, &under, theme.type_scale.body, FontWeight::NORMAL);
    if let Some(label) = &toast.action {
        marks.text(label, theme.text.primary, &under, theme.type_scale.body, FontWeight::SEMIBOLD);
    }
    let mut body = div()
        .id(ElementId::Name(format!("nd-toast-{}", toast.id).into()))
        .role(gpui::Role::Status)
        .aria_label(toast.title.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(t.spacing))
        .max_w(px(t.max_width.min(viewport.width.as_f32() - 2. * t.padding_x)))
        .pl(px(t.padding_x))
        .pr(px(if toast.action.is_some() { t.padding_action } else { t.padding_x }))
        .py(px(t.padding_y))
        .rounded(px(t.radius))
        .bg(theme.surface.overlay)
        .border_1()
        .border_color(theme.border.subtle)
        .shadow_lg()
        .text_size(theme.type_scale.body)
        .text_color(theme.text.primary)
        .occlude()
        .child(div().min_w_0().truncate().child(toast.title.clone()));
    if let Some(label) = &toast.action {
        let mut button = div()
            .id("nd-toast-action")
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .flex_shrink_0()
            .px(theme.spacing.sm)
            .rounded(theme.radius.sm)
            // libadwaita's toast button is a flat button in the window's text colour; the
            // accent is under 4.5:1 on the dark overlay.
            .text_color(theme.text.primary)
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.clone());
        if let Some(on_input) = on_input.clone() {
            button = button.on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_input(ToastInput::Action, window, cx);
            });
        }
        body = body.child(button);
    }
    if let Some(on_input) = on_input {
        body = body.on_click(move |_, window, cx| on_input(ToastInput::Body, window, cx));
    }
    let rise = t.rise;
    let body: AnyElement = if animate {
        body.with_animation(
            ElementId::Name(format!("nd-toast-enter-{}", toast.id).into()),
            Animation::new(t.enter).with_easing(gpui::ease_out_quint()),
            move |el, delta| el.opacity(delta).mt(px(rise * (1. - delta))),
        )
        .into_any_element()
    } else {
        body.into_any_element()
    };
    let layer = div()
        .w(viewport.width)
        .h(viewport.height)
        .flex()
        .flex_col()
        .justify_end()
        .items_center()
        .pb(px(t.bottom))
        .child(crate::occlusion::Occluding::passive(body).covers(within));
    deferred(anchored().position(point(px(0.), px(0.))).child(layer))
        .with_priority(crate::overlay::TOAST_PRIORITY)
        .into_any_element()
}

/// AdwToast (`_misc.scss`, `adw-toast-overlay.c`): a pill of the OSD grey with white text, a
/// bold title, the button as a regular button and a flat close button, 12 px from the window's
/// sides and 24 px from its bottom. It slides up from below the window over 300 ms on
/// libadwaita's ease.
fn adw_toast(
    toast: &Toast,
    theme: &Theme,
    viewport: gpui::Size<gpui::Pixels>,
    animate: bool,
    on_input: Option<OnInput<ToastInput>>,
    within: Vec<NodeId>,
    marks: &Marks,
) -> AnyElement {
    let osd = Osd::of(theme);
    let (bg, ink) = (osd.fill, osd.ink);
    let under = [bg];
    marks.fill("toast", bg, &[]);
    marks.text(&toast.title, ink, &under, theme.type_scale.body, FontWeight::BOLD);
    let body = div()
        .id(ElementId::Name(format!("nd-toast-{}", toast.id).into()))
        .role(gpui::Role::Status)
        .aria_label(toast.title.clone())
        .occlude();
    let mut body = notice::toast(theme, body, toast.title.clone(), viewport.width);
    let press = |on_input: OnInput<ToastInput>, input: fn() -> ToastInput| {
        move |_: &gpui::ClickEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
            cx.stop_propagation();
            on_input(input(), window, cx);
        }
    };
    if let Some(label) = &toast.action {
        let fills = osd.button(false);
        marks.fill("toast button", fills.rest, &under);
        marks.text(label, ink, &[bg, fills.rest], theme.type_scale.body, FontWeight::BOLD);
        let action = div().id("nd-toast-action").role(gpui::Role::Button).aria_label(label.clone());
        let mut action = filled(notice::button(theme, action, label.clone()), fills, &Pointer::Own);
        if let Some(on_input) = on_input.clone() {
            action = action.on_click(press(on_input, || ToastInput::Action));
        }
        body = body.child(action);
    }
    marks.fill("toast close", ink, &under);
    let close = div().id("nd-toast-close").role(gpui::Role::Button).aria_label("Dismiss");
    let mut close = filled(notice::close(close, ink), osd.button(true), &Pointer::Own);
    if let Some(on_input) = on_input.clone() {
        close = close.on_click(press(on_input, || ToastInput::Body));
    }
    body = body.child(close);
    if let Some(on_input) = on_input {
        body = body.on_click(move |_, window, cx| on_input(ToastInput::Body, window, cx));
    }
    let body: AnyElement = if animate {
        let rise = notice::TOAST_HEIGHT + notice::TOAST_BOTTOM;
        body.with_animation(
            ElementId::Name(format!("nd-toast-enter-{}", toast.id).into()),
            Animation::new(std::time::Duration::from_secs_f64(notice::TOAST_SECONDS))
                .with_easing(|t| nd_adwaita::ease::bezier(nd_adwaita::ease::EASE, t)),
            move |el, delta| el.mt(rise * (1. - delta)),
        )
        .into_any_element()
    } else {
        body.into_any_element()
    };
    let layer = div()
        .w(viewport.width)
        .h(viewport.height)
        .flex()
        .flex_col()
        .justify_end()
        .items_center()
        .px(notice::TOAST_SIDE)
        .pb(notice::TOAST_BOTTOM)
        .child(crate::occlusion::Occluding::passive(body).covers(within));
    deferred(anchored().position(point(px(0.), px(0.))).child(layer))
        .with_priority(crate::overlay::TOAST_PRIORITY)
        .into_any_element()
}

/// The drawn banner: the title and an optional button on the accent container. `inactive` is how
/// far its window is into the inactive look, 0 to 1.
pub fn banner_view(
    id: NodeId,
    props: &BannerProps,
    theme: &Theme,
    inactive: f32,
    on_action: Option<OnAction>,
    marks: &Marks,
) -> AnyElement {
    if !props.revealed {
        return div().into_any_element();
    }
    if theme.preset == Preset::Fluent {
        return info_bar(id, props, theme, on_action, marks);
    }
    if theme.preset == Preset::Adwaita {
        return adw_banner(id, props, theme, inactive, on_action, marks);
    }
    let (bg, fg) = (theme.accent_container.bg, theme.accent_container.fg);
    let button = theme.pressed(bg);
    marks.fill("banner", bg, &[]);
    marks.text(&props.title, fg, &[bg], theme.type_scale.body, FontWeight::NORMAL);
    if let Some(label) = &props.action {
        marks.fill("banner button", button, &[bg]);
        marks.text(label, fg, &[bg, button], theme.type_scale.body, FontWeight::SEMIBOLD);
    }
    let mut bar = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::Status)
        .aria_label(props.title.clone())
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .gap(px(BANNER.spacing))
        .px(px(BANNER.padding_x))
        .py(px(BANNER.padding_y))
        .bg(theme.accent_container.bg)
        .text_color(theme.accent_container.fg)
        .text_size(theme.type_scale.body)
        .child(div().flex_1().min_w_0().truncate().child(props.title.clone()));
    if let Some(label) = &props.action {
        let mut button = div()
            .id("nd-banner-action")
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(theme.control.regular)
            .px(theme.spacing.md)
            .rounded(theme.radius.md)
            .bg(button)
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.clone());
        if let Some(on_action) = on_action {
            button = button.on_click(move |_, _, cx| on_action(cx));
        }
        bar = bar.child(button);
    }
    bar.into_any_element()
}

/// The banner as WinUI's informational InfoBar (InfoBar_themeresources.xaml): a 48 px card in
/// SystemFillColorAttentionBackground with a CardStrokeColorDefault outline, the accent info
/// badge, the message and a standard button. It sits inset in the content, where libadwaita's
/// banner spans it edge to edge, which also keeps it clear of the content layer's rounded corner.
fn info_bar(id: NodeId, props: &BannerProps, theme: &Theme, on_action: Option<OnAction>, marks: &Marks) -> AnyElement {
    let dark = theme.is_dark();
    let look = crate::forms::look::FormLook::fluent(theme);
    let bg: Hsla = if dark { with_alpha(gpui::white(), 0.031) } else { gpui::rgba(0xf6f6f680).into() };
    let stroke = with_alpha(gpui::black(), if dark { 0.098 } else { 0.059 });
    let inverse = if dark { with_alpha(gpui::black(), 0.894) } else { gpui::white() };
    let under = [theme.surface.layer];
    marks.fill("banner", bg, &under);
    marks.text(&props.title, theme.text.primary, &[under[0], bg], theme.type_scale.body, FontWeight::NORMAL);
    // InfoBarIconBackgroundGlyph under InfoBarInformationalIconGlyph, 16 px.
    let badge = if cfg!(target_os = "windows") {
        div()
            .relative()
            .size(px(16.))
            .child(crate::fluent_icons::glyph('\u{F136}', px(16.), theme.accent))
            .child(crate::fluent_icons::glyph('\u{F13F}', px(16.), inverse).absolute().top_0().left_0())
    } else {
        div()
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme.accent)
            .text_color(inverse)
            .text_size(px(11.))
            .font_weight(FontWeight::BOLD)
            .child("i")
    };
    let mut bar = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::Status)
        .aria_label(props.title.clone())
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .min_h(px(48.))
        .pl(px(16.))
        .pr(px(16.))
        .rounded(theme.radius.md)
        .bg(bg)
        .border_1()
        .border_color(stroke)
        .text_color(theme.text.primary)
        .text_size(theme.type_scale.body)
        .child(badge.flex_none().mr(px(14.)))
        .child(div().flex_1().min_w_0().truncate().child(props.title.clone()));
    if let Some(label) = &props.action {
        marks.fill("banner button", look.fill, &[under[0], bg]);
        marks.text(label, look.text, &[under[0], bg, look.fill], theme.type_scale.body, FontWeight::NORMAL);
        let edge = crate::forms::toggle::elevation_edge(look, look.radius);
        let mut button = div()
            .id("nd-banner-action")
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .ml(px(16.))
            .my(px(8.))
            .h(look.control_height)
            .px(look.padding_x)
            .rounded(look.radius)
            .bg(look.fill)
            .border_1()
            .border_color(look.border)
            .children(edge)
            .text_color(look.text)
            .hover(move |s| s.bg(look.fill_hover))
            .active(move |s| s.bg(look.fill_active))
            .child(label.clone());
        if let Some(on_action) = on_action {
            button = button.on_click(move |_, _, cx| on_action(cx));
        }
        bar = bar.child(button);
    }
    div().w_full().p(theme.spacing.md).child(bar).into_any_element()
}

/// AdwBanner: a neutral strip, the title bold and centred, the button a regular button, 6 px
/// around.
fn adw_banner(
    id: NodeId,
    props: &BannerProps,
    theme: &Theme,
    inactive: f32,
    on_action: Option<OnAction>,
    marks: &Marks,
) -> AnyElement {
    let ink = theme.text.primary;
    let bg = notice::banner_fill(theme, inactive);
    let fills = Button::Regular.fills(theme);
    marks.fill("banner", bg, &[]);
    marks.text(&props.title, ink, &[bg], theme.type_scale.body, FontWeight::BOLD);
    let bar = div().id(ElementId::Integer(id.0)).role(gpui::Role::Status).aria_label(props.title.clone());
    let mut bar = notice::banner(theme, bar, props.title.clone(), inactive);
    if let Some(label) = &props.action {
        marks.fill("banner button", fills.rest, &[bg]);
        marks.text(label, ink, &[bg, fills.rest], theme.type_scale.body, FontWeight::BOLD);
        let b = div().id("nd-banner-action").role(gpui::Role::Button).aria_label(label.clone());
        let b = notice::button(theme, b, label.clone()).opacity(notice::banner_content(inactive));
        let mut b = filled(b, fills, &Pointer::Own);
        if let Some(on_action) = on_action {
            b = b.on_click(move |_, _, cx| on_action(cx));
        }
        bar = bar.child(b);
    }
    bar.into_any_element()
}

/// Where a drawn tree's rows and their shown action buttons were last laid out, as part bounds
/// by key path (`<row>`, `<row>.<action>`). A row inside a closed folder has none, and neither
/// has a hover-only button while its row is not under the pointer.
fn tree_parts(props: &nd_components::SourceTreeProps, t: &TreeDrawn) -> Vec<(String, nd_core::Rect)> {
    let rect = |b: &gpui::Bounds<Pixels>| {
        nd_core::Rect::new(b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(), b.size.height.as_f32())
    };
    let index = SourceIndex::new(&props.nodes);
    let mut parts = Vec::new();
    for (i, _) in index.visible(&props.nodes) {
        let node = &props.nodes[i];
        let Some(row) = t.rows.get(&node.id) else { continue };
        parts.push((node.id.to_string(), rect(row)));
        let selected = props.selected.as_ref() == Some(&node.id);
        if !props.action_visibility.shows(t.hovered.as_ref() == Some(&node.id), selected) {
            continue;
        }
        for action in &node.actions {
            if let Some(b) = t.actions.get(&(node.id.clone(), action.clone())) {
                parts.push((format!("{}.{action}", node.id), rect(b)));
            }
        }
    }
    parts
}

/// Per-node state of the drawn widgets, kept beside the retained tree and dropped on release.
pub(crate) enum Drawn {
    Palette(PaletteDrawn),
    Toasts(ToastsDrawn),
    Tree(TreeDrawn),
}

pub(crate) struct PaletteDrawn {
    pub model: PaletteModel,
    field_bounds: Rc<Cell<Option<nd_core::Rect>>>,
    pub focus: FocusHandle,
    /// Where focus was before the palette took it.
    pub previous: Option<FocusHandle>,
    pub applied: Option<CommandPaletteProps>,
    /// Pastes whose text is still to come, and the input behind them. `None` is a paste that has no
    /// text.
    held: Held<Option<PaletteInput>>,
    /// How far the field's text is scrolled left, kept between frames so the caret only moves
    /// it as far as it has to.
    pub scroll: Cell<f32>,
}

#[derive(Default)]
pub(crate) struct ToastsDrawn {
    pub queue: ToastQueue,
    pub applied: Option<ToastOverlayProps>,
}

#[derive(Default)]
pub(crate) struct TreeDrawn {
    pub hovered: Option<SharedString>,
    /// A press on a row, which turns into a drag once the pointer moves [`DRAG_START`].
    pub press: Option<RowPress>,
    /// Each row's bounds in the window as last laid out, by id.
    pub rows: HashMap<SharedString, gpui::Bounds<Pixels>>,
    /// Each row action button's bounds in the window as last laid out, by row and action id.
    pub actions: HashMap<(SharedString, SharedString), gpui::Bounds<Pixels>>,
    /// Where a drag over the list lands. Near an edge the list scrolls.
    pub drop: Option<TreeDrop>,
    /// What the last paint marked for a drag.
    pub drop_shown: Option<(TreeDrop, Shown)>,
    /// A row moved since the last paint.
    shifted: bool,
    pub rest: Option<Rest>,
    /// A drag near an edge scrolled the list as it was last built.
    pub scrolls: bool,
    /// Each row's artwork load, by id, while the row has artwork.
    pub art: HashMap<SharedString, Rc<RefCell<crate::media::image::Picture>>>,
    pub motion: TreeMotion,
}

pub(crate) struct RowPress {
    item: nd_ui::DragItem,
    title: SharedString,
    start: gpui::Point<Pixels>,
    at: gpui::Point<Pixels>,
    /// The press point's offset into its row, and the row's width.
    grab: gpui::Point<Pixels>,
    width: Pixels,
    dragging: bool,
}

/// How far a press moves before it drags, as a window tab's does.
const DRAG_START: f32 = 4.;
/// A separator row's height, and its rule as a share of the text colour so one number holds in
/// light and dark.
const SEPARATOR_ROW: f32 = 24.;
const SEPARATOR_RULE: f32 = 0.16;

pub(crate) fn drag_source(
    item: &nd_ui::DragItem,
    phase: nd_ui::GesturePhase,
    at: gpui::Point<Pixels>,
    modifiers: &gpui::Modifiers,
) -> nd_ui::DragSource {
    let at = nd_ui::DragPoint::Window(nd_core::Point { x: at.x.as_f32(), y: at.y.as_f32() });
    let modifiers = crate::gestures::key_modifiers(modifiers);
    nd_ui::DragSource { item: item.clone(), phase, at, native: false, modifiers }
}

impl TreeDrawn {
    /// Where a drag at `at` (window coordinates) lands among `props`' rows as last laid out, and what
    /// marks it.
    pub(crate) fn drop_at(&self, props: &SourceTreeProps, at: nd_core::Point) -> TreeDrop {
        let (slot, shape) = self.slot_at(props, at);
        let drawn = match shape {
            TreeMark::Row => MarkDrawn::Outline,
            TreeMark::Line { .. } => MarkDrawn::Line,
            TreeMark::None => MarkDrawn::Nothing,
        };
        TreeDrop { mark: DropMark { slot, at, drawn }, shape }
    }

    fn slot_at(&self, props: &SourceTreeProps, at: nd_core::Point) -> (nd_ui::DropSlot, TreeMark) {
        let index = SourceIndex::new(&props.nodes);
        let visible = index.visible(&props.nodes);
        let y = px(at.y);
        let rows: Vec<(usize, gpui::Bounds<Pixels>)> =
            visible.iter().filter_map(|(i, _)| Some((*i, *self.rows.get(&props.nodes[*i].id)?))).collect();
        let inside = rows.first().zip(rows.last()).is_some_and(|(a, z)| y >= a.1.top() && y < z.1.bottom());
        // Between two rows there can be a gap, which is the nearer one's.
        let away = |b: &gpui::Bounds<Pixels>| (b.top() - y).max(y - b.bottom()).max(px(0.));
        let over = rows.iter().filter(|_| inside).min_by(|a, b| away(&a.1).as_f32().total_cmp(&away(&b.1).as_f32()));
        let line = |i: usize, below: bool| TreeMark::Line { row: props.nodes[i].id.clone(), below };
        if let Some((i, b)) = over
            && props.lands_on(*i, ((y - b.top()) / b.size.height.max(px(1.))) as f32)
        {
            let row = visible.iter().position(|(v, _)| v == i);
            let between = index.drop_slot(&props.nodes, &visible, row, true);
            return (nd_ui::DropSlot { on: Some(props.nodes[*i].id.clone()), ..between }, TreeMark::Row);
        }
        let (row, upper, mark) = match over {
            Some((i, b)) => {
                let upper = y < b.center().y;
                let below = !upper || props.nodes[*i].section;
                (visible.iter().position(|(v, _)| v == i), upper, line(*i, below))
            }
            None => match rows.first() {
                Some((i, first)) if y < first.top() => (Some(0), true, line(*i, false)),
                _ => (None, false, rows.last().map_or(TreeMark::None, |(i, _)| line(*i, true))),
            },
        };
        (index.drop_slot(&props.nodes, &visible, row, upper), mark)
    }

    /// The drag is at `at`, or no longer over the list. Returns where it lands.
    pub(crate) fn drag_over(&mut self, props: &SourceTreeProps, at: Option<nd_core::Point>) -> Option<nd_ui::DropSlot> {
        self.drop = at.map(|at| self.drop_at(props, at));
        self.drop.as_ref().map(|drop| drop.mark.slot.clone())
    }

    /// Marks where a drag lands on the rows this frame laid out. Returns whether they moved away
    /// from under it.
    fn paint_drop(
        &mut self,
        props: &SourceTreeProps,
        accent: Hsla,
        radius: Pixels,
        shown: Shown,
        window: &mut gpui::Window,
    ) -> bool {
        let shifted = std::mem::take(&mut self.shifted);
        self.rest = Some(Rest::new(shown, shifted, self.rest));
        let marked = self.drop.clone().filter(|drop| {
            let row = match &drop.shape {
                TreeMark::Row => drop.mark.slot.on.as_ref(),
                TreeMark::Line { row, .. } => Some(row),
                TreeMark::None => return true,
            };
            let row = row.filter(|id| props.nodes.iter().any(|n| n.id == **id));
            let Some(b) = row.and_then(|id| self.rows.get(id)).copied() else { return false };
            match &drop.shape {
                TreeMark::Line { below, .. } => {
                    let y = if *below { b.bottom() } else { b.top() };
                    let line = gpui::Bounds::new(point(b.left(), y - px(1.)), gpui::size(b.size.width, px(2.)));
                    window.paint_quad(gpui::fill(line, accent).corner_radii(px(1.)));
                }
                _ => window.paint_quad(crate::render::drop_ring(b, accent, radius)),
            }
            true
        });
        self.drop_shown = marked.map(|drop| (drop, shown));
        self.drop.as_ref().is_some_and(|drop| self.slot_at(props, drop.mark.at).0 != drop.mark.slot)
    }
}

/// Where a drag over a source list lands.
#[derive(Clone)]
pub(crate) struct TreeDrop {
    pub mark: DropMark,
    shape: TreeMark,
}

/// What marks where a drag over a source list lands.
#[derive(Clone)]
pub(crate) enum TreeMark {
    /// The row it is on is outlined.
    Row,
    /// A line along the top of a row, or `below` it.
    Line { row: SharedString, below: bool },
    /// The list has no rows.
    None,
}

/// The slot of a drop on the row `id`.
pub(crate) fn onto(props: &SourceTreeProps, id: &SharedString) -> Option<nd_ui::DropSlot> {
    let index = SourceIndex::new(&props.nodes);
    let visible = index.visible(&props.nodes);
    let row = visible.iter().position(|(i, _)| props.nodes[*i].id == *id)?;
    Some(nd_ui::DropSlot { on: Some(id.clone()), ..index.drop_slot(&props.nodes, &visible, Some(row), true) })
}

pub(crate) type DrawnMap = Rc<RefCell<HashMap<NodeId, Rc<RefCell<Drawn>>>>>;

use nd_components::{
    BannerActionClicked, BannerKind, CommandPaletteKind, SourceActionClicked, SourceActivated, SourceCollapsed,
    SourceExpanded, SourceMenuRequested, SourceMiddleClicked, SourceSelected, SourceTreeKind, ToastChange,
    ToastOverlayKind, emit_palette_event,
};
use nd_ui::backend::{NodeKind, WidgetKind};
use nd_ui::events::Emit;

use crate::backend::{GpuiBackend, Node};
use crate::render::Build;

fn is<W: 'static>(kind: WidgetKind) -> bool {
    kind.type_id == std::any::TypeId::of::<W>()
}

fn kind_is<W: 'static>(node: &Node) -> bool {
    matches!(node.kind, NodeKind::Widget(w) if is::<W>(w))
}

/// Reports toast changes to the app; true when something was reported.
fn report_toasts(emit: &Emit, changes: Vec<ToastChange>) -> bool {
    let mut reported = false;
    for change in changes {
        match change {
            ToastChange::Dismissed(e) => {
                emit.emit(e);
                reported = true;
            }
            ToastChange::Action(e) => {
                emit.emit(e);
                reported = true;
            }
            ToastChange::Show(_) | ToastChange::Refresh(_) | ToastChange::Hide => {}
        }
    }
    reported
}

impl GpuiBackend {
    /// A drawn palette's text and whether it is open; the toast on screen's title.
    pub(crate) fn probe_nav(&self, node: NodeId, probe: &mut nd_ui::semantics::Probe) {
        let Some(drawn) = self.drawn_of(node) else { return };
        let Ok(drawn) = drawn.try_borrow() else { return };
        match &*drawn {
            Drawn::Palette(p) => {
                probe.value = Some(p.model.field_text());
                probe.expanded = Some(p.model.is_presented());
                // The retained anchor is zero sized. The deferred card lays out in the window.
                probe.bounds = p.field_bounds.get().filter(|_| p.model.is_presented());
                probe.visible = Some(probe.bounds.is_some());
            }
            Drawn::Toasts(t) => probe.name = t.queue.current().map(|t| t.title.to_string()),
            Drawn::Tree(t) => {
                let Ok(state) = self.state.try_borrow() else { return };
                let Some(props) =
                    state.nodes.get(&node).and_then(|n| n.props.downcast_ref::<nd_components::SourceTreeProps>())
                else {
                    return;
                };
                probe.parts = tree_parts(props, t);
            }
        }
    }

    /// A presented palette with focus in `window` takes every key without the secondary modifier
    /// (Tab, the arrows, Return, Esc and typing) and secondary-Return before nd's bindings, as
    /// a native field would; other secondary shortcuts still reach nd.
    pub(crate) fn drawn_claims_key(&self, keystroke: &Keystroke, window: &gpui::Window) -> bool {
        if self.dialog_claims_key(keystroke, window) {
            return true;
        }
        let m = &keystroke.modifiers;
        if (m.platform || m.control) && keystroke.key != "enter" {
            return false;
        }
        self.drawn.borrow().values().any(|d| {
            d.try_borrow().is_ok_and(|d| match &*d {
                Drawn::Palette(p) => p.model.is_presented() && p.focus.is_focused(window),
                _ => false,
            })
        })
    }

    /// Whether a presented palette covers `window`: its scrim takes every press, so nd's gesture
    /// recognizers under it see none.
    pub(crate) fn palette_covers(&self, window: WindowId) -> bool {
        if self.dialog_covers(window) {
            return true;
        }
        self.drawn.borrow().iter().any(|(node, d)| {
            d.try_borrow().is_ok_and(|d| matches!(&*d, Drawn::Palette(p) if p.model.is_presented()))
                && self.window_of(*node) == Some(window)
        })
    }

    /// The names of what Return would run in the palette open in `window`, and of all it offers. A
    /// Return behind a paste waits for the rows of its text, and runs none that show now.
    fn palette_names(&self, window: WindowId) -> Option<(Option<ElementId>, Vec<ElementId>)> {
        self.drawn.borrow().iter().find_map(|(node, d)| {
            let d = d.try_borrow().ok()?;
            let Drawn::Palette(p) = &*d else { return None };
            if !p.model.is_presented() || self.window_of(*node) != Some(window) {
                return None;
            }
            let name = |item: &str| ElementId::Name(format!("nd-palette-{}-{item}", node.0).into());
            let rows = p.model.rows();
            let target = p.model.highlight().and_then(|at| rows.get(at)).map_or_else(|| name(""), |row| name(&row.id));
            let target = (!p.held.waits()).then_some(target);
            Some((target, rows.iter().map(|row| name(&row.id)).collect()))
        })
    }

    /// What Return would run in the palette open in `window`, if there is one.
    pub(crate) fn palette_target(&self, window: WindowId) -> Option<Option<ElementId>> {
        self.palette_names(window).map(|(target, _)| target)
    }

    pub(crate) fn palette_rows(&self, window: WindowId) -> Vec<ElementId> {
        self.palette_names(window).map(|(_, rows)| rows).unwrap_or_default()
    }

    pub(crate) fn drawn_of(&self, id: NodeId) -> Option<Rc<RefCell<Drawn>>> {
        self.drawn.borrow().get(&id).cloned()
    }

    /// Brings the drawn palettes and toast overlays of `window_id` in line with their props,
    /// before the window builds: focus moves into an opened palette and back out of a closed
    /// one, a shown toast starts its timeout. Needs GPUI's app, which building does not have.
    pub(crate) fn prepare_drawn(&self, window_id: nd_core::WindowId, window: &mut gpui::Window, cx: &mut gpui::App) {
        // First: a dialog or palette that opens over the picker keeps what has focus to hand back.
        self.prepare_picker(window_id, window, cx);
        self.prepare_dialogs(window_id, window, cx);
        let nodes: Vec<(NodeId, nd_ui::backend::Props, bool)> = {
            let Ok(state) = self.state.try_borrow() else { return };
            state
                .nodes
                .iter()
                .filter(|(_, n)| kind_is::<CommandPaletteKind>(n) || kind_is::<ToastOverlayKind>(n))
                .map(|(id, n)| (*id, n.props.clone(), kind_is::<CommandPaletteKind>(n)))
                .collect()
        };
        for (id, props, palette) in nodes {
            if self.window_of(id) != Some(window_id) {
                continue;
            }
            if palette {
                let Some(props) = props.downcast_ref::<CommandPaletteProps>() else { continue };
                self.prepare_palette((window_id, id), props, window, cx);
            } else if let Some(props) = props.downcast_ref::<ToastOverlayProps>() {
                self.prepare_toasts(id, window_id, props, cx);
            }
        }
    }

    fn prepare_palette(
        &self,
        (window_id, id): (WindowId, NodeId),
        props: &CommandPaletteProps,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let drawn = self
            .drawn
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| {
                Rc::new(RefCell::new(Drawn::Palette(PaletteDrawn {
                    model: PaletteModel::default(),
                    field_bounds: Rc::default(),
                    focus: cx.focus_handle(),
                    previous: None,
                    applied: None,
                    held: Held::default(),
                    scroll: Cell::new(0.),
                })))
            })
            .clone();
        let mut d = drawn.borrow_mut();
        let Drawn::Palette(p) = &mut *d else { return };
        if p.applied.as_ref() == Some(props) {
            return;
        }
        let was_open = p.applied.as_ref().is_some_and(|a| a.open);
        p.model.set_query(&props.query);
        p.model.set_items(&props.items);
        p.applied = Some(props.clone());
        if props.open != was_open {
            p.held.clear();
            p.field_bounds.set(None);
        }
        if props.open && !was_open && p.model.present() {
            p.previous = window.focused(cx);
            self.follow_focus(window_id, &p.focus, window, cx);
        } else if !props.open && was_open {
            p.model.dismiss(true);
            if let Some(previous) = p.previous.take() {
                self.follow_focus(window_id, &previous, window, cx);
            }
        }
    }

    fn prepare_toasts(&self, id: NodeId, window_id: nd_core::WindowId, props: &ToastOverlayProps, cx: &mut gpui::App) {
        let drawn = self
            .drawn
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| Rc::new(RefCell::new(Drawn::Toasts(ToastsDrawn::default()))))
            .clone();
        let changes = {
            let mut d = drawn.borrow_mut();
            let Drawn::Toasts(t) = &mut *d else { return };
            if t.applied.as_ref() == Some(props) {
                return;
            }
            t.applied = Some(props.clone());
            t.queue.sync(&props.toasts)
        };
        self.apply_toasts(id, window_id, &drawn, changes, cx);
    }

    fn apply_toasts(
        &self,
        id: NodeId,
        window_id: nd_core::WindowId,
        drawn: &Rc<RefCell<Drawn>>,
        changes: Vec<ToastChange>,
        cx: &mut gpui::App,
    ) {
        for change in &changes {
            let ToastChange::Show(toast) = change else { continue };
            let Some(timeout) = toast.timeout else { continue };
            let (backend, weak, toast_id) = (self.clone(), Rc::downgrade(drawn), toast.id.clone());
            cx.spawn(async move |cx| {
                cx.background_executor().timer(timeout).await;
                cx.update(|cx| {
                    let Some(drawn) = weak.upgrade() else { return };
                    let changes = match &mut *drawn.borrow_mut() {
                        Drawn::Toasts(t) => t.queue.expire(&toast_id),
                        _ => return,
                    };
                    backend.apply_toasts(id, window_id, &drawn, changes, cx);
                });
            })
            .detach();
        }
        let emit = self.state.borrow().events.emitter(id);
        if report_toasts(&emit, changes)
            && let Some(wake) = self.wake_fn()
        {
            wake(cx);
        }
        if let Some(handle) = self.window_handle(window_id) {
            let _ = handle.update(cx, |_, window, _| window.refresh());
        }
    }
}

impl Build<'_> {
    /// The source tree's row artwork decoded so far, by row id, asking the pipeline for the rest.
    /// A row whose picture has not landed draws its icon.
    fn source_art(
        &self,
        drawn: &Rc<RefCell<Drawn>>,
        props: &SourceTreeProps,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> HashMap<SharedString, Arc<gpui::RenderImage>> {
        use crate::media::image::Picture;
        let Drawn::Tree(tree) = &mut *drawn.borrow_mut() else { return HashMap::new() };
        let side = nd_components::SOURCE_ART;
        let app = self.backend.state.borrow().app.clone();
        let wanted: HashMap<&SharedString, &nd_components::ImageSource> =
            props.nodes.iter().filter(|n| !n.section).filter_map(|n| n.artwork.as_ref().map(|a| (&n.id, a))).collect();
        tree.art.retain(|id, _| wanted.contains_key(id));
        let mut shown = HashMap::new();
        for (id, source) in wanted {
            let picture =
                tree.art.entry(id.clone()).or_insert_with(|| Rc::new(RefCell::new(Picture::default()))).clone();
            picture.borrow_mut().attach(None, app.clone());
            let request = DecodeRequest::at(source.clone(), side, side, window.scale_factor(), ImageFit::Cover);
            Picture::want(&picture, Some(request), window, cx);
            if let Some(image) = Picture::current(&picture, false, Some(1.), window, cx) {
                shown.insert(id.clone(), image);
            }
        }
        shown
    }

    /// The drawn palette, source tree, toast overlay and banner; `None` for any other kind.
    pub(crate) fn nav(
        &self,
        id: NodeId,
        kind: WidgetKind,
        node: &Node,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let theme = self.theme();
        let theme = &*theme;
        let marks = Marks::default();
        let element = self.nav_element(id, kind, node, Paint { theme, marks: &marks }, window, cx);
        self.record_marks(id, marks.take());
        element
    }

    /// Hands `apply` the palette's input in the order the user gave it: what comes behind a paste
    /// waits for its text.
    fn palette_order(
        &self,
        id: NodeId,
        drawn: &Rc<RefCell<Drawn>>,
        apply: OnInput<PaletteInput>,
    ) -> OnInput<PaletteInput> {
        let (backend, window_id, drawn) = (self.backend.clone(), self.window_id, drawn.clone());
        Rc::new(move |input, window, cx| {
            let place = {
                let mut d = drawn.borrow_mut();
                let Drawn::Palette(p) = &mut *d else { return };
                match input {
                    PaletteInput::Paste { repeat: true } if p.held.waits() => return,
                    PaletteInput::Paste { .. } => {
                        window.refresh();
                        p.held.expect(None)
                    }
                    // These close the palette as the user sees it now, whatever is on its way.
                    PaletteInput::Key(PaletteKey::Escape) | PaletteInput::Click(_) | PaletteInput::Cancel => {
                        p.held.clear();
                        drop(d);
                        return apply(input, window, cx);
                    }
                    input if p.held.waits() => return p.held.hold(Some(input)),
                    input => {
                        drop(d);
                        return apply(input, window, cx);
                    }
                }
            };
            let read = cx.read_from_clipboard_async();
            let (backend, drawn, apply) = (backend.clone(), drawn.clone(), apply.clone());
            window
                .spawn(cx, async move |cx| {
                    let text = read.await.ok().flatten().and_then(|item| item.text());
                    // The field is one line, so line breaks fold into spaces.
                    let line =
                        text.map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" "));
                    if let Drawn::Palette(p) = &mut *drawn.borrow_mut() {
                        p.held.arrived(place, |paste| *paste = line.map(PaletteInput::Insert));
                    }
                    loop {
                        // An update each, at whose end the app hears of the input: Return behind a
                        // paste picks from the rows the app has for the pasted text.
                        let more = cx.update(|window, cx| {
                            backend.prepare_drawn(window_id, window, cx);
                            if !backend.drawn_of(id).is_some_and(|now| Rc::ptr_eq(&now, &drawn)) {
                                return false;
                            }
                            let next = match &mut *drawn.borrow_mut() {
                                Drawn::Palette(p) => p.held.next(),
                                _ => None,
                            };
                            let more = next.is_some();
                            if let Some(input) = next.flatten() {
                                apply(input, window, cx);
                            }
                            more
                        });
                        if !more.unwrap_or(false) {
                            break;
                        }
                    }
                })
                .detach();
        })
    }

    fn nav_element(
        &self,
        id: NodeId,
        kind: WidgetKind,
        node: &Node,
        paint: Paint<'_>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let Paint { theme, marks } = paint;
        let emit = self.backend.state.borrow().events.emitter(id);
        let wake = self.wake.clone();
        if is::<CommandPaletteKind>(kind) {
            let props = node.props.downcast_ref::<CommandPaletteProps>()?;
            let drawn = self.backend.drawn_of(id)?;
            let mut d = drawn.borrow_mut();
            let Drawn::Palette(p) = &mut *d else { return None };
            p.field_bounds = marks.field.clone();
            let handler = drawn.clone();
            let (backend, window_id) = (self.backend.clone(), self.window_id);
            let apply: OnInput<PaletteInput> = Rc::new(move |input, window, cx| {
                let target = backend.palette_target(window_id);
                let (events, restore) = {
                    let mut d = handler.borrow_mut();
                    let Drawn::Palette(p) = &mut *d else { return };
                    let events = match input {
                        PaletteInput::Key(key) => p.model.key(key).unwrap_or_default(),
                        PaletteInput::Insert(text) => p.model.insert(&text),
                        PaletteInput::Paste { .. } => return,
                        PaletteInput::Backspace => p.model.backspace(),
                        PaletteInput::Delete => p.model.delete_forward(),
                        PaletteInput::Caret(to, extend) => p.model.move_caret(to, extend),
                        PaletteInput::SelectAll => p.model.select_all_text(),
                        PaletteInput::Click(i) => p.model.click(i),
                        PaletteInput::Cancel => p.model.dismiss(false).into_iter().collect(),
                    };
                    let restore = if p.model.is_presented() { None } else { p.previous.take() };
                    (events, restore)
                };
                if let Some(previous) = restore {
                    previous.focus(window, cx);
                }
                if backend.palette_target(window_id) != target {
                    backend.keys_turned(window_id, window.turns_keys_at());
                }
                let reported = !events.is_empty();
                for event in events {
                    emit_palette_event(&emit, event);
                }
                if reported {
                    wake(cx);
                }
                window.refresh();
            });
            let on_input = self.palette_order(id, &drawn, apply);
            let measure = field_measure(window);
            let theme = &self.grounded(nd_theme::Ground::Overlay, || self.theme());
            let overlay = palette_at(
                &p.model,
                props.placeholder.as_deref(),
                Paint { theme, marks },
                window.viewport_size(),
                Some(&p.focus),
                Some(on_input),
                Some(FieldScroll { measure: &measure, offset: &p.scroll }),
                self.selection_time(),
            );
            return Some(div().absolute().size_0().child(overlay).into_any_element());
        }
        if is::<ToastOverlayKind>(kind) {
            let drawn = self.backend.drawn_of(id)?;
            let current = match &*drawn.borrow() {
                Drawn::Toasts(t) => t.queue.current().cloned(),
                _ => None,
            };
            let backend = self.backend.clone();
            let window_id = self.window_id;
            let handler = drawn.clone();
            let on_input: OnInput<ToastInput> = Rc::new(move |input, _window, cx| {
                let changes = match &mut *handler.borrow_mut() {
                    Drawn::Toasts(t) => match input {
                        ToastInput::Body => t.queue.clicked(),
                        ToastInput::Action => t.queue.action(),
                    },
                    _ => return,
                };
                backend.apply_toasts(id, window_id, &handler, changes, cx);
            });
            let within = self.lineage(id);
            let view = toast_view(current.as_ref(), theme, window.viewport_size(), true, Some(on_input), within, marks);
            return Some(div().absolute().size_0().child(view).into_any_element());
        }
        if is::<SourceTreeKind>(kind) {
            let props = node.props.downcast_ref::<SourceTreeProps>()?;
            let drawn = self
                .backend
                .drawn
                .borrow_mut()
                .entry(id)
                .or_insert_with(|| Rc::new(RefCell::new(Drawn::Tree(TreeDrawn::default()))))
                .clone();
            let (hovered, preview, motion, pointer) = match &*drawn.borrow() {
                Drawn::Tree(t) => (
                    t.hovered.clone(),
                    t.press.as_ref().filter(|p| p.dragging).map(|p| (p.title.clone(), p.at - p.grab, p.width)),
                    t.motion.clone(),
                    t.drop.as_ref().map(|drop| drop.mark.at.y),
                ),
                _ => (None, None, TreeMotion::default(), None),
            };
            let compact = self.in_hidden_sidebar(node);
            let scrolls = !props.fit_rows && pointer.is_some_and(|y| self.backend.scrollbars.autoscroll(id, px(y)));
            if scrolls {
                window.request_animation_frame();
            }
            if let Drawn::Tree(t) = &mut *drawn.borrow_mut() {
                t.scrolls = scrolls;
                if compact {
                    // A rail draws no section headings: a drag must not find them where they were.
                    t.rows.retain(|id, _| !props.nodes.iter().any(|n| n.section && n.id == *id));
                }
            }
            let reduce = self.backend.platform_reduce_motion() == Some(true);
            let frame = motion.frame(&props.nodes, props.selected.as_ref(), self.time, reduce);
            let listener = props.drag_kind.is_some().then(|| row_drag_listener(&drawn, &emit, &wake));
            let art = self.source_art(&drawn, props, window, cx);
            let (tree, drawn_tree) = (drawn.clone(), drawn.clone());
            let bounds = self.backend.bounds.clone();
            let scaffold = self.narrow_scaffold_of(node);
            let backend = self.backend.clone();
            let fold = move || {
                if let Some(scaffold) = scaffold {
                    backend.dismiss_sidebar(scaffold);
                }
            };
            let on_input: OnInput<TreeInput> = Rc::new(move |input, window, cx| {
                match input {
                    TreeInput::Press(item, title, at) => {
                        if let Drawn::Tree(t) = &mut *tree.borrow_mut() {
                            let row = t.rows.values().copied().find(|b| b.contains(&at));
                            let origin = row.map_or(at, |b| b.origin);
                            t.press = Some(RowPress {
                                item,
                                title,
                                start: at,
                                at,
                                grab: at - origin,
                                width: row.map_or(px(200.), |b| b.size.width),
                                dragging: false,
                            });
                        }
                        return;
                    }
                    TreeInput::Row(id, bounds) => {
                        if let Drawn::Tree(t) = &mut *tree.borrow_mut() {
                            t.shifted |= t.rows.insert(id, bounds) != Some(bounds);
                        }
                        return;
                    }
                    TreeInput::ActionAt(row, action, bounds) => {
                        if let Drawn::Tree(t) = &mut *tree.borrow_mut() {
                            t.actions.insert((row, action), bounds);
                        }
                        return;
                    }
                    TreeInput::Select(id) => {
                        fold();
                        emit.emit(SourceSelected { id });
                    }
                    TreeInput::Activate(id) => {
                        fold();
                        emit.emit(SourceActivated { id });
                    }
                    TreeInput::Toggle(id, true) => emit.emit(SourceExpanded { id }),
                    TreeInput::Toggle(id, false) => emit.emit(SourceCollapsed { id }),
                    TreeInput::Action(id, action) => emit.emit(SourceActionClicked { id, action }),
                    TreeInput::Menu(row, at) => {
                        let origin = bounds.borrow().get(&id).map_or(nd_core::Point::default(), |b| b.origin);
                        let (x, y) = (at.x.as_f32() - origin.x, at.y.as_f32() - origin.y);
                        emit.emit(SourceMenuRequested { node: id, id: row, x, y });
                    }
                    TreeInput::Middle(id) => emit.emit(SourceMiddleClicked { id }),
                    TreeInput::Hover(row, inside) => {
                        if let Drawn::Tree(t) = &mut *drawn.borrow_mut() {
                            // Entering the next row can come before leaving the last.
                            if inside {
                                t.hovered = Some(row);
                            } else if t.hovered.as_ref() == Some(&row) {
                                t.hovered = None;
                            }
                        }
                        window.refresh();
                        return;
                    }
                }
                wake(cx);
            });
            let (over, laid, all) = (drawn_tree, self.backend.laid.clone(), props.clone());
            let (accent, radius) = (theme.accent, theme.radius.md);
            let marks_drop = crate::render::over_all(move |window, _| {
                let shown = laid.borrow().shown(window);
                if let Drawn::Tree(t) = &mut *over.borrow_mut()
                    && t.paint_drop(&all, accent, radius, shown, window)
                {
                    laid.borrow_mut().drag_stale = true;
                    window.request_animation_frame();
                }
            });
            let mut style = div();
            gpui::Refineable::refine(style.style(), &props.style);
            let editor = node.children.first().map(|c| self.node(*c, window, cx));
            let tree = source_tree_view(
                id,
                props,
                hovered.as_ref(),
                Some(&frame),
                compact,
                Some(on_input),
                &art,
                editor,
                paint,
            );
            // A busy row's spinner turns on every frame, under Reduce Motion too, as AppKit's
            // and GTK's spinners do.
            if motion.moving(self.time) || props.nodes.iter().any(|n| n.busy) {
                window.request_animation_frame();
            }
            return Some(
                style
                    .child(if props.fit_rows {
                        tree.into_any_element()
                    } else {
                        self.scrolled(id, tree, crate::scrollbar::Fit::Fill, window)
                    })
                    .child(marks_drop)
                    .children(
                        preview
                            .map(|(title, at, width)| crate::tab_bar::drag_preview(&title, theme, at, width.as_f32())),
                    )
                    .children(listener)
                    .into_any_element(),
            );
        }
        if is::<BannerKind>(kind) {
            let props = node.props.downcast_ref::<BannerProps>()?;
            let on_action: OnAction = Rc::new(move |cx| {
                emit.emit(BannerActionClicked);
                wake(cx);
            });
            let inactive = self.inactive(id, window);
            return Some(banner_view(id, props, theme, inactive, Some(on_action), marks));
        }
        None
    }
}

#[cfg(test)]
mod icon_slot_tests {
    use nd_components::Icon;

    use super::icon_glyph;
    use crate::forms::glyph::Glyph;

    #[test]
    fn a_slot_exists_only_for_an_icon_that_draws() {
        assert!(icon_glyph(None).is_none(), "no icon, no slot");
        assert!(icon_glyph(Some(Icon::Custom("never-registered"))).is_none(), "an icon with no shape, no slot");
        for icon in Icon::ALL {
            assert!(icon_glyph(Some(*icon)).is_some(), "{} draws", icon.lucide());
        }
    }

    #[test]
    fn a_toolbar_button_with_an_unknown_icon_name_draws_no_glyph() {
        assert!(Glyph::named("never-registered").is_none());
        assert!(Glyph::named("square-pen").is_some());
    }
}
