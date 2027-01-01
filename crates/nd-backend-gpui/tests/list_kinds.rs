//! Tables, trees and grids on the GPUI presenter (M5), the same API the AppKit presenters map to
//! NSTableView columns, NSOutlineView and NSCollectionView: a table lays cells out at its
//! columns' widths under a header whose sortable titles report `SortChanged`; a tree shows
//! children only under expanded rows and a disclosure click expands one; a grid fills lanes and
//! reaches its last item.

mod common;
#[cfg(target_os = "linux")]
#[path = "common/golden.rs"]
mod golden;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::GpuiHost;
use nd_gpui::gpui::{
    HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point,
};
use nd_ui::WindowId;
use nd_ui::prelude::*;
use nd_virtual::{ListState, SortChanged, SortDirection, TreeNode, column, grid, list, table, tree};

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn frames(cx: &mut HeadlessAppContext, host: &GpuiHost, n: usize) {
    for _ in 0..n {
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn click(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, x: f32, y: f32) {
    click_with(cx, host, window, x, y, Modifiers::default());
}

fn click_with(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, x: f32, y: f32, modifiers: Modifiers) {
    let handle = host.window_handle(window).expect("gpui window");
    let position = point(px(x), px(y));
    let down = MouseDownEvent { button: MouseButton::Left, position, modifiers, click_count: 1, first_mouse: false };
    let up = MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count: 1 };
    cx.update(|cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        });
    });
}

fn painted(host: &GpuiHost) -> (nd_ui::Rect, Vec<(nd_virtual::RowId, nd_ui::Rect)>) {
    let list = *host.backend().lists().first().expect("list");
    host.backend().painted_rows(list).expect("painted")
}

fn open<V: Render>(
    width: f32,
    build: impl FnOnce(&mut Context<V>) -> V + 'static,
) -> (HeadlessAppContext, GpuiHost, WindowId, Entity<V>) {
    let mut cx = headless();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle =
                app.open_window(WindowOptions::main("kinds").size(size(px(width), px(300.))), |_, cx| cx.new(build));
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    frames(&mut cx, &host, 6);
    (cx, host, window, view)
}

struct Table {
    list: ListState<u32>,
    sort: Option<SortDirection>,
    sorted: Rc<RefCell<Vec<SortChanged>>>,
}

impl Render for Table {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut name = column("name", "Name").width(150.);
        if let Some(d) = self.sort {
            name = name.sorted(d);
        }
        let columns = vec![name.sortable(), column("size", "Size").width(80.), column("kind", "Kind").width(90.)];
        let sorted = self.sorted.clone();
        table("files", &self.list, columns, |row: u32, col: usize, _, _| {
            div().h(px(24.)).child(match col {
                0 => format!("file-{row}"),
                1 => format!("{} KB", row * 3),
                _ => "Document".to_owned(),
            })
        })
        .on_sort(cx.listener(move |this, e: &SortChanged, _, cx| {
            sorted.borrow_mut().push(e.clone());
            this.sort = Some(e.direction);
            cx.notify();
        }))
    }
}

pub fn table_columns_and_sort() {
    let sorted = Rc::new(RefCell::new(Vec::new()));
    let s = sorted.clone();
    let (mut cx, host, window, _) = open(400., move |cx| {
        let mut list = ListState::new(cx);
        list.set_items((0..200).collect::<Vec<u32>>(), cx);
        Table { list, sort: None, sorted: s }
    });
    let (viewport, rows) = painted(&host);
    let height = if nd_theme::Preset::current() == nd_theme::Preset::Adwaita { 30. } else { 24. };
    assert!((viewport.origin.y - height).abs() < 0.5, "rows start under the header: {viewport:?}");
    let (_, first) = rows[0];
    assert!((first.size.height - 24.).abs() < 0.5, "a row is as tall as its tallest cell: {first:?}");
    // The header's Name title sorts.
    click(&mut cx, &host, window, 20., 12.);
    frames(&mut cx, &host, 4);
    assert_eq!(
        sorted.borrow().iter().map(|e| (e.column.to_string(), e.direction)).collect::<Vec<_>>(),
        vec![("name".to_owned(), SortDirection::Ascending)]
    );
    click(&mut cx, &host, window, 20., 12.);
    frames(&mut cx, &host, 4);
    assert_eq!(sorted.borrow().last().map(|e| e.direction), Some(SortDirection::Descending));
}

struct Grounds(ListState<u32>, bool);

impl Render for Grounds {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let rows = list("rows", &self.0, |row: u32, _, _| div().h(px(24.)).child(format!("row {row}"))).size_full();
        let window = nd_components::scaffold().content(rows);
        if self.1 { window.content_on_view_ground() } else { window }
    }
}

/// A list has its pane's colour: the window's, or libadwaita's view colour where the app puts the
/// pane on that ground.
fn a_list_shows_the_ground_of_its_pane() {
    use nd_theme::{Preset, ThemeRegistry};
    use nd_ui::backend::Backend;

    for view_ground in [false, true] {
        let (mut cx, host, window, _) = open(400., move |cx| {
            let mut list = ListState::new(cx);
            list.set_items(vec![1], cx);
            Grounds(list, view_ground)
        });
        for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
            let registry = ThemeRegistry::new(preset);
            let surface = registry.app_theme().surface.clone();
            host.backend().set_theme(registry);
            frames(&mut cx, &host, 4);
            let paints = host.backend().paints(window).unwrap();
            let row = paints.iter().find(|p| p.label == "row 1").unwrap();
            let want = if view_ground && preset == Preset::Adwaita { surface.view } else { surface.base };
            assert_eq!(row.background, want, "{preset:?} {view_ground}");
        }
    }
}

fn table_header_follows_the_preset() {
    use nd_theme::{Preset, ThemeRegistry};
    use nd_ui::backend::Backend;
    use nd_ui::semantics::PaintKind;

    let (mut cx, host, window, _) = open(400., |cx| {
        let mut list = ListState::new(cx);
        list.set_items(vec![1], cx);
        Table { list, sort: None, sorted: Rc::default() }
    });
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let registry = ThemeRegistry::new(preset);
        let text = registry.app_theme().text.clone();
        host.backend().set_theme(registry);
        frames(&mut cx, &host, 4);
        let title = host.backend().paints(window).unwrap().into_iter().find(|p| p.label == "Name").unwrap();
        let top = painted(&host).0.origin.y;
        if preset == Preset::Adwaita {
            assert_eq!(top, 30.);
            assert_eq!(title.color, text.secondary);
            assert_eq!(title.kind, PaintKind::Text { size: 12., weight: 700. });
            if let Ok(capture) = host.job(|app| app.capture(window)) {
                let image = image::load_from_memory(&capture.png).unwrap().to_rgb8();
                let scale = image.width() / 400;
                let bg = image.get_pixel(0, 0);
                for (column, inset) in [6, 7, 7].into_iter().enumerate() {
                    let id = host.read(|app| app.node_with_id(window, &format!("cell-{column}")).unwrap().0);
                    let cell = host.backend().bounds(id).unwrap();
                    let left = cell.origin.x as u32 * scale;
                    let right = left + cell.size.width as u32 * scale;
                    let first = (left..right).find(|&x| (0..30 * scale).any(|y| image.get_pixel(x, y) != bg)).unwrap();
                    let expected = left + inset * scale;
                    assert!(
                        (expected..expected + 3 * scale).contains(&first),
                        "column {column}: title {first}, cell {left}"
                    );
                }
                assert!((0..image.width()).all(|x| image.get_pixel(x, 30 * scale - 1) == bg));
            }
        } else {
            assert_eq!(top, 24.);
            assert_eq!(title.color, text.primary);
            assert_eq!(title.kind, PaintKind::Text { size: 16., weight: 400. });
        }
    }
}

struct Tree {
    list: ListState<&'static str>,
}

impl Render for Tree {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        tree("outline", &self.list, |key: &'static str, _, _| div().h(px(22.)).child(key))
    }
}

fn node(key: &'static str, parent: Option<&'static str>) -> TreeNode<&'static str> {
    TreeNode { key, parent, version: 0 }
}

pub fn tree_disclosure_expands_children() {
    let (mut cx, host, window, view) = open(300., |cx| {
        let mut list = ListState::new(cx);
        list.set_tree(
            [
                node("Documents", None),
                node("report.pdf", Some("Documents")),
                node("notes", Some("Documents")),
                node("todo.md", Some("notes")),
                node("Pictures", None),
            ],
            cx,
        );
        Tree { list }
    });
    let items = |host: &GpuiHost| host.read(|app| view.read(app).list.items());
    assert_eq!(items(&host), vec!["Documents", "Pictures"], "collapsed: roots only");
    // The disclosure column is the first INDENT points of a root row.
    click(&mut cx, &host, window, 8., 11.);
    frames(&mut cx, &host, 4);
    assert_eq!(items(&host), vec!["Documents", "report.pdf", "notes", "Pictures"]);
    let (_, rows) = painted(&host);
    let x = |i: usize| rows[i].1.origin.x;
    assert!(x(1) > x(0), "children are indented: {} vs {}", x(1), x(0));
    click(&mut cx, &host, window, 8., 11.);
    frames(&mut cx, &host, 4);
    assert_eq!(items(&host), vec!["Documents", "Pictures"], "collapsed again");
}

struct Grid {
    list: ListState<u32>,
}

impl Render for Grid {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        grid("photos", &self.list, (px(80.), px(80.)), |item: u32, _, _| {
            div().size_full().bg(hsla((item % 360) as f32 / 360., 0.5, 0.5, 1.))
        })
        .gap(px(8.))
    }
}

pub fn grid_fills_lanes_and_reaches_the_end() {
    let (mut cx, host, _window, view) = open(360., |cx| {
        let mut list = ListState::new(cx);
        list.set_items((0..1000).collect::<Vec<u32>>(), cx);
        Grid { list }
    });
    let (_, cells) = painted(&host);
    let first_row: Vec<_> = cells.iter().filter(|(_, r)| r.origin.y < 1.).collect();
    assert_eq!(first_row.len(), 4, "four 80pt cells with 8pt gaps fit 360pt");
    let host2 = host.clone();
    cx.update(|cx| host2.update(cx, |app| view.update(app, |this, cx| this.list.scroll_to_end(cx))));
    frames(&mut cx, &host, 6);
    let (viewport, cells) = painted(&host);
    let state = host.read(|app| view.read(app).list.clone());
    let last = cells.iter().find(|(r, _)| state.key_of(*r) == Some(999)).expect("last item painted");
    let bottom = last.1.origin.y + last.1.size.height;
    assert!(bottom <= viewport.origin.y + viewport.size.height + 0.5, "last item fully in view: {last:?}");
}

struct Inset(ListState<u32>, bool, bool);

impl Render for Inset {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let view = if self.1 {
            let columns = vec![column("name", "Name").width(208.), column("size", "Size").width(96.)];
            table("files", &self.0, columns, |row, col, _, _| {
                let name = ["Documents", "Music", "Pictures", "Videos"][row as usize];
                let content = if col == 0 { name.to_owned() } else { format!("{} items", row + 2) };
                div().id(format!("value-{row}-{col}")).h(px(40.)).flex().items_center().child(content)
            })
        } else {
            list("files", &self.0, |row, _, _| div().id(format!("value-{row}-0")).w_full().h(px(40.)))
        };
        let view = if self.2 { view.narrow_inset() } else { view.inset() };
        div().size_full().bg(rgb(0xffffff)).child(view.selection(nd_virtual::Selection::multiple()))
    }
}

fn inset_view(table: bool, narrow: bool) -> (HeadlessAppContext, GpuiHost, WindowId) {
    let (mut cx, host, window, _) = open(352., move |cx| {
        let mut list = ListState::new(cx);
        list.set_items(vec![0, 1, 2, 3], cx);
        list.set_selected(vec![1, 2], cx);
        Inset(list, table, narrow)
    });
    host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
    frames(&mut cx, &host, 6);
    (cx, host, window)
}

fn inset_content_lines_up_with_titles() {
    let spacing = nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita).app_theme().spacing;
    assert_eq!(spacing.list_gutter, px(24.));
    assert_eq!(spacing.narrow_list_gutter, px(6.));
    for (narrow, gutter) in [(false, spacing.list_gutter.as_f32()), (true, spacing.narrow_list_gutter.as_f32())] {
        for table in [false, true] {
            let (_cx, host, window) = inset_view(table, narrow);
            let x = |id: &str| {
                let node = host.read(|app| app.node_with_id(window, id).unwrap().0);
                host.backend().bounds(node).unwrap().origin.x
            };
            assert_eq!(x("value-1-0"), gutter + 6.);
            if table {
                assert_eq!(x("value-1-1"), gutter + 208. + 7.);
                let Ok(capture) = host.job(|app| app.capture(window)) else { return };
                let image = image::load_from_memory(&capture.png).unwrap().to_rgb8();
                let scale = image.width() / 352;
                for (id, edge) in [("value-1-0", 0), ("value-1-1", gutter as u32 + 208)] {
                    let first = (edge * scale..image.width())
                        .find(|&x| (0..30 * scale).any(|y| image.get_pixel(x, y) != image.get_pixel(0, 0)))
                        .unwrap();
                    assert!((first as f32 / scale as f32 - x(id)).abs() < 3.);
                }
            }
        }
    }
}

/// Where a look has no gutter, a cell starts where its column's title does all the same.
fn inset_cells_start_under_their_titles_on_every_look() {
    for preset in [nd_theme::Preset::Fluent, nd_theme::Preset::MacOs, nd_theme::Preset::Plain] {
        let (mut cx, host, window) = inset_view(true, false);
        host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
        frames(&mut cx, &host, 6);
        let x = |id: &str| {
            let node = host.read(|app| app.node_with_id(window, id).unwrap().0);
            host.backend().bounds(node).unwrap().origin.x
        };
        assert_eq!((x("value-1-0"), x("value-1-1")), (6., 208. + 6.), "{preset:?}");
    }
}

fn inset_rows_keep_separate_rounded_fills() {
    for table in [false, true] {
        let (mut cx, host, window) = inset_view(table, false);
        let y: u32 = if table { 30 } else { 0 };
        let Ok(capture) = host.job(|app| app.capture(window)) else { return };
        let image = image::load_from_memory(&capture.png).unwrap().to_rgba8();
        let scale = image.width() / 352;
        let check = |frame: &image::RgbaImage, row: u32| {
            let at = |x: u32, dy: u32| *frame.get_pixel(x * scale, (y + row * 40 + dy) * scale);
            let bg = at(0, 20);
            let fill = at(25, 20);
            assert_ne!(fill, bg);
            assert_eq!(at(23, 20), bg);
            assert_eq!(at(328, 20), bg);
            assert_eq!(at(326, 20), fill);
            for edge in [1, 38] {
                assert_eq!(at(24, edge), bg);
                assert_eq!(at(327, edge), bg);
                assert_eq!(at(180, edge), fill);
            }
        };
        check(&image, 1);
        check(&image, 2);
        #[cfg(target_os = "linux")]
        if table {
            golden::golden(&image, "inset-table-light").unwrap();
        }
        move_to(&mut cx, &host, window, 130., y as f32 + 140.);
        frames(&mut cx, &host, 4);
        let hovered = host.job(|app| app.capture(window)).unwrap();
        check(&image::load_from_memory(&hovered.png).unwrap().to_rgba8(), 3);
        for x in [12., 340.] {
            let at = y as f32 + 140.;
            move_to(&mut cx, &host, window, x, at);
            frames(&mut cx, &host, 4);
            let empty = || {
                let frame = host.job(|app| app.capture(window)).unwrap();
                let frame = image::load_from_memory(&frame.png).unwrap().to_rgba8();
                assert_eq!(
                    frame.get_pixel(180 * scale, (y + 140) * scale),
                    image.get_pixel(0, 0),
                    "table={table} at {x}"
                );
            };
            empty();
            click(&mut cx, &host, window, x, at);
            frames(&mut cx, &host, 4);
            empty();
        }
    }
}

fn inset_keyboard_ring_matches_the_preset() {
    use nd_theme::Preset;
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let (mut cx, host, window) = inset_view(false, false);
        host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
        frames(&mut cx, &host, 4);
        let modifiers = if cfg!(target_os = "macos") { Modifiers::command() } else { Modifiers::control() };
        let handle = host.window_handle(window).unwrap();
        click_with(&mut cx, &host, window, 100., 60., modifiers);
        frames(&mut cx, &host, 4);
        cx.update(|cx| {
            handle
                .update(cx, |_, w, cx| {
                    w.dispatch_event(
                        PlatformInput::KeyDown(nd_gpui::gpui::KeyDownEvent {
                            keystroke: nd_gpui::gpui::Keystroke::parse("enter").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                })
                .unwrap()
        });
        frames(&mut cx, &host, 4);
        let Ok(frame) = host.job(|app| app.capture(window)) else { return };
        let frame = image::load_from_memory(&frame.png).unwrap().to_rgba8();
        let scale = frame.width() / 352;
        let at = |x: u32, y: u32| *frame.get_pixel(x * scale, y * scale);
        let bg = at(0, 60);
        if preset == Preset::Adwaita {
            assert_ne!(at(24, 60), at(180, 60));
            assert_ne!(at(24, 60), bg);
            assert_eq!(at(180, 40), bg);
            assert_eq!(at(180, 41), at(24, 60));
            assert_eq!(at(26, 42), bg);
            assert_eq!(at(180, 79), bg);
        } else if preset == Preset::Fluent {
            let ring = at(1, 60);
            assert_ne!(ring, bg);
            assert_eq!(at(2, 60), ring);
            assert_ne!(at(3, 60), ring);
            assert_eq!(at(180, 40), bg);
            assert_eq!(at(180, 41), ring);
            assert_eq!(at(180, 78), ring);
            assert_eq!(at(180, 79), bg);
            assert_eq!(at(1, 41), bg);
        } else {
            let ring = at(6, 60);
            assert_ne!(ring, bg);
            assert_eq!(at(5, 60), bg);
            assert_eq!(at(180, 40), ring);
            assert_eq!(at(180, 79), ring);
        }
    }
}

fn adwaita_scrollbars_follow_the_view() {
    struct Clock(Rc<std::cell::Cell<f64>>);
    impl nd_backend_gpui::OsHooks for Clock {
        fn frame_time(&self, _: &nd_backend_gpui::FrameRequest, _: &nd_gpui::gpui::Window) -> Option<nd_ui::FrameTime> {
            Some(nd_ui::FrameTime { target: 1000. + self.0.get(), ..Default::default() })
        }
    }

    struct Page(&'static str, ListState<u32>);
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let view = match self.0 {
                "horizontal" | "short" | "external" => {
                    let height = if self.0 == "short" { 34. } else { 300. };
                    let strip = h_flex().w_full().h(px(height)).overflow_x_scroll();
                    let strip =
                        if self.0 == "external" { strip.scrollbar_policy(ScrollbarPolicy::External) } else { strip };
                    strip.child(div().id("strip").w(px(4000.)).flex_none()).into_any_element()
                }
                "dark" | "plain" => div().size_full().overflow_y_scroll().child(div().h(px(4000.))).into_any_element(),
                "list" => list("list", &self.1, |_, _, _| div().h(px(40.))).into_any_element(),
                "table" => {
                    table("table", &self.1, vec![column("name", "Name").width(240.)], |_, _, _, _| div().h(px(40.)))
                        .inset()
                        .selected(0)
                        .into_any_element()
                }
                _ => grid("grid", &self.1, (px(80.), px(80.)), |_, _, _| div().size_full()).into_any_element(),
            };
            div().size_full().bg(rgb(if self.0 == "dark" { 0x222226 } else { 0xffffff })).child(view)
        }
    }

    for kind in ["dark", "list", "table", "grid", "plain", "horizontal", "short", "external"] {
        let mut cx = headless();
        let clock = Rc::new(std::cell::Cell::new(1.));
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().hooks(Clock(clock.clone())).quit_when_empty(false).start(cx, |app| {
                let opts = WindowOptions::main(kind).size(size(px(320.), px(300.)));
                opened = Some(
                    app.open_window(opts, |_, cx| {
                        cx.new(move |cx| {
                            let mut state = ListState::new(cx);
                            state.set_items(0..200, cx);
                            Page(kind, state)
                        })
                    })
                    .id(),
                );
            })
        });
        let window = opened.unwrap();
        let mut theme = nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita);
        if kind == "dark" {
            theme.set_os(nd_theme::OsTheme { scheme: Some(nd_theme::Scheme::Dark), ..theme.os().clone() });
        }
        host.backend().set_theme(theme);
        let handle = host.window_handle(window).unwrap();
        let horizontal = matches!(kind, "horizontal" | "short" | "external");
        let height = if kind == "short" { 34 } else { 300 };
        let position = |x: f32, y: f32| if horizontal { point(px(y), px(x - 20.)) } else { point(px(x), px(y)) };
        let y = if kind == "table" { 50 } else { 20 };
        let draw = |cx: &mut HeadlessAppContext, time| {
            // The bar's fade is also a timer, on the executor's clock.
            cx.advance_clock(std::time::Duration::from_secs_f64((time - clock.replace(time)).max(0.)));
            frames(cx, &host, 3);
            let image = cx.capture_screenshot(handle).unwrap();
            let scale = image.width() / 320;
            let ink = |x: u32, y: u32| {
                let (x, y) = if horizontal { (y, x - (320 - height)) } else { (x, y) };
                let red = image.get_pixel(x * scale, y * scale)[0];
                if kind == "dark" { red > 68 } else { red < 230 }
            };
            ((296..320u32).filter(|x| ink(*x, y)).count(), (9..291u32).find(|y| (296..320).any(|x| ink(x, *y))))
        };
        if crate::common::no_captures() {
            return;
        }
        assert_eq!(draw(&mut cx, 1.).0, 0, "{kind} idle");
        move_to(&mut cx, &host, window, 160., height as f32 / 2.);
        draw(&mut cx, 1.1);
        if matches!(kind, "short" | "external") {
            assert_eq!(draw(&mut cx, 2.2).0, 0, "{kind} hides the bar");
            wheel(&mut cx, &host, window, (160., 16.), 80., 0.);
            draw(&mut cx, 2.3);
            let strip = host.read(|app| app.node_with_id(window, "strip").unwrap().0);
            assert!(host.backend().bounds(strip).unwrap().origin.x < 0., "{kind} still scrolls");
            continue;
        }
        assert_eq!(draw(&mut cx, 2.2).0, 3, "{kind} thin");
        let over = position(315., y as f32);
        move_to(&mut cx, &host, window, over.x.as_f32(), over.y.as_f32());
        draw(&mut cx, 2.3);
        assert_eq!(draw(&mut cx, 2.7).0, 8, "{kind} expanded");
        let at = position(310., y as f32);
        let to = position(280., y as f32 + 140.);
        let dispatch = |cx: &mut HeadlessAppContext, event| {
            cx.update(|cx| handle.update(cx, |_, w, cx| w.dispatch_event(event, cx)).unwrap());
        };
        dispatch(
            &mut cx,
            PlatformInput::MouseDown(MouseDownEvent { position: at, button: MouseButton::Left, ..Default::default() }),
        );
        draw(&mut cx, 2.8);
        if kind == "dark" {
            assert_eq!(draw(&mut cx, 6.).0, 8, "held past the fade");
        }
        dispatch(
            &mut cx,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
        );
        let during = draw(&mut cx, if kind == "dark" { 6. } else { 2.9 }).1;
        assert!(during.is_some_and(|top| top > 100), "{kind} thumb during drag: {during:?}");
        dispatch(
            &mut cx,
            PlatformInput::MouseUp(MouseUpEvent { position: to, button: MouseButton::Left, ..Default::default() }),
        );
        if kind == "dark" {
            assert!(draw(&mut cx, 6.2).1.is_some(), "visible on release");
            continue;
        }
        move_to(&mut cx, &host, window, 160., 150.);
        draw(&mut cx, 3.);
        let first = draw(&mut cx, 4.).1;
        assert!(first.is_some_and(|top| top > 100), "{kind} drag: {first:?}");
        assert_eq!(draw(&mut cx, 6.2).1, None, "{kind} fade");
        let (dx, dy) = if horizontal { (-80., 0.) } else { (0., -80.) };
        wheel(&mut cx, &host, window, (160., 150.), dx, dy);
        let top = draw(&mut cx, 7.3).1.expect("wheel shows the bar");
        let over = position(315., top as f32 + 15.);
        move_to(&mut cx, &host, window, over.x.as_f32(), over.y.as_f32());
        draw(&mut cx, 7.4);
        draw(&mut cx, 7.8);
        let at = position(308., top as f32 + 15.);
        move_to(&mut cx, &host, window, at.x.as_f32(), at.y.as_f32());
        wheel(&mut cx, &host, window, (at.x.as_f32(), at.y.as_f32()), dx * 3., dy * 3.);
        let wheeled = draw(&mut cx, 8.).1.unwrap();
        assert!(wheeled < top, "{kind} wheel over thumb: {top} to {wheeled}");
        for phase in [TouchPhase::Started, TouchPhase::Moved, TouchPhase::Ended] {
            let delta =
                if phase == TouchPhase::Moved { point(px(-dx * 4.), px(-dy * 4.)) } else { point(px(0.), px(0.)) };
            dispatch(
                &mut cx,
                PlatformInput::Scroll(ScrollEvent {
                    position: at,
                    delta: ScrollDelta::Pixels(delta),
                    modifiers: Modifiers::default(),
                    touch_phase: phase,
                    source: ScrollSource::Touch,
                }),
            );
            frames(&mut cx, &host, 2);
        }
        let touched = draw(&mut cx, 8.2).1.unwrap();
        assert!(touched < wheeled, "{kind} touch over bar: {wheeled} to {touched}");
        if !matches!(kind, "horizontal" | "plain") {
            continue;
        }
        let press = |cx: &mut HeadlessAppContext, y, shift| {
            dispatch(
                cx,
                PlatformInput::MouseDown(MouseDownEvent {
                    position: position(308., y),
                    modifiers: Modifiers { shift, ..Default::default() },
                    button: MouseButton::Left,
                    ..Default::default()
                }),
            );
        };
        let release = |cx: &mut HeadlessAppContext, y| {
            dispatch(
                cx,
                PlatformInput::MouseUp(MouseUpEvent {
                    position: position(308., y),
                    button: MouseButton::Left,
                    ..Default::default()
                }),
            );
        };
        press(&mut cx, 250., false);
        let warped = draw(&mut cx, 8.3).1.unwrap();
        assert!(warped.abs_diff(230) <= 1, "{kind} trough press: {warped}");
        dispatch(
            &mut cx,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: position(308., 180.),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
        );
        let dragged = draw(&mut cx, 8.4).1.unwrap();
        assert!(dragged.abs_diff(160) <= 1, "{kind} warp drag: {dragged}");
        release(&mut cx, 180.);
        draw(&mut cx, 8.5);
        press(&mut cx, 60., true);
        let paged = draw(&mut cx, 8.6).1.unwrap();
        assert!(paged < dragged && paged > 100, "{kind} shift page: {paged}");
        release(&mut cx, 60.);
        draw(&mut cx, 8.7);
        let start = paged as f32;
        let thumb_red = |cx: &mut HeadlessAppContext, y| {
            let at = position(308., y);
            move_to(cx, &host, window, at.x.as_f32(), at.y.as_f32());
            frames(cx, &host, 3);
            let image = cx.capture_screenshot(handle).unwrap();
            let scale = image.width() / 320;
            let center = position(308., start + 20.);
            image.get_pixel(center.x.as_f32() as u32 * scale, center.y.as_f32() as u32 * scale)[0]
        };
        let rest = thumb_red(&mut cx, start - 10.);
        let highlight = thumb_red(&mut cx, start + 20.);
        assert!(highlight < rest, "{kind} thumb darkens on hover");
        let edge = start - 4.;
        assert_eq!(thumb_red(&mut cx, start + 50.), rest);
        assert_eq!(thumb_red(&mut cx, start + 44.), highlight, "{kind} past the end");
        assert_eq!(thumb_red(&mut cx, edge), highlight, "{kind} before the start");
        press(&mut cx, edge, false);
        assert_eq!(draw(&mut cx, 8.8).1, Some(paged), "{kind} thumb hit area");
        dispatch(
            &mut cx,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: position(308., edge + 30.),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
        );
        let moved = draw(&mut cx, 8.9).1.unwrap();
        assert!(moved.abs_diff(paged + 30) <= 1, "{kind} thumb edge: {paged} to {moved}");
        release(&mut cx, edge + 30.);
    }
}

fn selection_corners_follow_the_view() {
    use nd_theme::{Preset, ThemeRegistry};

    struct Selected(ListState<u32>, bool);

    impl Render for Selected {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let view = if self.1 {
                grid("grid", &self.0, (px(80.), px(80.)), |_, _, _| div().size_full())
            } else {
                list("list", &self.0, |_, _, _| div().h(px(80.)))
            };
            div().size_full().bg(rgb(0xffffff)).child(view.selected(1))
        }
    }

    for grid in [true, false] {
        let (mut cx, host, window, _) = open(320., move |cx| {
            let mut list = ListState::new(cx);
            list.set_items(vec![1], cx);
            Selected(list, grid)
        });
        for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
            host.backend().set_theme(ThemeRegistry::new(preset));
            frames(&mut cx, &host, 4);
            let Ok(capture) = host.job(|app| app.capture(window)) else { return };
            let image = image::load_from_memory(&capture.png).unwrap().to_rgb8();
            let scale = image.width() / 320;
            let at = |x: u32, y: u32| image.get_pixel(x * scale, y * scale);
            let (background, fill) = (at(40, 120), at(40, 40));
            assert_ne!(fill, background);
            if preset == Preset::Fluent && !grid {
                assert_eq!(at(3, 40), background);
                assert_eq!(at(40, 1), background);
                assert_eq!(at(4, 2), background);
                assert_eq!(at(9, 2), fill);
                assert_eq!(at(5, 19), fill);
                assert_ne!(at(5, 21), fill);
                assert_ne!(at(5, 58), fill);
                assert_eq!(at(5, 60), fill);
                continue;
            }
            let rounded = grid && preset == Preset::Adwaita;
            assert_eq!(at(0, 0), if rounded { background } else { fill }, "{preset:?}, grid={grid}");
            assert_eq!(at(9, 0), fill);
        }
    }
}

struct Hovered {
    list: ListState<u32>,
}

/// The wash a hovered row paints, which nothing else in the window does.
const WASH: u32 = 0xff0000;

impl Render for Hovered {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(div().h(px(200.)).w_full().child(list("songs", &self.list, |row: u32, _, _| {
            // As an app writes a track row: an id, and a hover style on the row itself.
            div().id(format!("song-{row}")).h(px(40.)).w_full().hover(|s| s.bg(rgb(WASH))).child(format!("song {row}"))
        })))
    }
}

/// Draws the window only when GPUI would: after its root view was notified. A forced draw
/// repaints hover styles from the current pointer and would hide a move that asked for no frame.
fn frame_if_asked(cx: &mut HeadlessAppContext, host: &GpuiHost, asked: &Rc<std::cell::Cell<bool>>) {
    cx.run_until_parked();
    cx.update(|cx| host.pump(cx));
    if asked.replace(false) {
        cx.update(|cx| host.draw(cx));
    }
    cx.run_until_parked();
}

fn move_to(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, x: f32, y: f32) {
    let handle = host.window_handle(window).expect("gpui window");
    let event = MouseMoveEvent { position: point(px(x), px(y)), pressed_button: None, modifiers: Modifiers::default() };
    cx.update(|cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.dispatch_event(PlatformInput::MouseMove(event), cx);
        });
    });
}

/// The keys of the painted rows that show the hover wash.
fn washed(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, state: &ListState<u32>) -> Vec<u32> {
    let handle = host.window_handle(window).expect("gpui window");
    let image = cx.capture_screenshot(handle).expect("screenshot");
    let scale = image.width() as f32 / 300.;
    let (viewport, rows) = painted(host);
    rows.iter()
        .filter(|(_, b)| b.origin.y + b.size.height / 2. < viewport.origin.y + viewport.size.height)
        .filter(|(_, b)| {
            let (x, y) = ((b.origin.x + 4.) * scale, (b.origin.y + b.size.height / 2.) * scale);
            let p = image.get_pixel(x as u32, y as u32).0;
            p[0] > 200 && p[1] < 60 && p[2] < 60
        })
        .filter_map(|(r, _)| state.key_of(*r))
        .collect()
}

/// A row's hover style follows the pointer on the frame its move asks for: exactly the row
/// under the pointer shows it, also after the list scrolled, and none once the pointer leaves.
pub fn row_hover_follows_the_pointer() {
    if crate::common::no_captures() {
        return;
    }
    let (mut cx, host, window, view) = open(300., |cx| {
        let mut list = ListState::new(cx);
        list.set_items((0..60).collect::<Vec<u32>>(), cx);
        Hovered { list }
    });
    let asked = Rc::new(std::cell::Cell::new(false));
    let root = host.window_handle(window).expect("gpui window");
    let flag = asked.clone();
    cx.update(|cx| {
        let view = root.update(cx, |root, _, _| root.downcast::<nd_backend_gpui::NdView>()).expect("window");
        cx.observe(&view.expect("nd root view"), move |_, _| flag.set(true)).detach();
    });
    let state = host.read(|app| view.read(app).list.clone());
    // A headless window starts with its pointer at the origin, over the first row.
    move_to(&mut cx, &host, window, 150., 260.);
    frame_if_asked(&mut cx, &host, &asked);
    assert!(washed(&mut cx, &host, window, &state).is_empty(), "no row is hovered while the pointer is below the list");
    for (row, y) in [(0, 20.), (1, 60.), (3, 140.), (2, 100.), (4, 180.)] {
        move_to(&mut cx, &host, window, 150., y);
        frame_if_asked(&mut cx, &host, &asked);
        assert_eq!(washed(&mut cx, &host, window, &state), vec![row], "pointer at y {y}");
    }
    // The list jumps ten rows under a pointer that stays put.
    let host2 = host.clone();
    cx.update(|cx| {
        host2.update(cx, |app| view.update(app, |this, cx| this.list.jump_to(10, nd_virtual::Align::Start, px(0.), cx)))
    });
    frames(&mut cx, &host, 6);
    asked.set(false);
    assert_eq!(washed(&mut cx, &host, window, &state), vec![14], "after a scroll, the row now under the pointer");
    for (row, y) in [(11, 60.), (12, 100.), (10, 20.)] {
        move_to(&mut cx, &host, window, 150., y);
        frame_if_asked(&mut cx, &host, &asked);
        assert_eq!(washed(&mut cx, &host, window, &state), vec![row], "after the scroll, pointer at y {y}");
    }
    move_to(&mut cx, &host, window, 150., 260.);
    frame_if_asked(&mut cx, &host, &asked);
    assert!(washed(&mut cx, &host, window, &state).is_empty(), "no stale wash once the pointer leaves the list");
}

/// The platform keeps the pointer's last position after it has left the window. A redraw for
/// another reason, or a list that scrolls there, hovers no row until the pointer is back.
pub fn no_row_is_hovered_once_the_pointer_left_the_window() {
    if crate::common::no_captures() {
        return;
    }
    let (mut cx, host, window, view) = open(300., |cx| {
        let mut list = ListState::new(cx);
        list.set_items((0..60).collect::<Vec<u32>>(), cx);
        Hovered { list }
    });
    let state = host.read(|app| view.read(app).list.clone());
    move_to(&mut cx, &host, window, 150., 60.);
    frames(&mut cx, &host, 2);
    assert_eq!(washed(&mut cx, &host, window, &state), vec![1]);

    let handle = host.window_handle(window).expect("gpui window");
    let leave = |cx: &mut HeadlessAppContext| {
        let out = MouseExitEvent { position: point(px(150.), px(60.)), ..Default::default() };
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_event(PlatformInput::MouseExited(out), cx);
            });
        });
        frames(cx, &host, 2);
    };
    leave(&mut cx);
    assert!(washed(&mut cx, &host, window, &state).is_empty(), "a redraw hovers nothing");
    move_to(&mut cx, &host, window, 150., 60.);
    frames(&mut cx, &host, 2);
    assert_eq!(washed(&mut cx, &host, window, &state), vec![1]);

    leave(&mut cx);
    let host2 = host.clone();
    cx.update(|cx| {
        host2.update(cx, |app| view.update(app, |this, cx| this.list.jump_to(10, nd_virtual::Align::Start, px(0.), cx)))
    });
    frames(&mut cx, &host, 6);
    assert!(washed(&mut cx, &host, window, &state).is_empty(), "nor does a scroll");
    move_to(&mut cx, &host, window, 150., 60.);
    frames(&mut cx, &host, 2);
    assert_eq!(washed(&mut cx, &host, window, &state), vec![11]);
}

struct Sidebar {
    list: ListState<u32>,
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(
            div().h(px(200.)).w_full().child(
                list("chats", &self.list, |row: u32, _, _| div().h(px(40.)).w_full().child(format!("chat {row}")))
                    .inset()
                    .selection(nd_virtual::Selection::single())
                    .selectable(|row, _| *row != 0),
            ),
        )
    }
}

/// A row the list may not select, such as a strip of pinned cells heading a sidebar, ignores a
/// press on it; the rows below it still select.
pub fn unselectable_row_takes_no_selection() {
    let (mut cx, host, window, view) = open(300., |cx| {
        let mut list = ListState::new(cx);
        list.set_items((0..4).collect::<Vec<u32>>(), cx);
        Sidebar { list }
    });
    let state = host.read(|app| view.read(app).list.clone());
    click(&mut cx, &host, window, 150., 20.);
    assert!(state.selected().is_empty(), "the unselectable row stays unselected");
    click(&mut cx, &host, window, 150., 60.);
    assert_eq!(state.selected(), vec![1], "the row below it selects");
}

struct Plain {
    list: ListState<u32>,
}

impl Render for Plain {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(list("plain", &self.list, |row: u32, _, _| {
            div().h(px(30.)).child(div().id(format!("cell-{row}")).child(format!("row {row}")))
        }))
    }
}

/// Automation's ScrollIntoView on a node inside a row below the fold scrolls the list until
/// that row shows, as a test reaching a sidebar's last chat needs.
pub fn scroll_into_view_reaches_a_row_below_the_fold() {
    let (mut cx, host, window, view) = open(300., |cx| {
        let mut list = ListState::new(cx);
        list.set_items((0..16).collect::<Vec<u32>>(), cx);
        Plain { list }
    });
    let state = host.read(|app| view.read(app).list.clone());
    let shows = |host: &GpuiHost| {
        let (viewport, rows) = painted(host);
        rows.iter().any(|(r, b)| {
            state.key_of(*r) == Some(14)
                && b.origin.y >= viewport.origin.y - 0.5
                && b.origin.y + b.size.height <= viewport.origin.y + viewport.size.height + 0.5
        })
    };
    assert!(!shows(&host), "row 14 starts below the fold");
    let node = host.read(|app| {
        let tree = app.semantic_window(window).expect("window");
        tree.root.iter().find(|n| n.test_id.as_deref() == Some("cell-14")).map(|n| n.id).expect("row 14's node")
    });
    let host2 = host.clone();
    cx.update(|cx| host2.update(cx, |app| app.perform(node, &nd_ui::semantics::SemanticAction::ScrollIntoView)))
        .expect("scrolled");
    frames(&mut cx, &host, 6);
    assert!(shows(&host), "row 14 shows whole after ScrollIntoView");
}

struct Columns {
    lists: Vec<ListState<u32>>,
}

impl Render for Columns {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        h_flex().id("columns").size_full().overflow_x_scroll().children(self.lists.iter().enumerate().map(
            |(c, state)| {
                div().id(format!("column-{c}")).w(px(200.)).h_full().flex_shrink_0().child(list(
                    format!("list-{c}"),
                    state,
                    move |row: u32, _, _| {
                        div().h(px(30.)).child(div().id(format!("cell-{c}-{row}")).child(format!("{c}.{row}")))
                    },
                ))
            },
        ))
    }
}

fn wheel(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, at: (f32, f32), dx: f32, dy: f32) {
    let handle = host.window_handle(window).expect("gpui window");
    let event = ScrollEvent {
        position: point(px(at.0), px(at.1)),
        // A notched wheel, so each call is a gesture of its own rather than one trackpad session.
        delta: ScrollDelta::Lines(point(-dx / 20., -dy / 20.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    };
    cx.update(|cx| {
        let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Scroll(event), cx));
    });
    let glide = Duration::from_secs_f64(nd_gesture::GestureConfig::default().wheel_glide);
    let until = std::time::Instant::now() + glide + Duration::from_millis(50);
    while std::time::Instant::now() < until {
        frames(cx, host, 1);
    }
    frames(cx, host, 4);
}

/// A row of virtual lists wider than the window, a Miller column browser's shape: a sideways
/// wheel scrolls the row, an upright one scrolls the list under the pointer, and
/// `scroll_into_view` brings a column, or a row in one, whole into view.
pub fn columns_scroll_sideways_and_into_view() {
    let (mut cx, host, window, view) = open(300., |cx| {
        let lists = (0..4)
            .map(|_| {
                let mut list = ListState::new(cx);
                list.set_items((0..30).collect::<Vec<u32>>(), cx);
                list
            })
            .collect();
        Columns { lists }
    });
    let at = |host: &GpuiHost, id: &str| {
        let node =
            host.read(|app| app.node_with_id(window, id).map(|(n, _)| n)).unwrap_or_else(|| panic!("{id} mounted"));
        host.backend().bounds(node).unwrap_or_else(|| panic!("{id} laid out"))
    };
    assert_eq!(at(&host, "column-0").origin.x, 0., "the row starts at its first column");
    wheel(&mut cx, &host, window, (100., 100.), 120., 0.);
    let first = at(&host, "column-0").origin.x;
    assert!((first + 120.).abs() < 1., "a sideways wheel moves the row 120 left, column 0 at {first}");
    let states = host.read(|app| view.read(app).lists.clone());
    // The first row each list paints at its top edge.
    let tops = |host: &GpuiHost| -> Vec<Option<u32>> {
        host.backend()
            .lists()
            .iter()
            .zip(&states)
            .map(|(l, state)| {
                let (viewport, rows) = host.backend().painted_rows(*l).expect("painted");
                rows.iter().find(|(_, b)| b.origin.y >= viewport.origin.y - 0.5).and_then(|(r, _)| state.key_of(*r))
            })
            .collect()
    };
    wheel(&mut cx, &host, window, (150., 100.), 0., 90.);
    assert!((at(&host, "column-0").origin.x - first).abs() < 0.5, "an upright wheel leaves the row where it was");
    assert_eq!(tops(&host), vec![Some(0), Some(3), Some(0), Some(0)], "only the list under the pointer scrolls");
    let host2 = host.clone();
    cx.update(|cx| host2.update(cx, |app| app.scroll_into_view(window, "column-3")));
    frames(&mut cx, &host, 6);
    let last = at(&host, "column-3");
    assert!((last.origin.x + last.size.width - 300.).abs() < 1., "the last column ends at the window's edge, {last:?}");
    let host2 = host.clone();
    cx.update(|cx| host2.update(cx, |app| app.scroll_into_view(window, "column-0")));
    frames(&mut cx, &host, 6);
    assert!(at(&host, "column-0").origin.x.abs() < 1., "and back to the first");
    // A row past the fold of a column off screen, a revealed file's shape: rows a list never
    // mounted have no id to find, so the list jumps to the row and the column scrolls in.
    let host2 = host.clone();
    cx.update(|cx| {
        host2.update(cx, |app| {
            view.update(app, |this, cx| this.lists[2].jump_to(25, nd_virtual::Align::End, px(0.), cx));
            app.scroll_into_view(window, "column-2");
        })
    });
    frames(&mut cx, &host, 6);
    let column = at(&host, "column-2");
    assert!((column.origin.x + column.size.width - 300.).abs() < 1., "column 2 ends at the window's edge, {column:?}");
    assert_eq!(tops(&host)[2], Some(16), "row 25 is column 2's last whole row");
}

/// The update that adds a column also scrolls to it. The first draw that holds the column
/// already shows it whole: nothing is drawn at the old offset in between.
pub fn a_column_scrolls_into_view_in_the_frame_that_adds_it() {
    fn column(cx: &mut Context<Columns>) -> ListState<u32> {
        let mut list = ListState::new(cx);
        list.set_items((0..30).collect::<Vec<u32>>(), cx);
        list
    }
    let (mut cx, host, window, view) = open(300., |cx| Columns { lists: vec![column(cx)] });
    let handle = host.window_handle(window).expect("gpui window");
    for c in 1..4 {
        let id = format!("column-{c}");
        cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |this, cx| {
                    let list = column(cx);
                    this.lists.push(list);
                    cx.notify();
                    cx.scroll_into_view(window, &id);
                })
            });
            host.pump(cx);
            handle
                .update(cx, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .expect("window");
        });
        let node = host.read(|app| app.node_with_id(window, &id).map(|(n, _)| n)).expect("mounted");
        let at = host.backend().bounds(node).expect("laid out");
        assert!((at.origin.x + at.size.width - 300.).abs() < 1., "{id} ends at the window's edge, {at:?}");
        frames(&mut cx, &host, 3);
    }
}

struct SelectionPane {
    list: ListState<u32>,
    source: bool,
}

impl Render for SelectionPane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rows = list("items", &self.list, |_: u32, _, _| div().h(px(40.)).w_full())
            .inset()
            .selection(nd_virtual::Selection::single());
        if self.source {
            nd_components::scaffold()
                .sidebar(nd_components::sidebar().width(px(240.)).child(rows))
                .content(text("Body"))
        } else {
            nd_components::scaffold().content(rows)
        }
    }
}

pub fn inset_content_uses_the_accent_on_keyboard_focus() {
    use nd_ui::backend::Backend;
    for source in [false, true] {
        let (mut cx, host, window, _) = open(800., move |cx| {
            let mut list = ListState::new(cx);
            list.set_items(vec![1u32, 2], cx);
            list.select(1, cx);
            SelectionPane { list, source }
        });
        let theme = nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita);
        let accent = theme.app_theme().selection;
        host.backend().set_theme(theme);
        frames(&mut cx, &host, 4);
        let color =
            || host.backend().paints(window).unwrap().into_iter().find(|p| p.label == "selected row").unwrap().color;
        let rest = color();
        assert_ne!(rest, accent);
        cx.update(|cx| {
            host.update(cx, |app| {
                let id = app.node_with_id(window, "items").unwrap().0;
                app.perform(id, &nd_ui::semantics::SemanticAction::Focus).unwrap();
            })
        });
        frames(&mut cx, &host, 4);
        assert_eq!(color(), rest);
        for name in ["down", "pageup", "pagedown", "shift-up", "ctrl-down", "a"] {
            cx.update(|cx| host.update(cx, |app| app.pointer_down(window)));
            frames(&mut cx, &host, 4);
            assert_eq!(color(), rest);
            cx.update(|cx| {
                host.update(cx, |app| {
                    let key = nd_ui::Keystroke::parse(name).unwrap();
                    app.synthesize(window, &nd_ui::semantics::SyntheticInput::Key(key)).unwrap();
                })
            });
            frames(&mut cx, &host, 4);
            assert_eq!(color(), if source { rest } else { accent }, "{name}");
        }
    }
}

/// Rows that take a tap, a middle click, a swipe and a pinch, in each kind of virtual list and in a plain
/// scroll view.
struct Rows {
    list: ListState<u32>,
    kind: &'static str,
    log: Rc<RefCell<Vec<String>>>,
}

impl Render for Rows {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (log, tiles) = (self.log.clone(), self.kind == "grid");
        // Heights differ, so that rows scrolled out are left lying anywhere over those that show.
        let row = move |row: u32| {
            let (tap, middle, swipe, pinch) = (log.clone(), log.clone(), log.clone(), log.clone());
            let swipes = nd_ui::gesture::RowSwipeConfig { trailing: 40., act_at: Some(30.), ..Default::default() };
            div()
                .id(format!("row-{row}"))
                .w_full()
                .h(px(if tiles {
                    60.
                } else if row.is_multiple_of(3) {
                    90.
                } else {
                    30.
                }))
                .flex_none()
                .on_tap(move |_, _, _| tap.borrow_mut().push(format!("tap {row}")))
                .on_middle_click(move |_, _, _| middle.borrow_mut().push(format!("middle {row}")))
                .on_row_swipe(swipes, move |_, _, _| swipe.borrow_mut().push(format!("swipe {row}")))
                .on_pinch(move |_, _, _| pinch.borrow_mut().push(format!("pinch {row}")))
        };
        match self.kind {
            "list" => list("rows", &self.list, move |r: u32, _, _| row(r)).into_any_element(),
            "grid" => grid("rows", &self.list, (px(100.), px(60.)), move |r: u32, _, _| row(r)).into_any_element(),
            "table" => {
                let columns = vec![column("name", "Name").width(150.)];
                table("rows", &self.list, columns, move |r: u32, _, _, _| row(r)).into_any_element()
            }
            _ => v_flex().id("rows").size_full().overflow_y_scroll().children((0..60).map(row)).into_any_element(),
        }
    }
}

/// A row scrolled out of view stays in the tree, and takes nothing where it last was.
fn a_row_scrolled_away_takes_no_input() {
    let mut lost = Vec::new();
    for kind in ["list", "table", "grid", "scroll view"] {
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        let (mut cx, host, window, view) = open(320., move |cx| {
            let mut state = ListState::new(cx);
            state.set_items(0..60, cx);
            Rows { list: state, kind, log: l }
        });
        let wheel = |cx: &mut HeadlessAppContext, y: f32| {
            let event = ScrollEvent {
                position: point(px(60.), px(150.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(y))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            let handle = host.window_handle(window).expect("gpui window");
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Scroll(event), cx));
            });
            frames(cx, &host, 6);
        };
        let mut hit = 0;
        // Down and back up, so rows leave on both sides.
        let turns = [-70., -110., -130., -90., 60., 120., 140.];
        for (step, dy) in turns.into_iter().enumerate() {
            wheel(&mut cx, dy);
            for y in [60., 110., 160., 210., 260.] {
                // What the user sees at the pointer.
                let shown: Vec<u32> = match kind {
                    "scroll view" => host.read(|app| {
                        let tree = app.semantic_window(window).expect("window");
                        let over = |b: nd_ui::Rect| b.origin.y <= y && y < b.origin.y + b.size.height;
                        tree.root
                            .iter()
                            .filter(|n| n.bounds.is_some_and(over))
                            .filter_map(|n| n.test_id.as_ref()?.strip_prefix("row-")?.parse().ok())
                            .collect()
                    }),
                    _ => {
                        let (_, rows) = painted(&host);
                        let over = |b: &nd_ui::Rect| {
                            (b.origin.x..b.origin.x + b.size.width).contains(&60.)
                                && (b.origin.y..b.origin.y + b.size.height).contains(&y)
                        };
                        let list = host.read(|app| view.read(app).list.clone());
                        rows.iter().filter(|(_, b)| over(b)).filter_map(|(r, _)| list.key_of(*r)).collect()
                    }
                };
                let Some(row) = shown.first() else { continue };
                click(&mut cx, &host, window, 60., y);
                middle_click(&mut cx, &host, window, 60., y);
                pinch(&mut cx, &host, window, 60., y);
                // Each springs back in real time, so only after the last turn.
                let swipes = step + 1 == turns.len();
                if swipes {
                    swipe(&mut cx, &host, window, 60., y);
                }
                frames(&mut cx, &host, 1);
                let mut got = std::mem::take(&mut *log.borrow_mut());
                got.dedup();
                let kinds = ["tap", "middle", "pinch", "swipe"];
                let expected = kinds[..if swipes { 4 } else { 3 }].iter().map(|kind| format!("{kind} {row}"));
                if !expected.eq(got.iter().cloned()) {
                    lost.push(format!("{kind}, step {step}: row {row} is at {y}, and {got:?}"));
                }
                hit += 1;
            }
        }
        assert!(hit > 20, "{kind}: {hit} rows were clicked");
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

fn send(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, event: PlatformInput) {
    let handle = host.window_handle(window).expect("gpui window");
    cx.update(|cx| {
        let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
    });
}

const PHASES: [(TouchPhase, f32); 3] = [(TouchPhase::Started, 0.), (TouchPhase::Moved, 1.), (TouchPhase::Ended, 0.)];

fn pinch(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, x: f32, y: f32) {
    for (phase, by) in PHASES {
        let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
        send(cx, host, window, PlatformInput::Pinch(PinchEvent { position, delta: by * 0.2, modifiers, phase }));
    }
}

/// Two fingers to the left, short of what runs an action.
fn swipe(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, x: f32, y: f32) {
    for (touch_phase, by) in PHASES {
        let event = ScrollEvent {
            position: point(px(x), px(y)),
            delta: ScrollDelta::Pixels(point(px(by * -20.), px(0.))),
            modifiers: Modifiers::default(),
            touch_phase,
            source: ScrollSource::Pointer,
        };
        send(cx, host, window, PlatformInput::Scroll(event));
    }
}

/// A light-dismiss cover with scrolled rows in the middle of it.
struct Covered {
    list: ListState<u32>,
    virtual_rows: bool,
    log: Rc<RefCell<Vec<String>>>,
}

impl Render for Covered {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        let row = |r: u32| {
            let height = px(if r.is_multiple_of(3) { 45. } else { 20. });
            div().id(format!("row-{r}")).w_full().h(height).flex_none().on_tap(|_, _, _| ())
        };
        let rows = if self.virtual_rows {
            list("rows", &self.list, move |r: u32, _, _| row(r)).into_any_element()
        } else {
            v_flex().id("rows").size_full().overflow_y_scroll().children((0..40).map(row)).into_any_element()
        };
        let middle = v_flex().size_full().p(px(50.)).child(div().w_full().h(px(100.)).child(rows));
        div().size_full().child(
            cover("cover")
                .modality(Modality::LightDismiss)
                .on_dismiss(move |e: &Dismissed, _, _| log.borrow_mut().push(format!("{:?}", e.reason)))
                .child(middle),
        )
    }
}

/// Rows that lie past the edge of their list, or did before it scrolled, are not under a press there.
fn a_cover_closes_beside_the_list_it_holds() {
    for (virtual_rows, wheels) in [true, false].into_iter().flat_map(|v| [0, 3, 6].map(|w| (v, w))) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        let (mut cx, host, window, _) = open(240., move |cx| {
            let mut list = ListState::new(cx);
            list.set_items(0..40, cx);
            Covered { list, virtual_rows, log: l }
        });
        for _ in 0..wheels {
            let event = ScrollEvent {
                position: point(px(120.), px(100.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-37.))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            send(&mut cx, &host, window, PlatformInput::Scroll(event));
            frames(&mut cx, &host, 2);
        }
        for (y, closes) in
            [(100., false), (8., true), (20., true), (32., true), (44., true), (156., true), (190., true)]
        {
            click(&mut cx, &host, window, 120., y);
            frames(&mut cx, &host, 2);
            let closed = !std::mem::take(&mut *log.borrow_mut()).is_empty();
            assert_eq!(closed, closes, "virtual: {virtual_rows}, {wheels} wheels, a press at {y}");
        }
    }
}

/// Rows below a header, the first with a text field.
struct Fielded {
    list: ListState<u32>,
    virtual_rows: bool,
}

impl Render for Fielded {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let row = |r: u32| {
            let row = div().w_full().h(px(40.)).flex_none();
            if r == 0 { row.child(nd_components::forms::text_field("field").w(px(200.))) } else { row }
        };
        let rows = if self.virtual_rows {
            list("rows", &self.list, move |r: u32, _, _| row(r)).into_any_element()
        } else {
            v_flex().id("rows").size_full().overflow_y_scroll().children((0..40).map(row)).into_any_element()
        };
        v_flex().size_full().child(div().h(px(100.)).flex_none()).child(div().w_full().h(px(150.)).child(rows))
    }
}

/// A field scrolled past the edge of its list, in part or whole, is not under a press beside the list.
fn a_press_beside_a_scrolled_field_ends_editing() {
    for (virtual_rows, wheels) in
        [true, false].into_iter().flat_map(|v| [&[0.][..], &[-20.], &[-20., -70.]].map(|w| (v, w)))
    {
        let (mut cx, host, window, _) = open(320., move |cx| {
            let mut list = ListState::new(cx);
            list.set_items(0..40, cx);
            Fielded { list, virtual_rows }
        });
        click(&mut cx, &host, window, 60., 115.);
        frames(&mut cx, &host, 4);
        for y in wheels {
            let event = ScrollEvent {
                position: point(px(60.), px(180.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(*y))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            send(&mut cx, &host, window, PlatformInput::Scroll(event));
            frames(&mut cx, &host, 6);
        }
        assert!(host.read(|app| app.focused(window)).is_some(), "virtual: {virtual_rows}, {wheels:?}: focused");
        click(&mut cx, &host, window, 60., 90.);
        frames(&mut cx, &host, 4);
        assert_eq!(host.read(|app| app.focused(window)), None, "virtual: {virtual_rows}, {wheels:?}: still editing");
    }
}

fn middle_click(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, x: f32, y: f32) {
    let handle = host.window_handle(window).expect("gpui window");
    let (position, modifiers, button) = (point(px(x), px(y)), Modifiers::default(), MouseButton::Middle);
    let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
    let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
    cx.update(|cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        });
    });
}

fn main() {
    let tests: [(&str, fn()); 21] = [
        ("gate_m5::gpui_kinds::a_row_scrolled_away_takes_no_input", a_row_scrolled_away_takes_no_input),
        ("gate_m5::gpui_kinds::a_cover_closes_beside_the_list_it_holds", a_cover_closes_beside_the_list_it_holds),
        (
            "gate_m5::gpui_kinds::a_press_beside_a_scrolled_field_ends_editing",
            a_press_beside_a_scrolled_field_ends_editing,
        ),
        ("inset_cells_start_under_their_titles_on_every_look", inset_cells_start_under_their_titles_on_every_look),
        (
            "gate_m5::gpui_kinds::a_column_scrolls_into_view_in_the_frame_that_adds_it",
            a_column_scrolls_into_view_in_the_frame_that_adds_it,
        ),
        ("gate_m5::gpui_kinds::inset_keyboard_ring_matches_the_preset", inset_keyboard_ring_matches_the_preset),
        ("gate_m5::gpui_kinds::adwaita_scrollbars_follow_the_view", adwaita_scrollbars_follow_the_view),
        ("gate_m5::gpui_kinds::inset_rows_keep_separate_rounded_fills", inset_rows_keep_separate_rounded_fills),
        ("gate_m5::gpui_kinds::inset_content_lines_up_with_titles", inset_content_lines_up_with_titles),
        ("gate_m5::gpui_kinds::selection_corners_follow_the_view", selection_corners_follow_the_view),
        ("gate_m5::gpui_kinds::table_header_follows_the_preset", table_header_follows_the_preset),
        (
            "gate_m5::gpui_kinds::inset_content_uses_the_accent_on_keyboard_focus",
            inset_content_uses_the_accent_on_keyboard_focus,
        ),
        ("gate_m5::gpui_kinds::columns_scroll_sideways_and_into_view", columns_scroll_sideways_and_into_view),
        ("gate_m5::gpui_kinds::row_hover_follows_the_pointer", row_hover_follows_the_pointer),
        (
            "gate_m5::gpui_kinds::no_row_is_hovered_once_the_pointer_left_the_window",
            no_row_is_hovered_once_the_pointer_left_the_window,
        ),
        ("gate_m5::gpui_kinds::unselectable_row_takes_no_selection", unselectable_row_takes_no_selection),
        (
            "gate_m5::gpui_kinds::scroll_into_view_reaches_a_row_below_the_fold",
            scroll_into_view_reaches_a_row_below_the_fold,
        ),
        ("gate_m5::gpui_kinds::table_columns_and_sort", table_columns_and_sort),
        ("gate_m5::gpui_kinds::a_list_shows_the_ground_of_its_pane", a_list_shows_the_ground_of_its_pane),
        ("gate_m5::gpui_kinds::tree_disclosure_expands_children", tree_disclosure_expands_children),
        ("gate_m5::gpui_kinds::grid_fills_lanes_and_reaches_the_end", grid_fills_lanes_and_reaches_the_end),
    ];
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            for (n, _) in &tests {
                println!("{n}: test");
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--ignored") {
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let mut failed = 0;
    for (name, test) in tests {
        if !filters.is_empty() && !filters.iter().any(|f| name.contains(f.as_str())) {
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
