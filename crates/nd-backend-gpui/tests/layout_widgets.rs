//! Tier 2: the drawn layout and window widgets on the GPUI backend inside GPUI's headless app:
//! the split's divider drag, `visibility: Hidden`, the status page, drawn alerts and the about
//! panel, with input through the window's own pointer and key paths; a window's chrome active
//! and inactive; and their goldens, light and dark, captured from the host's own window.
//!
//! `ND_UPDATE_GOLDENS=1` rewrites the goldens: `tests/goldens/<os>/layout-<view>-<scheme>.png`.
//! Glass has a second pair, `layout-glass-fast-<scheme>.png`: gpui-fast paints its flat fallback.

// The header bar's window drags and titlebar actions are tested on Linux only.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use nd_backend_gpui::os::{TitlebarAction, TitlebarSettings};
use nd_backend_gpui::{ChromeContext, GpuiBackend, GpuiChrome, GpuiHost, NoOsHooks, OsHooks};
use nd_components::services::{self, Chrome};
use nd_components::split::Axis;
use nd_components::*;
use nd_gpui::gpui::{self, HeadlessAppContext};
use nd_theme::{GlassVariant, OsTheme, Preset, Scheme, Theme, ThemeRegistry};
use nd_ui::backend::{Backend, WindowCommand};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PaintKind, PointerPhase, SyntheticInput};
use nd_ui::{Keystroke, Point, Role, SemanticNode, TitlebarInsets, WindowId};

gpui::actions!(test, [CancelSearch, HandleEscape]);

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn settle(cx: &mut HeadlessAppContext, host: &GpuiHost) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
    }
    cx.run_until_parked();
}

fn find<'a>(node: &'a SemanticNode, f: &impl Fn(&SemanticNode) -> bool) -> Option<&'a SemanticNode> {
    if f(node) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, f))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Split,
    /// A resizable sidebar and inspector, their widths the app's.
    Resizable,
    /// Rich text in rows too narrow for it, and under a parent that sizes its text.
    RichRows,
    Hidden,
    Status,
    /// Nothing but a label, for the dialogs.
    Plain,
    /// A label under this many levels, each a scaffold, its pane, glass, a form, a section and a row.
    Deep(usize),
    /// A toolbar: its own title or none, and an app item before the flexible space or none.
    Bar {
        title: Option<&'static str>,
        leading_item: bool,
    },
    /// A toolbar with a centred item that takes taps, a short leading run and a long trailing one.
    Centered,
    /// A header bar of controls: a button, a path that takes taps, a card the user drags and a
    /// search field, with a slider in the middle.
    Handle,
    /// A drag region of the app's own, with a part that takes taps.
    Region,
    /// A header bar with a view switcher of two views, the first one shown.
    Views,
    /// A window's chrome: a titled toolbar over a sidebar with a source list and the content.
    Chrome,
    /// A sidebar, a content pane on the view's ground and an inspector.
    Regions,
    /// What each region holds that has a colour of its own: a banner, a themed subtree, a popover,
    /// a card and a list.
    RegionContents,
    /// Header bars with a button over the sidebar and one over the content, which sits on `on`.
    HeaderColors {
        on: nd_theme::Ground,
        sidebar: bool,
        inspector: bool,
    },
    SidebarHeading(bool),
    /// A file manager's: a heading and a menu over the sidebar, a path bar and buttons over the
    /// content, and an inspector or none. The app keeps what the toggle does to the sidebar.
    Headers {
        collapsed: bool,
        inspector: bool,
    },
    Sidebar {
        collapsed: bool,
        controlled: bool,
        edge: bool,
    },
    /// A sidebar whose list overflows, with Trash pinned in its footer.
    Footer,
    /// The same with a list that fits, its first row selected.
    FittingFooter,
    /// Notes' toolbar: the sidebar toggle, a button, a flexible space and a search field.
    Search,
    /// The same with the search field kept in the header.
    PersistentSearch,
    /// A path bar too long for the header between a sidebar and an inspector, as a flexible
    /// item before two buttons.
    FlexibleItem,
    /// `glass()` pills, regular and clear, over black, white, red and green stripes they blur.
    Glass,
    /// A settings window: a toolbar of tabs over a padded body holding a form longer than the
    /// window, its rows holding text fields, steppers, combo boxes and pickers.
    Settings,
}

impl Kind {
    fn controlled(collapsed: bool) -> Self {
        Self::Sidebar { collapsed, controlled: true, edge: false }
    }
}

#[derive(Default)]
struct Log {
    ratios: Vec<f32>,
    clicks: Vec<&'static str>,
    answers: Vec<usize>,
    widths: Vec<(&'static str, f32)>,
    /// What the scaffold's content reported to `.on_resize`.
    content_sizes: Vec<(f32, f32)>,
    /// What the sidebar reported to `.on_collapse_change`.
    collapsed: Vec<bool>,
    revealed: Vec<bool>,
}

struct Scene {
    kind: Kind,
    log: Rc<RefCell<Log>>,
    ratio: f32,
    /// The app keeps its ratio whatever the user drags.
    refuse: bool,
    search: Option<Entity<TextFieldState>>,
    widths: (f32, f32),
}

impl Scene {
    fn new(kind: Kind, log: Rc<RefCell<Log>>) -> Self {
        Self { kind, log, ratio: 0.5, refuse: false, search: None, widths: (220., 260.) }
    }
}

impl Render for Scene {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = v_flex().size_full();
        match self.kind {
            Kind::Split => root.child(
                div().w_full().h(px(300.)).child(
                    split("split", Axis::Horizontal)
                        .label("Panes")
                        .ratio(self.ratio)
                        .first_pane(split_pane().min_size(px(120.)).child(text("Notes")))
                        .second_pane(split_pane().min_size(px(200.)).child(text("Editor")))
                        .on_resize(cx.listener(|this, e: &SplitResized, _, cx| {
                            this.log.borrow_mut().ratios.push(e.ratio);
                            if !this.refuse {
                                this.ratio = e.ratio;
                            }
                            cx.notify();
                        })),
                ),
            ),
            Kind::Hidden => root.child(
                div()
                    .relative()
                    .w(px(300.))
                    .h(px(200.))
                    .child(button("under", "Under").on_click(cx.listener(|this, _, _, _| {
                        this.log.borrow_mut().clicks.push("under");
                    })))
                    .child(div().id("page").absolute().top_0().left_0().size_full().invisible().child(
                        button("over", "Over").on_click(cx.listener(|this, _, _, _| {
                            this.log.borrow_mut().clicks.push("over");
                        })),
                    )),
            ),
            Kind::Status => root.child(
                status_page("No notes")
                    .id("status")
                    .icon(Icon::Search)
                    .description("Notes you create show up here. Try another search, or start a new note.")
                    .child(button("new", "New Note")),
            ),
            Kind::Plain => root.child(text("Inbox")),
            Kind::Glass => {
                let stripes = [0x000000, 0xffffff, 0xff0000, 0xffffff, 0x000000, 0x00cc00, 0xffffff, 0x000000];
                let pill =
                    |variant| glass().variant(variant).rounded_full().px_4().py_2().w(px(220.)).child(text("On glass"));
                root.child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .children(stripes.map(|c| div().flex_1().h_full().bg(rgb(c))))
                        .child(
                            v_flex()
                                .absolute()
                                .top(px(120.))
                                .left(px(240.))
                                .gap(px(40.))
                                .child(pill(GlassVariant::Regular))
                                .child(pill(GlassVariant::Clear)),
                        ),
                )
            }
            Kind::RichRows => {
                let name = || {
                    rich_text([
                        span("quarterly report "),
                        span("draft").semibold(),
                        span(" with every appendix and the notes"),
                    ])
                };
                root.child(
                    h_flex()
                        .id("row")
                        .w(px(200.))
                        .gap(px(4.))
                        .child(div().w(px(16.)).h(px(16.)))
                        .child(name().id("rich").truncate())
                        .child(text("tail").id("tail")),
                )
                .child(div().text_size(px(20.)).child(rich_text([span("big "), span("type").bold()]).id("big")))
                .child(label("").rich(RichText::new([span("wee "), span("print").bold()])).text_size(px(9.)))
            }
            Kind::Centered => {
                let log = self.log.clone();
                let bar = toolbar()
                    .sidebar_toggle()
                    .item(button("new", "New"))
                    .flexible_space()
                    .centered_item(div().id("who").w(px(120.)).h(px(28.)).on_tap(move |_, _, _| {
                        log.borrow_mut().clicks.push("who");
                    }))
                    .flexible_space()
                    .item(button("catch-up", "Catch Me Up"))
                    .item(button("call", "Call"));
                return scaffold().toolbar(bar).content(text("Body")).into_any_element();
            }
            Kind::Handle => {
                let push = |what: &'static str| {
                    let log = self.log.clone();
                    move || log.borrow_mut().clicks.push(what)
                };
                let (new, path, card, slid) = (push("new"), push("path"), push("card"), push("slider"));
                let search = self
                    .search
                    .get_or_insert_with(|| cx.new(|_| TextFieldState::default().with_text("find me")))
                    .clone();
                let bar = toolbar()
                    .title("Files")
                    .item(button("new", "New").on_click(move |_: &ClickEvent, _, _| new()))
                    .item(div().id("path").w(px(100.)).h(px(28.)).on_tap(move |_, _, _| path()))
                    .item(div().id("card").w(px(40.)).h(px(28.)).on_drag(move |_, _, _| card()))
                    .item(slider("volume", 0.5).on_change(move |_: &SliderChanged, _, _| slid()))
                    .flexible_space()
                    .persistent_search(search_field("find", &search).w(px(200.)));
                return scaffold().toolbar(bar).content(text("Body")).into_any_element();
            }
            Kind::Region => {
                let log = self.log.clone();
                let path = div().id("path").w(px(100.)).h(px(28.));
                let path = path.on_tap(move |_, _, _| log.borrow_mut().clicks.push("path"));
                return nd_ui::drag_region().id("region").w_full().h(px(46.)).child(path).into_any_element();
            }
            Kind::Views => {
                let log = self.log.clone();
                let views = tab_strip("views").tab("one", "One").tab("two", "Two").selected("one").on_select(
                    move |event: &TabChanged, _, _| {
                        log.borrow_mut().clicks.push(if event.id == "two" { "two" } else { "one" });
                    },
                );
                let bar = toolbar().hide_title().item(views).flexible_space();
                return scaffold().toolbar(bar).content(text("Body")).into_any_element();
            }
            Kind::Search | Kind::PersistentSearch => {
                let search = self.search.get_or_insert_with(|| cx.new(|_| TextFieldState::default())).clone();
                let field = search_field("find", &search).w(px(220.));
                let bar = toolbar().title("Notes").sidebar_toggle().item(button("new", "New")).flexible_space();
                let bar =
                    if matches!(self.kind, Kind::Search) { bar.item(field) } else { bar.persistent_search(field) };
                return scaffold()
                    .on_action(cx.listener(|this, _: &HandleEscape, _, _| {
                        this.log.borrow_mut().clicks.push("escape");
                    }))
                    .on_action(cx.listener(|this, _: &CancelSearch, window, cx| {
                        this.log.borrow_mut().clicks.push("cancel");
                        window.focus("results");
                        cx.notify();
                    }))
                    .toolbar(bar)
                    .sidebar(sidebar().min_w(px(220.)).child(text("Folders")))
                    .content(div().id("results").focusable().child(text("Body")))
                    .into_any_element();
            }
            Kind::FlexibleItem => {
                let path = div()
                    .id("path")
                    .min_w(px(80.))
                    .flex_1()
                    .overflow_hidden()
                    .child(text("Home / Projects / NativeDesktop / crates / nd-backend-gpui / tests / fixtures"));
                let bar = toolbar()
                    .hide_title()
                    .navigation(button("back", "Back"))
                    .flexible_item(path)
                    .item(button("new", "New"))
                    .item(button("info", "Info"));
                return scaffold()
                    .toolbar(bar)
                    .sidebar(sidebar().width(px(220.)).child(div().id("folders").child(text("Folders"))))
                    .content(text("Body"))
                    .inspector(inspector().width(px(260.)).child(div().id("details").child(text("Info"))))
                    .into_any_element();
            }
            Kind::Resizable => {
                let (sidebar_w, inspector_w) = self.widths;
                return scaffold()
                    .sidebar(sidebar().resizable().width(px(sidebar_w)).child(text("Folders")).on_resize(cx.listener(
                        |this, e: &PaneResized, _, cx| {
                            this.log.borrow_mut().widths.push(("sidebar", e.width));
                            if !this.refuse {
                                this.widths.0 = e.width;
                            }
                            cx.notify();
                        },
                    )))
                    .content(div().size_full().child(text("Body")).on_resize({
                        let log = self.log.clone();
                        move |e, _, _| log.borrow_mut().content_sizes.push((e.width, e.height))
                    }))
                    .inspector(
                        inspector().resizable().width(px(inspector_w)).min_w(px(200.)).child(text("Info")).on_resize(
                            cx.listener(|this, e: &PaneResized, _, cx| {
                                this.log.borrow_mut().widths.push(("inspector", e.width));
                                this.widths.1 = e.width;
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element();
            }
            Kind::SidebarHeading(collapsed) => {
                return scaffold()
                    .toolbar(
                        toolbar()
                            .sidebar_toggle()
                            .flexible_space()
                            .leading(text("Library").id("heading"))
                            .flexible_space()
                            .leading(button("more", "More"))
                            .navigation(button("back", "Back")),
                    )
                    .sidebar(sidebar().min_w(px(220.)).collapsed(collapsed).child(text("Folders")))
                    .content(text("Body"))
                    .into_any_element();
            }
            Kind::Headers { collapsed, inspector: shown } => {
                return scaffold()
                    .toolbar(
                        toolbar()
                            .hide_title()
                            .sidebar_toggle()
                            .flexible_space()
                            .leading(text("Files").id("heading"))
                            .flexible_space()
                            .sidebar_end(button("menu", "Menu"))
                            .navigation(button("back", "Back"))
                            .flexible_item(div().id("path").w_full().h(px(30.)))
                            .item(button("view", "View")),
                    )
                    .sidebar(
                        sidebar()
                            .width(px(240.))
                            .collapsed(collapsed)
                            .on_collapse_change(cx.listener(|this, e: &PaneCollapsed, _, cx| {
                                if let Kind::Headers { collapsed, .. } = &mut this.kind {
                                    *collapsed = e.collapsed;
                                    cx.notify();
                                }
                            }))
                            .child(div().id("folders").size_full()),
                    )
                    .content(div().id("page").size_full())
                    .inspector(inspector().width(px(260.)).collapsed(!shown).child(div().id("details").size_full()))
                    .into_any_element();
            }
            Kind::Sidebar { collapsed, edge, .. } => {
                let pane = if edge { sidebar().edge_reveal() } else { sidebar() };
                return scaffold()
                    .toolbar(toolbar().sidebar_toggle())
                    .sidebar(
                        pane.width(px(220.))
                            .collapsed(collapsed)
                            .child(
                                source_list("folders")
                                    .section("Library", [source_item("inbox", "Inbox").icon(Icon::Inbox)]),
                            )
                            .on_collapse_change(cx.listener(|this, e: &PaneCollapsed, _, cx| {
                                this.log.borrow_mut().collapsed.push(e.collapsed);
                                if let Kind::Sidebar { collapsed, controlled: true, .. } = &mut this.kind
                                    && *collapsed != e.collapsed
                                {
                                    *collapsed = e.collapsed;
                                    cx.notify();
                                }
                            }))
                            .on_reveal_change(cx.listener(|this, e: &SidebarRevealed, _, _| {
                                this.log.borrow_mut().revealed.push(e.revealed);
                            })),
                    )
                    .content(text("Body"))
                    .into_any_element();
            }
            Kind::Regions => {
                return scaffold()
                    .toolbar(toolbar().title("Files"))
                    .sidebar(sidebar().min_w(px(200.)).child(text("Places")))
                    .content(text("Body"))
                    .content_on_view_ground()
                    .inspector(inspector().min_w(px(200.)).child(text("Details")))
                    .into_any_element();
            }
            Kind::HeaderColors { on, sidebar: shown, inspector: details } => {
                let scaffold = scaffold()
                    .toolbar(
                        toolbar()
                            .leading(button("add", "Add"))
                            .title("Files")
                            .flexible_space()
                            .item(button("go", "Go")),
                    )
                    .sidebar(sidebar().min_w(px(200.)).collapsed(!shown).child(text("Places")))
                    .content(text("Body"))
                    .when(details, |s| s.inspector(inspector().min_w(px(200.)).child(text("Details"))));
                return match on {
                    nd_theme::Ground::View => scaffold.content_on_view_ground(),
                    nd_theme::Ground::Sidebar => scaffold.content_on_sidebar_ground(),
                    _ => scaffold,
                }
                .into_any_element();
            }
            Kind::RegionContents => {
                let opener = |id: &'static str, says: &'static str| div().child(popover(id).child(text(says)));
                return scaffold()
                    .toolbar(toolbar().title("Files"))
                    .sidebar(
                        sidebar()
                            .min_w(px(240.))
                            .child(text("Places"))
                            .child(banner("note", "Side banner").revealed(true))
                            .child(div().theme(|t| t.radius_scale(2.)).child(text("Themed")))
                            .child(opener("side", "From the sidebar")),
                    )
                    .content(
                        v_flex()
                            .child(form_section().child(form_row("Card")))
                            .child(
                                form_section().child(form_section().child(form_row("Inner card"))).child(
                                    div()
                                        .theme(|t| t.radius_scale(2.))
                                        .child(form_section().child(form_row("Themed inner card"))),
                                ),
                            )
                            .child(opener("main", "From the content")),
                    )
                    .content_on_view_ground()
                    .into_any_element();
            }
            Kind::Chrome => {
                let folders = source_list("folders")
                    .section(
                        "Library",
                        [
                            source_item("inbox", "Inbox").icon(Icon::Inbox).badge("12"),
                            source_item("work", "Work").icon(Icon::Folder),
                        ],
                    )
                    .selected(SharedString::from("inbox"));
                return scaffold()
                    .toolbar(
                        toolbar().title("Notes").sidebar_toggle().flexible_space().item(button("search", "Search")),
                    )
                    .sidebar(
                        sidebar()
                            .min_w(px(220.))
                            .child(folders)
                            .on_collapse_change(cx.listener(|this, e: &PaneCollapsed, _, _| {
                                this.log.borrow_mut().collapsed.push(e.collapsed)
                            }))
                            .on_reveal_change(cx.listener(|this, e: &SidebarRevealed, _, _| {
                                this.log.borrow_mut().revealed.push(e.revealed)
                            })),
                    )
                    .content(text("Body"))
                    // An app's overlay layer (toasts, menus), as most scaffolds carry.
                    .overlay(div())
                    .into_any_element();
            }
            Kind::Footer | Kind::FittingFooter => {
                let rows = (0..if self.kind == Kind::Footer { 40 } else { 3 })
                    .map(|i| source_node(format!("note{i}"), format!("Note {i}")));
                return scaffold()
                    .sidebar(
                        sidebar()
                            .child(
                                source_tree("tree")
                                    .nodes(rows)
                                    .selected(SharedString::from("note0"))
                                    .flex_1()
                                    .min_h_0(),
                            )
                            .footer(source_list("trash").nodes([source_node("trash", "Trash").badge("1")]).fit_rows()),
                    )
                    .content(text("Body"))
                    .into_any_element();
            }
            Kind::Deep(levels) => {
                return (0..levels).fold(text("Deep").id("deepest").into_any_element(), |inner, _| {
                    let row = form_row("Row").child(inner);
                    scaffold().content(glass().child(form().child(form_section().child(row)))).into_any_element()
                });
            }
            Kind::Settings => {
                let tabs = toolbar()
                    .tab("general", "General", Icon::Settings)
                    .tab("assistant", "Assistant", Icon::Lightbulb)
                    .tab("account", "Account", Icon::User)
                    .selected_tab("assistant");
                let sections = (0..6).map(|i| {
                    form_section()
                        .title(format!("Section {i}"))
                        .child(
                            form_row("Folder")
                                .help("Where the notes go.")
                                .child(text_field(format!("text{i}")).w(px(220.))),
                        )
                        .child(form_row("Minutes").child(stepper(format!("stepper{i}"), 5.).range(0.0..=60.)))
                        .child(form_row("Model").child(combo_box(format!("combo{i}"), ["One", "Two"]).w(px(170.))))
                        .child(
                            form_row("Theme")
                                .id(format!("last{i}"))
                                .child(select(format!("select{i}"), ["System", "Dark"])),
                        )
                });
                return div()
                    .size_full()
                    .child(tabs)
                    .child(div().id("body").size_full().p(px(24.)).child(form().children(sections)))
                    .into_any_element();
            }
            Kind::Bar { title, leading_item } => {
                let bar = toolbar().sidebar_toggle();
                let bar = match title {
                    Some(title) => bar.title(title),
                    None => bar,
                };
                let bar = if leading_item { bar.item(button("new", "New")) } else { bar };
                return scaffold()
                    .toolbar(bar.flexible_space().item(button("search", "Search")))
                    .content(text("Body"))
                    .into_any_element();
            }
        }
        .into_any_element()
    }
}

struct Opened {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    log: Rc<RefCell<Log>>,
    view: Entity<Scene>,
}

fn registry(scheme: Scheme) -> ThemeRegistry {
    registry_in(Preset::Adwaita, scheme)
}

fn registry_in(preset: Preset, scheme: Scheme) -> ThemeRegistry {
    // The GPUI look on every OS, in the OS's own fonts, as `nd` sets it up at launch.
    let mut registry = ThemeRegistry::new(preset);
    let os = OsTheme { scheme: Some(scheme), fonts: nd_theme::fonts::resolve(), ..registry.os().clone() };
    registry.set_os(os);
    registry
}

fn open_with(kind: Kind, scheme: Scheme) -> Opened {
    open_in(kind, Preset::Adwaita, scheme)
}

/// Window controls drawn at the end of the title row, as a floating window's under client-side
/// decorations.
struct EndControls;

impl OsHooks for EndControls {
    fn titlebar_insets(&self, _: WindowId, _: &nd_gpui::gpui::Window) -> Option<TitlebarInsets> {
        Some(TitlebarInsets { leading: 0., trailing: 80., height: 46. })
    }
}

/// Records what the window manager is asked for, under the desktop settings it holds.
#[derive(Clone, Default)]
struct Asked {
    moves: Rc<std::cell::Cell<usize>>,
    actions: Rc<RefCell<Vec<(TitlebarAction, f32, f32)>>>,
    settings: Rc<std::cell::Cell<TitlebarSettings>>,
    /// The compositor leaves the title bar to nd.
    titled: bool,
}

impl OsHooks for Asked {
    fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
        self.titled.then_some(47.)
    }

    fn start_window_move(&self, _: &mut gpui::Window) {
        self.moves.set(self.moves.get() + 1);
    }

    fn titlebar_settings(&self) -> TitlebarSettings {
        self.settings.get()
    }

    fn titlebar_action(
        &self,
        action: TitlebarAction,
        _: gpui::TitlebarGesture,
        at: gpui::Point<gpui::Pixels>,
        _: &mut gpui::Window,
    ) {
        self.actions.borrow_mut().push((action, at.x.as_f32(), at.y.as_f32()));
    }
}

/// The row the host gives the window controls, as `nd-os-linux` fills it.
#[derive(Clone, Default)]
struct ControlRow(Rc<std::cell::Cell<nd_ui::Rect>>);

impl OsHooks for ControlRow {
    fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
        Some(TitlebarInsets { leading: 0., trailing: 40., height: 46. })
    }

    fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
        Some(47.)
    }

    fn window_controls(&self, cx: &ChromeContext, _: &mut gpui::Window) -> Option<gpui::AnyElement> {
        use gpui::{IntoElement as _, Styled as _};
        let row = self.0.clone();
        let place = gpui::canvas(
            move |b, _, _| {
                let (at, size) = (b.origin, b.size);
                row.set(nd_ui::Rect::new(at.x.as_f32(), at.y.as_f32(), size.width.as_f32(), size.height.as_f32()));
            },
            |_, (), _, _| {},
        );
        let place = place.absolute().top_0().left_0().right_0();
        Some(if cx.fills_title_row { place.bottom(px(1.)) } else { place.h(px(46.)) }.into_any_element())
    }
}

/// The text colours the host gives each window's leading and trailing controls.
#[derive(Clone, Default)]
struct ControlInks(Rc<RefCell<std::collections::HashMap<WindowId, [Hsla; 2]>>>);

impl OsHooks for ControlInks {
    fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
        Some(TitlebarInsets { leading: 40., trailing: 40., height: 46. })
    }

    fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
        Some(47.)
    }

    fn window_controls(&self, cx: &ChromeContext, _: &mut gpui::Window) -> Option<gpui::AnyElement> {
        self.0.borrow_mut().insert(cx.window, [cx.leading.text, cx.look.text]);
        None
    }
}

fn open_in(kind: Kind, preset: Preset, scheme: Scheme) -> Opened {
    open_hooked(kind, preset, scheme, false, 800.)
}

fn open_hooked(kind: Kind, preset: Preset, scheme: Scheme, end_controls: bool, width: f32) -> Opened {
    if end_controls {
        open_under(EndControls, kind, preset, scheme, width)
    } else {
        open_under(NoOsHooks, kind, preset, scheme, width)
    }
}

fn open_under(hooks: impl OsHooks, kind: Kind, preset: Preset, scheme: Scheme, width: f32) -> Opened {
    let mut cx = headless();
    let log: Rc<RefCell<Log>> = Rc::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).hooks(hooks).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().expect("GPUI backend").clone();
            backend.set_theme(registry_in(preset, scheme));
            app.set_global(Chrome(GpuiChrome::new(backend)));
            let options = WindowOptions::main("layout").size(size(px(width), px(560.)));
            let options = match kind {
                Kind::Bar { .. } => options.title("Notes"),
                Kind::Settings => options.title("Settings"),
                _ => options,
            };
            let handle = app.open_window(options, |_, cx| cx.new(|_| Scene::new(kind, l)));
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    settle(&mut cx, &host);
    let (window, view) = opened.expect("window");
    Opened { cx, host, window, log, view }
}

fn open(kind: Kind) -> Opened {
    open_with(kind, Scheme::Light)
}

impl Opened {
    fn node(&self, id: &str) -> SemanticNode {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            find(&tree.root, &|n| n.test_id.as_deref() == Some(id)).cloned().unwrap_or_else(|| panic!("no {id}"))
        })
    }

    fn input(&mut self, inputs: Vec<SyntheticInput>) {
        let window = self.window;
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                for input in &inputs {
                    app.synthesize(window, input).expect("posted");
                }
            })
        });
        settle(&mut self.cx, &self.host);
    }

    fn keys(&mut self, keys: &[&'static str]) {
        for key in keys {
            self.input(vec![SyntheticInput::Key(Keystroke::parse(key).expect("keystroke"))]);
        }
    }

    fn click(&mut self, at: Point) {
        let inputs = [PointerPhase::Down, PointerPhase::Up]
            .into_iter()
            .map(|phase| SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 })
            .collect();
        self.input(inputs);
    }

    fn centre(&self, id: &str) -> Point {
        let b = self.node(id).bounds.unwrap_or_else(|| panic!("{id} laid out"));
        Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. }
    }

    fn pointer(&mut self, phase: PointerPhase, at: Point, button: MouseButton, click_count: u32) {
        self.input(vec![SyntheticInput::Pointer { phase, at, button, click_count }]);
    }

    /// The pointer moves with the primary button down, which a synthetic move does not say.
    fn held_move(&mut self, to: Point) {
        use nd_gpui::gpui::{Modifiers, MouseMoveEvent, PlatformInput, point, px};
        let handle = self.host.window_handle(self.window).expect("gpui window");
        let event = MouseMoveEvent {
            position: point(px(to.x), px(to.y)),
            pressed_button: Some(gpui::MouseButton::Left),
            modifiers: Modifiers::default(),
        };
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(event), cx));
        });
        settle(&mut self.cx, &self.host);
    }

    fn finger(&mut self, phase: gpui::TouchPhase, at: Point) {
        self.touch(phase, at);
        settle(&mut self.cx, &self.host);
    }

    /// [`Self::finger`] with no time for a frame after it.
    fn touch(&mut self, phase: gpui::TouchPhase, at: Point) {
        use nd_gpui::gpui::{PlatformInput, TouchEvent, TouchId, point, px};
        let handle = self.host.window_handle(self.window).expect("gpui window");
        let event = TouchEvent { id: TouchId(1), phase, position: point(px(at.x), px(at.y)), ..Default::default() };
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Touch(event), cx));
        });
    }

    fn drag(&mut self, from: Point, (dx, dy): (f32, f32)) {
        let to = Point { x: from.x + dx, y: from.y + dy };
        self.input(vec![SyntheticInput::Drag { from, to, steps: 8 }]);
    }

    fn press_and_release(&mut self, at: Point, button: MouseButton, click_count: u32) {
        self.pointer(PointerPhase::Down, at, button, click_count);
        self.pointer(PointerPhase::Up, at, button, click_count);
    }

    /// A sideways drag whose press is the `click_count`th of a quick row.
    fn drag_as(&mut self, from: Point, dx: f32, click_count: u32) {
        let to = Point { x: from.x + dx, ..from };
        self.pointer(PointerPhase::Down, from, MouseButton::Left, click_count);
        self.held_move(to);
        self.pointer(PointerPhase::Up, to, MouseButton::Left, click_count);
    }

    fn clicks(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.log.borrow_mut().clicks)
    }

    /// The divider's centre: the first pane's trailing edge plus half the hairline.
    fn divider(&self) -> Point {
        let first = self.node("first").bounds.expect("first pane laid out");
        Point { x: first.origin.x + first.size.width + 0.5, y: first.origin.y + first.size.height / 2. }
    }

    fn drag_divider_to(&mut self, x: f32) {
        let from = self.divider();
        self.input(vec![SyntheticInput::Drag { from, to: Point { x, y: from.y }, steps: 8 }]);
    }

    fn ratios(&self) -> Vec<f32> {
        std::mem::take(&mut self.log.borrow_mut().ratios)
    }

    fn alert(&mut self, alert: Alert) {
        let (window, log) = (self.window, self.log.clone());
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                services::alert(app, window, alert, move |r, _| log.borrow_mut().answers.extend(r.button()));
            })
        });
        settle(&mut self.cx, &self.host);
    }

    fn about(&mut self, about: AboutPanel) {
        let window = self.window;
        self.cx.update(|cx| self.host.update(cx, |app| services::about(app, Some(window), about)));
        settle(&mut self.cx, &self.host);
    }

    fn showing(&self) -> Option<String> {
        self.host.backend().showing_dialog(self.window).map(|s| s.to_string())
    }

    fn theme(&self) -> Theme {
        registry(Scheme::Light).app_theme().clone()
    }

    /// Makes the window the active one, as the compositor does when it takes focus.
    fn activate(&mut self) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        self.past_backdrop_fade();
    }

    /// Past libadwaita's 200 ms backdrop transition.
    fn past_backdrop_fade(&mut self) {
        for _ in 0..6 {
            std::thread::sleep(std::time::Duration::from_millis(60));
            settle(&mut self.cx, &self.host);
        }
    }

    fn is_active(&mut self) -> bool {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.update(|cx| handle.update(cx, |_, window, _| window.is_window_active())).expect("window")
    }

    /// Another app window takes focus, leaving this one inactive.
    fn deactivate(&mut self) {
        let other = self.cx.update(|cx| {
            let mut other = None;
            self.host.update(cx, |app| {
                let handle = app.open_window(WindowOptions::main("other").size(size(px(200.), px(100.))), |_, cx| {
                    cx.new(|_| Scene::new(Kind::Plain, Rc::default()))
                });
                other = Some(handle.id());
            });
            other
        });
        settle(&mut self.cx, &self.host);
        let handle = self.host.window_handle(other.expect("other window")).expect("gpui window");
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        self.past_backdrop_fade();
    }

    fn resize(&mut self, width: f32) {
        let handle = self.host.window_handle(self.window).unwrap();
        self.cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.resize(gpui::size(px(width), px(560.)));
                    window.bounds_changed(cx);
                })
                .unwrap()
        });
        self.past_slide();
    }

    fn move_to(&mut self, x: f32) {
        self.input(vec![SyntheticInput::Pointer {
            phase: PointerPhase::Move,
            at: Point { x, y: 300. },
            button: MouseButton::Left,
            click_count: 0,
        }]);
    }

    fn set_collapsed(&mut self, value: bool) {
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                self.view.update(app, |scene, cx| {
                    let Kind::Sidebar { collapsed, .. } = &mut scene.kind else { unreachable!() };
                    *collapsed = value;
                    cx.notify();
                })
            })
        });
        self.past_slide();
    }

    fn set_reduce_motion(&self, preset: Preset, reduce: bool) {
        let mut theme = registry_in(preset, Scheme::Light);
        let mut os = theme.os().clone();
        os.metrics.reduce_motion = Some(reduce);
        theme.set_os(os);
        self.host.backend().set_theme(theme);
    }

    fn toggle_sidebar(&mut self) {
        let window = self.window;
        self.cx.update(|cx| self.host.update(cx, |app| app.window_command(window, WindowCommand::ToggleSidebar)));
        self.past_slide();
    }

    /// Past a pane's slide in or out.
    fn past_slide(&mut self) {
        if self.host.backend().platform_reduce_motion() == Some(true) {
            settle(&mut self.cx, &self.host);
            return;
        }
        for _ in 0..8 {
            self.cx.advance_clock(std::time::Duration::from_millis(60));
            settle(&mut self.cx, &self.host);
        }
    }

    fn pane_fill(&self) -> Hsla {
        let paints = self.host.backend().paints(self.window).expect("paints");
        paints.iter().find(|p| p.label == "pane").expect("the sidebar's fill").color
    }
}

/// Slides take four times as long until this drops: the tests here share one process.
struct SlowMotion;

impl SlowMotion {
    fn start() -> Self {
        unsafe { std::env::set_var("ND_ANIMATION_SLOWDOWN", "4") };
        Self
    }
}

impl Drop for SlowMotion {
    fn drop(&mut self) {
        unsafe { std::env::remove_var("ND_ANIMATION_SLOWDOWN") };
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.002
}

mod gate_m6 {
    use super::*;

    pub fn gpui_split_drag_reports_ratio_within_min_sizes() {
        let mut o = open(Kind::Split);
        let split = o.node("split").bounds.expect("split");
        assert_eq!(split.size.width, 800., "the split fills its row");
        let available = split.size.width - 1.;
        let start = o.divider();
        assert!(close((start.x - 0.5) / available, 0.5), "opens at the ratio: divider at {}", start.x);

        o.drag_divider_to(500.);
        let ratios = o.ratios();
        assert!(ratios.len() > 1, "reports while dragging: {ratios:?}");
        let last = *ratios.last().expect("a ratio");
        assert!(close(last, 499.5 / available), "{last} for a divider at 500");
        let mut dedup = ratios.clone();
        dedup.dedup();
        assert_eq!(dedup, ratios, "only real changes are reported");
        assert!(close((o.divider().x - 0.5) / available, last), "the app fed the ratio back");

        o.drag_divider_to(790.);
        let last = *o.ratios().last().expect("a ratio");
        assert!(close(last, (available - 200.) / available), "the second pane keeps its 200 pt: {last}");
        o.drag_divider_to(5.);
        let last = *o.ratios().last().expect("a ratio");
        assert!(close(last, 120. / available), "the first pane keeps its 120 pt: {last}");
        let first = o.node("first").bounds.expect("first");
        assert!((first.size.width - 120.).abs() < 1., "drawn at the clamped size: {}", first.size.width);
    }

    pub fn gpui_split_echo_and_refusal() {
        let mut o = open(Kind::Split);
        o.drag_divider_to(450.);
        assert!(!o.ratios().is_empty());
        for _ in 0..3 {
            settle(&mut o.cx, &o.host);
        }
        assert_eq!(o.ratios(), Vec::<f32>::new(), "feeding the ratio back reports nothing");
        let view = o.view.clone();
        o.cx.update(|cx| {
            o.host.update(cx, |app| {
                view.update(app, |this, cx| {
                    this.ratio = 0.3;
                    cx.notify();
                })
            })
        });
        settle(&mut o.cx, &o.host);
        assert_eq!(o.ratios(), Vec::<f32>::new(), "an app-set ratio reports nothing");
        assert!(close((o.divider().x - 0.5) / 799., 0.3), "drawn at the app's ratio");

        o.cx.update(|cx| o.host.update(cx, |app| view.update(app, |this, _| this.refuse = true)));
        o.drag_divider_to(600.);
        assert!(!o.ratios().is_empty(), "the drag reported");
        assert!(close((o.divider().x - 0.5) / 799., 0.3), "a refused ratio snaps back");
    }

    pub fn gpui_split_hidden_subtree_is_not_hit_or_painted() {
        let mut o = open(Kind::Hidden);
        let under = o.node("under").bounds.expect("under");
        assert!(!o.node("over").visible, "the hidden page's button is not visible");
        o.click(Point { x: under.origin.x + under.size.width / 2., y: under.origin.y + under.size.height / 2. });
        assert_eq!(o.log.borrow().clicks, ["under"], "the click passes the hidden page to what lies under it");
        let paints = o.host.backend().paints(o.window).expect("paints");
        assert!(paints.iter().any(|p| p.label == "Under"), "the visible button painted");
        assert!(!paints.iter().any(|p| p.label == "Over"), "nothing in the hidden page painted");
    }

    /// The centred item sits at the window's middle whatever sits beside it, and takes taps.
    pub fn gpui_toolbar_centres_its_centred_item_on_the_window() {
        let mut o = open(Kind::Centered);
        let who = o.node("who").bounds.expect("who");
        let centre = who.origin.x + who.size.width / 2.;
        assert!((centre - 400.).abs() < 1., "centred on the 800 pt window, not between its neighbours: {centre}");
        o.click(Point { x: centre, y: who.origin.y + who.size.height / 2. });
        assert_eq!(o.log.borrow().clicks, ["who"], "a tap on the centred item reaches it");
    }

    fn open_handle() -> (Opened, Asked) {
        let asked = Asked::default();
        (open_under(asked.clone(), Kind::Handle, Preset::Adwaita, Scheme::Light, 800.), asked)
    }

    /// The empty part of the handle's bar, between the slider and the search field.
    fn empty(o: &Opened) -> Point {
        let find = o.node("find").bounds.expect("find");
        Point { x: find.origin.x - 24., y: find.origin.y + find.size.height / 2. }
    }

    /// `GtkWindowHandle`: up to `gtk-dnd-drag-threshold` a press on a header bar's control is a
    /// click, past it the window moves and the control never hears of the release.
    #[cfg(target_os = "linux")]
    pub fn gpui_a_header_control_clicks_or_drags_the_window() {
        let (mut o, asked) = open_handle();
        for (id, says) in [("new", "new"), ("path", "path")] {
            let at = o.centre(id);
            o.click(at);
            assert_eq!((o.clicks(), asked.moves.take()), (vec![says], 0), "{id} clicked");
            o.drag(at, (3., 2.));
            assert_eq!((o.clicks(), asked.moves.take()), (vec![says], 0), "{id} released within the threshold");
            for by in [(40., 0.), (0., 9.), (-30., 20.)] {
                o.drag(at, by);
                assert_eq!((o.clicks(), asked.moves.take()), (vec![], 1), "{id} dragged by {by:?}");
            }
            o.click(at);
            assert_eq!((o.clicks(), asked.moves.take()), (vec![says], 0), "{id} clicks again after a drag");
        }
        let at = empty(&o);
        o.click(at);
        o.drag(at, (6., 0.));
        assert_eq!(asked.moves.take(), 0, "a press on the bar itself moves nothing before the threshold");
        o.drag(at, (30., 0.));
        assert_eq!(asked.moves.take(), 1);
        // Back over the button in the same press, which the compositor swallowed the release of.
        let new = o.centre("new");
        o.pointer(PointerPhase::Down, new, MouseButton::Left, 1);
        o.held_move(Point { x: new.x + 20., ..new });
        assert_eq!(asked.moves.take(), 1);
        o.held_move(new);
        o.pointer(PointerPhase::Up, new, MouseButton::Left, 1);
        assert_eq!((o.clicks(), asked.moves.take()), (vec![], 0), "one move for one press, and no click");
        let body = Point { x: 300., y: 300. };
        o.drag(body, (40., 0.));
        assert_eq!(asked.moves.take(), 0, "the content is no handle");
    }

    /// The window moves while the finger is still down, or the compositor has nothing to follow.
    #[cfg(target_os = "linux")]
    pub fn gpui_a_finger_drags_the_window_by_its_header() {
        use gpui::TouchPhase::{Cancelled, Ended, Moved, Started};
        let (mut o, asked) = open_handle();
        let new = o.centre("new");
        o.finger(Started, new);
        o.finger(Moved, Point { x: new.x + 3., ..new });
        o.finger(Ended, Point { x: new.x + 3., ..new });
        assert_eq!((o.clicks(), asked.moves.take()), (vec!["new"], 0), "a tap clicks");
        for at in [new, empty(&o)] {
            o.finger(Started, at);
            assert_eq!(asked.moves.take(), 0);
            for by in [20., 40.] {
                o.finger(Moved, Point { x: at.x + by, ..at });
            }
            assert_eq!(asked.moves.take(), 1, "one move, before the finger is lifted");
            o.finger(Cancelled, at);
            assert_eq!((o.clicks(), asked.moves.take()), (vec![], 0));
        }
        let body = Point { x: 300., y: 300. };
        o.finger(Started, body);
        o.finger(Moved, Point { x: 340., ..body });
        o.finger(Cancelled, body);
        assert_eq!(asked.moves.take(), 0, "the content is no handle");
        o.click(new);
        assert_eq!((o.clicks(), asked.moves.take()), (vec!["new"], 0), "the mouse clicks as before");
    }

    /// A tap is a press and its lift in one event, and two of them on the bar itself are a double click.
    #[cfg(target_os = "linux")]
    pub fn gpui_a_finger_double_taps_the_header() {
        use gpui::TouchPhase::{Ended, Started};
        let taps = |o: &mut Opened, asked: &Asked, at: Point, count: usize| {
            for _ in 0..count {
                o.touch(Started, at);
                o.touch(Ended, at);
            }
            settle(&mut o.cx, &o.host);
            // Past GPUI's interval, so the next tap is a first one.
            std::thread::sleep(std::time::Duration::from_millis(500));
            (o.clicks().len(), asked.actions.take().len(), asked.moves.take())
        };
        let (mut o, asked) = open_handle();
        let at = empty(&o);
        assert_eq!(taps(&mut o, &asked, at, 1), (0, 0, 0), "one tap");
        assert_eq!(taps(&mut o, &asked, at, 2), (0, 1, 0), "a double tap");
        assert_eq!(taps(&mut o, &asked, at, 2), (0, 1, 0), "and another");
        let new = o.centre("new");
        assert_eq!(taps(&mut o, &asked, new, 2), (2, 0, 0), "a button hears both");

        let asked = Asked::default();
        let mut o = open_under(asked.clone(), Kind::Region, Preset::Adwaita, Scheme::Light, 800.);
        let (region, path) = (o.centre("region"), o.centre("path"));
        assert_eq!(taps(&mut o, &asked, region, 2), (0, 1, 0), "a region of the app's");
        assert_eq!(taps(&mut o, &asked, path, 2), (2, 0, 0), "what takes taps in it hears both");
    }

    /// The button a window move took the press from is drawn at rest again.
    #[cfg(target_os = "linux")]
    pub fn gpui_a_window_drag_lets_go_of_the_button() {
        if crate::common::no_captures() {
            return;
        }
        let (mut o, asked) = open_handle();
        let at = o.centre("new");
        let handle = o.host.window_handle(o.window).expect("window");
        let shown = |o: &mut Opened| {
            o.past_backdrop_fade();
            let image = o.cx.capture_screenshot(handle).expect("capture");
            let scale = image.width() as f32 / 800.;
            // Inside the button's edge, clear of its label.
            let b = o.node("new").bounds.expect("new");
            image.get_pixel(((b.origin.x + 5.) * scale) as u32, (at.y * scale) as u32).0
        };
        let rest = shown(&mut o);
        o.pointer(PointerPhase::Down, at, MouseButton::Left, 1);
        assert_ne!(shown(&mut o), rest, "the button is drawn pressed");
        o.held_move(Point { x: at.x + 20., ..at });
        assert_eq!(asked.moves.take(), 1);
        assert_eq!(shown(&mut o), rest, "the move took the press");
    }

    /// GTK's text entries and scales claim their press, and so does what the app drags.
    #[cfg(target_os = "linux")]
    pub fn gpui_header_controls_with_a_drag_keep_it() {
        let (mut o, asked) = open_handle();
        let slider = o.centre("volume");
        o.drag(slider, (20., 0.));
        assert_eq!(o.clicks().first(), Some(&"slider"));
        let card = o.centre("card");
        o.drag(card, (30., 0.));
        assert_eq!(o.clicks().first(), Some(&"card"));
        let find = o.node("find").bounds.expect("find");
        let text = Point { x: find.origin.x + find.size.width / 2., y: find.origin.y + find.size.height / 2. };
        o.drag(text, (-90., 0.));
        assert_eq!(asked.moves.take(), 0, "no window moved");
        o.keys(&["x"]);
        let typed = o.node("find").value.map(|v| v.to_string()).unwrap_or_default();
        assert!(typed.len() < "find me".len(), "the drag selected text, which the key replaced: {typed:?}");
    }

    /// A secondary press opens the window manager's menu, over a button too, except where
    /// something keeps the press.
    #[cfg(target_os = "linux")]
    pub fn gpui_header_bar_opens_the_window_menu() {
        let (mut o, asked) = open_handle();
        let at = empty(&o);
        let new = o.centre("new");
        for at in [at, new] {
            o.press_and_release(at, MouseButton::Right, 1);
        }
        let menu = |at: Point| (TitlebarAction::Menu, at.x, at.y);
        assert_eq!(asked.actions.take(), [menu(at), menu(new)]);
        let find = o.centre("find");
        for at in [find, Point { x: 300., y: 300. }] {
            o.press_and_release(at, MouseButton::Right, 1);
        }
        assert_eq!(asked.actions.take(), [], "neither over a text field nor over the content");
    }

    /// The compositor's menu grabs the pointer, so the window never gets the release of the press
    /// that opened it. Nothing in the bar may stay drawn pressed.
    #[cfg(target_os = "linux")]
    pub fn gpui_the_window_menu_lets_go_of_the_control() {
        if crate::common::no_captures() {
            return;
        }
        let asked = Asked::default();
        let mut o = open_under(asked.clone(), Kind::Search, Preset::Adwaita, Scheme::Light, 800.);
        let handle = o.host.window_handle(o.window).expect("window");
        let away = Point { x: 300., y: 400. };
        let shot = |o: &mut Opened| {
            o.pointer(PointerPhase::Move, away, MouseButton::Left, 0);
            o.past_backdrop_fade();
            o.cx.capture_screenshot(handle).expect("capture")
        };
        let rest = shot(&mut o);
        let mut stuck = Vec::new();
        let mut menus = 0;
        for x in (6..794).step_by(16) {
            o.pointer(PointerPhase::Down, Point { x: x as f32, y: 23. }, MouseButton::Right, 1);
            menus += asked.actions.take().len();
            if shot(&mut o) != rest {
                stuck.push(x);
            }
            o.pointer(PointerPhase::Up, away, MouseButton::Right, 1);
        }
        assert!(menus > 20, "the bar opened the menu: {menus}");
        assert!(stuck.is_empty(), "drawn pressed after the window menu took the release: {stuck:?}");
    }

    /// The title bar nd draws for a window without a header of its own lies outside the window's
    /// tree and is a handle too.
    #[cfg(target_os = "linux")]
    pub fn gpui_the_drawn_title_bar_moves_the_window() {
        let asked = Asked { titled: true, ..Asked::default() };
        let mut o = open_under(asked.clone(), Kind::Status, Preset::Adwaita, Scheme::Light, 800.);
        let at = Point { x: 200., y: 20. };
        o.drag(at, (60., 0.));
        assert_eq!(asked.moves.take(), 1);
        o.press_and_release(at, MouseButton::Right, 1);
        assert_eq!(asked.actions.take(), [(TitlebarAction::Menu, at.x, at.y)]);
    }

    /// `org.gnome.desktop.wm.preferences` decides what each click on the bar does, and
    /// `org.gnome.desktop.peripherals.mouse` how far a drag starts.
    #[cfg(target_os = "linux")]
    pub fn gpui_header_bar_follows_the_desktop_settings() {
        let (mut o, asked) = open_handle();
        let at = empty(&o);
        let clicks = |o: &mut Opened| {
            o.press_and_release(at, MouseButton::Left, 1);
            o.press_and_release(at, MouseButton::Left, 2);
            o.press_and_release(at, MouseButton::Middle, 1);
            o.press_and_release(at, MouseButton::Right, 1);
            asked.actions.take().into_iter().map(|(action, ..)| action).collect::<Vec<_>>()
        };
        use TitlebarAction::{Lower, Menu, Minimize, None, ToggleMaximize};
        assert_eq!(clicks(&mut o), [ToggleMaximize, None, Menu], "GNOME's defaults");
        let settings =
            TitlebarSettings { double_click: Minimize, middle_click: Lower, right_click: None, drag_threshold: 20. };
        asked.settings.set(settings);
        assert_eq!(clicks(&mut o), [Minimize, Lower, None]);
        asked.settings.set(TitlebarSettings { double_click: None, middle_click: None, ..settings });
        assert_eq!(clicks(&mut o), [None, None, None]);
        o.drag(at, (-19., 0.));
        assert_eq!(asked.moves.take(), 0, "within the user's threshold");
        o.drag(at, (-21., 0.));
        assert_eq!(asked.moves.take(), 1);
    }

    /// Only the second of two clicks on the bar itself is a double click. After a click on a
    /// control or a drag, a quick second press drags like any other.
    #[cfg(target_os = "linux")]
    pub fn gpui_a_quick_second_press_still_drags() {
        let (mut o, asked) = open_handle();
        let at = empty(&o);
        for id in ["new", "path"] {
            let control = o.centre(id);
            o.press_and_release(control, MouseButton::Left, 1);
            o.drag_as(control, 30., 2);
            assert_eq!((asked.moves.take(), asked.actions.take()), (1, vec![]), "dragged from {id}");
            o.press_and_release(control, MouseButton::Left, 1);
            o.press_and_release(control, MouseButton::Left, 2);
            assert_eq!((asked.moves.take(), asked.actions.take()), (0, vec![]), "a double click on {id}");
        }
        o.drag_as(at, -30., 1);
        o.drag_as(at, -30., 2);
        assert_eq!((asked.moves.take(), asked.actions.take()), (2, vec![]), "a drag right after a drag");
        o.press_and_release(at, MouseButton::Left, 1);
        o.drag_as(at, -30., 2);
        let double = vec![(TitlebarAction::ToggleMaximize, at.x, at.y)];
        assert_eq!((asked.moves.take(), asked.actions.take()), (0, double), "a double click on the bar");
    }

    /// `AdwViewSwitcher` switches on the release, so dragging the window by a view leaves it.
    #[cfg(target_os = "linux")]
    pub fn gpui_a_window_drag_from_a_view_keeps_the_view() {
        let asked = Asked::default();
        let mut o = open_under(asked.clone(), Kind::Views, Preset::Adwaita, Scheme::Light, 800.);
        let views = o.node("views").bounds.expect("views");
        let two = Point { x: views.origin.x + views.size.width * 0.75, y: views.origin.y + views.size.height / 2. };
        o.drag(two, (40., 0.));
        assert_eq!((o.clicks(), asked.moves.take()), (vec![], 1));
        o.pointer(PointerPhase::Down, two, MouseButton::Left, 1);
        assert_eq!(o.clicks(), Vec::<&str>::new(), "nothing on the press");
        o.pointer(PointerPhase::Up, two, MouseButton::Left, 1);
        assert_eq!((o.clicks(), asked.moves.take()), (vec!["two"], 0));
    }

    pub fn gpui_status_page_lays_out_centred() {
        let o = open(Kind::Status);
        let status = o.node("status").bounds.expect("status");
        let centre = status.origin.x + status.size.width / 2.;
        assert!((centre - 400.).abs() < 1., "centred across the window: {centre}");
        assert!(status.size.width <= 600., "no wider than the readable width: {}", status.size.width);
        let button = o.node("new").bounds.expect("action");
        assert!(button.origin.y >= status.origin.y + status.size.height, "the action sits under the header");
        let paints = o.host.backend().paints(o.window).expect("paints");
        let title = paints.iter().find(|p| p.label == "No notes").expect("title painted");
        assert!(
            matches!(title.kind, PaintKind::Text { size, .. } if size == if cfg!(target_os = "macos") { 22. } else { 20. }),
            "title-1: {:?}",
            title.kind
        );
        assert!(paints.iter().any(|p| p.label == "status page icon"), "the icon slot painted");
    }

    /// The status page's dimmed icon is one shape tinted once: where the search glass's handle
    /// crosses its ring, the pixels are no brighter than the rest of the stroke.
    pub fn gpui_a_translucent_icon_covers_its_overlaps_once() {
        if crate::common::no_captures() {
            return;
        }
        let mut o = open_with(Kind::Status, Scheme::Dark);
        let status = o.node("status").bounds.expect("status");
        let handle = o.host.window_handle(o.window).expect("window");
        let image = o.cx.capture_screenshot(handle).expect("capture");
        let scale = image.width() as f32 / 800.;
        let luma = |x: u32, y: u32| {
            let p = image.get_pixel(x, y).0;
            (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3
        };
        let (left, right) = (((400. - 72.) * scale) as u32, ((400. + 72.) * scale) as u32);
        let top = (status.origin.y * scale) as u32;
        let background = luma(left, top);
        // The icon's rows: from the first row that shows it to the first blank one after.
        let mut histogram = [0u32; 256];
        let mut seen = false;
        for y in top..image.height() {
            let row: Vec<u32> = (left..right).map(|x| luma(x, y)).filter(|l| l.abs_diff(background) > 12).collect();
            if row.is_empty() && seen {
                break;
            }
            seen |= !row.is_empty();
            for l in row {
                histogram[l as usize] += 1;
            }
        }
        let stroke = (0..256).max_by_key(|l| histogram[*l]).expect("icon pixels");
        let brightest = (0..256).rev().find(|l| histogram[*l] > 0).expect("icon pixels");
        assert!(stroke > background as usize, "the dimmed icon drew lighter than the dark page");
        assert!(
            brightest <= stroke + 6,
            "overlapping strokes drew brighter ({brightest}) than the stroke ({stroke}) on {background}"
        );
    }

    pub fn gpui_toolbar_shows_a_title_in_an_empty_leading_run() {
        let titles = |kind| {
            let o = open(kind);
            let paints = o.host.backend().paints(o.window).expect("paints");
            ["Notes", "Inbox"].into_iter().filter(|t| paints.iter().any(|p| p.label == *t)).collect::<Vec<_>>()
        };
        assert_eq!(titles(Kind::Bar { title: None, leading_item: false }), ["Notes"], "the window's title by default");
        assert!(titles(Kind::Bar { title: None, leading_item: true }).is_empty(), "not over the app's own items");
        assert_eq!(titles(Kind::Bar { title: Some("Inbox"), leading_item: true }), ["Inbox"], "the toolbar's own");
        assert!(titles(Kind::Bar { title: Some(""), leading_item: false }).is_empty(), "an empty title hides it");
    }

    pub fn fluent_dialog_releases_input_before_the_fade_finishes() {
        if crate::common::no_captures() {
            return;
        }
        struct Display(Rc<std::cell::Cell<f64>>);
        impl OsHooks for Display {
            fn frame_time(&self, _: &nd_backend_gpui::FrameRequest, _: &gpui::Window) -> Option<nd_ui::FrameTime> {
                Some(nd_ui::FrameTime { target: self.0.get(), ..Default::default() })
            }
        }
        let time = Rc::new(std::cell::Cell::new(1000.));
        let mut o = open_under(Display(time.clone()), Kind::Plain, Preset::Fluent, Scheme::Light, 800.);
        let shade = |o: &mut Opened, t: f64| {
            time.set(1000. + t);
            settle(&mut o.cx, &o.host);
            let image = o.cx.capture_screenshot(o.host.window_handle(o.window).unwrap()).unwrap();
            image.get_pixel(20, image.height() / 2).0[0]
        };
        let clear = shade(&mut o, 0.);
        o.alert(Alert::confirm("Delete the note?", "Delete"));
        let entering = shade(&mut o, 0.041);
        let covered = shade(&mut o, 0.300);
        assert!(covered < entering && entering < clear, "{covered}, {entering}, {clear}");
        o.alert(Alert::new("Another window needs attention").modal().button("OK"));
        assert_eq!(o.showing().as_deref(), Some("Another window needs attention"));
        assert_eq!(shade(&mut o, 0.300), covered);
        o.keys(&["enter"]);
        assert_eq!(o.showing().as_deref(), Some("Delete the note?"));
        assert_eq!(shade(&mut o, 0.300), covered);
        o.keys(&["enter"]);
        assert_eq!(o.showing(), None);
        let leaving = shade(&mut o, 0.341);
        assert!(covered < leaving && leaving < clear, "{leaving}");
        o.keys(&["enter"]);
        assert_eq!(shade(&mut o, 0.400), clear);
        assert_eq!(o.log.borrow().answers, [0, 1]);
    }

    pub fn gpui_alert_keys_answer_once() {
        let mut o = open(Kind::Plain);
        o.alert(Alert::confirm("Delete the note?", "Delete").message("You cannot undo this."));
        assert_eq!(o.showing().as_deref(), Some("Delete the note?"));
        o.keys(&["enter"]);
        assert_eq!(o.log.borrow().answers, [1], "Return presses Cancel, not the destructive button");
        assert_eq!(o.showing(), None);
        o.keys(&["enter"]);
        assert_eq!(o.log.borrow().answers, [1], "answered once");
        o.alert(Alert::confirm("Delete the note?", "Delete"));
        o.keys(&["tab", "enter"]);
        o.alert(Alert::confirm("Delete the note?", "Delete").default_button(0));
        o.keys(&["enter"]);
        assert_eq!(std::mem::take(&mut o.log.borrow_mut().answers), [1, 0, 0], "Tab reaches it, or the app chose it");
        o.log.borrow_mut().answers.push(1);

        o.alert(Alert::new("Save changes?").cancel("Cancel").button("Save"));
        o.keys(&["enter"]);
        assert_eq!(o.log.borrow().answers, [1, 1], "Return presses the default button");

        o.alert(Alert::new("Save changes?").button("Save").cancel("Cancel").button("Discard"));
        o.keys(&["shift-tab", "shift-tab", "escape"]);
        assert_eq!(o.log.borrow().answers, [1, 1, 1], "Esc answers the cancel button");

        o.alert(Alert::new("Copied"));
        o.keys(&["escape"]);
        assert_eq!(o.log.borrow().answers, [1, 1, 1, 0], "an alert with no buttons answers its OK");
        assert_eq!(o.showing(), None);
    }

    pub fn gpui_alert_in_the_semantic_tree() {
        let mut o = open(Kind::Plain);
        o.alert(Alert::confirm("Delete the note?", "Delete"));
        let dialog = o.host.read(|app| {
            let tree = app.semantic_window(o.window).expect("window");
            find(&tree.root, &|n| n.role == Role::Dialog).cloned().expect("the alert is in the tree")
        });
        assert_eq!(dialog.name, "Delete the note?");
        let names: Vec<&str> = dialog.children.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Cancel", "Delete"], "its buttons, in the row's order");
        let cancel = dialog.children[0].bounds.expect("laid out");
        o.click(Point { x: cancel.origin.x + cancel.size.width / 2., y: cancel.origin.y + cancel.size.height / 2. });
        assert_eq!(o.log.borrow().answers, [1], "a click at the button's bounds presses it");
        let gone = o.host.read(|app| {
            let tree = app.semantic_window(o.window).expect("window");
            find(&tree.root, &|n| n.role == Role::Dialog).is_none()
        });
        assert!(gone, "the node went with the alert");
    }

    pub fn gpui_alert_destructive_paints_danger() {
        let mut o = open(Kind::Plain);
        o.alert(Alert::confirm("Delete the note?", "Delete"));
        let theme = o.theme();
        let paints = o.host.backend().paints(o.window).expect("paints");
        let fill = paints.iter().find(|p| p.label == "destructive button").expect("destructive button");
        // libadwaita draws a destructive response as its red over a 15% tint of it.
        let red = if theme.preset == Preset::Adwaita {
            nd_theme::color::with_alpha(theme.text.danger, 0.15)
        } else {
            theme.danger
        };
        assert_eq!(fill.color, red);
        assert!(paints.iter().any(|p| p.label == "dialog scrim" && p.color == theme.scrim));
        o.keys(&["escape"]);
        assert_eq!(o.log.borrow().answers, [1]);
        let paints = o.host.backend().paints(o.window).expect("paints");
        assert!(!paints.iter().any(|p| p.label == "dialog scrim"), "the scrim went with the alert");
    }

    pub fn gpui_alert_queues_and_blocks_input() {
        let mut o = open(Kind::Split);
        o.alert(Alert::new("First").button("OK"));
        o.alert(Alert::new("Second").button("OK"));
        assert_eq!(o.showing().as_deref(), Some("First"), "one alert per window");
        o.drag_divider_to(600.);
        assert_eq!(o.ratios(), Vec::<f32>::new(), "the scrim takes the drag");
        o.keys(&["enter"]);
        assert_eq!(o.showing().as_deref(), Some("Second"), "the next one shows");
        o.keys(&["enter"]);
        assert_eq!(o.log.borrow().answers, [0, 0]);
        o.drag_divider_to(600.);
        assert!(!o.ratios().is_empty(), "input reaches the window again");
    }

    pub fn gpui_alert_modal_covers_every_window() {
        let mut o = open(Kind::Plain);
        let log = o.log.clone();
        let second = o.cx.update(|cx| {
            o.host.update(cx, |app| {
                app.open_window(WindowOptions::main("second").size(size(px(400.), px(300.))), |_, cx| {
                    cx.new(|_| Scene {
                        kind: Kind::Split,
                        log,
                        ratio: 0.5,
                        refuse: false,
                        search: None,
                        widths: (220., 260.),
                    })
                })
                .id()
            })
        });
        settle(&mut o.cx, &o.host);
        o.alert(Alert::new("Quit Notes?").button("Quit").cancel("Cancel").modal());
        assert_eq!(o.showing().as_deref(), Some("Quit Notes?"));
        assert_eq!(o.host.backend().showing_dialog(second), None, "the card shows on the asking window only");
        let paints = o.host.backend().paints(second).expect("paints");
        assert!(paints.iter().any(|p| p.label == "dialog scrim"), "the other window is covered");
        let escape = Keystroke::parse("escape").expect("keystroke");
        o.cx.update(|cx| {
            o.host.update(cx, |app| app.synthesize(second, &SyntheticInput::Key(escape)).expect("posted"))
        });
        settle(&mut o.cx, &o.host);
        assert_eq!(o.log.borrow().answers, [1], "a key in the covered window reaches the modal alert");
        let paints = o.host.backend().paints(second).expect("paints");
        assert!(!paints.iter().any(|p| p.label == "dialog scrim"), "every scrim went with it");
    }

    pub fn gpui_alert_about_opens_and_closes() {
        let mut o = open(Kind::Plain);
        o.about(AboutPanel::new().name("Notes").version("1.2").copyright("© 2026 CanaryCoders"));
        assert_eq!(o.showing().as_deref(), Some("Notes"));
        let paints = o.host.backend().paints(o.window).expect("paints");
        assert!(paints.iter().any(|p| p.label == "1.2"), "the version painted");
        o.keys(&["enter"]);
        assert_eq!(o.showing().as_deref(), Some("Notes"), "Return leaves it open");
        o.keys(&["escape"]);
        assert_eq!(o.showing(), None, "Esc closes it");
    }

    /// libadwaita's header bar centres its title between the start and end widgets, so the
    /// content's header starts with its first button, 6 px in (the `layout-search` golden
    /// shows the title in the middle).
    pub fn gpui_header_bar_centres_its_title() {
        let o = open(Kind::Search);
        let content = o.node("nd-content").bounds.expect("content laid out");
        let new = o.node("new").bounds.expect("new laid out");
        assert!(
            (new.origin.x - content.origin.x - 6.).abs() < 1.,
            "the first start widget sits 6 px in, as the header bar's box padding puts it: {}",
            new.origin.x - content.origin.x
        );
    }

    pub fn gpui_adwaita_header_keeps_icon_buttons_square_at_large_text_sizes() {
        let mut o = open(Kind::Search);
        let mut registry = registry(Scheme::Light);
        let mut os = registry.os().clone();
        let mut styles = registry.app_theme().text_styles;
        let body = &mut styles[nd_theme::TextStyle::Body];
        body.size = px(22.);
        body.line_height = px(29.);
        os.fonts.text_styles = Some(styles);
        registry.set_os(os);
        o.host.backend().set_theme(registry);
        settle(&mut o.cx, &o.host);
        let new = o.node("new").bounds.unwrap();
        let toggle = o.node("nd-toolbar-item-1").bounds.unwrap();
        assert_eq!(new.size.height, 39.);
        assert_eq!((toggle.size.width, toggle.size.height), (34., 34.));
        assert!((toggle.origin.y + 17. - (new.origin.y + 19.5)).abs() <= 0.5);
    }

    /// GNOME's search pattern: the header holds a search toggle, and the search bar with the
    /// field slides out under it; Esc closes it again.
    pub fn gpui_toolbar_search_is_a_toggle_and_a_search_bar_on_linux() {
        let mut o = open(Kind::Search);
        assert!(o.node("find").bounds.is_none(), "the field waits in a closed search bar");
        let toggle = o.node("nd-toolbar-item-1").bounds.expect("search toggle laid out");
        assert!(toggle.origin.y < 47. && (toggle.size.width - 34.).abs() < 1., "a 34 px header button: {toggle:?}");
        o.click(Point { x: toggle.origin.x + 17., y: toggle.origin.y + 17. });
        let find = o.node("find").bounds.expect("the search bar opened");
        let content = o.node("nd-content").bounds.expect("content laid out");
        assert!(find.origin.y >= 47., "under the header bar: {find:?}");
        let centre = find.origin.x + find.size.width / 2.;
        assert!((centre - (content.origin.x + content.size.width / 2.)).abs() < 1., "centred in the bar: {find:?}");
        assert!(o.node("find").focused, "opening the bar focuses the field");
        o.keys(&["escape"]);
        assert!(o.node("find").bounds.is_none(), "Esc closes the search bar");
    }

    pub fn gpui_window_controls_centre_in_the_header_row() {
        let row = ControlRow::default();
        let centre = |r: nd_ui::Rect| r.origin.y + r.size.height / 2.;
        // Folded, one header with its search bar under it; wider, a header per pane.
        for width in [480., 800.] {
            let mut o = open_under(row.clone(), Kind::Search, Preset::Adwaita, Scheme::Light, width);
            let button = |o: &Opened| centre(o.node("new").bounds.expect("new laid out"));
            assert_eq!((centre(row.0.get()), button(&o)), (23., 23.), "{width}");
            let toggle = o.node("nd-toolbar-item-1").bounds.expect("search toggle laid out");
            o.click(Point { x: toggle.origin.x + 17., y: toggle.origin.y + 17. });
            assert!(o.node("find").bounds.expect("the search bar opened").origin.y >= 47.);
            assert_eq!((centre(row.0.get()), button(&o)), (23., 23.), "{width} with the search bar open");

            let mut registry = registry(Scheme::Light);
            let mut os = registry.os().clone();
            let mut styles = registry.app_theme().text_styles;
            let body = &mut styles[nd_theme::TextStyle::Body];
            (body.size, body.line_height) = (px(22.), px(29.));
            os.fonts.text_styles = Some(styles);
            registry.set_os(os);
            o.host.backend().set_theme(registry);
            settle(&mut o.cx, &o.host);
            assert!(button(&o) > 24., "the row grew with its text");
            assert!((centre(row.0.get()) - button(&o)).abs() <= 0.5, "{width} at a large text size: {:?}", row.0.get());
        }
    }

    pub fn gpui_handled_escape_and_app_dismissal_close_toolbar_search() {
        let mut o = open(Kind::Search);
        let id = o.window;
        o.cx.update(|cx| {
            o.host.update(cx, |app| {
                app.bind_keys([nd_ui::KeyBinding::new("escape", CancelSearch, None)]);
            })
        });
        let toggle = o.node("nd-toolbar-item-1").bounds.unwrap();
        let at = Point { x: toggle.origin.x + 17., y: toggle.origin.y + 17. };
        o.click(at);
        o.keys(&["a", "escape"]);
        assert_eq!(o.log.borrow().clicks, ["cancel"]);
        assert!(o.node("find").bounds.is_none());
        assert!(o.node("results").focused);
        o.click(at);
        assert!(o.node("find").focused);
        o.keys(&["b"]);
        o.cx.update(|cx| o.host.update(cx, |app| app.dismiss_search(id)));
        settle(&mut o.cx, &o.host);
        assert!(o.node("find").bounds.is_none());
        assert!(!o.node("find").focused);
        o.click(at);
        assert_eq!(o.node("find").value.as_deref(), Some(""));
    }

    /// A persistent search field sits in the header at its own width, with no toggle and no
    /// search bar, and takes focus and typing there.
    pub fn gpui_persistent_toolbar_search_stays_in_the_header() {
        let mut o = open(Kind::PersistentSearch);
        let find = o.node("find").bounds.expect("the field is in the header");
        let content = o.node("nd-content").bounds.expect("content laid out");
        assert!(find.origin.y < 47. && find.origin.x >= content.origin.x, "in the content's header: {find:?}");
        assert!((find.size.width - 220.).abs() < 1., "at the app's width: {find:?}");
        o.click(Point { x: find.origin.x + 40., y: find.origin.y + find.size.height / 2. });
        assert!(o.node("find").focused, "a click focuses it");
        o.keys(&["a", "escape"]);
        let after = o.node("find").bounds.expect("Esc closes nothing");
        assert_eq!(after.origin.y, find.origin.y, "still in the header");
    }

    /// A flexible item gives its room back when the header is short: the buttons after it stay
    /// in the content's header, clear of the inspector, and the item keeps its least width. With
    /// nothing over the sidebar, the sidebar has no header of its own.
    pub fn gpui_flexible_toolbar_item_gives_way_in_a_short_header() {
        let o = open(Kind::FlexibleItem);
        let inspector = o.node("nd-inspector").bounds.expect("inspector laid out");
        let info = o.node("info").bounds.expect("the last button is in the header");
        assert!(
            info.origin.x + info.size.width <= inspector.origin.x + 0.5,
            "the last button {info:?} runs under the inspector {inspector:?}"
        );
        let path = o.node("path").bounds.expect("path laid out");
        assert!(path.size.width >= 79.5, "the item keeps its least width: {path:?}");
        assert!(path.size.width < 300., "the item gave its room back: {path:?}");
        // No item and no window controls over the sidebar: no empty header band above it.
        let folders = o.node("folders").bounds.expect("sidebar laid out");
        assert!(folders.origin.y < 1., "the sidebar runs to the top: {folders:?}");
    }

    /// The inspector's header holds nothing but the window's end controls: with none there it
    /// is not drawn and the inspector runs to the top, and with them it keeps their row clear.
    pub fn gpui_inspector_header_only_under_window_controls() {
        let o = open(Kind::FlexibleItem);
        let details = o.node("details").bounds.expect("inspector laid out");
        assert!(details.origin.y < 1., "no empty band over the inspector: {details:?}");
        let o = open_hooked(Kind::FlexibleItem, Preset::Adwaita, Scheme::Light, true, 800.);
        let details = o.node("details").bounds.expect("inspector laid out");
        assert!(details.origin.y >= 46., "the inspector's content clears the controls' row: {details:?}");
        let inspector = o.node("nd-inspector").bounds.expect("inspector laid out");
        assert!(inspector.origin.y < 1., "the pane itself still starts at the top: {inspector:?}");
    }

    /// WinUI's title bar: the search box is the bar's content, centred and stretched to the
    /// Gallery's 580 px where the window has room.
    pub fn gpui_toolbar_search_fills_the_title_bar_on_windows() {
        let o = open_in(Kind::Search, Preset::Fluent, Scheme::Light);
        let find = o.node("find").bounds.expect("search laid out");
        let new = o.node("new").bounds.expect("new laid out");
        assert!(find.origin.y < 48., "in the title bar: {find:?}");
        assert!(find.size.width > 220., "stretched past the app's width: {find:?}");
        assert!(find.size.width <= 580.5, "no wider than 580: {find:?}");
        assert!(find.origin.x > new.origin.x + new.size.width, "after the leading items: {find:?}");
    }

    /// Rich text takes the text size around it as `text` does, and in a row too narrow for it
    /// shrinks to the room left, as truncated plain text does.
    pub fn gpui_rich_text_inherits_size_and_shrinks() {
        let o = open(Kind::RichRows);
        let paints = o.host.backend().paints(o.window).expect("paints");
        let size_of = |label: &str| {
            paints
                .iter()
                .find_map(|p| match p.kind {
                    PaintKind::Text { size, .. } if p.label.trim() == label => Some(size),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no run {label}"))
        };
        let body = o.theme().text_styles[nd_theme::TextStyle::Body].size.as_f32();
        assert_eq!(size_of("draft"), body, "a row's rich text is the body size, as its plain text is");
        assert_eq!(size_of("type"), 20., "rich text takes its parent's size");
        assert_eq!(size_of("print"), 9., "and a label its own");
        let row = o.node("row").bounds.expect("row");
        let rich = o.node("rich").bounds.expect("rich");
        let tail = o.node("tail").bounds.expect("tail");
        assert!(rich.origin.x + rich.size.width <= tail.origin.x, "the runs shrink to the room left: {rich:?}");
        assert!(
            tail.origin.x + tail.size.width <= row.origin.x + row.size.width + 0.5,
            "the text after it stays in the row: {tail:?} in {row:?}"
        );
        let line = o.node("big").bounds.expect("big").size.height;
        assert!((20. ..32.).contains(&line), "one line at its own size: {line}");
    }

    /// A list that fits its rows in the sidebar's footer is as tall as its row and the list's
    /// padding, pinned at the sidebar's foot under a list that overflows.
    pub fn gpui_footer_list_fits_its_rows() {
        let o = open(Kind::Footer);
        let sidebar = o.node("nd-sidebar").bounds.expect("sidebar");
        let tree = o.node("tree").bounds.expect("tree");
        let trash = o.node("trash").bounds.expect("trash");
        let theme = o.theme();
        let fits = 36. + 2. * theme.spacing.sm.as_f32();
        assert_eq!(trash.size.height, fits, "one 36 px row and the list's padding");
        assert_eq!(trash.origin.y + trash.size.height, sidebar.origin.y + sidebar.size.height, "at the foot");
        assert_eq!(tree.origin.y + tree.size.height, trash.origin.y, "the list above ends where it starts");
    }

    /// A sidebar list whose rows fit has nothing to scroll: a wheel over it leaves its rows where
    /// they are, the selection pill under them included.
    pub fn gpui_fitting_list_does_not_scroll() {
        use nd_gpui::gpui::{
            Modifiers, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point,
        };
        if crate::common::no_captures() {
            return;
        }
        let mut o = open(Kind::FittingFooter);
        let tree = o.node("tree").bounds.expect("tree");
        let handle = o.host.window_handle(o.window).expect("gpui window");
        let at = point(px(tree.origin.x + 40.), px(tree.origin.y + 40.));
        let hover = MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() };
        o.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(hover), cx));
        });
        settle(&mut o.cx, &o.host);
        let before = o.cx.capture_screenshot(handle).expect("capture");
        for _ in 0..6 {
            let event = ScrollEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            o.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Scroll(event), cx));
            });
            settle(&mut o.cx, &o.host);
        }
        let after = o.cx.capture_screenshot(handle).expect("capture");
        let scale = before.width() as f32 / 800.;
        let (w, h) = ((tree.size.width * scale) as u32, (tree.size.height * scale) as u32);
        // The selection may still be finishing its fade in, a step or two of colour.
        let differs = |x, y| {
            let (a, b) = (before.get_pixel(x, y).0, after.get_pixel(x, y).0);
            a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 8)
        };
        let moved = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| differs(x, y)).count();
        assert_eq!(moved, 0, "the rows and the selection stay put");
    }

    /// Wheels the window at `at`, `steps` times by `dy` points (negative scrolls down).
    fn wheel(o: &mut Opened, at: Point, dy: f32, steps: usize) {
        use nd_gpui::gpui::{
            Modifiers, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point,
        };
        let handle = o.host.window_handle(o.window).expect("gpui window");
        let at = point(px(at.x), px(at.y));
        let hover = MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() };
        o.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(hover), cx));
        });
        settle(&mut o.cx, &o.host);
        for _ in 0..steps {
            let event = ScrollEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            o.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Scroll(event), cx));
            });
            settle(&mut o.cx, &o.host);
        }
    }

    /// A wheel over any control in a long form scrolls the form: a control's buttons take
    /// presses, never the wheel.
    pub fn gpui_wheel_over_a_form_control_scrolls_the_form() {
        let mut o = open(Kind::Settings);
        let row = |o: &Opened| o.node("last0").bounds.expect("row laid out").origin.y;
        for id in ["stepper0", "combo0", "text0", "select0"] {
            let control = o.node(id).bounds.expect("control laid out");
            // The trailing end: a stepper's arrows, a combo box's toggle.
            let at =
                Point { x: control.origin.x + control.size.width - 6., y: control.origin.y + control.size.height / 4. };
            let before = row(&o);
            wheel(&mut o, at, -20., 1);
            let after = row(&o);
            assert!(after < before, "a wheel over {id} scrolls the form: {before} -> {after}");
            wheel(&mut o, at, 20., 1);
        }
    }

    /// A form under a window's toolbar of tabs scrolls to both of its ends: the last row comes
    /// fully into the window, and the first one back.
    pub fn gpui_form_under_toolbar_tabs_scrolls_to_both_ends() {
        let mut o = open(Kind::Settings);
        let body = o.node("body").bounds.expect("body laid out");
        let first = o.node("last0").bounds.expect("first section laid out").origin.y;
        let at = Point { x: body.origin.x + 30., y: body.origin.y + 60. };
        wheel(&mut o, at, -200., 30);
        let last = o.node("last5").bounds.expect("last row laid out");
        assert!(
            last.origin.y + last.size.height <= 560. - 24.,
            "the last row shows whole above the body's padding: ends at {}",
            last.origin.y + last.size.height
        );
        assert!(body.origin.y + body.size.height <= 560.5, "the body fits under the tabs: {body:?}");
        wheel(&mut o, at, 200., 30);
        assert_eq!(o.node("last0").bounds.expect("laid out").origin.y, first, "back at the top");
    }

    /// A toolbar's selected tab is marked on every look, and the window's title never sits
    /// among the tabs: libadwaita's view switcher and a macOS preferences toolbar take the
    /// title's place in the middle of the row, a WinUI title bar keeps its caption ahead of them.
    pub fn gpui_toolbar_tabs_mark_the_selected_one() {
        for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs, Preset::Plain] {
            let o = open_in(Kind::Settings, preset, Scheme::Light);
            let paints = o.host.backend().paints(o.window).expect("paints");
            let marked: Vec<_> = paints.iter().filter(|p| p.label == "selected tab").collect();
            let selected = o.node("nd-tab-assistant");
            assert_eq!(marked.len(), 1, "{preset:?}: one tab is marked");
            assert_eq!(marked[0].node, Some(selected.id), "{preset:?}: the selected one");
            assert!(marked[0].color.a > 0., "{preset:?}: the mark shows");
            let general = o.node("nd-tab-general").bounds.expect("tab laid out");
            let account = o.node("nd-tab-account").bounds.expect("tab laid out");
            let title = paints.iter().any(|p| p.label == "Settings");
            match preset {
                Preset::Fluent => {
                    assert!(title, "the caption stays in a WinUI title bar");
                    assert!(general.origin.x > 60., "the tabs follow the caption: {general:?}");
                }
                _ => assert!(!title, "{preset:?}: the tabs take the title's place"),
            }
            if matches!(preset, Preset::Adwaita | Preset::MacOs) {
                let middle = (general.origin.x + account.origin.x + account.size.width) / 2.;
                assert!((middle - 400.).abs() < 1., "{preset:?}: the tabs sit in the middle: {middle}");
            }
        }
    }

    /// A resizable sidebar's and inspector's inner edges drag, inside their widths' range; the
    /// app's width wins once it changes, and a width the app ignores still holds.
    pub fn gpui_side_panes_resize_by_their_edges() {
        let mut o = open(Kind::Resizable);
        let width = |o: &Opened, id: &str| o.node(id).bounds.expect("laid out").size.width;
        let drag = |o: &mut Opened, from: f32, to: f32| {
            let y = 200.;
            o.input(vec![SyntheticInput::Drag { from: Point { x: from, y }, to: Point { x: to, y }, steps: 8 }]);
        };
        assert_eq!(width(&o, "nd-sidebar"), 220.);
        let sizes = o.log.borrow().content_sizes.clone();
        assert!(
            sizes.first().is_some_and(|(w, h)| *w > 100. && *h > 100.) && sizes.iter().all(|(w, h)| *w > 0. && *h > 0.),
            "the content reports its real size from the first layout: {sizes:?}"
        );
        drag(&mut o, 220., 300.);
        assert_eq!(o.log.borrow().widths.last(), Some(&("sidebar", 300.)), "the drag reports as it moves");
        assert!(o.log.borrow().widths.len() > 1, "more than once: {:?}", o.log.borrow().widths);
        assert_eq!(width(&o, "nd-sidebar"), 300.);
        drag(&mut o, 300., 20.);
        assert_eq!(width(&o, "nd-sidebar"), PANE_MIN_WIDTH, "no narrower than the default minimum");
        drag(&mut o, PANE_MIN_WIDTH, 790.);
        assert_eq!(width(&o, "nd-sidebar"), PANE_MAX_WIDTH, "no wider than the default maximum");

        let inspector = o.node("nd-inspector").bounds.expect("inspector");
        assert_eq!(inspector.size.width, 260.);
        drag(&mut o, inspector.origin.x, inspector.origin.x + 100.);
        assert_eq!(width(&o, "nd-inspector"), 200., "the inspector grows leftwards and keeps its min_w");
        assert_eq!(o.log.borrow().widths.last(), Some(&("inspector", 200.)));

        let view = o.view.clone();
        o.cx.update(|cx| {
            o.host.update(cx, |app| {
                view.update(app, |this, cx| {
                    this.widths.0 = 240.;
                    this.refuse = true;
                    cx.notify();
                })
            })
        });
        settle(&mut o.cx, &o.host);
        assert_eq!(width(&o, "nd-sidebar"), 240., "the app's width replaces the dragged one");
        drag(&mut o, 240., 280.);
        assert_eq!(width(&o, "nd-sidebar"), 280., "a width the app does not take back still holds");
    }

    /// libadwaita's split view: an open sidebar runs the full height under its own header bar,
    /// and the content's header bar holds the title and the trailing items.
    pub fn gpui_toolbar_splits_into_a_header_bar_per_pane() {
        let o = open(Kind::Chrome);
        let sidebar = o.node("nd-sidebar").bounds.expect("sidebar laid out");
        let content = o.node("nd-content").bounds.expect("content laid out");
        let search = o.node("search").bounds.expect("search laid out");
        assert_eq!(sidebar.origin.y, 0., "the sidebar starts at the window's top");
        assert_eq!(content.origin.y, 0., "the content's header bar is its own");
        assert!(search.origin.x >= content.origin.x && search.origin.y < 47., "search heads the content");
    }

    pub fn gpui_controlled_sidebar_toggles_and_reopens_from_the_app() {
        let hidden = open_in(Kind::controlled(true), Preset::Fluent, Scheme::Light);
        assert_eq!(hidden.node("nd-content").bounds.unwrap().origin.x, 0.);
        drop(hidden);
        for preset in [Preset::Adwaita, Preset::Fluent] {
            let mut o = open_in(Kind::controlled(false), preset, Scheme::Light);
            o.toggle_sidebar();
            assert_eq!(o.log.borrow().collapsed, [true]);
            assert_eq!(sidebar_button(&o).expanded, Some(false));
            let rail = if preset == Preset::Fluent { 48. } else { 0. };
            assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, rail);
            o.toggle_sidebar();
            assert_eq!(o.log.borrow().collapsed, [true, false]);
            assert_eq!(sidebar_button(&o).expanded, Some(true));
            o.toggle_sidebar();
            o.set_collapsed(false);
            assert_eq!(sidebar_button(&o).expanded, Some(true));
            assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 220.);
            assert_eq!(o.log.borrow().collapsed, [true, false, true]);
        }
    }

    pub fn gpui_fluent_edge_panel_draws_full_rows() {
        for controlled in [true, false] {
            let kind = Kind::Sidebar { collapsed: false, controlled, edge: true };
            let mut o = open_in(kind, Preset::Fluent, Scheme::Light);
            o.move_to(300.);
            o.toggle_sidebar();
            assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 0.);
            o.move_to(2.);
            o.move_to(100.);
            o.past_slide();
            assert_eq!(o.log.borrow().revealed, [true]);
            assert!(o.node("folders").visible);
            let paints = o.host.backend().paints(o.window).unwrap();
            assert!(paints.iter().any(|p| p.label == "Library"), "the section header is present in the panel");
            o.toggle_sidebar();
            assert_eq!(o.log.borrow().collapsed, [true, false]);
            assert_eq!(o.log.borrow().revealed, [true, false]);
            assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 220.);
        }
    }

    pub fn gpui_narrow_edge_reveal_survives_the_breakpoint() {
        let mut o = open(Kind::Sidebar { collapsed: true, controlled: false, edge: true });
        o.move_to(300.);
        o.move_to(2.);
        o.move_to(100.);
        o.past_slide();
        assert_eq!(o.log.borrow().revealed, [true]);
        o.resize(509.);
        assert_eq!(o.log.borrow().revealed, [true, false]);
        assert!(!o.node("folders").visible);
        o.move_to(2.);
        o.move_to(100.);
        o.past_slide();
        assert_eq!(o.log.borrow().revealed, [true, false, true]);
        assert!(o.node("folders").visible);
        o.move_to(350.);
        o.past_slide();
        assert_eq!(o.log.borrow().revealed, [true, false, true, false]);
        assert!(!o.node("folders").visible);
        assert!(o.log.borrow().collapsed.is_empty());
    }

    pub fn gpui_narrow_edge_panel_reverses_from_its_closing_position() {
        let kind = Kind::Sidebar { collapsed: false, controlled: true, edge: true };
        let mut o = open_hooked(kind, Preset::Adwaita, Scheme::Light, false, 509.);
        o.move_to(350.);
        o.move_to(2.);
        o.move_to(100.);
        o.past_slide();
        assert_eq!(std::mem::take(&mut o.log.borrow_mut().revealed), [true]);
        let toggle = |o: &mut Opened| {
            o.cx.update(|cx| o.host.update(cx, |app| app.window_command(o.window, WindowCommand::ToggleSidebar)));
        };
        toggle(&mut o);
        o.cx.advance_clock(std::time::Duration::from_millis(10));
        settle(&mut o.cx, &o.host);
        let closing = o.node("folders").bounds.unwrap();
        assert!(closing.origin.x < 0. && closing.origin.x + closing.size.width > 0., "{closing:?}");
        toggle(&mut o);
        settle(&mut o.cx, &o.host);
        let opening = o.node("folders").bounds.expect("the panel stays visible when it turns");
        let visible = closing.origin.x + closing.size.width;
        assert!(
            opening.origin.x + opening.size.width > visible / 2. && opening.origin.x < 0.,
            "{closing:?} -> {opening:?}"
        );
        o.past_slide();
        assert_eq!(o.node("folders").bounds.unwrap().origin.x, 0.);
        assert_eq!(o.log.borrow().revealed, [false, true]);
    }

    pub fn gpui_stationary_pointer_does_not_reopen_the_edge_panel() {
        let kind = Kind::Sidebar { collapsed: false, controlled: true, edge: true };
        let mut o = open_hooked(kind, Preset::Adwaita, Scheme::Light, false, 509.);
        o.move_to(350.);
        o.move_to(2.);
        o.move_to(100.);
        o.past_slide();
        o.move_to(2.);
        assert_eq!(std::mem::take(&mut o.log.borrow_mut().revealed), [true]);
        o.toggle_sidebar();
        assert_eq!(o.log.borrow().revealed, [false]);
        assert!(!o.node("folders").visible);
        o.move_to(350.);
        o.move_to(2.);
        assert_eq!(o.log.borrow().revealed, [false, true]);
    }

    pub fn gpui_narrow_edge_panel_slides_out_on_toggle_and_selection() {
        let kind = Kind::Sidebar { collapsed: false, controlled: true, edge: true };
        let mut o = open_hooked(kind, Preset::Adwaita, Scheme::Light, false, 509.);
        for (select, reduce) in [(true, false), (false, false), (false, true)] {
            o.set_reduce_motion(Preset::Adwaita, reduce);
            o.move_to(350.);
            o.move_to(2.);
            o.move_to(100.);
            o.past_slide();
            let start = o.node("folders").bounds.unwrap().origin.x;
            if reduce {
                assert!(start > 0., "the panel opens in place at its inset: {start}");
            }
            if select {
                let row = o.node("folders.inbox").bounds.unwrap();
                o.click(Point { x: 100., y: row.origin.y + row.size.height / 2. });
            } else {
                o.cx.update(|cx| o.host.update(cx, |app| app.window_command(o.window, WindowCommand::ToggleSidebar)));
            }
            o.cx.advance_clock(std::time::Duration::from_millis(20));
            settle(&mut o.cx, &o.host);
            assert_eq!(std::mem::take(&mut o.log.borrow_mut().revealed), [true, false]);
            assert_eq!(sidebar_button(&o).expanded, Some(false));
            if reduce {
                assert!(!o.node("folders").visible, "the toggle closes the panel immediately");
            } else {
                let during = o.node("folders").bounds.expect("the panel stays drawn as it closes");
                assert!(during.origin.x < start && during.origin.x + during.size.width > 0., "{during:?}");
            }
            o.past_slide();
            assert!(!o.node("folders").visible);
            assert!(o.log.borrow().revealed.is_empty());
        }
        assert_eq!(o.log.borrow().collapsed, [true]);
    }

    pub fn gpui_second_window_restores_its_controlled_sidebar() {
        let Opened { mut cx, host, window, .. } = open(Kind::Plain);
        let log = Rc::new(RefCell::new(Log::default()));
        let first = host.window_handle(window).unwrap();
        // A window callback defers the second window's wake until the opening pump returns.
        let handle = cx
            .update_window(first, |_, _, cx| {
                host.update(cx, |app| {
                    let options = WindowOptions::main("second").size(size(px(509.), px(560.)));
                    app.open_window(options, |_, cx| cx.new(|_| Scene::new(Kind::controlled(false), log.clone())))
                })
            })
            .unwrap();
        settle(&mut cx, &host);
        let mut o = Opened { cx, host, window: handle.id(), log, view: handle.root().clone() };
        assert_eq!(o.log.borrow().collapsed, [true]);
        assert!(!o.node("folders").visible);
        o.resize(510.);
        assert_eq!(o.log.borrow().collapsed, [true, false]);
        assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 220.);
    }

    pub fn gpui_sidebar_transitions() {
        #[derive(Clone, Copy, Debug)]
        enum Step {
            OpenNarrow,
            Toggle,
            Reveal,
            App(bool),
            Narrow,
            Widen,
        }
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum State {
            Docked,
            Hidden,
            Rail,
            Panel,
        }
        use State::*;
        use Step::*;
        for preset in [Preset::Adwaita, Preset::Fluent] {
            for controlled in [true, false] {
                for edge in [false, true] {
                    let kind = Kind::Sidebar { collapsed: false, controlled, edge };
                    let mut o = open_hooked(kind, preset, Scheme::Light, false, 509.);
                    o.set_reduce_motion(preset, true);
                    o.move_to(350.);
                    let shut = if preset == Preset::Fluent && !edge { Rail } else { Hidden };
                    for (step, state, collapse, reveal) in [
                        (OpenNarrow, Hidden, Some(true), None),
                        (Widen, Docked, Some(false), None),
                        (Toggle, shut, Some(true), None),
                        (Narrow, Hidden, None, None),
                        (Reveal, Panel, None, Some(true)),
                        (Widen, shut, None, Some(false)),
                        (Toggle, Docked, Some(false), None),
                        (App(true), Hidden, None, None),
                        (Narrow, Hidden, None, None),
                        (Toggle, Panel, None, Some(true)),
                        (Widen, Hidden, None, Some(false)),
                        (App(false), Docked, None, None),
                        (Narrow, Hidden, Some(true), None),
                        (Reveal, Panel, None, Some(true)),
                        (Toggle, Hidden, None, Some(false)),
                        (Toggle, Panel, None, Some(true)),
                        (Widen, Docked, Some(false), Some(false)),
                        (Narrow, Hidden, Some(true), None),
                        (App(false), Hidden, None, None),
                        (Widen, Docked, (!controlled).then_some(false), None),
                        (Narrow, Hidden, Some(true), None),
                        (App(false), Hidden, None, None),
                        (App(true), Hidden, None, None),
                        (Widen, Hidden, None, None),
                        (App(false), Docked, None, None),
                    ] {
                        match step {
                            OpenNarrow => {}
                            Reveal if edge => {
                                o.move_to(2.);
                                o.move_to(100.);
                            }
                            Toggle | Reveal => o.toggle_sidebar(),
                            App(value) => o.set_collapsed(value),
                            Narrow => o.resize(509.),
                            Widen => o.resize(510.),
                        }
                        let case = format!("{preset:?} controlled={controlled} edge={edge} {step:?} -> {state:?}");
                        let mut log = o.log.borrow_mut();
                        assert_eq!(std::mem::take(&mut log.collapsed), collapse.as_slice(), "{case}");
                        assert_eq!(std::mem::take(&mut log.revealed), reveal.as_slice(), "{case}");
                        drop(log);
                        let x = match state {
                            Docked => 220.,
                            Rail => 48.,
                            _ => 0.,
                        };
                        assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, x, "{case}");
                        assert_eq!(o.node("folders").visible, state != Hidden, "{case}");
                        assert_eq!(sidebar_button(&o).expanded, Some(matches!(state, Docked | Panel)), "{case}");
                    }
                }
            }
        }
    }

    pub fn gpui_controlled_sidebar_restores_only_a_reported_fold() {
        let mut o = open(Kind::controlled(false));
        o.resize(509.);
        assert_eq!(o.log.borrow().collapsed, [true]);
        o.toggle_sidebar();
        assert_eq!(o.log.borrow().revealed, [true]);
        assert!(o.node("folders").visible);
        assert_eq!(sidebar_button(&o).expanded, Some(true));
        assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 0.);
        o.resize(510.);
        assert_eq!(o.log.borrow().revealed, [true, false]);
        assert_eq!(o.log.borrow().collapsed, [true, false]);
        assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 220.);
        drop(o);
        let mut hidden = open(Kind::controlled(true));
        hidden.resize(509.);
        hidden.resize(510.);
        assert!(hidden.log.borrow().collapsed.is_empty());
        assert!(!hidden.node("folders").visible);
    }

    pub fn gpui_handled_escape_preserves_inline_search() {
        for preset in [Preset::Fluent, Preset::MacOs, Preset::Plain] {
            let mut o = open_in(Kind::Search, preset, Scheme::Light);
            o.cx.update(|cx| {
                o.host.update(cx, |app| {
                    app.bind_keys([nd_ui::KeyBinding::new("escape", HandleEscape, None)]);
                })
            });
            let find = o.node("find").bounds.unwrap();
            o.click(Point { x: find.origin.x + 40., y: find.origin.y + find.size.height / 2. });
            o.keys(&["a", "escape"]);
            assert_eq!(o.log.borrow().clicks, ["escape"]);
            assert_eq!(o.node("find").value.as_deref(), Some("a"), "{preset:?}");
            assert!(o.node("find").focused, "{preset:?}");
        }
    }

    pub fn gpui_dismiss_search_clears_inline_toolbar_fields() {
        for preset in [Preset::Fluent, Preset::MacOs, Preset::Plain, Preset::Adwaita] {
            for kind in [Kind::Search, Kind::PersistentSearch] {
                if preset == Preset::Adwaita && kind == Kind::Search {
                    continue;
                }
                let mut o = open_in(kind, preset, Scheme::Light);
                let find = o.node("find").bounds.unwrap();
                o.click(Point { x: find.origin.x + 40., y: find.origin.y + find.size.height / 2. });
                o.keys(&["a"]);
                assert_eq!(o.node("find").value.as_deref(), Some("a"));
                o.cx.update(|cx| o.host.update(cx, |app| app.dismiss_search(o.window)));
                settle(&mut o.cx, &o.host);
                let field = o.node("find");
                let persistent = kind == Kind::PersistentSearch;
                assert_eq!(field.value.as_deref(), Some(if persistent { "a" } else { "" }), "{preset:?}");
                assert_eq!(field.focused, persistent);
                assert!(field.visible);
            }
        }
    }

    pub fn gpui_collapsed_sidebar_drops_its_heading_in_a_wide_window() {
        let o = open(Kind::SidebarHeading(true));
        assert!(!o.node("heading").visible);
        assert!(o.node("more").visible && o.node("back").visible);
        assert_eq!(o.node("nd-content").bounds.unwrap().origin.x, 0.);
    }

    fn sidebar_button(o: &Opened) -> SemanticNode {
        o.host.read(|app| {
            let tree = app.semantic_window(o.window).unwrap();
            find(&tree.root, &|n| n.role == Role::Button && n.name == "Toggle Sidebar").cloned().unwrap()
        })
    }

    pub fn gpui_pointer_and_shortcut_report_sidebar_visibility() {
        let mut o = open(Kind::Chrome);
        let button = sidebar_button(&o);
        assert_eq!(button.expanded, Some(true));
        let b = button.bounds.unwrap();
        o.click(Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. });
        o.past_slide();
        assert_eq!(o.log.borrow().collapsed, [true]);
        assert_eq!(sidebar_button(&o).expanded, Some(false));
        o.keys(&[if cfg!(target_os = "macos") { "ctrl-cmd-s" } else { "f9" }]);
        o.past_slide();
        assert_eq!(o.log.borrow().collapsed, [true, false]);
        assert_eq!(sidebar_button(&o).expanded, Some(true));
        assert!(o.log.borrow().revealed.is_empty());
    }

    /// libadwaita's collapsed split view: a window too narrow for the sidebar beside the content
    /// folds it away, the toggle lays it over the content, and a press on the content beside it
    /// takes it away again.
    pub fn gpui_narrow_window_folds_the_sidebar_over_the_content() {
        let folded = open_hooked(Kind::SidebarHeading(false), Preset::Adwaita, Scheme::Light, false, 520.);
        assert!(!folded.node("heading").visible);
        assert!(folded.node("more").visible && folded.node("back").visible);
        drop(folded);
        let mut o = open_hooked(Kind::Chrome, Preset::Adwaita, Scheme::Light, false, 520.);
        let content = o.node("nd-content").bounds.expect("content laid out");
        assert_eq!((content.origin.x, content.size.width), (0., 520.), "the content takes the whole width");
        assert!(!o.node("folders").visible, "the folded sidebar shows nothing");
        assert_eq!(o.log.borrow().collapsed, [true], "the fold reports the sidebar collapsed");
        o.toggle_sidebar();
        assert_eq!(o.log.borrow().revealed, [true]);
        assert_eq!(sidebar_button(&o).expanded, Some(true));
        let folders = o.node("folders");
        assert!(folders.visible, "the toggle lays the sidebar over the content");
        assert_eq!(folders.bounds.expect("folders laid out").origin.x, 0., "at the window's leading edge");
        assert_eq!(o.node("nd-content").bounds.expect("content").size.width, 520., "the content keeps its width");
        o.click(Point { x: 480., y: 300. });
        o.past_slide();
        assert_eq!(o.log.borrow().revealed, [true, false]);
        assert_eq!(o.log.borrow().collapsed, [true]);
        assert_eq!(sidebar_button(&o).expanded, Some(false));
        assert!(!o.node("folders").visible, "a press on the content closes it");
        assert!(o.log.borrow().clicks.is_empty(), "and goes no further");
    }

    /// An unoptimised build draws a deep tree on the 2 MB stack a test or a spawned thread has.
    pub fn gpui_a_deep_tree_fits_a_small_stack() {
        // GPUI's Metal renderer belongs to the main thread.
        if cfg!(target_os = "macos") {
            return;
        }
        let drawn = std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(|| {
            let o = open(Kind::Deep(4));
            o.node("deepest").bounds.is_some()
        });
        assert!(drawn.unwrap().join().unwrap());
    }

    /// A changed layout asks for one more frame, and a window at rest for none.
    pub fn gpui_a_settled_layout_asks_for_no_frame() {
        for kind in [Kind::Split, Kind::Resizable, Kind::Chrome, Kind::Glass, Kind::Status] {
            let name = format!("{kind:?}");
            let mut o = open(kind);
            for _ in 0..3 {
                settle(&mut o.cx, &o.host);
            }
            let handle = o.host.window_handle(o.window).unwrap();
            let asked = o.cx.update(|cx| handle.update(cx, |_, w, cx| w.simulate_next_frame(cx)).unwrap());
            assert_eq!(asked, 0, "{name}");
        }
    }

    /// A sidebar sliding shut or open never narrows the content frame by frame: the content keeps
    /// the width it has with the sidebar shut while its leading edge follows the sidebar, so a
    /// page in it is laid out once per slide and shows no strip it has not painted.
    pub fn gpui_sidebar_slide_holds_the_content_width() {
        let _slow = SlowMotion::start();
        let mut o = open(Kind::Chrome);
        let open_width = o.node("nd-content").bounds.expect("content laid out").size.width;
        assert!(open_width < 800., "the sidebar takes its share at rest: {open_width}");
        let window = o.window;
        let travel = |o: &mut Opened| {
            o.cx.update(|cx| o.host.update(cx, |app| app.window_command(window, WindowCommand::ToggleSidebar)));
            let mut seen = Vec::new();
            for _ in 0..80 {
                o.cx.advance_clock(std::time::Duration::from_millis(16));
                settle(&mut o.cx, &o.host);
                let b = o.node("nd-content").bounds.expect("content laid out");
                seen.push((b.origin.x, b.size.width));
            }
            seen
        };
        for (to, width) in [("shut", 800.), ("open", open_width)] {
            let seen = travel(&mut o);
            assert!(
                seen.iter().any(|(x, _)| *x > 1. && *x < 800. - open_width - 1.),
                "the content's edge follows the sidebar {to}: {seen:?}"
            );
            assert!(
                seen.iter().all(|(_, w)| (w - 800.).abs() < 0.5 || (w - open_width).abs() < 0.5),
                "the content is never laid out between its two widths: {seen:?}"
            );
            assert_eq!(seen.last().map(|s| s.1), Some(width), "rests {to} at its own width");
        }
    }

    /// The left and right edge of each header control, by test id, where it shows.
    fn header_edges(o: &Opened) -> std::collections::BTreeMap<&'static str, (f32, f32)> {
        let edges = |id| {
            let b = o.node(id).bounds?;
            Some((id, (b.origin.x, b.origin.x + b.size.width)))
        };
        let mut all: std::collections::BTreeMap<_, _> =
            ["back", "path", "view", "page", "details"].into_iter().filter_map(edges).collect();
        let toggle = sidebar_button(o).bounds.expect("the toggle always shows");
        all.insert("toggle", (toggle.origin.x, toggle.origin.x + toggle.size.width));
        all
    }

    /// The header bars slide with their panes, as an `AdwOverlaySplitView`'s do: from the first
    /// frame to the last no control jumps, the toggle stays where it is, and the content's bar
    /// ends at the window's edge (or the inspector's) the whole way.
    pub fn gpui_headers_slide_with_the_sidebar() {
        let _slow = SlowMotion::start();
        for (width, inspector) in [(1000., false), (1000., true), (700., false)] {
            let kind = Kind::Headers { collapsed: false, inspector };
            let mut o = open_hooked(kind, Preset::Adwaita, Scheme::Light, true, width);
            let window = o.window;
            let open = header_edges(&o);
            assert_eq!(open["page"].0, 240.);
            for (to, page) in [("shut", 0.), ("open", 240.)] {
                let case = format!("{width} wide, inspector {inspector}, {to}");
                let mut last = header_edges(&o);
                o.cx.update(|cx| o.host.update(cx, |app| app.window_command(window, WindowCommand::ToggleSidebar)));
                let mut moved = 0;
                for frame in 0..80 {
                    o.cx.advance_clock(std::time::Duration::from_millis(16));
                    settle(&mut o.cx, &o.host);
                    let now = header_edges(&o);
                    assert_eq!(now["toggle"], open["toggle"], "{case}: the toggle stays, frame {frame}");
                    for (id, at) in &now {
                        let was = last.get(id).unwrap_or_else(|| panic!("{case}: {id} comes and goes"));
                        // The page is held wide while it slides.
                        let far = if *id == "page" { 0. } else { (at.1 - was.1).abs() };
                        let step = (at.0 - was.0).abs().max(far);
                        assert!(step <= 13., "{case}: {id} jumps from {was:?} to {at:?} on frame {frame}");
                    }
                    let end = if inspector { width - 260. } else { width - 80. };
                    assert!(now["view"].1 <= end, "{case}: the last button stays clear of the end, {now:?}");
                    moved += usize::from(now["page"].0 != last["page"].0);
                    last = now;
                }
                assert!(moved > 20, "{case}: it slides, {moved} frames");
                assert_eq!(last["page"].0, page, "{case}");
                let menu = o.node("menu");
                assert!(menu.visible, "{case}: the menu shows");
                let menu = menu.bounds.expect("menu laid out");
                match to {
                    "shut" => assert!(menu.origin.x > last["view"].1, "{case}: the menu ends the header, {menu:?}"),
                    _ => assert_eq!(last, open, "{case}: back where it was"),
                }
                assert_eq!(o.node("heading").visible, to == "open", "{case}: the heading goes with the sidebar");
            }
        }
    }

    /// An inspector slides in under the window's controls, and the content's header gives way to
    /// it without a jump.
    pub fn gpui_headers_slide_with_the_inspector() {
        let _slow = SlowMotion::start();
        for collapsed in [false, true] {
            let kind = Kind::Headers { collapsed, inspector: false };
            let mut o = open_hooked(kind, Preset::Adwaita, Scheme::Light, true, 1000.);
            for shown in [true, false] {
                let mut last = header_edges(&o);
                let view = o.view.clone();
                o.cx.update(|cx| {
                    o.host.update(cx, |app| {
                        view.update(app, |v, cx| {
                            v.kind = Kind::Headers { collapsed, inspector: shown };
                            cx.notify();
                        })
                    })
                });
                for frame in 0..80 {
                    o.cx.advance_clock(std::time::Duration::from_millis(16));
                    settle(&mut o.cx, &o.host);
                    let now = header_edges(&o);
                    for id in ["toggle", "back", "path", "view"] {
                        let (was, at) = (last[id], now[id]);
                        let step = (at.0 - was.0).abs().max((at.1 - was.1).abs());
                        assert!(step <= 13., "{shown}: {id} jumps from {was:?} to {at:?} on frame {frame}");
                    }
                    last = now;
                }
                let end = if shown { 740. } else { 920. };
                let last_item = if collapsed { o.node("menu").bounds.expect("menu").origin.x } else { last["view"].0 };
                assert!(last_item < end && last_item > end - 90., "the header ends at {end}: {last_item}");
            }
        }
    }

    /// libadwaita's backdrop state: an inactive window's sidebar goes halfway to the window's
    /// colour, and it comes back once the window is active again.
    pub fn gpui_an_inactive_window_takes_the_backdrop_look() {
        let mut o = open(Kind::Chrome);
        o.activate();
        assert!(o.is_active());
        let theme = o.theme();
        assert_eq!(o.pane_fill(), theme.surface.sidebar, "active: the sidebar colour");
        o.deactivate();
        assert!(!o.is_active());
        assert_eq!(o.pane_fill(), theme.surface.sidebar_backdrop, "inactive: the backdrop sidebar");
        o.activate();
        assert_eq!(o.pane_fill(), theme.surface.sidebar, "active again");
    }

    /// The content pane takes the view's colour and the pane past it the second sidebar's, as in
    /// libadwaita's nested split views. Fluent puts one layer under the content, between two panes
    /// of the window's colour, and macOS keeps one colour for both panes.
    pub fn gpui_each_region_takes_its_own_colour() {
        let fills = |o: &Opened, label: &str| -> Vec<Hsla> {
            let paints = o.host.backend().paints(o.window).expect("paints");
            paints.iter().filter(|p| p.label == label && p.kind == PaintKind::Fill).map(|p| p.color).collect()
        };
        for scheme in [Scheme::Light, Scheme::Dark] {
            let mut o = open_in(Kind::Regions, Preset::Adwaita, scheme);
            o.activate();
            let s = registry(scheme).app_theme().surface.clone();
            assert_eq!(fills(&o, "view"), [s.view]);
            assert_eq!(fills(&o, "pane"), [s.sidebar, s.secondary_sidebar]);
            o.deactivate();
            assert_eq!(fills(&o, "view"), [s.view], "a view has no backdrop colour");
            assert_eq!(fills(&o, "pane"), [s.sidebar_backdrop, s.secondary_sidebar_backdrop]);
            for (preset, count) in [(Preset::Fluent, 3), (Preset::MacOs, 2)] {
                let o = open_in(Kind::Regions, preset, scheme);
                assert!(fills(&o, "view").is_empty(), "{preset:?}");
                let panes = fills(&o, "pane");
                assert!(panes.len() == count && panes.first() == panes.last(), "{preset:?} {panes:?}");
            }
        }
    }

    /// Text takes the colour the source gives its region, whatever opened it.
    pub fn gpui_region_contents_take_the_regions_colours() {
        use nd_theme::color::{contrast, over, parse_hex, to_hex};
        let mut o = open_in(Kind::RegionContents, Preset::Adwaita, Scheme::Dark);
        let mut registry = registry(Scheme::Dark);
        let mut os = registry.os().clone();
        for (key, color) in [
            ("surface.base", "#101010"),
            ("surface.view", "#181818"),
            ("surface.sidebar", "#303030"),
            ("surface.raised", "#ffffff14"),
            ("surface.overlay", "#404040"),
            ("text.primary", "#eeeeee"),
            ("text.on_view", "#eeeeee"),
            ("text.on_sidebar", "#ffcc00"),
            ("text.on_raised", "#ccffcc"),
            ("text.on_overlay", "#00ffcc"),
        ] {
            assert!(os.palettes.dark.set(key, parse_hex(color).unwrap()), "{key}");
        }
        registry.set_os(os);
        o.host.backend().set_theme(registry);
        o.activate();
        settle(&mut o.cx, &o.host);
        let paints = o.host.backend().paints(o.window).expect("paints");
        for (label, color, ground) in [
            ("Places", "#ffcc00", "#303030"),
            ("Side banner", "#ffcc00", "#474749"),
            ("Themed", "#ffcc00", "#303030"),
            ("From the sidebar", "#00ffcc", "#404040"),
            ("Card", "#ccffcc", "#2a2a2a"),
            ("From the content", "#00ffcc", "#404040"),
        ] {
            let p = paints.iter().find(|p| p.label == label && matches!(p.kind, PaintKind::Text { .. }));
            let p = p.unwrap_or_else(|| panic!("{label} is painted"));
            assert_eq!((to_hex(p.color).as_str(), to_hex(p.background).as_str()), (color, ground), "{label}");
            assert!(contrast(over(p.color, p.background), p.background) >= 4.5, "{label}");
        }
        let under = |label: &str| paints.iter().find(|p| p.label == label).expect("painted").background;
        assert_eq!(to_hex(under("Themed inner card")), to_hex(under("Inner card")), "one card under both");
    }

    /// What lies on a header bar has the text colour of the pane under it, as in libadwaita's flat
    /// header bars, and the window's own controls do too.
    pub fn gpui_header_controls_take_the_colour_of_their_pane() {
        use nd_theme::Ground;
        use nd_theme::color::{parse_hex, to_hex};
        let (window, view, side, second) = ("#eeeeee", "#ff80ff", "#ffcc00", "#00ffcc");
        // What the content sits on, whether the sidebar and the inspector show, then the colours
        // of the leading controls, "Add", "Go" and the trailing controls.
        for (on, sidebar, inspector, want) in [
            (Ground::View, true, false, [side, side, view, view]),
            (Ground::View, true, true, [side, side, view, second]),
            (Ground::View, false, false, [view, view, view, view]),
            (Ground::Window, true, false, [side, side, window, window]),
            (Ground::Window, false, false, [window, window, window, window]),
            (Ground::Sidebar, true, false, [side, side, side, side]),
        ] {
            let inks = ControlInks::default();
            let kind = Kind::HeaderColors { on, sidebar, inspector };
            let mut o = open_under(inks.clone(), kind, Preset::Adwaita, Scheme::Dark, 1000.);
            let mut registry = registry(Scheme::Dark);
            let mut os = registry.os().clone();
            for (key, color) in [
                ("text.primary", window),
                ("text.on_view", view),
                ("text.on_sidebar", side),
                ("text.on_secondary_sidebar", second),
            ] {
                assert!(os.palettes.dark.set(key, parse_hex(color).unwrap()), "{key}");
            }
            registry.set_os(os);
            o.host.backend().set_theme(registry);
            o.activate();
            for state in ["active", "backdrop"] {
                let paints = o.host.backend().paints(o.window).expect("paints");
                let label = |name: &str| paints.iter().find(|p| p.label == name).expect("painted").color;
                let [leading, trailing] = inks.0.borrow()[&o.window];
                let got = [leading, label("Add"), label("Go"), trailing].map(to_hex);
                assert_eq!(got, want, "{on:?} sidebar {sidebar} inspector {inspector} {state}");
                let title = if on == Ground::Window { window } else { want[2] };
                assert_eq!(to_hex(label("Files")), title, "{on:?} {state}");
                if state == "active" {
                    o.deactivate();
                }
            }
        }
    }

    pub fn gpui_layout_goldens() {
        // GPUI renders headless only on macOS (Metal) and Linux (wgpu); Windows captures arrive
        // with the Fluent goldens (M3).
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for scheme in [Scheme::Light, Scheme::Dark] {
            for view in [
                "split",
                "status",
                "glass",
                "alert",
                "about",
                "chrome",
                "chrome-backdrop",
                "search",
                "search-open",
                "settings",
            ] {
                if let Err(e) = golden(view, scheme) {
                    failed.push(e);
                }
            }
            if cfg!(target_os = "linux") {
                for view in ["alert-cancel", "alert-cancel-fluent"] {
                    if let Err(e) = golden(view, scheme) {
                        failed.push(e);
                    }
                }
            }
            // The Fluent look as `ND_PRESET=fluent` draws it off Windows.
            {
                for view in [
                    "alert-fluent",
                    "about-fluent",
                    "chrome-fluent",
                    "chrome-backdrop-fluent",
                    "search-fluent",
                    "settings-fluent",
                ] {
                    if let Err(e) = golden(view, scheme) {
                        failed.push(e);
                    }
                }
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
}

fn golden_path(view: &str, scheme: Scheme) -> PathBuf {
    let scheme = if scheme.is_dark() { "dark" } else { "light" };
    let view = if view == "glass" && !nd_gpui::backdrop::BLURS { "glass-fast" } else { view };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/goldens/{}/layout-{view}-{scheme}.png", std::env::consts::OS))
}

/// Per channel, out of 255, and the share of pixels allowed past it: antialiasing drifts.
const CHANNEL_TOLERANCE: i16 = 24;
const PIXEL_TOLERANCE: f64 = 0.004;

fn golden(view: &str, scheme: Scheme) -> Result<(), String> {
    let kind = match view {
        "split" => Kind::Split,
        "status" => Kind::Status,
        "glass" => Kind::Glass,
        v if v.starts_with("chrome") => Kind::Chrome,
        v if v.starts_with("search") => Kind::Search,
        v if v.starts_with("settings") => Kind::Settings,
        _ => Kind::Plain,
    };
    let (shown, preset) = match view.strip_suffix("-fluent") {
        Some(shown) => (shown, Preset::Fluent),
        None => (view, Preset::Adwaita),
    };
    let mut o = open_in(kind, preset, scheme);
    if preset == Preset::Fluent && matches!(shown, "alert" | "alert-cancel" | "about") {
        let mut theme = registry_in(preset, scheme);
        let mut os = theme.os().clone();
        os.metrics.reduce_motion = Some(true);
        theme.set_os(os);
        o.host.backend().set_theme(theme);
    }
    match shown {
        "chrome" | "search" | "search-open" | "settings" => o.activate(),
        "chrome-backdrop" => o.deactivate(),
        "alert" => o.alert(
            Alert::confirm("Delete the note?", "Delete")
                .message("The note and its attachments are removed for good.")
                .default_button(0),
        ),
        "alert-cancel" => o.alert(
            Alert::confirm("Delete the note?", "Delete").message("The note and its attachments are removed for good."),
        ),
        "about" => o.about(
            AboutPanel::new()
                .name("Notes")
                .version("1.2.0")
                .credits("Plain notes that sync everywhere.")
                .website("https://example.com/notes")
                .copyright("© 2026 CanaryCoders"),
        ),
        _ => {}
    }
    if shown == "search-open" {
        let toggle = o.node("nd-toolbar-item-1").bounds.ok_or("no search toggle")?;
        o.click(Point { x: toggle.origin.x + toggle.size.width / 2., y: toggle.origin.y + toggle.size.height / 2. });
    }
    let handle = o.host.window_handle(o.window).ok_or("no window")?;
    let image = o.cx.capture_screenshot(handle).map_err(|e| e.to_string())?;
    let path = golden_path(view, scheme);
    if std::env::var_os("ND_UPDATE_GOLDENS").is_some_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().expect("dir")).map_err(|e| e.to_string())?;
        image.save(&path).map_err(|e| e.to_string())?;
        println!("recorded {}", path.display());
        return Ok(());
    }
    if !path.exists() {
        let _ = image.save(path.with_extension("actual.png"));
        return Err(format!("{} is missing (record it with ND_UPDATE_GOLDENS=1)", path.display()));
    }
    let expected = image::open(&path).map_err(|e| e.to_string())?.to_rgba8();
    let actual_path = path.with_extension("actual.png");
    if expected.dimensions() != image.dimensions() {
        let _ = image.save(&actual_path);
        return Err(format!("{}: size {:?}, golden {:?}", path.display(), image.dimensions(), expected.dimensions()));
    }
    let off = expected
        .pixels()
        .zip(image.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| (*x as i16 - *y as i16).abs() > CHANNEL_TOLERANCE))
        .count();
    let share = off as f64 / (image.width() * image.height()).max(1) as f64;
    if share > PIXEL_TOLERANCE {
        let _ = image.save(&actual_path);
        return Err(format!(
            "{}: {:.2}% of pixels differ (see {})",
            path.display(),
            share * 100.,
            actual_path.display()
        ));
    }
    let _ = std::fs::remove_file(&actual_path);
    println!("ok   {} ({:.3}% off)", path.display(), share * 100.);
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        (
            "gate_m6::gpui_split_drag_reports_ratio_within_min_sizes",
            gate_m6::gpui_split_drag_reports_ratio_within_min_sizes,
        ),
        ("gate_m6::gpui_split_echo_and_refusal", gate_m6::gpui_split_echo_and_refusal),
        ("gate_m6::gpui_a_deep_tree_fits_a_small_stack", gate_m6::gpui_a_deep_tree_fits_a_small_stack),
        ("gate_m6::gpui_a_settled_layout_asks_for_no_frame", gate_m6::gpui_a_settled_layout_asks_for_no_frame),
        ("gate_m6::gpui_side_panes_resize_by_their_edges", gate_m6::gpui_side_panes_resize_by_their_edges),
        ("gate_m6::gpui_footer_list_fits_its_rows", gate_m6::gpui_footer_list_fits_its_rows),
        ("gate_m6::gpui_fitting_list_does_not_scroll", gate_m6::gpui_fitting_list_does_not_scroll),
        (
            "gate_m6::gpui_wheel_over_a_form_control_scrolls_the_form",
            gate_m6::gpui_wheel_over_a_form_control_scrolls_the_form,
        ),
        ("gate_m6::gpui_toolbar_tabs_mark_the_selected_one", gate_m6::gpui_toolbar_tabs_mark_the_selected_one),
        (
            "gate_m6::gpui_form_under_toolbar_tabs_scrolls_to_both_ends",
            gate_m6::gpui_form_under_toolbar_tabs_scrolls_to_both_ends,
        ),
        ("gate_m6::gpui_rich_text_inherits_size_and_shrinks", gate_m6::gpui_rich_text_inherits_size_and_shrinks),
        (
            "gate_m6::gpui_persistent_toolbar_search_stays_in_the_header",
            gate_m6::gpui_persistent_toolbar_search_stays_in_the_header,
        ),
        (
            "gate_m6::gpui_flexible_toolbar_item_gives_way_in_a_short_header",
            gate_m6::gpui_flexible_toolbar_item_gives_way_in_a_short_header,
        ),
        (
            "gate_m6::gpui_window_controls_centre_in_the_header_row",
            gate_m6::gpui_window_controls_centre_in_the_header_row,
        ),
        (
            "gate_m6::gpui_inspector_header_only_under_window_controls",
            gate_m6::gpui_inspector_header_only_under_window_controls,
        ),
        (
            "gate_m6::gpui_split_hidden_subtree_is_not_hit_or_painted",
            gate_m6::gpui_split_hidden_subtree_is_not_hit_or_painted,
        ),
        ("gate_m6::gpui_status_page_lays_out_centred", gate_m6::gpui_status_page_lays_out_centred),
        (
            "gate_m6::gpui_a_translucent_icon_covers_its_overlaps_once",
            gate_m6::gpui_a_translucent_icon_covers_its_overlaps_once,
        ),
        (
            "gate_m6::gpui_toolbar_centres_its_centred_item_on_the_window",
            gate_m6::gpui_toolbar_centres_its_centred_item_on_the_window,
        ),
        (
            "gate_m6::gpui_toolbar_shows_a_title_in_an_empty_leading_run",
            gate_m6::gpui_toolbar_shows_a_title_in_an_empty_leading_run,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m6::gpui_a_header_control_clicks_or_drags_the_window",
            gate_m6::gpui_a_header_control_clicks_or_drags_the_window,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m6::gpui_a_finger_drags_the_window_by_its_header",
            gate_m6::gpui_a_finger_drags_the_window_by_its_header,
        ),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_a_finger_double_taps_the_header", gate_m6::gpui_a_finger_double_taps_the_header),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_a_window_drag_lets_go_of_the_button", gate_m6::gpui_a_window_drag_lets_go_of_the_button),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_header_controls_with_a_drag_keep_it", gate_m6::gpui_header_controls_with_a_drag_keep_it),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_header_bar_opens_the_window_menu", gate_m6::gpui_header_bar_opens_the_window_menu),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_the_window_menu_lets_go_of_the_control", gate_m6::gpui_the_window_menu_lets_go_of_the_control),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_the_drawn_title_bar_moves_the_window", gate_m6::gpui_the_drawn_title_bar_moves_the_window),
        #[cfg(target_os = "linux")]
        (
            "gate_m6::gpui_header_bar_follows_the_desktop_settings",
            gate_m6::gpui_header_bar_follows_the_desktop_settings,
        ),
        #[cfg(target_os = "linux")]
        ("gate_m6::gpui_a_quick_second_press_still_drags", gate_m6::gpui_a_quick_second_press_still_drags),
        #[cfg(target_os = "linux")]
        (
            "gate_m6::gpui_a_window_drag_from_a_view_keeps_the_view",
            gate_m6::gpui_a_window_drag_from_a_view_keeps_the_view,
        ),
        ("gate_m6::fluent_dialog_releases_input", gate_m6::fluent_dialog_releases_input_before_the_fade_finishes),
        ("gate_m6::gpui_alert_keys_answer_once", gate_m6::gpui_alert_keys_answer_once),
        ("gate_m6::gpui_alert_in_the_semantic_tree", gate_m6::gpui_alert_in_the_semantic_tree),
        ("gate_m6::gpui_alert_destructive_paints_danger", gate_m6::gpui_alert_destructive_paints_danger),
        ("gate_m6::gpui_alert_queues_and_blocks_input", gate_m6::gpui_alert_queues_and_blocks_input),
        ("gate_m6::gpui_alert_modal_covers_every_window", gate_m6::gpui_alert_modal_covers_every_window),
        ("gate_m6::gpui_alert_about_opens_and_closes", gate_m6::gpui_alert_about_opens_and_closes),
        ("gate_m6::gpui_header_bar_centres_its_title", gate_m6::gpui_header_bar_centres_its_title),
        (
            "gate_m6::gpui_handled_escape_and_app_dismissal_close_toolbar_search",
            gate_m6::gpui_handled_escape_and_app_dismissal_close_toolbar_search,
        ),
        (
            "gate_m6::gpui_adwaita_header_keeps_icon_buttons_square_at_large_text_sizes",
            gate_m6::gpui_adwaita_header_keeps_icon_buttons_square_at_large_text_sizes,
        ),
        (
            "gate_m6::gpui_toolbar_search_is_a_toggle_and_a_search_bar_on_linux",
            gate_m6::gpui_toolbar_search_is_a_toggle_and_a_search_bar_on_linux,
        ),
        (
            "gate_m6::gpui_toolbar_search_fills_the_title_bar_on_windows",
            gate_m6::gpui_toolbar_search_fills_the_title_bar_on_windows,
        ),
        (
            "gate_m6::gpui_toolbar_splits_into_a_header_bar_per_pane",
            gate_m6::gpui_toolbar_splits_into_a_header_bar_per_pane,
        ),
        ("gate_m6::gpui_headers_slide_with_the_sidebar", gate_m6::gpui_headers_slide_with_the_sidebar),
        ("gate_m6::gpui_headers_slide_with_the_inspector", gate_m6::gpui_headers_slide_with_the_inspector),
        (
            "gate_m6::gpui_controlled_sidebar_toggles_and_reopens_from_the_app",
            gate_m6::gpui_controlled_sidebar_toggles_and_reopens_from_the_app,
        ),
        ("gate_m6::gpui_fluent_edge_panel_draws_full_rows", gate_m6::gpui_fluent_edge_panel_draws_full_rows),
        (
            "gate_m6::gpui_narrow_edge_reveal_survives_the_breakpoint",
            gate_m6::gpui_narrow_edge_reveal_survives_the_breakpoint,
        ),
        (
            "gate_m6::gpui_narrow_edge_panel_reverses_from_its_closing_position",
            gate_m6::gpui_narrow_edge_panel_reverses_from_its_closing_position,
        ),
        (
            "gate_m6::gpui_stationary_pointer_does_not_reopen_the_edge_panel",
            gate_m6::gpui_stationary_pointer_does_not_reopen_the_edge_panel,
        ),
        (
            "gate_m6::gpui_narrow_edge_panel_slides_out_on_toggle_and_selection",
            gate_m6::gpui_narrow_edge_panel_slides_out_on_toggle_and_selection,
        ),
        (
            "gate_m6::gpui_second_window_restores_its_controlled_sidebar",
            gate_m6::gpui_second_window_restores_its_controlled_sidebar,
        ),
        ("gate_m6::gpui_sidebar_transitions", gate_m6::gpui_sidebar_transitions),
        (
            "gate_m6::gpui_controlled_sidebar_restores_only_a_reported_fold",
            gate_m6::gpui_controlled_sidebar_restores_only_a_reported_fold,
        ),
        ("gate_m6::gpui_handled_escape_preserves_inline_search", gate_m6::gpui_handled_escape_preserves_inline_search),
        (
            "gate_m6::gpui_dismiss_search_clears_inline_toolbar_fields",
            gate_m6::gpui_dismiss_search_clears_inline_toolbar_fields,
        ),
        (
            "gate_m6::gpui_collapsed_sidebar_drops_its_heading_in_a_wide_window",
            gate_m6::gpui_collapsed_sidebar_drops_its_heading_in_a_wide_window,
        ),
        (
            "gate_m6::gpui_pointer_and_shortcut_report_sidebar_visibility",
            gate_m6::gpui_pointer_and_shortcut_report_sidebar_visibility,
        ),
        (
            "gate_m6::gpui_narrow_window_folds_the_sidebar_over_the_content",
            gate_m6::gpui_narrow_window_folds_the_sidebar_over_the_content,
        ),
        ("gate_m6::gpui_sidebar_slide_holds_the_content_width", gate_m6::gpui_sidebar_slide_holds_the_content_width),
        (
            "gate_m6::gpui_an_inactive_window_takes_the_backdrop_look",
            gate_m6::gpui_an_inactive_window_takes_the_backdrop_look,
        ),
        ("gate_m6::gpui_each_region_takes_its_own_colour", gate_m6::gpui_each_region_takes_its_own_colour),
        (
            "gate_m6::gpui_region_contents_take_the_regions_colours",
            gate_m6::gpui_region_contents_take_the_regions_colours,
        ),
        (
            "gate_m6::gpui_header_controls_take_the_colour_of_their_pane",
            gate_m6::gpui_header_controls_take_the_colour_of_their_pane,
        ),
        ("gate_m6::gpui_layout_goldens", gate_m6::gpui_layout_goldens),
    ];
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in &tests {
                println!("{name}: test");
            }
        }
        return;
    }
    if has("--ignored") {
        return;
    }
    let exact = has("--exact");
    let mut skip = false;
    let filters: Vec<&String> = args
        .iter()
        .filter(|a| {
            if std::mem::take(&mut skip) {
                return false;
            }
            if matches!(a.as_str(), "--format" | "--test-threads" | "--color" | "--skip" | "-Z") {
                skip = true;
            }
            !a.starts_with('-')
        })
        .collect();
    let mut failed = 0;
    for (name, test) in &tests {
        let selected =
            filters.is_empty() || filters.iter().any(|f| if exact { *f == name } else { name.contains(f.as_str()) });
        if !selected {
            continue;
        }
        match std::panic::catch_unwind(test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        std::process::exit(101);
    }
}
