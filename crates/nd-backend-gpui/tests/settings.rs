//! A settings window on the GPUI backend inside GPUI's headless app: the form's page and rows, their
//! whole-row actions, the expander, the edge fades, and the search over the sidebar, through the
//! window's own pointer and key paths and in goldens (`tests/goldens/<os>/settings-*.png`,
//! rewritten by `ND_UPDATE_GOLDENS=1`).

mod common;
#[path = "common/golden.rs"]
mod golden;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::{GpuiHost, OsHooks};
use nd_components::*;
use nd_gpui::gpui::{self, HeadlessAppContext};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SemanticAction, SyntheticInput};
use nd_ui::{Keystroke, Point, Rect, SemanticNode, TitlebarInsets, WindowId};

const HEIGHT: f32 = 560.;
const DRAWN: [Preset; 4] = [Preset::Adwaita, Preset::Fluent, Preset::MacOs, Preset::Plain];

type Log = Rc<RefCell<Vec<String>>>;

/// What the window shows and how.
#[derive(Clone)]
struct Page {
    log: Log,
    sidebar: bool,
    collapsed: bool,
    fade: bool,
    width: Option<f32>,
    pinned: bool,
    /// Sections of plain rows after the first ones.
    more: usize,
    expanded: bool,
    on: bool,
    value: &'static str,
    query: Option<Entity<TextFieldState>>,
}

impl Default for Page {
    fn default() -> Self {
        Page {
            log: Rc::default(),
            sidebar: false,
            collapsed: false,
            fade: false,
            width: None,
            pinned: false,
            more: 0,
            expanded: false,
            on: false,
            value: "Dunes",
            query: None,
        }
    }
}

macro_rules! did {
    ($self:ident, $what:expr) => {{
        let log = $self.log.clone();
        move |_, _, _| log.borrow_mut().push($what.to_string())
    }};
}

impl Page {
    fn form(&self, cx: &mut Context<Self>) -> Form {
        let thumbnail = div().w(px(78.)).h(px(44.)).rounded(px(6.)).bg(rgb(0x3584e4));
        let source = icon_button("source", Icon::Ellipsis).tooltip("Source").on_click(did!(self, "source"));
        let background = form_section()
            .id("background")
            .title("Background")
            .child(
                form_row("Wallpaper")
                    .id("wallpaper")
                    .help("Shown behind every window")
                    .leading(thumbnail)
                    .accessory(source)
                    .value(self.value)
                    .on_activate(did!(self, "wallpaper")),
            )
            .child(switch_row("dim", "Dim in dark mode").checked(self.on).on_toggle(cx.listener(
                |page, e: &Toggled, _, cx| {
                    page.log.borrow_mut().push(format!("dim:{}", e.checked));
                    page.on = e.checked;
                    cx.notify();
                },
            )))
            .child(navigation_row("locked", "Managed", did!(self, "locked")).disabled(true));
        let more = (0..self.more).map(|i| {
            let rows = (0..4).map(|r| {
                let id = format!("row-{i}-{r}");
                navigation_row(id.clone(), format!("Setting {}", i * 4 + r + 1), did!(self, id))
            });
            form_section().id(format!("section-{i}")).title(format!("Group {}", i + 1)).children(rows)
        });
        let advanced = form_section().id("advanced-section").child(
            expander_row("advanced", "Advanced")
                .help("Keys most people leave alone")
                .expanded(self.expanded)
                .on_expand(cx.listener(|page, e: &RowExpanded, _, cx| {
                    page.log.borrow_mut().push(format!("advanced:{}", e.expanded));
                    page.expanded = e.expanded;
                    cx.notify();
                }))
                .child(navigation_row("first", "Fill mode", did!(self, "first")).value(self.value))
                .child(navigation_row("second", "Transition", did!(self, "second")).value("Fade")),
        );
        let form = form().id("form").title("Appearance").child(background).children(more).child(advanced);
        let form = if self.fade { form.fade_edges() } else { form };
        let form = if self.pinned { form.pin_title() } else { form };
        match self.width {
            Some(width) => form.clamp(px(width)),
            None => form,
        }
    }
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form(cx);
        if !self.sidebar {
            return div().size_full().child(form).into_any_element();
        }
        let query = self.query.as_ref().expect("a query");
        let search = search_field("search", query).placeholder("Search settings").focusable();
        let pages = (0..24).map(|i| source_node(format!("page-{i}"), format!("Page {i}")));
        scaffold()
            .toolbar(toolbar().sidebar_search(search).title("Appearance").item(icon_button("menu", Icon::Menu)))
            .sidebar(
                sidebar()
                    .width(px(260.))
                    .collapsed(self.collapsed)
                    .child(source_list("pages").fade_edges().nodes(pages)),
            )
            .content(form)
            .into_any_element()
    }
}

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

struct Opened {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    view: Entity<Page>,
    log: Log,
}

/// Window controls at one end of the title row.
struct Controls {
    leading: f32,
    trailing: f32,
}

impl OsHooks for Controls {
    fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
        Some(TitlebarInsets { leading: self.leading, trailing: self.trailing, height: 46. })
    }
}

fn open_under(hooks: Controls, page: Page, preset: Preset, scheme: Scheme, width: f32) -> Opened {
    let mut cx = headless();
    let log = page.log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).hooks(hooks).start(cx, |app| {
            let options = WindowOptions::main("settings").title("Settings").size(size(px(width), px(HEIGHT)));
            let handle = app.open_window(options, |window, cx| {
                let query = cx.new(|cx| TextFieldState::new(window, cx));
                cx.new(|_| Page { query: Some(query), ..page })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let mut registry = ThemeRegistry::new(preset);
    let mut os = OsTheme { scheme: Some(scheme), fonts: nd_theme::fonts::resolve(), ..registry.os().clone() };
    os.metrics.reduce_motion = Some(true);
    registry.set_os(os);
    host.backend().set_theme(registry);
    let (window, view) = opened.expect("window");
    let mut o = Opened { cx, host, window, view, log };
    o.settle();
    o
}

fn open(page: Page, preset: Preset, width: f32) -> Opened {
    open_under(Controls { leading: 0., trailing: 0. }, page, preset, Scheme::Light, width)
}

fn find<'a>(node: &'a SemanticNode, id: &str) -> Option<&'a SemanticNode> {
    if node.test_id.as_deref() == Some(id) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, id))
}

impl Opened {
    fn settle(&mut self) {
        for _ in 0..4 {
            self.cx.run_until_parked();
            self.cx.update(|cx| {
                self.host.pump(cx);
                self.host.draw(cx);
            });
        }
        self.cx.run_until_parked();
    }

    fn try_node(&self, id: &str) -> Option<SemanticNode> {
        self.host.read(|app| find(&app.semantic_window(self.window).expect("window").root, id).cloned())
    }

    fn node(&self, id: &str) -> SemanticNode {
        self.try_node(id).unwrap_or_else(|| panic!("no {id}"))
    }

    fn rect(&self, id: &str) -> Rect {
        self.node(id).bounds.unwrap_or_else(|| panic!("{id} is laid out"))
    }

    fn top(&self, id: &str) -> f32 {
        self.rect(id).origin.y
    }

    fn bottom(&self, id: &str) -> f32 {
        let r = self.rect(id);
        r.origin.y + r.size.height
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
        self.settle();
    }

    fn click(&mut self, x: f32, y: f32) {
        let press =
            |phase| SyntheticInput::Pointer { phase, at: Point { x, y }, button: MouseButton::Left, click_count: 1 };
        self.input(vec![press(PointerPhase::Down), press(PointerPhase::Up)]);
    }

    fn click_node(&mut self, id: &str) {
        let r = self.rect(id);
        self.click(r.origin.x + r.size.width / 2., r.origin.y + r.size.height / 2.);
    }

    fn keys(&mut self, keys: &[&'static str]) {
        for key in keys {
            self.input(vec![SyntheticInput::Key(Keystroke::parse(key).expect("keystroke"))]);
        }
    }

    fn did(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn change(&mut self, f: impl FnOnce(&mut Page)) {
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                self.view.update(app, |page, cx| {
                    f(page);
                    cx.notify();
                })
            })
        });
        self.settle();
    }

    fn perform(&mut self, id: &str, action: SemanticAction) {
        let node = self.node(id).id;
        self.cx.update(|cx| self.host.update(cx, |app| app.perform(node, &action))).expect("performed");
        self.settle();
    }

    fn focus(&mut self, id: &str) {
        let window = self.window;
        assert!(self.cx.update(|cx| self.host.update(cx, |app| app.focus_id(window, id))), "{id} takes focus");
        self.settle();
    }

    fn wheel(&mut self, x: f32, y: f32, dy: f32, steps: usize) {
        use nd_gpui::gpui::{
            Modifiers, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point,
        };
        let handle = self.host.window_handle(self.window).expect("gpui window");
        let position = point(px(x), px(y));
        let mut send = |event: PlatformInput| {
            self.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
            });
            self.settle();
        };
        send(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        for _ in 0..steps {
            send(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        }
    }

    fn resize(&mut self, width: f32) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.resize(gpui::size(px(width), px(HEIGHT)));
                    window.bounds_changed(cx);
                })
                .expect("window")
        });
        for _ in 0..8 {
            self.cx.advance_clock(Duration::from_millis(60));
            self.settle();
        }
    }

    fn image(&mut self) -> image::RgbaImage {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.capture_screenshot(handle).expect("capture")
    }

    /// What a screen reader is told of the element with this name.
    fn read_aloud(&mut self, name: &str) -> Vec<serde_json::Value> {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.update(|cx| handle.update(cx, |_, window, _| window.activate_a11y())).expect("window");
        self.settle();
        let json = self.cx.update(|cx| handle.update(cx, |_, window, _| window.debug_a11y_tree_json()));
        let tree: serde_json::Value = serde_json::from_str(&json.expect("window").expect("a tree")).expect("JSON");
        let nodes = tree["nodes"].as_object().expect("nodes").values();
        nodes.filter(|n| n["aria"]["label"] == name).cloned().collect()
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.
}

/// Whether two pixels are the same colour to the eye.
fn alike(a: &image::Rgba<u8>, b: &image::Rgba<u8>) -> bool {
    a.0.iter().zip(b.0).all(|(a, b)| a.abs_diff(b) <= 2)
}

/// Runs of rows in the column at `x`, between two heights, that are not the colour at the top.
fn lines(image: &image::RgbaImage, scale: f32, x: f32, top: f32, bottom: f32) -> usize {
    let at = |y: f32| *image.get_pixel((x * scale) as u32, (y * scale) as u32);
    let ground = at(top);
    let mut runs = 0;
    let mut inside = false;
    let mut y = top;
    while y < bottom {
        let line = !alike(&at(y), &ground);
        runs += usize::from(line && !inside);
        inside = line;
        y += 1. / scale;
    }
    runs
}

fn a_wide_form_centres_its_column_and_scrolls_at_its_edge() {
    for (preset, asked, wide) in [
        (Preset::Adwaita, None, 600.),
        (Preset::Adwaita, Some(480.), 480.),
        (Preset::Fluent, None, 1016.),
        (Preset::Fluent, Some(600.), 600.),
        (Preset::MacOs, Some(600.), 600.),
        (Preset::Plain, Some(600.), 600.),
    ] {
        for pinned in [false, true] {
            let mut o = open(Page { width: asked, more: 4, pinned, ..Page::default() }, preset, 1040.);
            let section = o.rect("background");
            assert!(near(section.size.width, wide), "{preset:?} {asked:?}: {section:?}");
            assert!(near(section.origin.x, (1040. - wide) / 2.), "{preset:?} centres it: {section:?}");
            assert!(near(o.rect("form").size.width, 1040.), "the scroller keeps the pane");
            // The pointer beside the column is over the scroller, and so is its bar.
            let before = o.top("wallpaper");
            o.wheel(1034., 300., -40., 2);
            assert!(o.top("wallpaper") < before - 10., "{preset:?} scrolls from the pane's edge");
        }
    }
    let o = open(Page { more: 4, ..Page::default() }, Preset::Adwaita, 420.);
    assert!(near(o.rect("background").size.width, 396.), "a narrow form fills with 12 px beside it");
}

fn lines_run_only_between_rows() {
    if common::no_captures() {
        return;
    }
    for preset in DRAWN {
        let mut o = open(Page { width: Some(600.), expanded: true, ..Page::default() }, preset, 1040.);
        let image = o.image();
        let scale = image.width() as f32 / 1040.;
        // Clear of what the rows hold, and of the corners.
        assert!(o.top("advanced") - o.top("advanced-section") < 1.5, "{preset:?}: no line over the first row");
        assert!(o.bottom("advanced-section") - o.bottom("second") < 1.5, "{preset:?}: nor under the last");
        for (rows, first, last) in [(3, "wallpaper", "locked"), (3, "advanced", "second")] {
            let (top, bottom) = (o.top(first) + 3., o.bottom(last) - 3.);
            let x = o.rect(first).origin.x + 14.;
            let between = lines(&image, scale, 600., top, bottom);
            assert_eq!(between, rows - 1, "{preset:?}: {first} to {last}");
            let inset = lines(&image, scale, x - 10., top, bottom);
            let expected = if preset == Preset::Fluent { rows - 1 } else { 0 };
            assert_eq!(inset, expected, "{preset:?} at the card's edge");
        }
    }
}

fn a_row_activates_once_wherever_it_is_pressed() {
    for preset in DRAWN {
        let mut o = open(Page::default(), preset, 800.);
        let row = o.rect("wallpaper");
        let (top, y) = (row.origin.y, row.origin.y + row.size.height / 2.);
        let end = row.origin.x + row.size.width;
        // The corner's inside, the thumbnail, the label, the empty middle, the chevron, the bottom.
        for (x, y) in [
            (row.origin.x + 10., top + 10.),
            (row.origin.x + 40., y),
            (row.origin.x + 130., y - 8.),
            (row.origin.x + row.size.width * 0.6, y),
            (end - 16., y),
            (end - 40., top + row.size.height - 3.),
        ] {
            o.click(x, y);
            assert_eq!(o.did(), ["wallpaper"], "{preset:?} at {x},{y} of {row:?}");
        }
        o.click_node("source");
        assert_eq!(o.did(), ["source"], "{preset:?}: the menu beside the label is its own");
        o.click_node("locked");
        assert!(o.did().is_empty(), "{preset:?}: a disabled row takes nothing");
        o.perform("wallpaper", SemanticAction::Click);
        assert_eq!(o.did(), ["wallpaper"], "{preset:?} from automation");
    }
}

fn a_row_is_one_keyboard_stop_that_says_what_it_is() {
    for preset in DRAWN {
        let mut o = open(Page::default(), preset, 800.);
        let order = o.host.read(|app| {
            let tree = app.semantic_window(o.window).expect("window");
            let name = |id| tree.root.iter().find(|n| n.id == id).and_then(|n| n.test_id.clone()).unwrap_or_default();
            app.focus_order(o.window).into_iter().map(name).collect::<Vec<_>>()
        });
        let stops = if cfg!(target_os = "macos") { vec![] } else { vec!["wallpaper", "dim", "advanced"] };
        assert_eq!(order, stops, "{preset:?}");
        if stops.is_empty() {
            return;
        }
        o.focus("wallpaper");
        o.keys(&["enter", "space"]);
        assert_eq!(o.did(), ["wallpaper", "wallpaper"], "{preset:?}: Return and Space press it once each");

        let row = o.node("wallpaper");
        assert_eq!((row.role, row.name.as_str()), (nd_ui::Role::Button, "Wallpaper"));
        assert_eq!(row.value.as_deref(), Some("Dunes"));
        assert_eq!(row.description.as_deref(), Some("Shown behind every window"));
        let said = o.read_aloud("Wallpaper");
        assert_eq!(said.len(), 1, "{preset:?}: {said:?}");
        let text = said[0].to_string();
        for part in ["Button", "Dunes", "Shown behind every window"] {
            assert!(text.contains(part), "{preset:?}: {part} in {text}");
        }
        assert!(!text.contains("Source"), "the menu is beside the row, not in it");
        assert_eq!(o.read_aloud("Source").len(), 1);
    }
}

fn a_switch_row_toggles_once() {
    for preset in DRAWN {
        let mut o = open(Page::default(), preset, 800.);
        o.click_node("dim");
        assert_eq!(o.did(), ["dim:true"], "{preset:?}: the switch");
        let row = o.rect("dim-row");
        o.click(row.origin.x + 40., row.origin.y + row.size.height / 2.);
        let whole = matches!(preset, Preset::Adwaita | Preset::Plain);
        let expected: &[&str] = if whole { &["dim:false"] } else { &[] };
        assert_eq!(o.did(), expected, "{preset:?}: the row");
    }
}

fn a_long_value_goes_under_the_label() {
    for preset in DRAWN {
        let mut o = open(Page { width: Some(600.), expanded: true, ..Page::default() }, preset, 800.);
        let short = o.rect("wallpaper").size.height;
        o.change(|p| p.value = "A photograph of the dunes of Maspalomas at first light, taken from the south beach on the last day of the year");
        assert!(near(o.rect("wallpaper").size.height, short + 24.) || o.rect("wallpaper").size.height > short + 14.);
        if !common::no_captures() {
            let (row, image) = (o.rect("first"), o.image());
            let scale = image.width() as f32 / 800.;
            let ground =
                *image.get_pixel(((row.origin.x + 4.) * scale) as u32, ((o.bottom("first") - 6.) * scale) as u32);
            // The last line of the row, where its label starts.
            let xs = ((row.origin.x + 12.) * scale) as u32..((row.origin.x + 60.) * scale) as u32;
            let ys = ((o.bottom("first") - 26.) * scale) as u32..((o.bottom("first") - 12.) * scale) as u32;
            let inked =
                xs.flat_map(|x| ys.clone().map(move |y| (x, y))).any(|(x, y)| !alike(image.get_pixel(x, y), &ground));
            assert!(inked && row.size.height > 55., "{preset:?}: the value is under the label: {row:?}");
        }
        let (row, card) = (o.rect("wallpaper"), o.rect("background"));
        assert!(near(row.size.width, card.size.width) || near(row.size.width, card.size.width - 2.));
        o.resize(360.);
        let row = o.rect("wallpaper");
        assert!(row.origin.x + row.size.width <= 360., "{preset:?}: {row:?}");
        o.change(|p| p.value = "Dunes");
        assert!(o.rect("wallpaper").size.height < row.size.height, "{preset:?}: the long one wrapped");
    }
}

/// How far the pixels in a band of the page are from the ground under it.
fn ink(image: &image::RgbaImage, scale: f32, from: f32, to: f32) -> u32 {
    let ground = *image.get_pixel(2, (from * scale) as u32);
    let mut most = 0;
    for y in (from * scale) as u32..(to * scale) as u32 {
        for x in (0.2 * image.width() as f32) as u32..(0.8 * image.width() as f32) as u32 {
            let p = image.get_pixel(x, y);
            most = most.max(p.0.iter().zip(ground.0).take(3).map(|(a, b)| u32::from(a.abs_diff(b))).sum());
        }
    }
    most
}

fn a_form_fades_only_at_an_edge_that_hides_rows() {
    if common::no_captures() {
        return;
    }
    for preset in DRAWN {
        let page = Page { width: Some(600.), more: 5, fade: true, ..Page::default() };
        let plain = Page { fade: false, ..page.clone() };
        let (mut o, mut cut) = (open(page.clone(), preset, 800.), open(plain, preset, 800.));
        let mut faded = 0;
        for _ in 0..12 {
            let (with, without) = (o.image(), cut.image());
            let scale = with.width() as f32 / 800.;
            let (edge, raw) = (HEIGHT - 1., ink(&without, scale, HEIGHT - 1., HEIGHT));
            let left = ink(&with, scale, edge, HEIGHT);
            assert!(left <= raw / 10 + 12, "{preset:?}: a line is cut off at the bottom: {left} of {raw}");
            faded += usize::from(raw > 40);
            o.wheel(400., 300., -11., 1);
            cut.wheel(400., 300., -11., 1);
        }
        assert!(faded > 0, "{preset:?}: a line crossed the edge");
        o.wheel(400., 300., -400., 12);
        cut.wheel(400., 300., -400., 12);
        let (end, whole) = (o.image(), cut.image());
        let scale = end.width() as f32 / 800.;
        assert!(o.bottom("advanced") <= HEIGHT - 11., "{preset:?}: the last row shows whole");
        for y in ((o.top("advanced") * scale) as u32)..end.height() {
            assert!(alike(end.get_pixel(end.width() / 2, y), whole.get_pixel(end.width() / 2, y)), "{preset:?}: {y}");
        }
        // Nothing to scroll, nothing to fade.
        let short = Page { more: 0, ..page };
        let mut o = open(short.clone(), preset, 800.);
        let mut cut = open(Page { fade: false, ..short }, preset, 800.);
        assert!(o.image() == cut.image(), "{preset:?}: a page that fits is as it was");
    }
}

fn the_keyboard_brings_a_row_clear_of_the_fades() {
    for preset in DRAWN {
        for pinned in [false, true] {
            let mut o = open(Page { more: 5, fade: true, pinned, ..Page::default() }, preset, 800.);
            let start = HEIGHT - (HEIGHT - o.top("form")).min(HEIGHT);
            for id in ["row-4-3", "row-0-0", "row-2-1", "wallpaper"] {
                if cfg!(target_os = "macos") {
                    o.perform(id, SemanticAction::ScrollIntoView);
                } else {
                    o.focus(id);
                }
                assert!(o.top(id) >= start + 15.5 || id == "wallpaper", "{preset:?}: {id} at {}", o.top(id));
                assert!(o.top(id) >= start && o.bottom(id) <= HEIGHT - 15.5, "{preset:?}: {id} to {}", o.bottom(id));
            }
        }
    }
}

fn an_expander_opens_from_anywhere_on_its_row() {
    for preset in DRAWN {
        let mut o = open(Page { more: 5, fade: true, ..Page::default() }, preset, 800.);
        assert!(o.try_node("first").is_none(), "closed, its rows are not there");
        assert_eq!(o.node("advanced").expanded, Some(false));
        o.perform("advanced", SemanticAction::ScrollIntoView);
        let row = o.rect("advanced");
        o.click(row.origin.x + row.size.width / 2., row.origin.y + row.size.height / 2.);
        assert_eq!(o.did(), ["advanced:true"], "{preset:?}: one event");
        assert_eq!(o.node("advanced").expanded, Some(true));
        assert!(o.top("advanced") >= 0., "{preset:?}: the header stays in view");
        assert!(o.bottom("first") <= HEIGHT - 15.5, "{preset:?}: the first row shows: {}", o.bottom("first"));
        let said = o.read_aloud("Advanced").into_iter().find(|n| n.to_string().contains("Button")).expect("a button");
        assert!(said.to_string().contains("expanded"), "{said}");
        if cfg!(target_os = "macos") {
            continue;
        }
        // Focus in what the app closes goes to the header, and Tab goes past the hidden rows.
        o.focus("second");
        o.change(|p| p.expanded = false);
        assert!(o.try_node("second").is_none());
        assert!(o.node("advanced").focused, "{preset:?}: the header has the focus");
        o.did();
        o.keys(&["enter"]);
        assert_eq!(o.did(), ["advanced:true"], "{preset:?}: and the keyboard");
        o.keys(&["tab"]);
        assert!(o.node("first").focused, "{preset:?}: its rows follow it");
        o.focus("advanced");
        o.keys(&["space", "tab"]);
        assert_eq!(o.did(), ["advanced:false"], "{preset:?}");
        assert!(!o.node("advanced").focused && o.try_node("first").is_none());
    }
}

fn a_sidebar_search_fills_the_header_and_folds_with_the_query() {
    for (leading, trailing) in [(0., 0.), (80., 0.), (0., 80.)] {
        let page = Page { sidebar: true, ..Page::default() };
        let mut o = open_under(Controls { leading, trailing }, page, Preset::Adwaita, Scheme::Light, 900.);
        let field = o.rect("search");
        let row = o.top("menu") + o.rect("menu").size.height / 2.;
        assert!(near(field.origin.y + field.size.height / 2., row), "in the header row: {field:?}");
        assert!(field.origin.x >= leading && field.origin.x <= leading + 12., "{field:?}");
        assert!((248. ..=256.).contains(&(field.origin.x + field.size.width)), "to the sidebar's end: {field:?}");

        o.focus("search");
        o.keys(&["d", "o"]);
        assert_eq!(o.node("search").value.as_deref(), Some("do"));
        o.resize(480.);
        let folded = o.rect("search");
        assert_eq!(o.node("search").value.as_deref(), Some("do"), "the query stays");
        assert!(folded.origin.y >= 46., "in a search bar under the header: {folded:?}");
        assert!(o.node("search").focused, "and so does the focus");
        o.keys(&["c"]);
        assert_eq!(o.node("search").value.as_deref(), Some("doc"), "typing goes on in it");
        o.resize(900.);
        assert!(near(o.rect("search").origin.x, field.origin.x) && near(o.rect("search").size.width, field.size.width));
        assert_eq!(o.node("search").value.as_deref(), Some("doc"));

        o.keys(&["escape"]);
        assert_eq!(o.node("search").value.as_deref(), Some(""), "Esc clears it");
        assert!(!o.node("search").focused);
        assert!(near(o.rect("search").size.width, field.size.width), "and leaves it there");

        o.resize(480.);
        assert!(o.node("search").bounds.is_none(), "folded and empty, it waits behind its toggle");
        // Ctrl+F in an app moves the focus to the field.
        o.focus("search");
        assert!(o.rect("search").origin.y >= 46.);
        o.keys(&["x", "escape"]);
        assert!(o.node("search").bounds.is_none(), "Esc closes the bar");
        let menu = o.rect("menu");
        assert!(menu.origin.x + menu.size.width <= 480. - trailing);
    }
}

fn a_sidebar_search_moves_with_its_sidebar() {
    let mut o = open(Page { sidebar: true, ..Page::default() }, Preset::Adwaita, 900.);
    o.focus("search");
    o.keys(&["w", "a"]);
    o.change(|p| p.collapsed = true);
    o.resize(900.);
    assert!(o.rect("search").origin.y >= 46., "shut, the text keeps the search bar open");
    assert_eq!(o.node("search").value.as_deref(), Some("wa"));
    o.change(|p| p.collapsed = false);
    o.resize(900.);
    assert!(o.rect("search").origin.y < 46.);
    for preset in [Preset::Fluent, Preset::MacOs, Preset::Plain] {
        let mut o = open(Page { sidebar: true, ..Page::default() }, preset, 900.);
        let field = o.rect("search");
        assert!(field.origin.y < 48., "{preset:?} has it in the title row: {field:?}");
        if preset != Preset::Fluent {
            assert!(near(field.origin.x + field.size.width, 252.), "{preset:?}: to the sidebar's end: {field:?}");
        }
        o.focus("search");
        o.keys(&["a"]);
        assert_eq!(o.node("search").value.as_deref(), Some("a"));
        if preset == Preset::Fluent {
            assert!((field.origin.x + field.size.width / 2. - 450.).abs() < 4., "centred: {field:?}");
        }
    }
}

fn a_source_list_fades_too() {
    if common::no_captures() {
        return;
    }
    let mut o = open(Page { sidebar: true, ..Page::default() }, Preset::Adwaita, 900.);
    let bands = |o: &mut Opened| {
        let image = o.image();
        let scale = image.width() as f32 / 900.;
        let ground = *image.get_pixel(4, ((HEIGHT - 1.) * scale) as u32);
        let y = ((HEIGHT - 1.) * scale) as u32;
        (0..(240. * scale) as u32)
            .all(|x| image.get_pixel(x, y).0.iter().zip(ground.0).all(|(a, b)| a.abs_diff(b) < 16))
    };
    for _ in 0..6 {
        assert!(bands(&mut o), "no title is cut off at the bottom");
        o.wheel(120., 300., -9., 1);
    }
}

fn goldens() {
    if common::no_captures() {
        return;
    }
    let mut failed = Vec::new();
    for scheme in [Scheme::Light, Scheme::Dark] {
        for (name, preset, width) in [
            ("adwaita", Preset::Adwaita, 1040.),
            ("adwaita-narrow", Preset::Adwaita, 420.),
            ("fluent", Preset::Fluent, 1040.),
            ("macos", Preset::MacOs, 1040.),
        ] {
            let page = Page { sidebar: true, expanded: true, fade: true, more: 1, on: true, ..Page::default() };
            let mut o = open_under(Controls { leading: 0., trailing: 0. }, page, preset, scheme, width);
            let handle = o.host.window_handle(o.window).expect("gpui window");
            o.cx.update(|cx| handle.update(cx, |_, window, _| window.activate_window())).expect("window");
            o.settle();
            o.wheel(width - 200., 300., -60., 1);
            let scheme = if scheme.is_dark() { "dark" } else { "light" };
            let image = o.image();
            if let Err(e) = golden::golden(&image, &format!("settings-{name}-{scheme}")) {
                failed.push(e);
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

fn main() {
    let tests: &[(&str, fn())] = &[
        (
            "a_wide_form_centres_its_column_and_scrolls_at_its_edge",
            a_wide_form_centres_its_column_and_scrolls_at_its_edge,
        ),
        ("lines_run_only_between_rows", lines_run_only_between_rows),
        ("a_row_activates_once_wherever_it_is_pressed", a_row_activates_once_wherever_it_is_pressed),
        ("a_row_is_one_keyboard_stop_that_says_what_it_is", a_row_is_one_keyboard_stop_that_says_what_it_is),
        ("a_switch_row_toggles_once", a_switch_row_toggles_once),
        ("a_long_value_goes_under_the_label", a_long_value_goes_under_the_label),
        ("a_form_fades_only_at_an_edge_that_hides_rows", a_form_fades_only_at_an_edge_that_hides_rows),
        ("the_keyboard_brings_a_row_clear_of_the_fades", the_keyboard_brings_a_row_clear_of_the_fades),
        ("an_expander_opens_from_anywhere_on_its_row", an_expander_opens_from_anywhere_on_its_row),
        (
            "a_sidebar_search_fills_the_header_and_folds_with_the_query",
            a_sidebar_search_fills_the_header_and_folds_with_the_query,
        ),
        ("a_sidebar_search_moves_with_its_sidebar", a_sidebar_search_moves_with_its_sidebar),
        ("a_source_list_fades_too", a_source_list_fades_too),
        ("goldens", goldens),
    ];
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            tests.iter().for_each(|(name, _)| println!("{name}: test"));
        }
        return;
    }
    if args.iter().any(|a| a == "--ignored") {
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let mut failed = false;
    for (name, test) in tests {
        if !filters.is_empty() && !filters.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        let ok = std::panic::catch_unwind(test).is_ok();
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        failed |= !ok;
    }
    if failed {
        std::process::exit(101);
    }
}
