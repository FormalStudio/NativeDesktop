//! `form()` drawn on GPUI: a scrolling page of grouped rows (`nd_components::form`), after
//! libadwaita's preferences page, WinUI's settings cards and System Settings.

use nd_adwaita::list::{boxed, hairline, row};
use nd_adwaita::morph::morph;
use nd_adwaita::{Grid, ring as rings};
use nd_components::{
    ExpanderRow, FormProps, FormRow, FormRowProps, FormSection, FormSectionProps, RowAction, RowActivated, RowExpanded,
    RowSlot, RowSlotProps,
};
use nd_core::NodeId;
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, AnyElement, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use nd_theme::{Ground, Preset};
use nd_ui::backend::{NodeKind, WidgetKind};
use nd_ui::semantics::SemanticAction;

use super::glyph::{Glyph, glyph};
use super::is;
use super::toggle::{focus_visual, pressable};
use crate::backend::Node;
use crate::render::{Build, Run};
use crate::scrollbar::{Edges, Fit};

const CHEVRON: Pixels = px(16.);

fn is_row(node: &Node) -> bool {
    matches!(node.kind, NodeKind::Widget(w) if is::<FormRow>(w) || is::<ExpanderRow>(w))
}

fn is_expander(node: &Node) -> bool {
    matches!(node.kind, NodeKind::Widget(w) if is::<ExpanderRow>(w))
}

/// Which ends of its card a row is at, whose corners it shares.
#[derive(Clone, Copy, Default)]
struct Ends {
    top: bool,
    bottom: bool,
}

impl Ends {
    fn round<E: Styled>(self, element: E, radius: Pixels) -> E {
        let element = if self.top { element.rounded_t(radius) } else { element };
        if self.bottom { element.rounded_b(radius) } else { element }
    }
}

/// The parts of a row in the order they are drawn.
struct Parts {
    leading: Option<AnyElement>,
    text: AnyElement,
    value: Option<AnyElement>,
    controls: Vec<AnyElement>,
    chevron: Option<AnyElement>,
}

impl Build<'_> {
    /// The drawn element for a part of a `form()`, or `None` when `kind` is not one.
    pub(crate) fn settings(
        &self,
        id: NodeId,
        kind: WidgetKind,
        node: &Node,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        if is::<nd_components::Form>(kind) {
            self.form(id, node, window, cx)
        } else if is::<FormSection>(kind) {
            self.form_section(id, node, window, cx)
        } else if is::<FormRow>(kind) {
            self.form_row(id, node, window, cx)
        } else if is::<ExpanderRow>(kind) {
            Some(self.expander_row(id, node, window, cx))
        } else if is::<RowSlot>(kind) {
            let children = node.children.iter().map(|c| self.node(*c, window, cx)).collect::<Vec<_>>();
            Some(div().flex().flex_none().children(children).into_any_element())
        } else {
            None
        }
    }

    fn form(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let p = node.props.downcast_ref::<FormProps>()?;
        let title = p.title.clone().map(|t| self.form_title(id, t));
        let children = node.children.iter().map(|c| self.node(*c, window, cx)).collect();
        Some(self.form_frame(id, title, p, children, window))
    }

    fn form_title(&self, id: NodeId, title: SharedString) -> AnyElement {
        let theme = self.theme();
        // WinUI sets a page's title in TitleLarge (28 px semibold); elsewhere the title style.
        let size = if theme.preset == Preset::Fluent { theme.type_scale.large_title } else { theme.type_scale.title };
        self.text_run(id, &title, Run::sized(size.as_f32()).weight(FontWeight::SEMIBOLD), None, None);
        div().flex_none().text_size(size).font_weight(FontWeight::SEMIBOLD).child(title).into_any_element()
    }

    /// The form scrolls itself, like AppKit's: rows past its height scroll under it rather than
    /// drawing over what follows. Its title scrolls with the rows unless pinned. The column in it is
    /// what `FormProps::width` holds narrow, so the scroll bar stays at the form's edge.
    fn form_frame(
        &self,
        id: NodeId,
        title: Option<AnyElement>,
        p: &FormProps,
        children: Vec<AnyElement>,
        window: &mut gpui::Window,
    ) -> AnyElement {
        let theme = self.theme();
        let s = &theme.spacing;
        let width = p.width.or((theme.preset == Preset::Adwaita).then_some(s.content_width));
        let column = || div().flex_none().w_full().mx_auto().when_some(width, |d, width| d.max_w(width));
        let edges = if p.fade_edges { Edges::Fade } else { Edges::Look };
        let page = div().id(ElementId::Integer(id.0)).overflow_y_scroll().flex().flex_col().p(s.md);
        let rows = column().flex().flex_col().gap(s.xl);
        match (title, p.title_pinned) {
            (Some(title), true) => {
                let page = self.scrolled(id, page.child(rows.children(children)), Fit::Flex, edges, window);
                let title = div().flex_none().w_full().px(s.md).pt(s.md).child(column().child(title));
                div().size_full().flex().flex_col().child(title).child(page).into_any_element()
            }
            (title, _) => {
                self.scrolled(id, page.child(rows.children(title).children(children)), Fit::Fill, edges, window)
            }
        }
    }

    fn form_section(
        &self,
        id: NodeId,
        node: &Node,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let p = node.props.downcast_ref::<FormSectionProps>()?;
        let theme = self.theme();
        let secondary = theme.text.secondary;
        // AdwPreferencesGroup's title is a `heading`: bold, in the window's text colour.
        let adwaita = theme.preset == Preset::Adwaita;
        let (weight, color) =
            if adwaita { (FontWeight::BOLD, theme.text.primary) } else { (FontWeight::SEMIBOLD, secondary) };
        if let Some(title) = &p.title {
            self.text_run(id, title, Run::BODY.weight(weight), Some(color), None);
        }
        let fill = Some(self.look().control);
        let rows = self.grounded(Ground::Raised, || {
            self.painted(id, fill, None, "form section", || self.divided(node, window, cx))
        });
        if let Some(footer) = &p.footer {
            self.text_run(id, footer, Run::sized(14.), Some(secondary), None);
        }
        let s = &theme.spacing;
        let title = p.title.clone().map(|t| div().mb(s.md).font_weight(weight).text_color(color).child(t));
        let footer = p.footer.clone().map(|t| div().mt(s.sm).text_sm().text_color(secondary).child(t));
        let card = self.card().children(rows);
        Some(div().flex().flex_col().flex_none().children(title).child(card).children(footer).into_any_element())
    }

    fn card(&self) -> gpui::Div {
        let (look, theme) = (self.look(), self.theme());
        let card = div().flex().flex_col().rounded(theme.radius.lg).border_1().bg(look.control);
        match theme.preset {
            Preset::Adwaita => boxed(&theme),
            // WinUI draws a card's stroke outside its fill, over the layer under it.
            Preset::Fluent => {
                card.border_color(nd_theme::color::over(crate::drawn::card_stroke(&theme), theme.surface.layer))
            }
            _ => card.border_color(look.border),
        }
    }

    /// The children of a card or an expander, with a line between each two that are rows.
    fn divided(&self, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(node.children.len() * 2);
        let mut after_row = false;
        for child in &node.children {
            let row = self.nodes.get(child).is_some_and(is_row);
            if row && after_row {
                out.push(self.divider(window));
            }
            out.push(self.node(*child, window, cx));
            after_row = row;
        }
        out
    }

    fn divider(&self, window: &gpui::Window) -> AnyElement {
        let theme = self.theme();
        let (color, inset) = match theme.preset {
            Preset::Adwaita => (theme.shade, theme.spacing.md),
            // SettingsExpander's items are divided from edge to edge.
            Preset::Fluent => (crate::drawn::card_stroke(&theme), px(0.)),
            _ => (self.look().border, theme.spacing.md),
        };
        div().flex_none().px(inset).child(hairline(Grid::of(window), color, false)).into_any_element()
    }

    /// An expander's header and the rows it shows, which libadwaita sets on a shade of the card.
    fn expander_row(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .id(ElementId::Integer(id.0))
            .children(self.divided(node, window, cx))
            .into_any_element()
    }

    fn ends(&self, id: NodeId) -> Ends {
        let Some((parent, at, last)) = self.nodes.get(&id).and_then(|n| {
            let parent = n.parent?;
            let siblings = &self.nodes.get(&parent)?.children;
            let at = siblings.iter().position(|c| *c == id)?;
            Some((parent, at, at + 1 == siblings.len()))
        }) else {
            return Ends::default();
        };
        let ends = Ends { top: at == 0, bottom: last };
        if self.nodes.get(&parent).is_some_and(is_expander) {
            let outer = self.ends(parent);
            return Ends { top: ends.top && outer.top, bottom: ends.bottom && outer.bottom };
        }
        ends
    }

    fn form_row(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut gpui::App) -> Option<AnyElement> {
        let p = node.props.downcast_ref::<FormRowProps>()?;
        let (press, chevron) = self.row_press(id, p, window, cx);
        let pressed = press.is_some();
        let mut parts =
            Parts { leading: None, text: div().into_any_element(), value: None, controls: Vec::new(), chevron };
        let mut accessory = None;
        for child in &node.children {
            let slot = self.nodes.get(child).and_then(|n| n.props.downcast_ref::<RowSlotProps>()).map(|p| p.slot);
            let element = self.node(*child, window, cx);
            if slot == Some(RowSlot::Leading) {
                parts.leading = Some(element);
                continue;
            }
            // Over the row's own press, so what is pressed in it does not press the row too.
            let element = if pressed {
                div().flex().flex_none().max_w_full().block_mouse_except_scroll().child(element).into_any_element()
            } else {
                element
            };
            match slot {
                Some(_) => accessory = Some(element),
                None => parts.controls.push(element),
            }
        }
        parts.text = self.row_text(id, p, accessory);
        parts.value = p.value.clone().map(|value| {
            let color = self.text_run(id, &value, Run::BODY, Some(self.theme().text.secondary), None);
            div().min_w_0().max_w_full().text_color(color).child(value).into_any_element()
        });
        let row = self.row_frame(parts);
        let faint = p.is_button() && !p.enabled;
        let row = row.when(faint, |row| row.opacity(super::FormLook::of(&self.theme()).disabled_opacity));
        Some(div().relative().flex_none().children(press).child(row).into_any_element())
    }

    /// What takes a press anywhere on a row that has an action, and the chevron that says so. It
    /// lies under the row's content as a sibling, so the controls in the row are not inside a button.
    fn row_press(
        &self,
        id: NodeId,
        p: &FormRowProps,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (Option<AnyElement>, Option<AnyElement>) {
        let theme = self.theme();
        let ends = self.ends(id);
        // Inside a bordered card, whose border the corners follow.
        let radius = if theme.preset == Preset::Adwaita { theme.radius.lg } else { theme.radius.lg - px(1.) };
        let area = || ends.round(div(), radius).absolute().inset_0().id(ElementId::Integer(id.0));
        let fills = move |d: gpui::Stateful<gpui::Div>, look: &super::FormLook| {
            let (hover, active) = match theme.preset {
                Preset::Adwaita => (look.text.opacity(0.04), look.text.opacity(0.08)),
                _ => (look.subtle_hover, look.subtle_active),
            };
            // Rows in System Settings take no hover.
            let hovers = theme.preset != Preset::MacOs;
            d.when(hovers, |d| d.hover(move |s| s.bg(hover))).active(move |s| s.bg(active))
        };
        let theme = self.theme();
        match p.action {
            RowAction::None => return (None, None),
            // WinUI's SettingsCard and System Settings leave the row of a switch alone.
            RowAction::Control if !matches!(theme.preset, Preset::Adwaita | Preset::Plain) => return (None, None),
            RowAction::Control => {
                let (backend, wake) = (self.backend.clone(), self.wake.clone());
                let look = super::FormLook::of(&theme);
                let area = fills(area(), &look).cursor(look.cursor).on_click(move |_, _, cx| {
                    backend.press_control_of(id);
                    wake(cx);
                });
                return (Some(area.into_any_element()), None);
            }
            RowAction::Activate | RowAction::Expand(_) => {}
        }
        let (ctl, _) = self.ctl(id, p.enabled, window, cx, || ());
        let look = ctl.look;
        let mut area = area().role(gpui::Role::Button).aria_label(p.label.clone());
        area = crate::a11y::noted(area, ctl.note.as_ref(), !p.enabled);
        if let Some(value) = &p.value {
            area = area.aria_value(value.clone());
        }
        let ink = theme.text.secondary;
        let chevron = match p.action {
            RowAction::Expand(open) => {
                area = area.aria_expanded(open);
                let closed = if theme.preset == Preset::MacOs { Glyph::ChevronRight } else { Glyph::ChevronDown };
                let opened = if theme.preset == Preset::MacOs { Glyph::ChevronDown } else { Glyph::ChevronUp };
                let sign = if open { opened } else { closed };
                if theme.preset == Preset::Adwaita {
                    let name = ElementId::NamedInteger("row-chevron".into(), id.0);
                    let stroke = nd_adwaita::button::STROKE;
                    morph(name, sign, CHEVRON, theme.text.primary, stroke, self.selection_time())
                } else {
                    glyph(sign, look.chevron_size, ink, look.glyph_stroke)
                }
            }
            _ if theme.preset == Preset::Adwaita => {
                glyph(Glyph::ChevronRight, CHEVRON, theme.text.primary, look.glyph_stroke)
            }
            _ => glyph(Glyph::ChevronRight, look.chevron_size, ink, look.glyph_stroke),
        };
        if !p.enabled {
            return (Some(area.into_any_element()), Some(chevron));
        }
        let (sink, action) = (ctl.sink.clone(), p.action);
        let area = pressable(fills(area, &look), &ctl).on_click(move |event, window, cx| {
            if !matches!(event, gpui::ClickEvent::Keyboard(_)) {
                sink.take_focus(window, cx);
            }
            match action {
                RowAction::Expand(open) => sink.send(RowExpanded { expanded: !open }, cx),
                _ => sink.send(RowActivated, cx),
            }
        });
        // Rows touch, so the ring lies inside this one.
        let ring = ctl.ring().then(|| {
            if look.focus_inner.is_some() {
                let inset = div().absolute().inset(px(4.)).child(focus_visual(look, look.radius));
                return inset.into_any_element();
            }
            let square = if ends.top || ends.bottom { radius } else { look.radius };
            rings::focus(look.grid, look.focus_ring, square, -look.grid.snap(px(2.)), look.ring_settles)
        });
        (Some(area.children(ring).into_any_element()), Some(chevron))
    }

    /// The label and help of a form row. They keep a line of their own when a value beside them has
    /// no room: the help wraps in whatever width that leaves and asks for none itself.
    fn row_text(&self, id: NodeId, p: &FormRowProps, accessory: Option<AnyElement>) -> AnyElement {
        let label = self.text_run(id, &p.label, Run::BODY, None, None);
        let help = p.help.clone().map(|h| {
            let color = self.text_run(id, &h, Run::sized(14.), Some(self.theme().text.secondary), None);
            div().w_0().min_w_full().text_sm().text_color(color).child(h)
        });
        let title = div().min_w_0().text_color(label).child(p.label.clone());
        let title = match accessory {
            Some(accessory) => {
                div().flex().flex_row().items_center().gap(self.theme().spacing.sm).child(title).child(accessory)
            }
            None => title,
        };
        div().flex_grow(1.).min_w_0().flex().flex_col().child(title).children(help).into_any_element()
    }

    fn row_frame(&self, parts: Parts) -> gpui::Div {
        let theme = self.theme();
        let gap = theme.spacing.md;
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(gap)
            .child(parts.text)
            .children(parts.value);
        row(&theme)
            .children(parts.leading)
            .child(text)
            .children(parts.controls)
            .children(parts.chevron.map(|chevron| div().flex_none().child(chevron)))
    }
}

impl crate::GpuiBackend {
    /// A press on a row whose control it is for: what the control would report for one of its own.
    fn press_control_of(&self, row: NodeId) {
        let state = self.state.borrow();
        let Some(control) = nd_ui::semantics::noted_control(&*state, row) else { return };
        let Some(node) = state.nodes.get(&control) else { return };
        if let NodeKind::Widget(w) = node.kind
            && let Some(Ok(event)) = w.respond(&*node.props, &SemanticAction::Click)
        {
            state.events.emitter(control).emit_boxed(event);
        }
    }
}
