//! Window tabs and Adwaita document strips share the `AdwTabBar` look. Other presets attach
//! document tabs to the content below. The switcher and overview follow `AdwInlineViewSwitcher`
//! and `AdwTabOverview`. Colours and metrics come from the theme ([`TabLook`]).
//!
//! The builders are pure, as in [`crate::nav`]: a model, a theme and optional input handlers in,
//! an element out. The host and the strip's arm wire the handlers; goldens render them as they
//! are.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use nd_components::{TabAddRequested, TabChanged, TabCloseRequested, TabMenuRequested, TabStripProps, TabStyle};
use nd_core::{NodeId, Rect};
use nd_gpui::gpui::{
    self, AnyElement, AvailableSpace, Bounds, BoxShadow, ElementId, FontWeight, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent, ParentElement, Pixels,
    Refineable, SharedString, StatefulInteractiveElement, Styled, WindowControlArea, anchored, deferred, div, point,
    px,
};
use nd_theme::Theme;

use crate::nav::{Marks, OnInput};
use crate::render::Build;
use nd_adwaita::selection::{Kept, track_in, underline};

/// What the drawn tabs read from the theme. One constructor, as [`crate::forms`]' `FormLook`.
#[derive(Clone, Copy, Debug)]
pub struct TabLook {
    /// Height of a tab, a toggle track and the bar's end buttons.
    pub tab_height: Pixels,
    /// Space between the bar's edge and its tabs, and inside a toggle track.
    pub padding: Pixels,
    /// Horizontal space inside a tab and a toggle.
    pub inset: Pixels,
    pub radius: Pixels,
    /// Side of a tab's close button.
    pub button: Pixels,
    pub text_size: Pixels,
    /// The tab count inside the overview button.
    pub count_size: Pixels,
    pub background: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    /// Attached tabs: the strip is the header's surface, the selected tab the content's.
    pub strip: Hsla,
    pub strip_hover: Hsla,
    pub content: Hsla,
    pub text: Hsla,
    pub disabled_text: Hsla,
    pub separator: Hsla,
    pub border: Hsla,
    /// A toggle group's track, and the selected toggle raised off it.
    pub track: Hsla,
    pub raised: Hsla,
    /// The selected card of the overview.
    pub focus: Hsla,
    pub card: Hsla,
    pub shadow: Hsla,
    /// Gaps of the overview grid and its margin.
    pub grid_gap: Pixels,
    pub margin: Pixels,
    /// WinUI's TabView for attached tabs under the Fluent preset; `None` draws `AdwTabBar`'s.
    pub fluent: Option<FluentTabs>,
}

/// Width of an overview card, and the height of its thumbnail.
const CARD_WIDTH: f32 = 220.;
const THUMBNAIL_HEIGHT: f32 = 140.;

/// WinUI's TabView (TabView_themeresources.xaml): tabs of their own width with left-aligned
/// Caption titles, a close button on each, 8 px corners on the selected tab and 4 px ears where
/// it meets the strip's line.
#[derive(Clone, Copy, Debug)]
pub struct FluentTabs {
    /// TabViewItemMaxWidth and TabViewItemMinWidth.
    pub width: (Pixels, Pixels),
    /// TabViewItemMinHeight, the strip's line running along the bottom row of the others.
    pub height: Pixels,
    /// TabViewHeaderPadding above the tabs, and as much before them.
    pub margin: Pixels,
    pub radius: Pixels,
    /// Caption: 12 on a 16 px line.
    pub text_size: Pixels,
    pub line_height: Pixels,
    /// An unselected tab's title (TextFillColorSecondary).
    pub idle_text: Hsla,
    /// An unselected tab pressed (LayerOnMicaBaseAltFillColorDefault).
    pub pressed: Hsla,
    /// The selected tab's outline and the strip's line (CardStrokeColorDefault).
    pub stroke: Hsla,
    /// The close and add buttons' subtle fills.
    pub button_hover: Hsla,
    pub button_pressed: Hsla,
}

impl TabLook {
    /// `background` is what the bar sits on; the bar paints it, so the tabs read the same over any
    /// content.
    pub fn of(theme: &Theme) -> Self {
        let background = theme.surface.base;
        // libadwaita fills the selected tab with a tenth of the text colour and the hovered
        // one with a little less.
        let selected = theme.hover(background);
        let strip = theme.surface.sidebar;
        let dark = theme.is_dark();
        let fluent = (theme.preset == nd_theme::Preset::Fluent).then(|| {
            let form = crate::forms::FormLook::fluent(theme);
            FluentTabs {
                width: (px(240.), px(100.)),
                height: px(32.),
                margin: px(8.),
                radius: theme.radius.lg,
                text_size: theme.type_scale.caption,
                line_height: px(16.),
                idle_text: theme.text.secondary,
                pressed: if dark { gpui::rgba(0x3a3a3a73).into() } else { gpui::rgba(0xffffffb3).into() },
                stroke: crate::drawn::card_stroke(theme),
                button_hover: form.subtle_hover,
                button_pressed: form.subtle_active,
            }
        });
        // LayerOnMicaBaseAltFillColorSecondary under the pointer, SolidBackgroundFillColorTertiary
        // for the selected tab and DividerStrokeColorDefault between tabs.
        let (strip_hover, content, separator) = match fluent {
            Some(_) if dark => {
                (gpui::rgba(0xffffff0f).into(), gpui::rgb(0x282828).into(), gpui::rgba(0xffffff15).into())
            }
            Some(_) => (gpui::rgba(0x0000000a).into(), gpui::rgb(0xf9f9f9).into(), gpui::rgba(0x0000000f).into()),
            None => (theme.hover(strip), theme.surface.base, theme.separator),
        };
        Self {
            tab_height: theme.control.regular,
            padding: theme.spacing.xs,
            inset: theme.spacing.md,
            radius: theme.radius.md,
            button: theme.control.small,
            text_size: theme.type_scale.body,
            count_size: theme.type_scale.caption,
            background,
            hover: nd_theme::color::mix(background, selected, 0.6),
            selected,
            strip,
            strip_hover,
            content,
            text: theme.text.primary,
            disabled_text: theme.disabled(theme.text.primary),
            separator,
            border: theme.border.subtle,
            track: selected,
            // The active toggle stands off the track: the raised surface on light schemes, where
            // it is lighter than the track, the raised hover surface on dark ones.
            raised: if theme.is_dark() { theme.surface.raised_hover } else { theme.surface.raised },
            focus: theme.focus_ring,
            card: theme.surface.thumbnail,
            shadow: theme.scrim,
            grid_gap: theme.spacing.lg,
            margin: theme.spacing.xl,
            fluent,
        }
    }

    /// The bar's height: the tabs, the padding around them and the bottom hairline.
    pub fn bar_height(&self) -> f32 {
        self.tab_height.as_f32() + 2. * self.padding.as_f32() + 1.
    }
}

/// One tab as the drawn bar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct BarTab {
    /// Tells it from the other tabs of the bar, wherever it is among them.
    pub id: SharedString,
    pub title: SharedString,
    pub closable: bool,
}

/// A bar to draw.
#[derive(Clone, Debug)]
pub struct Bar {
    pub tabs: Vec<BarTab>,
    pub selected: Option<usize>,
    /// Shows a `+` after the tabs.
    pub add: bool,
    /// Shows the overview button with the tab count.
    pub overview: bool,
    pub enabled: bool,
    /// Room the window's own controls take at the leading and trailing end, for a bar at the
    /// top of the window.
    pub insets: (f32, f32),
    /// Empty parts of the bar move the window.
    pub drag_region: bool,
    pub label: Option<SharedString>,
    /// A document strip. Outside Adwaita the selected tab opens into the content below.
    pub attached: bool,
    /// A right click on a tab reports [`BarInput::Menu`] instead of passing to the bar's parent.
    pub menus: bool,
}

/// How far a Fluent strip's tabs are scrolled, kept across renders.
#[derive(Clone, Default)]
pub(crate) struct TabScroll {
    handle: gpui::ScrollHandle,
    /// The selected tab last scrolled to, its index and the room it had. The strip leaves the
    /// scroll to the user until one of them changes.
    revealed: Rc<RefCell<Option<(SharedString, usize, Pixels)>>>,
    /// How far the tabs scroll at most.
    limit: Rc<Cell<Pixels>>,
    /// Scrolls on while a scroll button is held.
    held: Rc<RefCell<Option<gpui::Task<()>>>>,
}

/// TabView's `c_scrollAmount`, and the Delay and Interval of its scroll buttons.
const SCROLL_STEP: Pixels = px(50.);
const SCROLL_DELAY: Duration = Duration::from_millis(50);
const SCROLL_INTERVAL: Duration = Duration::from_millis(100);

impl TabScroll {
    /// Brings the tab `key` at `index`, from `left` to `right` in the row, into a view `room` wide
    /// with what fits of its ears. One already in view stays where it is, its ears cut or not: a
    /// press selects it, and a second must land on the same part of it. A tab wider than the view
    /// shows its leading edge.
    fn reveal(&self, key: SharedString, index: usize, room: Pixels, left: Pixels, right: Pixels) {
        let now = Some((key, index, room));
        if *self.revealed.borrow() == now {
            return;
        }
        let at = self.handle.offset().x;
        if left + at < px(0.) || right + at > room {
            let ear = ((room - (right - left)) / 2.).min(EAR).max(px(0.));
            self.handle.set_offset(point(at.min(room - right - ear).max(ear - left), px(0.)));
        }
        self.revealed.replace(now);
    }

    /// The tabs all fit.
    fn rest(&self) {
        self.handle.set_offset(point(px(0.), px(0.)));
        self.limit.set(px(0.));
        self.revealed.take();
        self.held.take();
    }

    /// Holds the scroll to what a view leaves of the tabs, `limit`.
    fn fit(&self, limit: Pixels) {
        self.limit.set(limit);
        self.handle.set_offset(point(self.handle.offset().x.min(px(0.)).max(-limit), px(0.)));
    }

    /// Whether there are tabs to scroll to, towards the last or the first.
    fn more(&self, forward: bool) -> bool {
        let at = -self.handle.offset().x;
        if forward { at < self.limit.get() - px(0.1) } else { at > px(0.1) }
    }

    fn step(&self, forward: bool) {
        let by = if forward { -SCROLL_STEP } else { SCROLL_STEP };
        self.handle.set_offset(point(self.handle.offset().x + by, px(0.)));
        self.fit(self.limit.get());
    }

    /// A press on the scroll button at `button`: steps now, then on while the pointer holds it
    /// there. A pointer that leaves the button pauses it, as a WinUI RepeatButton does.
    fn hold(&self, forward: bool, button: Bounds<Pixels>, window: &mut gpui::Window, cx: &mut gpui::App) {
        self.step(forward);
        window.refresh();
        let handle = window.window_handle();
        // Without `held`, which would keep the task it holds alive.
        let scroll = TabScroll { held: Rc::default(), ..self.clone() };
        let task = cx.spawn(async move |cx| {
            let mut wait = SCROLL_DELAY;
            loop {
                cx.background_executor().timer(wait).await;
                wait = SCROLL_INTERVAL;
                let more = handle.update(cx, |_, window, _| {
                    if button.contains(&window.mouse_position()) {
                        scroll.step(forward);
                        window.refresh();
                    }
                    scroll.more(forward)
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        });
        self.held.replace(Some(task));
    }
}

/// What moves in a bar: the selected tab's fill, and a Fluent strip's tabs past its width.
#[derive(Clone, Default)]
pub(crate) struct Motion {
    /// The frame's time, or `None` for no motion.
    pub time: Option<f64>,
    /// The selected tab's identity. Its index changes as the tabs before it come and go.
    pub key: SharedString,
    pub kept: Option<Kept<SharedString>>,
    pub scroll: TabScroll,
}

impl Motion {
    /// The tabs' row with `face` under the child at `selected`.
    fn track(self, selected: Option<usize>, face: gpui::Div) -> gpui::Div {
        let Some(i) = selected else {
            self.kept.inspect(|kept| drop(kept.take()));
            return div();
        };
        track_in((self.key, i), face, self.time, None, self.kept, move |items| items.get(i).copied())
    }
}

/// Input on a drawn bar or switcher.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BarInput {
    /// A press on a tab, in window coordinates: libadwaita selects on press, and a drag may
    /// follow.
    Press(usize, gpui::Point<Pixels>),
    Close(usize),
    Add,
    Overview,
    /// A right click on a tab, in window coordinates.
    Menu(usize, gpui::Point<Pixels>),
}

fn menu_press(
    on_input: &OnInput<BarInput>,
    i: usize,
) -> impl Fn(&MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    let on_input = on_input.clone();
    move |event, window, cx| {
        cx.stop_propagation();
        crate::window_handle::keep(cx);
        on_input(BarInput::Menu(i, event.position), window, cx);
    }
}

/// Where the last paint put a bar's parts, in window coordinates, by tab index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarLayout {
    pub bar: Option<Rect>,
    pub tabs: Vec<Rect>,
    pub closes: Vec<Option<Rect>>,
    pub add: Option<Rect>,
    pub overview: Option<Rect>,
    /// A Fluent strip's scroll buttons, while its tabs do not fit.
    pub back: Option<Rect>,
    pub forward: Option<Rect>,
    /// The overview's cards, while it is open.
    pub cards: Vec<Rect>,
}

pub type LayoutSink = Rc<RefCell<BarLayout>>;

pub(crate) fn contains(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.origin.x && y >= r.origin.y && x < r.origin.x + r.size.width && y < r.origin.y + r.size.height
}

/// Records what shows of the bounds GPUI laid its child out at.
struct Measured {
    inner: AnyElement,
    sink: Box<dyn Fn(Rect)>,
    /// Leaves the child out, its input too, where what holds it cuts off its side.
    whole: bool,
}

impl IntoElement for Measured {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Measured {
    type RequestLayoutState = ();
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, ()) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> bool {
        let clip = window.content_mask().bounds;
        if self.whole && (bounds.left() < clip.left() || bounds.right() > clip.right()) {
            return false;
        }
        let shown = bounds.intersect(&clip);
        (self.sink)(Rect::new(
            shown.origin.x.as_f32(),
            shown.origin.y.as_f32(),
            shown.size.width.as_f32(),
            shown.size.height.as_f32(),
        ));
        self.inner.prepaint(window, cx);
        true
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        drawn: &mut bool,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        if *drawn {
            self.inner.paint(window, cx);
        }
    }
}

fn measured(
    inner: impl IntoElement,
    sink: Option<&LayoutSink>,
    f: impl Fn(&mut BarLayout, Rect) + 'static,
) -> AnyElement {
    match sink {
        Some(sink) => {
            let sink = sink.clone();
            let sink = Box::new(move |r| f(&mut sink.borrow_mut(), r));
            Measured { inner: inner.into_any_element(), sink, whole: false }.into_any_element()
        }
        None => inner.into_any_element(),
    }
}

fn flat_button(id: ElementId, look: &TabLook, hover: Hsla, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .flex_none()
        .size(look.tab_height)
        .flex()
        .items_center()
        .justify_center()
        .rounded(look.radius)
        .hover(move |s| s.bg(hover))
}

/// The ears of a selected Fluent tab at either end stand out of the tabs' own width.
const EAR: Pixels = px(6.);

/// The room between a Fluent strip's tabs and the buttons after them.
const FLUENT_GAP: Pixels = px(6.);

/// A Fluent strip's tabs with what follows them. Tabs that do not fit at their least width scroll
/// between two buttons, as WinUI's TabView shows them.
struct FluentRow {
    key: SharedString,
    f: FluentTabs,
    look: TabLook,
    row: AnyElement,
    /// The add and overview buttons, and the room they take with the gaps before them.
    ends: Vec<AnyElement>,
    ends_width: Pixels,
    count: usize,
    selected: Option<(SharedString, usize)>,
    enabled: bool,
    scroll: TabScroll,
    sink: Option<LayoutSink>,
}

impl FluentRow {
    fn view(self) -> AnyElement {
        let height = self.f.height;
        let natural = (self.f.width.0 + px(1.)) * self.count as f32 + self.ends_width;
        // Which of the two it is depends on the width, which only prepaint knows.
        gpui::canvas(
            move |room, window, cx| {
                let mut row = self.laid_out(room);
                row.prepaint_as_root(room.origin, room.size.map(AvailableSpace::Definite), window, cx);
                row
            },
            |_, mut row, window, cx| row.paint(window, cx),
        )
        .w(natural)
        .min_w_0()
        .h(height)
        .into_any_element()
    }

    fn laid_out(self, room: Bounds<Pixels>) -> AnyElement {
        let slot = self.f.width.1 + px(1.);
        let least = slot * self.count as f32;
        let row = div().flex().items_start().gap(FLUENT_GAP).w(room.size.width).h(room.size.height);
        let tabs = div()
            .id(ElementId::Name(format!("{}-tabs", self.key).into()))
            .flex()
            .min_w_0()
            .occlude()
            .overflow_hidden()
            .overflow_x_scroll()
            .track_scroll(&self.scroll.handle)
            .child(self.row);
        if least <= room.size.width - self.ends_width {
            self.scroll.rest();
            return row.child(div().flex().min_w_0().mx(-EAR).child(tabs)).children(self.ends).into_any_element();
        }
        let button = gpui::size(px(32.), px(24.));
        let view = (room.size.width - self.ends_width - button.width * 2.).max(px(0.));
        if let Some((key, i)) = self.selected {
            let left = EAR + slot * i as f32;
            self.scroll.reveal(key, i, view, left, left + self.f.width.1);
        }
        self.scroll.fit((least + EAR * 2. - view).max(px(0.)));
        if !self.enabled {
            self.scroll.held.take();
        }
        let top = self.f.height - px(27.);
        let scroll_button = |forward: bool| {
            let enabled = self.enabled && self.scroll.more(forward);
            let (name, icon) = if forward {
                ("forward", crate::forms::glyph::Glyph::ChevronRight)
            } else {
                ("back", crate::forms::glyph::Glyph::ChevronLeft)
            };
            let x = if forward { button.width + view } else { px(0.) };
            let at = Bounds::new(room.origin + point(x, top), button);
            let ink = if enabled { self.f.idle_text } else { self.look.disabled_text };
            let (hover, pressed) = (self.f.button_hover, self.f.button_pressed);
            let (scroll, held, held_out) = (self.scroll.clone(), self.scroll.held.clone(), self.scroll.held.clone());
            let element = div()
                .id(ElementId::Name(format!("{}-{name}", self.key).into()))
                .flex_none()
                .w(button.width)
                .h(button.height)
                .mt(top)
                .flex()
                .items_center()
                .justify_center()
                .rounded(self.look.radius)
                .occlude()
                .when(enabled, |e| e.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    if enabled {
                        scroll.hold(forward, at, window, cx);
                    }
                })
                .on_mouse_up(MouseButton::Left, move |_, _, _| drop(held.take()))
                .on_mouse_up_out(MouseButton::Left, move |_, _, _| drop(held_out.take()))
                .child(crate::forms::glyph::glyph(icon, px(8.), ink, px(1.)));
            measured(element, self.sink.as_ref(), move |l, r| {
                *(if forward { &mut l.forward } else { &mut l.back }) = Some(r);
            })
        };
        let (back, forward) = (scroll_button(false), scroll_button(true));
        row.child(div().flex_none().flex().child(back).child(tabs.flex_none().w(view)).child(forward))
            .children(self.ends)
            .into_any_element()
    }
}

/// The drawn `AdwTabBar`: tabs sharing the bar's width, the selected one filled, a close button
/// on the selected and the hovered tab, separators between unselected neighbours, and the
/// `+` and overview buttons at the end.
pub fn tab_bar_view(
    key: &str,
    bar: &Bar,
    theme: &Theme,
    on_input: Option<OnInput<BarInput>>,
    sink: Option<LayoutSink>,
    marks: &Marks,
) -> AnyElement {
    tab_bar_at(key, bar, theme, on_input, sink, marks, Motion::default())
}

pub(crate) fn tab_bar_at(
    key: &str,
    bar: &Bar,
    theme: &Theme,
    on_input: Option<OnInput<BarInput>>,
    sink: Option<LayoutSink>,
    marks: &Marks,
    motion: Motion,
) -> AnyElement {
    let look = TabLook::of(theme);
    let on_input = on_input.filter(|_| bar.enabled);
    let text = if bar.enabled { look.text } else { look.disabled_text };
    let regular = FontWeight::NORMAL;
    if let Some(sink) = &sink {
        *sink.borrow_mut() = BarLayout {
            tabs: vec![Rect::default(); bar.tabs.len()],
            closes: vec![None; bar.tabs.len()],
            ..BarLayout::default()
        };
    }
    let attached = bar.attached && theme.preset != nd_theme::Preset::Adwaita;
    let fluent = look.fluent.filter(|_| attached);
    let (background, hover, selected_fill) = if attached {
        (look.strip, look.strip_hover, look.content)
    } else {
        (look.background, look.hover, look.selected)
    };
    marks.fill("tab bar", background, &[]);
    let under = [background];
    // An attached selected tab runs down over the bar's padding and bottom line.
    let tall = fluent.map_or(look.tab_height + look.padding + px(1.), |f| f.height);
    let text_size = fluent.map_or(look.text_size, |f| f.text_size);
    let face = if let Some(f) = fluent {
        // The fillets where the tab's sides turn into the strip's line: the tab's fill
        // with a quarter of a stroked circle in the strip's colour cut from it.
        let ear = |left: bool| {
            let cut = div().absolute().size(px(8.)).top(px(-4.)).rounded_full().bg(background);
            let cut = if left { cut.left(px(-4.)) } else { cut.right(px(-4.)) };
            let ear = div().absolute().bottom_0().w(px(5.)).h(px(4.)).overflow_hidden().bg(selected_fill);
            let ear = if left { ear.left(px(-5.)) } else { ear.right(px(-5.)) };
            ear.child(cut.border_1().border_color(f.stroke))
        };
        div()
            .relative()
            .rounded_t(f.radius)
            .bg(selected_fill)
            .border_t_1()
            .border_l_1()
            .border_r_1()
            .border_color(gpui::transparent_black())
            // GPUI draws a div's own border over its children, so the outline is a child
            // whose sides stop where the ears' arcs take over. WinUI's sits over the strip
            // rather than the tab's fill.
            .child(
                div()
                    .absolute()
                    .top(px(-1.))
                    .left(px(-1.))
                    .right(px(-1.))
                    .bottom(px(4.))
                    .rounded_t(f.radius)
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_color(nd_theme::color::over(f.stroke, background)),
            )
            .child(ear(true))
            .child(ear(false))
    } else if attached {
        div().rounded_t(look.radius).bg(selected_fill).border_t_1().border_l_1().border_r_1().border_color(look.border)
    } else {
        div().rounded(look.radius).bg(selected_fill)
    };
    let (scroll, selected_key) = (motion.scroll.clone(), motion.key.clone());
    let mut row = motion
        .track(bar.selected.map(|i| i * 2), face)
        .flex()
        .flex_row()
        .map(|r| match fluent {
            // WinUI's tabs keep their own width, so the add button follows the last one, and
            // scroll once they are at their least. Each has a separator after it.
            Some(f) => r.px(EAR).min_w((f.width.1 + px(1.)) * bar.tabs.len() as f32 + EAR * 2.),
            // More tabs than fit even at their least would run over what follows the row, the
            // window controls included.
            None => r.flex_1().min_w_0().occlude().overflow_hidden(),
        })
        .map(|r| if attached { r.items_start().h(tall) } else { r.items_center().h(look.tab_height) });
    for (i, tab) in bar.tabs.iter().enumerate() {
        let selected = bar.selected == Some(i);
        let next_selected = bar.selected == Some(i + 1);
        let group: SharedString = format!("{key}-tab-{i}").into();
        let mut tab_under = under.to_vec();
        if selected {
            marks.fill("selected tab", selected_fill, &under);
            tab_under.push(selected_fill);
        }
        let ink = match fluent {
            Some(f) if bar.enabled && !selected => f.idle_text,
            _ => text,
        };
        marks.text(&tab.title, ink, &tab_under, text_size, regular);
        let close = tab.closable.then(|| {
            marks.text("\u{00d7}", text, &tab_under, text_size, regular);
            let button = div()
                .id(ElementId::Name(format!("{key}-close-{}", tab.id).into()))
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(format!("Close {}", tab.title)))
                .flex_none()
                .flex()
                .items_center()
                .justify_center();
            let mut button = match fluent {
                // TabViewCloseButtonStyle: 32 by 24 after a 4 px margin, on every tab.
                Some(f) => button
                    .w(px(32.))
                    .h(px(24.))
                    .ml(px(4.))
                    .rounded(look.radius)
                    .hover(move |s| s.bg(f.button_hover))
                    .active(move |s| s.bg(f.button_pressed))
                    .child(crate::forms::glyph::glyph(crate::forms::glyph::Glyph::Clear, px(12.), text, px(1.))),
                None => {
                    let hover = theme.hover(if selected { selected_fill } else { hover });
                    let button = button.size(look.button).rounded_full().hover(move |s| s.bg(hover)).child("\u{00d7}");
                    if selected { button } else { button.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)) }
                }
            };
            if let Some(on_input) = on_input.clone() {
                button = button.on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_input(BarInput::Close(i), window, cx);
                });
            }
            let sink = sink.clone();
            let sink = Box::new(move |r| {
                if let Some(sink) = &sink
                    && let Some(slot) = sink.borrow_mut().closes.get_mut(i)
                {
                    *slot = Some(r);
                }
            });
            Measured { inner: button.into_any_element(), sink, whole: true }.into_any_element()
        });
        let mut element = div()
            .id(ElementId::Name(format!("{key}-tab-{}", tab.id).into()))
            .group(group.clone())
            .role(gpui::Role::Tab)
            .aria_label(tab.title.clone())
            .aria_selected(selected)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .text_size(text_size)
            .when_some(fluent, |e, f| e.natural_line_height(f.line_height))
            .text_color(ink);
        element = match fluent {
            // TabViewItemHeaderPadding: 8 before the title, 4 after the close button or 8 without.
            Some(f) => element
                .w(f.width.0)
                .min_w(f.width.1)
                .h(f.height - px(1.))
                .pl(px(8.))
                .pr(px(if tab.closable { 4. } else { 8. }))
                .child(div().flex_1().min_w_0().truncate().child(tab.title.clone()))
                .children(close),
            None => {
                let title =
                    div().flex_1().min_w_0().flex().justify_center().child(div().truncate().child(tab.title.clone()));
                let element = element.flex_1().min_w_0().overflow_hidden().h(look.tab_height);
                match close {
                    // The button outlasts everything before it as the tab narrows. The tab's padding is
                    // all before the title, where the button may cover it.
                    Some(close) if selected => element
                        .justify_end()
                        .pl(look.padding * 2.)
                        .child(div().flex_shrink_1().min_w_0().w(look.button))
                        .child(title.pr(look.padding))
                        .child(close)
                        .child(div().flex_shrink(0.01).min_w_0().w(look.padding)),
                    // The close button's width on the leading side too, so the title centres in the tab.
                    close => element
                        .px(look.padding)
                        .gap(look.padding)
                        .child(div().flex_none().w(look.button))
                        .child(title)
                        .child(close.unwrap_or_else(|| div().flex_none().w(look.button).into_any_element())),
                }
            }
        };
        element = match (selected, fluent) {
            (true, Some(f)) => {
                // TabViewSelectedItemHeaderMargin: 1 px over each neighbour.
                element
                    .w(f.width.0 + px(2.))
                    .min_w(f.width.1 + px(2.))
                    .mx(px(-1.))
                    .h(f.height)
                    .pb(px(1.))
                    .rounded_t(f.radius)
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_color(gpui::transparent_black())
            }
            (false, Some(f)) => {
                element.rounded_t(f.radius).hover(move |s| s.bg(hover)).active(move |s| s.bg(f.pressed))
            }
            (true, None) if attached => element
                .h(tall)
                .pb(look.padding)
                .rounded_t(look.radius)
                .border_t_1()
                .border_l_1()
                .border_r_1()
                .border_color(gpui::transparent_black()),
            (true, None) => element.rounded(look.radius),
            (false, None) => element.rounded(look.radius).hover(move |s| s.bg(hover)),
        };
        if let Some(on_input) = on_input.clone() {
            let press = on_input.clone();
            let closes = sink.clone();
            element = element
                .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                    let on_close = closes.as_ref().is_some_and(|s| {
                        s.borrow()
                            .closes
                            .get(i)
                            .copied()
                            .flatten()
                            .is_some_and(|r| contains(&r, event.position.x.as_f32(), event.position.y.as_f32()))
                    });
                    if !on_close {
                        press(BarInput::Press(i, event.position), window, cx);
                    }
                })
                .when(bar.menus, |e| e.on_mouse_down(MouseButton::Right, menu_press(&on_input, i)))
                // A Fluent strip scrolls with the finger.
                .when(fluent.is_none(), |e| {
                    e.on_scroll(|event, _, cx| {
                        if crate::window_handle::finger_drags(event) {
                            cx.stop_propagation();
                            crate::window_handle::keep(cx);
                        }
                    })
                })
                .when_some(tab.closable.then_some(()), |e, ()| {
                    e.on_mouse_down(MouseButton::Middle, |_, _, cx| crate::window_handle::keep(cx))
                        .on_mouse_up(MouseButton::Middle, move |_, window, cx| on_input(BarInput::Close(i), window, cx))
                });
        }
        row = row.child(measured(element, sink.as_ref(), move |l, r| {
            if let Some(slot) = l.tabs.get_mut(i) {
                *slot = r;
            }
        }));
        // WinUI keeps the separator after the last tab, before the add button.
        if i + 1 < bar.tabs.len() || fluent.is_some() {
            let shown = !selected && !next_selected;
            if shown {
                marks.fill("tab separator", look.separator, &under);
            }
            // TabViewItemSeparatorMargin: 8 above and below on a 32 px tab.
            let (tall, top) = match fluent {
                Some(_) => (px(16.), px(8.)),
                None => (look.tab_height - look.inset, look.inset / 2.),
            };
            row = row.child(
                div().flex_none().w(px(1.)).h(tall).when(attached, |d| d.mt(top)).when(shown, |d| d.bg(look.separator)),
            );
        }
    }
    let mut bar_row = div()
        .id(ElementId::Name(format!("{key}-bar").into()))
        .role(gpui::Role::TabList)
        .aria_label(bar.label.clone().unwrap_or_else(|| "Tabs".into()))
        .w_full()
        .flex_none()
        .h(fluent.map_or(px(look.bar_height()), |f| f.margin + f.height))
        .flex()
        .flex_row()
        .gap(look.padding)
        .pl(fluent.map_or(look.padding, |f| f.margin) + px(bar.insets.0))
        .pr(look.padding + px(bar.insets.1))
        .bg(background)
        .text_color(text)
        .map(|b| {
            if attached {
                // The line goes first so the selected tab paints over its stretch of it.
                let stroke = fluent.map_or(look.border, |f| f.stroke);
                let line = div().absolute().left_0().right_0().bottom_0().h(px(1.)).bg(stroke);
                b.relative().items_start().pt(fluent.map_or(look.padding, |f| f.margin)).child(line)
            } else {
                b.items_center().border_b_1().border_color(look.border)
            }
        });
    let mut ends = Vec::new();
    if bar.add {
        marks.text("+", text, &under, look.text_size, regular);
        let add_hover = fluent.map_or(hover, |f| f.button_hover);
        let add = flat_button(ElementId::Name(format!("{key}-add").into()), &look, add_hover, "New Tab").occlude();
        let mut add = match fluent {
            // TabViewItemAddButton: 32 by 24, 3 px off the strip's line.
            Some(f) => add
                .w(px(32.))
                .h(px(24.))
                .mt(f.height - px(27.))
                .active(move |s| s.bg(f.button_pressed))
                .child(crate::forms::glyph::glyph(crate::forms::glyph::Glyph::Plus, px(12.), text, px(1.))),
            None => add.text_size(look.text_size).child("+"),
        };
        if let Some(on_input) = on_input.clone() {
            add = add.on_click(move |_, window, cx| on_input(BarInput::Add, window, cx));
        }
        ends.push(measured(add, sink.as_ref(), |l, r| l.add = Some(r)));
    }
    if bar.overview {
        let count = bar.tabs.len().to_string();
        marks.text(&count, text, &under, look.count_size, FontWeight::BOLD);
        let side = look.button - look.padding * 2.;
        let mut button = flat_button(ElementId::Name(format!("{key}-overview").into()), &look, hover, "Show All Tabs")
            .occlude()
            .child(
                div()
                    .size(side)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius.sm)
                    .border_2()
                    .border_color(text)
                    .text_size(look.count_size)
                    .font_weight(FontWeight::BOLD)
                    .child(count),
            );
        if let Some(on_input) = on_input.clone() {
            button = button.on_click(move |_, window, cx| on_input(BarInput::Overview, window, cx));
        }
        ends.push(measured(button, sink.as_ref(), |l, r| l.overview = Some(r)));
    }
    bar_row = match fluent {
        Some(f) => {
            let widths = [bar.add.then_some(px(32.)), bar.overview.then_some(look.tab_height)];
            let row = FluentRow {
                key: key.to_owned().into(),
                f,
                look,
                row: row.into_any_element(),
                ends,
                ends_width: widths.into_iter().flatten().fold(px(0.), |sum, w| sum + w + FLUENT_GAP),
                count: bar.tabs.len(),
                selected: bar.selected.map(|i| (selected_key, i)),
                enabled: bar.enabled,
                scroll,
                sink: sink.clone(),
            };
            bar_row.child(row.view())
        }
        None => bar_row.child(row).children(ends),
    };
    if bar.drag_region && crate::window_handle::applies(theme.preset) {
        bar_row = bar_row
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, crate::window_handle::press_bar)
            .child(crate::window_handle::window_handle());
    } else if bar.drag_region {
        bar_row = bar_row
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, crate::render::press_title_bar)
            .on_scroll(crate::render::pan_title_bar);
    }
    measured(bar_row, sink.as_ref(), |l, r| l.bar = Some(r))
}

/// The drawn `AdwInlineViewSwitcher`: a toggle group whose selected toggle is raised off the
/// track. The track's radius is the toggles' plus its padding, so the corners nest.
pub fn switcher_view(
    key: &str,
    bar: &Bar,
    theme: &Theme,
    on_input: Option<OnInput<BarInput>>,
    sink: Option<LayoutSink>,
    marks: &Marks,
) -> AnyElement {
    switcher_at(key, bar, theme, on_input, sink, marks, Motion::default())
}

pub(crate) fn switcher_at(
    key: &str,
    bar: &Bar,
    theme: &Theme,
    on_input: Option<OnInput<BarInput>>,
    sink: Option<LayoutSink>,
    marks: &Marks,
    motion: Motion,
) -> AnyElement {
    let look = TabLook::of(theme);
    let on_input = on_input.filter(|_| bar.enabled);
    let text = if bar.enabled { look.text } else { look.disabled_text };
    if let Some(sink) = &sink {
        *sink.borrow_mut() = BarLayout {
            tabs: vec![Rect::default(); bar.tabs.len()],
            closes: vec![None; bar.tabs.len()],
            ..BarLayout::default()
        };
    }
    if theme.preset == nd_theme::Preset::Fluent {
        return selector_switcher(key, bar, theme, on_input, sink, marks, motion);
    }
    let toggle_height = look.tab_height - look.padding * 2.;
    let views = nd_adwaita::group::Switcher::of(theme);
    marks.fill("view switcher", views.track, &[]);
    let track = motion.track(bar.selected, views.active(look.padding));
    let mut track = views
        .track(track, toggle_height, look.padding)
        .id(ElementId::Name(format!("{key}-switcher").into()))
        .role(gpui::Role::TabList)
        .aria_label(bar.label.clone().unwrap_or_else(|| "Views".into()))
        .text_size(look.text_size)
        .text_color(text);
    for (i, tab) in bar.tabs.iter().enumerate() {
        let selected = bar.selected == Some(i);
        let mut under = vec![views.track];
        if selected {
            marks.fill("selected view", views.raised, &under);
            under.push(views.raised);
        }
        marks.text(&tab.title, text, &under, look.text_size, FontWeight::NORMAL);
        let hover = theme.hover(views.track);
        let mut toggle = div()
            .id(ElementId::Name(format!("{key}-view-{}", tab.id).into()))
            .role(gpui::Role::Tab)
            .aria_label(tab.title.clone())
            .aria_selected(selected)
            .h(toggle_height)
            .px(look.inset)
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .child(div().truncate().child(tab.title.clone()));
        toggle = if selected {
            toggle.border_1().border_color(gpui::transparent_black())
        } else {
            toggle.hover(move |s| s.bg(hover))
        };
        if let Some(on_input) = on_input.clone() {
            toggle = toggle.when(bar.menus, |e| e.on_mouse_down(MouseButton::Right, menu_press(&on_input, i)));
            // `AdwViewSwitcher` switches on the release, so a drag of the header bar from a view
            // leaves the view alone.
            toggle = if theme.preset == nd_theme::Preset::Adwaita {
                toggle.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(
                    move |event: &gpui::ClickEvent, window, cx| {
                        on_input(BarInput::Press(i, event.position()), window, cx)
                    },
                )
            } else {
                toggle.on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                    on_input(BarInput::Press(i, event.position), window, cx)
                })
            };
        }
        track = track.child(measured(toggle, sink.as_ref(), move |l, r| {
            if let Some(slot) = l.tabs.get_mut(i) {
                *slot = r;
            }
        }));
    }
    measured(track, sink.as_ref(), |l, r| l.bar = Some(r))
}

/// Input on the overview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewInput {
    Pick(usize),
    /// A press on the overview outside every card.
    Dismiss,
}

/// The view switcher as WinUI's SelectorBar: the views as its items on 8 px spacing, the
/// selected one under the accent pill.
fn selector_switcher(
    key: &str,
    bar: &Bar,
    theme: &Theme,
    on_input: Option<OnInput<BarInput>>,
    sink: Option<LayoutSink>,
    marks: &Marks,
    motion: Motion,
) -> AnyElement {
    let look = crate::forms::FormLook::of(theme);
    let text = if bar.enabled { look.text } else { theme.disabled(look.text) };
    let mut row = motion
        .track(bar.selected, underline(look.accent, px(2.)))
        .id(ElementId::Name(format!("{key}-switcher").into()))
        .role(gpui::Role::TabList)
        .aria_label(bar.label.clone().unwrap_or_else(|| "Views".into()))
        .flex()
        .flex_row()
        .gap(px(8.))
        .py(px(4.))
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .text_color(text);
    for (i, tab) in bar.tabs.iter().enumerate() {
        let selected = bar.selected == Some(i);
        marks.text(&tab.title, text, &[], look.text_size, FontWeight::NORMAL);
        let id = ElementId::Name(format!("{key}-view-{}", tab.id).into());
        let mut item = crate::forms::selector_item(id, tab.title.clone(), bar.enabled, &look)
            .role(gpui::Role::Tab)
            .aria_label(tab.title.clone())
            .aria_selected(selected);
        if let Some(on_input) = on_input.clone() {
            item = item.when(bar.menus, |e| e.on_mouse_down(MouseButton::Right, menu_press(&on_input, i)));
            item = item.on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                on_input(BarInput::Press(i, event.position), window, cx)
            });
        }
        row = row.child(measured(item, sink.as_ref(), move |l, r| {
            if let Some(slot) = l.tabs.get_mut(i) {
                *slot = r;
            }
        }));
    }
    measured(row, sink.as_ref(), |l, r| l.bar = Some(r))
}

/// The drawn `AdwTabOverview`: a card per tab over the window's background, the selected card
/// ringed. It fills the box it is placed in and takes every press there.
pub fn overview_view(
    key: &str,
    tabs: &[BarTab],
    selected: Option<usize>,
    theme: &Theme,
    on_input: Option<OnInput<OverviewInput>>,
    sink: Option<LayoutSink>,
    marks: &Marks,
) -> AnyElement {
    let look = TabLook::of(theme);
    if let Some(sink) = &sink {
        sink.borrow_mut().cards = vec![Rect::default(); tabs.len()];
    }
    marks.fill("tab overview", look.background, &[]);
    let mut grid = div()
        .id(ElementId::Name(format!("{key}-overview-grid").into()))
        .role(gpui::Role::Grid)
        .aria_label("Tabs")
        .flex()
        .flex_row()
        .flex_wrap()
        .content_start()
        .gap(look.grid_gap);
    for (i, tab) in tabs.iter().enumerate() {
        let picked = selected == Some(i);
        marks.fill("tab card", look.card, &[look.background]);
        marks.text(&tab.title, look.text, &[look.background], look.text_size, FontWeight::NORMAL);
        let thumbnail = div()
            .w(px(CARD_WIDTH))
            .h(px(THUMBNAIL_HEIGHT))
            .rounded(theme.radius.lg)
            .bg(look.card)
            .border_1()
            .border_color(look.border)
            .shadow(vec![BoxShadow {
                color: look.shadow.opacity(0.25),
                offset: point(px(0.), px(1.)),
                blur_radius: look.padding * 2.,
                spread_radius: px(0.),
                inset: false,
            }])
            .when(picked, |d| d.border_2().border_color(look.focus));
        let mut card = div()
            .id(ElementId::Name(format!("{key}-card-{}", tab.id).into()))
            .role(gpui::Role::GridCell)
            .aria_label(tab.title.clone())
            .aria_selected(picked)
            .w(px(CARD_WIDTH))
            .flex()
            .flex_col()
            .gap(look.padding * 2.)
            .child(thumbnail)
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_size(look.text_size)
                    .text_color(look.text)
                    .child(div().truncate().child(tab.title.clone())),
            );
        if let Some(on_input) = on_input.clone() {
            card = card.on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_input(OverviewInput::Pick(i), window, cx)
            });
        }
        grid = grid.child(measured(card, sink.as_ref(), move |l, r| {
            if let Some(slot) = l.cards.get_mut(i) {
                *slot = r;
            }
        }));
    }
    let mut layer = div()
        .id(ElementId::Name(format!("{key}-overview").into()))
        .role(gpui::Role::Dialog)
        .aria_label("Tab Overview")
        .absolute()
        .inset_0()
        .p(look.margin)
        .bg(look.background)
        .occlude()
        .child(grid);
    if let Some(on_input) = on_input {
        layer = layer.on_click(move |_, window, cx| on_input(OverviewInput::Dismiss, window, cx));
    }
    layer.into_any_element()
}

/// What follows the pointer while a tab is torn out of its bar: the tab, lifted.
pub fn drag_preview(title: &SharedString, theme: &Theme, at: gpui::Point<Pixels>, width: f32) -> AnyElement {
    let look = TabLook::of(theme);
    let card = div()
        .w(px(width))
        .h(look.tab_height)
        .px(look.inset)
        .flex()
        .items_center()
        .justify_center()
        .rounded(look.radius)
        .bg(look.raised)
        .border_1()
        .border_color(look.border)
        .shadow(vec![BoxShadow {
            color: look.shadow.opacity(0.4),
            offset: point(px(0.), px(2.)),
            blur_radius: look.padding * 4.,
            spread_radius: px(0.),
            inset: false,
        }])
        .text_size(look.text_size)
        .text_color(look.text)
        .child(div().truncate().child(title.clone()));
    deferred(anchored().position(at).child(crate::occlusion::Occluding::passive(card)))
        .with_priority(crate::overlay::PANEL_PRIORITY)
        .into_any_element()
}

use gpui::prelude::FluentBuilder as _;

impl Build<'_> {
    /// `tab_strip` on GPUI: a view switcher, or the document tab bar for `TabStyle::Strip`.
    pub(crate) fn tab_strip(&self, id: NodeId, props: &TabStripProps) -> AnyElement {
        let theme = self.theme();
        let marks = Marks::default();
        let emit = self.backend.state.borrow().events.emitter(id);
        let wake = self.wake.clone();
        let selected = props.selected_index();
        let ids: Vec<SharedString> = props.tabs.iter().map(|t| t.id.clone()).collect();
        let bounds = self.backend.bounds.clone();
        let strip = props.presentation == TabStyle::Strip;
        let on_input: OnInput<BarInput> = Rc::new(move |input, _window, cx| {
            if strip && matches!(input, BarInput::Press(..)) {
                crate::window_handle::keep(cx);
            }
            match input {
                BarInput::Press(i, _) if Some(i) != selected => {
                    let Some(id) = ids.get(i) else { return };
                    emit.emit(TabChanged { id: id.clone() });
                }
                BarInput::Close(i) => {
                    let Some(id) = ids.get(i) else { return };
                    emit.emit(TabCloseRequested { id: id.clone() });
                }
                BarInput::Add => emit.emit(TabAddRequested),
                BarInput::Menu(i, at) => {
                    let Some(tab) = ids.get(i) else { return };
                    let origin = bounds.borrow().get(&id).map_or(nd_core::Point::default(), |b| b.origin);
                    let (x, y) = (at.x.as_f32() - origin.x, at.y.as_f32() - origin.y);
                    emit.emit(TabMenuRequested { node: id, id: tab.clone(), x, y });
                }
                BarInput::Press(..) | BarInput::Overview => return,
            }
            wake(cx);
        });
        let bar = Bar {
            tabs: props
                .tabs
                .iter()
                .map(|t| BarTab { id: t.id.clone(), title: t.title.clone(), closable: strip && t.closable })
                .collect(),
            selected,
            add: strip && props.add_button,
            overview: false,
            enabled: props.enabled,
            insets: (0., 0.),
            drag_region: false,
            label: props.label.clone(),
            attached: strip,
            menus: props.tab_menus,
        };
        let sink = self.backend.tab_seam.borrow_mut().strips.entry(id).or_default().clone();
        let key = format!("nd-strip-{}", id.0);
        let motion = Motion {
            time: self.selection_time(),
            key: selected.map(|i| props.tabs[i].id.clone()).unwrap_or_default(),
            kept: None,
            scroll: self.backend.tab_seam.borrow_mut().scrolls.entry(id).or_default().clone(),
        };
        let element = if strip {
            tab_bar_at(&key, &bar, &theme, Some(on_input), Some(sink), &marks, motion)
        } else {
            switcher_at(&key, &bar, &theme, Some(on_input), Some(sink), &marks, motion)
        };
        self.record_marks(id, marks.take());
        let (seam, ids) = (self.backend.tab_seam.clone(), props.tabs.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
        let (accent, radius, laid) = (theme.accent, theme.radius.md, self.backend.laid.clone());
        let ring = crate::render::over_all(move |window, _| {
            let shown = laid.borrow().shown(window);
            let mut seam = seam.borrow_mut();
            let tabs = seam.strips.get(&id).map(|layout| layout.borrow().tabs.clone()).unwrap_or_default();
            let (moved, rest) = seam.rests.get(&id).map_or((true, None), |(was, rest)| (*was != tabs, Some(*rest)));
            seam.rests.insert(id, (tabs, crate::render::Rest::new(shown, moved, rest)));
            let Some(mark) = seam.drop_on.get(&id).cloned() else {
                seam.drop_shown.remove(&id);
                return;
            };
            let tab = mark.slot.on.as_ref().and_then(|on| {
                let i = ids.iter().position(|id| id == on)?;
                seam.strips.get(&id)?.borrow().tabs.get(i).copied()
            });
            if let Some(r) = tab {
                let b = gpui::Bounds::new(
                    gpui::point(px(r.origin.x), px(r.origin.y)),
                    gpui::size(px(r.size.width), px(r.size.height)),
                );
                window.paint_quad(crate::render::drop_ring(b, accent, radius));
            }
            if tab.is_some() || mark.slot.on.is_none() {
                seam.drop_shown.insert(id, (mark, shown));
            } else {
                seam.drop_shown.remove(&id);
            }
        });
        let mut wrapper = div();
        wrapper.style().refine(&props.style);
        let wrapper = wrapper.flex().child(element).child(ring);
        crate::overlay::wrapped_tip(wrapper, id, &theme, props.tooltip.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use nd_theme::{Metrics, Palette, Preset, Scheme, Theme};

    fn theme(preset: Preset, scheme: Scheme) -> Theme {
        Theme::derive(preset, scheme, Palette::baked_for(preset, scheme), Metrics::preset(preset), 1.)
    }

    #[test]
    fn only_fluent_tabs_take_the_tabview_strip_with_its_selected_fill() {
        for (scheme, fill) in [(Scheme::Light, "#f9f9f9"), (Scheme::Dark, "#282828")] {
            let look = super::TabLook::of(&theme(Preset::Fluent, scheme));
            assert!(look.fluent.is_some(), "{scheme:?}");
            assert_eq!(look.content, nd_theme::color::parse_hex(fill).unwrap(), "{scheme:?}");
        }
        assert!(super::TabLook::of(&theme(Preset::Adwaita, Scheme::Light)).fluent.is_none());
    }
}
