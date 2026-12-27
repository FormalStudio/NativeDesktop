//! Tier 2: window tab groups and the drawn tab strip on the GPUI backend inside GPUI's headless
//! app (ARCHITECTURE.md 5.5). Windows of one `tab_group` share a GPUI window with a drawn tab bar;
//! input reaches the bar through the window's own event path. Goldens of the bar, the overview and
//! both strip presentations, light and dark, render the view builders as they are.
//!
//! `ND_UPDATE_GOLDENS=1` rewrites the goldens: `tests/goldens/<os>/tabs-<view>-<scheme>.png`.

mod common;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use nd_backend_gpui::GpuiHost;
use nd_backend_gpui::nav::{Marks, theme_for};
use nd_backend_gpui::tab_bar::{Bar, BarTab, overview_view, switcher_view, tab_bar_view};
use nd_components::*;
use nd_gpui::gpui::{self, HeadlessAppContext};
use nd_theme::Scheme;
use nd_ui::backend::WindowCommand;
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SemanticAction, SyntheticInput};
use nd_ui::{Keystroke, Point, Rect, SemanticNode, Size, TitlebarInsets, WindowId};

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

fn resize(cx: &mut HeadlessAppContext, handle: gpui::AnyWindowHandle, width: f32) {
    cx.update(|cx| {
        handle.update(cx, |_, w, cx| {
            let height = w.viewport_size().height;
            w.resize(gpui::size(px(width), height));
            w.bounds_changed(cx);
        })
    })
    .expect("window");
}

fn find<'a>(node: &'a SemanticNode, f: &impl Fn(&SemanticNode) -> bool) -> Option<&'a SemanticNode> {
    if f(node) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, f))
}

fn by_test_id(host: &GpuiHost, window: WindowId, id: &str) -> Option<SemanticNode> {
    host.read(|app| {
        let tree = app.semantic_window(window)?;
        find(&tree.root, &|n| n.test_id.as_deref() == Some(id)).cloned()
    })
}

fn center(r: &Rect) -> Point {
    Point { x: r.origin.x + r.size.width / 2., y: r.origin.y + r.size.height / 2. }
}

/// A tab's content: a labelled page with a nested node, so a move carries a subtree.
struct Page {
    n: usize,
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id(format!("page-{}", self.n))
            .size_full()
            .child(text(format!("Page {}", self.n)))
            .child(div().id(format!("detail-{}", self.n)).child(text("detail")))
    }
}

#[derive(Default)]
struct Log {
    closes: Vec<WindowId>,
    new_tabs: Vec<WindowId>,
    held: HashSet<WindowId>,
    opened: Vec<WindowId>,
    moved: Vec<(WindowId, Option<Point>)>,
}

type Shared = Rc<RefCell<Log>>;

fn open_tab(app: &mut App, group: &str, n: usize, size: (f32, f32), log: &Shared) -> WindowId {
    let options = WindowOptions::main(format!("{group}{n}"))
        .title(format!("Tab {n}"))
        .size(gpui::size(px(size.0), px(size.1)))
        .tab_group(group.to_owned());
    let (close_log, new_log, move_log, group) = (log.clone(), log.clone(), log.clone(), group.to_owned());
    let id = app
        .open_window(options, move |window, cx| {
            window.on_should_close(move |window, _| {
                let mut log = close_log.borrow_mut();
                log.closes.push(window.id());
                !log.held.contains(&window.id())
            });
            window.on_frame_changed(move |w, _| move_log.borrow_mut().moved.push((w.id(), w.origin())));
            window.on_new_tab(move |window, cx| {
                new_log.borrow_mut().new_tabs.push(window.id());
                let n = new_log.borrow().opened.len() + 1;
                open_tab(cx, &group, n, size, &new_log);
            });
            cx.new(|_| Page { n })
        })
        .id();
    log.borrow_mut().opened.push(id);
    id
}

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    log: Shared,
    t: Vec<WindowId>,
    u: Vec<WindowId>,
}

/// `t` tabs of group "t" at 640x480 and `u` of group "u" at 1000x300.
fn open(t: usize, u: usize, single_canvas: bool) -> Rig {
    let mut cx = headless();
    let log: Shared = Rc::default();
    type Ids = Rc<RefCell<(Vec<WindowId>, Vec<WindowId>)>>;
    let (l, ids): (Shared, Ids) = (log.clone(), Rc::default());
    let out = ids.clone();
    let host = cx.update(|cx| {
        GpuiHost::builder().single_canvas(single_canvas).quit_when_empty(false).start(cx, move |app| {
            for n in 1..=t {
                let id = open_tab(app, "t", n, (640., 480.), &l);
                out.borrow_mut().0.push(id);
            }
            for n in 1..=u {
                let id = open_tab(app, "u", 100 + n, (1000., 300.), &l);
                out.borrow_mut().1.push(id);
            }
        })
    });
    settle(&mut cx, &host);
    let (t, u) = ids.borrow().clone();
    Rig { cx, host, log, t, u }
}

impl Rig {
    fn settle(&mut self) {
        settle(&mut self.cx, &self.host);
    }

    fn group(&self, window: WindowId) -> TabGroupInfo {
        self.host.tab_group(window).unwrap_or_else(|| panic!("{window:?} is in no group"))
    }

    fn input(&mut self, window: WindowId, inputs: Vec<SyntheticInput>) {
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                for input in &inputs {
                    app.synthesize(window, input).expect("posted");
                }
            })
        });
        self.settle();
    }

    fn click(&mut self, window: WindowId, at: Point) {
        self.press(window, at, MouseButton::Left);
    }

    fn press(&mut self, window: WindowId, at: Point, button: MouseButton) {
        let inputs = [PointerPhase::Down, PointerPhase::Up]
            .into_iter()
            .map(|phase| SyntheticInput::Pointer { phase, at, button, click_count: 1 })
            .collect();
        self.input(window, inputs);
    }

    fn drag(&mut self, window: WindowId, from: Point, to: Point) {
        self.input(window, vec![SyntheticInput::Drag { from, to, steps: 12 }]);
    }

    /// A finger that drags sideways and is then taken away.
    #[cfg(target_os = "linux")]
    fn finger(&mut self, window: WindowId, from: Point) {
        use gpui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};
        let handle = self.handle(window);
        for (phase, by) in [(TouchPhase::Started, 0.), (TouchPhase::Moved, 30.), (TouchPhase::Cancelled, 30.)] {
            let position = point(px(from.x + by), px(from.y));
            let event = TouchEvent { id: TouchId(1), phase, position, ..Default::default() };
            self.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Touch(event), cx));
            });
            self.settle();
        }
    }

    fn tab(&self, window: WindowId, tab: WindowId) -> Rect {
        let g = self.group(window);
        let i = g.tabs.iter().position(|t| *t == tab).expect("tab in group");
        g.layout.tabs[i]
    }

    fn handle(&self, window: WindowId) -> gpui::AnyWindowHandle {
        self.host.window_handle(window).expect("open")
    }

    /// The GPUI window's bounds on screen.
    fn bounds(&mut self, window: WindowId) -> Rect {
        let handle = self.handle(window);
        let b = self.cx.update(|cx| handle.update(cx, |_, w, _| w.bounds())).expect("window");
        Rect::new(b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(), b.size.height.as_f32())
    }

    fn page(&self, window: WindowId, n: usize) -> Option<SemanticNode> {
        by_test_id(&self.host, window, &format!("page-{n}"))
    }
}

use nd_backend_gpui::TabGroup as TabGroupInfo;

/// OS chrome that draws nothing and keeps what the backend tells it.
#[derive(Clone, Default)]
struct Frame {
    insets: TitlebarInsets,
    /// The row the window controls centre in.
    row: Rc<Cell<Rect>>,
    title_height: Rc<Cell<f32>>,
    /// The frame's time, once a test steps it.
    time: Rc<Cell<Option<f64>>>,
}

impl nd_backend_gpui::OsHooks for Frame {
    fn frame_time(&self, _: &nd_backend_gpui::FrameRequest, _: &gpui::Window) -> Option<nd_ui::FrameTime> {
        self.time.get().map(|target| nd_ui::FrameTime { target, ..Default::default() })
    }

    fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
        Some(self.insets)
    }

    fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
        Some(47.)
    }

    fn window_controls(&self, cx: &nd_backend_gpui::ChromeContext, _: &mut gpui::Window) -> Option<gpui::AnyElement> {
        use gpui::{IntoElement as _, Styled as _};
        let row = self.row.clone();
        let place = gpui::canvas(
            move |b, _, _| {
                let (at, size) = (b.origin, b.size);
                row.set(Rect::new(at.x.as_f32(), at.y.as_f32(), size.width.as_f32(), size.height.as_f32()));
            },
            |_, (), _, _| {},
        );
        let place = place.absolute().top_0().left_0().right_0();
        Some(if cx.fills_title_row { place.bottom(px(1.)) } else { place.h(px(46.)) }.into_any_element())
    }

    fn window_overlay(
        &self,
        _: WindowId,
        _: nd_backend_gpui::Look,
        title_height: f32,
        _: &mut gpui::Window,
    ) -> Option<gpui::AnyElement> {
        self.title_height.set(title_height);
        None
    }
}

/// A window whose only title row is its sidebar's, and a panel with one of its own.
struct Folding {
    edge: bool,
    panel: bool,
}

impl Render for Folding {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel.then(|| panel("panel").child(titlebar().title("Panel")));
        // Tracking the pointer keeps state under the div's own id, as an app's header may.
        let top = v_flex().on_hover(|_, _, _| {}).child(titlebar().title("Places"));
        let places = sidebar().width(px(220.)).child(top).child(div().id("places").h(px(40.)));
        scaffold()
            .sidebar(if self.edge { places.collapsed(true).edge_reveal() } else { places })
            .content(div().id("page").size_full().children(panel))
    }
}

struct FoldingRig {
    r: Rig,
    frame: Frame,
    shown: WindowId,
    view: Entity<Folding>,
}

fn theme(preset: nd_theme::Preset, reduce_motion: bool) -> nd_theme::ThemeRegistry {
    let mut theme = nd_theme::ThemeRegistry::new(preset);
    let mut os = theme.os().clone();
    os.metrics.reduce_motion = Some(reduce_motion);
    theme.set_os(os);
    theme
}

/// `count` tabs of [`Folding`] at 800x600, the last one shown.
fn open_folding(insets: TitlebarInsets, preset: nd_theme::Preset, count: usize, edge: bool) -> FoldingRig {
    let mut cx = headless();
    let frame = Frame { insets, ..Frame::default() };
    let mut views = Vec::new();
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).hooks(frame.clone()).start(cx, |app| {
            for n in 0..count {
                let options = WindowOptions::main(format!("t{n}")).size(gpui::size(px(800.), px(600.)));
                let handle = app.open_window(options.tab_group("t"), |window, cx| {
                    if count == 2 {
                        window.on_new_tab(|_, _| {});
                    }
                    cx.new(|_| Folding { edge, panel: false })
                });
                views.push((handle.id(), handle.root().clone()));
            }
        })
    });
    host.backend().set_theme(theme(preset, true));
    let t = views.iter().map(|(id, _)| *id).collect();
    let (shown, view) = views.pop().expect("tabs");
    let mut r = Rig { cx, host, log: Shared::default(), t, u: vec![] };
    r.settle();
    FoldingRig { r, frame, shown, view }
}

impl FoldingRig {
    fn resize(&mut self, width: f32) {
        let handle = self.r.handle(self.shown);
        resize(&mut self.r.cx, handle, width);
        self.r.settle();
    }

    fn toggle_sidebar(&mut self) {
        let (r, shown) = (&mut self.r, self.shown);
        r.cx.update(|cx| r.host.update(cx, |app| app.window_command(shown, WindowCommand::ToggleSidebar)));
        r.settle();
    }

    fn show_panel(&mut self, on: bool) {
        let (r, view) = (&mut self.r, &self.view);
        r.cx.update(|cx| r.host.update(cx, |app| view.update(app, |v, cx| (v.panel = on, cx.notify()).1)));
        r.settle();
    }

    /// Takes the pointer to the window's leading edge, or off it and the sidebar it revealed.
    fn reveal_sidebar(&mut self, on: bool) {
        // The headless pointer starts on the edge, and hiding waits out a grace.
        for (x, y) in if on { [(290., 300.), (2., 300.)] } else { [(290., 300.), (290., 301.)] } {
            let at = Point { x, y };
            let input =
                SyntheticInput::Pointer { phase: PointerPhase::Move, at, button: MouseButton::Left, click_count: 0 };
            self.r.input(self.shown, vec![input]);
            self.r.cx.advance_clock(std::time::Duration::from_millis(270));
            self.r.settle();
        }
        let places = by_test_id(&self.r.host, self.shown, "places").is_some_and(|n| n.visible);
        assert_eq!(places, on, "the edge reveals the sidebar");
    }

    /// What is wrong with the tab bar as the top row of a window `width` wide.
    fn astray(&mut self, width: f32) -> Vec<String> {
        let mut wrong = Vec::new();
        let TitlebarInsets { leading, trailing, .. } = self.frame.insets;
        let layout = self.r.group(self.shown).layout;
        let bar = layout.bar.expect("tab bar");
        if (bar.origin, bar.size.width) != (Point::default(), width) {
            wrong.push(format!("the bar is at {bar:?}"));
        }
        let closes = layout.closes.iter().flatten();
        for part in layout.tabs.iter().chain(closes).chain(&layout.add).chain(&layout.overview) {
            if part.origin.x < leading || part.origin.x + part.size.width > width - trailing {
                wrong.push(format!("{part:?} is under the window controls"));
            }
        }
        let page = by_test_id(&self.r.host, self.shown, "page").and_then(|n| n.bounds).expect("laid out");
        if page != Rect::new(0., bar.size.height, width, 600. - bar.size.height) {
            wrong.push(format!("the page is at {page:?}"));
        }
        let size = self.r.bounds(self.shown).size;
        if size != (Size { width, height: 600. }) {
            wrong.push(format!("the window is {size:?}"));
        }
        let row = self.frame.row.get();
        if row != Rect::new(0., 0., width, bar.size.height - 1.) {
            wrong.push(format!("the controls centre in {row:?}"));
        }
        wrong
    }

    /// Lets the tabs' highlight move, from a frame at `at` seconds on.
    fn animate(&mut self, at: f64) {
        self.frame.time.set(Some(at));
        self.r.host.backend().set_theme(theme(nd_theme::Preset::Adwaita, false));
        self.r.settle();
    }

    /// Puts the sidebar away in each tab, which leaves the tab bar as the top row of them all.
    fn fold_every_tab(&mut self) {
        for tab in self.r.t.clone() {
            self.select(tab);
            self.toggle_sidebar();
        }
    }

    fn step(&mut self, seconds: f64) {
        self.frame.time.set(self.frame.time.get().map(|t| t + seconds));
        self.r.settle();
    }

    fn select(&mut self, tab: WindowId) {
        let r = &mut self.r;
        r.cx.update(|cx| r.host.update(cx, |app| app.activate_window(tab)));
        r.settle();
        self.shown = tab;
    }

    fn close(&mut self, tab: WindowId) {
        let r = &mut self.r;
        r.cx.update(|cx| r.host.update(cx, |app| app.close_window(tab)));
        r.settle();
        r.t.retain(|t| *t != tab);
        self.shown = r.group(r.t[0]).selected;
    }

    fn highlight(&mut self) -> Option<(f32, f32)> {
        let bar = self.r.group(self.shown).layout.bar.expect("tab bar");
        let handle = self.r.handle(self.shown);
        let image = self.r.cx.capture_screenshot(handle).expect("frame");
        let scale = self.r.cx.update(|cx| handle.update(cx, |_, w, _| w.scale_factor())).expect("window");
        filled(&image, scale, bar, bar.origin.y + 7.)
    }

    /// The shown tab, as far as it shows.
    fn shown_tab(&self) -> Option<(f32, f32)> {
        let tab = self.r.tab(self.shown, self.shown);
        (tab.size.width > 0.).then_some((tab.origin.x, tab.origin.x + tab.size.width))
    }
}

/// The part of `bar` that is not its background at `y`, which runs above the titles and the
/// separators. The row over the tabs shows the background, and a docked sidebar's edge the last
/// column.
fn filled(image: &image::RgbaImage, scale: f32, bar: Rect, y: f32) -> Option<(f32, f32)> {
    let row = (y * scale) as u32;
    let (from, to) = ((bar.origin.x * scale) as u32, ((bar.origin.x + bar.size.width - 1.) * scale) as u32);
    let background = *image.get_pixel((from + to) / 2, ((bar.origin.y + 1.) * scale) as u32);
    let mut other = (from..to).filter(|x| *image.get_pixel(*x, row) != background);
    let first = other.next()?;
    Some((first as f32 / scale, (other.next_back().unwrap_or(first) + 1) as f32 / scale))
}

/// Within the corner a rounded fill leaves out.
fn over(a: Option<(f32, f32)>, b: Option<(f32, f32)>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a.0 - b.0).abs() <= 3. && (a.1 - b.1).abs() <= 3.,
        (a, b) => a.or(b).is_none_or(|(from, to)| to - from <= 6.),
    }
}

mod gate_m6 {
    use super::*;

    /// Both the title bar of a lone tab and the free part of the strip above the content are
    /// handles, though neither is in the window's tree.
    #[cfg(target_os = "linux")]
    pub fn the_title_bar_and_the_tab_strip_move_the_window() {
        #[derive(Clone, Default)]
        struct Moves(Rc<std::cell::Cell<usize>>);
        impl nd_backend_gpui::OsHooks for Moves {
            fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
                Some(47.)
            }
            fn start_window_move(&self, _: &mut gpui::Window) {
                self.0.set(self.0.get() + 1);
            }
        }
        let moves = Moves::default();
        let mut cx = headless();
        let log = Shared::default();
        let hooks = moves.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(hooks).start(cx, |app| {
                open_tab(app, "t", 1, (700., 403.), &log);
            })
        });
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        let mut r = Rig { cx, host, log, t: vec![], u: vec![] };
        r.settle();
        let first = r.log.borrow().opened[0];
        r.drag(first, Point { x: 100., y: 20. }, Point { x: 160., y: 20. });
        assert_eq!(moves.0.take(), 1, "the title bar");
        r.cx.update(|cx| r.host.update(cx, |app| assert!(app.request_new_tab(first))));
        r.settle();
        let group = r.group(first);
        // Above the tabs, in the bar's own padding.
        let tab = group.layout.tabs[0];
        let at = Point { x: tab.origin.x + tab.size.width / 2., y: 2. };
        r.drag(group.selected, at, Point { x: at.x + 30., ..at });
        assert_eq!(moves.0.take(), 1, "the tab strip");
        r.drag(group.selected, center(&tab), Point { x: center(&tab).x + 30., ..center(&tab) });
        assert_eq!(moves.0.take(), 0, "a tab keeps its drag");
        r.finger(group.selected, at);
        assert_eq!(moves.0.take(), 1, "the tab strip under a finger");
        r.finger(group.selected, center(&tab));
        assert_eq!(moves.0.take(), 0, "a tab keeps the finger too");
    }

    pub fn the_tab_bar_replaces_the_automatic_header() {
        struct ClientDecorated;
        impl nd_backend_gpui::OsHooks for ClientDecorated {
            fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
                Some(47.)
            }
        }

        let mut cx = headless();
        let log = Shared::default();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(ClientDecorated).start(cx, |app| {
                open_tab(app, "t", 1, (700., 403.), &log);
            })
        });
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        let mut r = Rig { cx, host, log, t: vec![], u: vec![] };
        r.settle();
        let first = r.log.borrow().opened[0];
        let check = |r: &mut Rig, id, header| {
            let frame = r.bounds(id).size;
            let content = r.host.read(|app| app.window(id).expect("tab").viewport_size());
            assert_eq!((frame.width, frame.height, content.width, content.height), (700., 403. + header, 700., 403.));
        };
        let add = |r: &mut Rig| {
            r.cx.update(|cx| r.host.update(cx, |app| assert!(app.request_new_tab(first))));
            r.settle();
            r.group(first).selected
        };
        check(&mut r, first, 47.);
        let second = add(&mut r);
        let bar = r.group(first).layout.bar.expect("tab bar");
        check(&mut r, second, bar.size.height);
        r.cx.update(|cx| r.host.update(cx, |app| app.close_window(second)));
        r.settle();
        check(&mut r, first, 47.);

        let torn = add(&mut r);
        let from = center(&r.tab(first, torn));
        r.drag(torn, from, Point { x: from.x, y: from.y + 200. });
        assert_ne!(r.handle(torn), r.handle(first));
        check(&mut r, torn, 47.);
        check(&mut r, first, 47.);
    }

    /// The header is recorded for the window, not only for the tab it was drawn for.
    pub fn a_tab_never_selected_takes_a_new_content_size() {
        let mut cx = headless();
        let log = Shared::default();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(Frame::default()).start(cx, |app| {
                for n in 1..=3 {
                    open_tab(app, "t", n, (700., 403.), &log);
                }
            })
        });
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        let mut r = Rig { cx, host, log, t: vec![], u: vec![] };
        r.settle();
        let opened = r.log.borrow().opened.clone();
        let (never, shown) = (opened[1], opened[2]);
        assert_eq!(r.group(shown).selected, shown);
        let bar = r.group(shown).layout.bar.expect("tab bar").size.height;
        r.cx.update(|cx| r.host.update(cx, |app| app.set_window_size(never, gpui::size(px(800.), px(500.)))));
        r.settle();
        let frame = r.bounds(shown).size;
        assert_eq!((frame.width, frame.height), (800., 500. + bar));
    }

    /// Nautilus' order: the tab bar under the content's own header bar, so the window controls
    /// stay in the header row on whichever side `button-layout` puts them.
    pub fn tabs_go_under_the_split_headers() {
        struct Controls(TitlebarInsets);
        impl nd_backend_gpui::OsHooks for Controls {
            fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
                Some(self.0)
            }

            fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
                Some(47.)
            }
        }
        struct Split;
        impl Render for Split {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                scaffold()
                    .toolbar(toolbar().title("Files").sidebar_toggle().flexible_space().item(button("new", "New")))
                    .sidebar(sidebar().width(px(220.)).child(div().id("places").size_full()))
                    .content(div().id("page").size_full())
            }
        }

        for (leading, trailing) in [(0., 114.), (114., 0.), (40., 80.)] {
            let mut cx = headless();
            let ids: Rc<RefCell<Vec<WindowId>>> = Rc::default();
            let out = ids.clone();
            let host = cx.update(|cx| {
                let hooks = Controls(TitlebarInsets { leading, trailing, height: 46. });
                GpuiHost::builder().quit_when_empty(false).hooks(hooks).start(cx, move |app| {
                    for id in ["a", "b"] {
                        let options = WindowOptions::main(id).size(gpui::size(px(800.), px(600.))).tab_group("t");
                        out.borrow_mut().push(app.open_window(options, |_, cx| cx.new(|_| Split)).id());
                    }
                })
            });
            host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
            let t = ids.borrow().clone();
            let mut r = Rig { cx, host, log: Shared::default(), t: t.clone(), u: vec![] };
            r.settle();
            let bounds = |r: &Rig, id: &str| by_test_id(&r.host, t[1], id).and_then(|n| n.bounds).expect("laid out");
            let layout = r.group(t[1]).layout;
            let bar = layout.bar.expect("tab bar");
            let (content, page) = (bounds(&r, "nd-content"), bounds(&r, "page"));
            assert_eq!((bar.origin.x, bar.origin.y, bar.size.width), (content.origin.x, 47., content.size.width));
            assert_eq!((page.origin.y, page.size.height), (47. + bar.size.height, 600. - 47. - bar.size.height));
            assert_eq!(bounds(&r, "nd-sidebar").origin.y, 0., "the sidebar keeps its own header");
            assert_eq!(r.bounds(t[1]).size, Size { width: 800., height: 600. });
            for part in layout.tabs.iter().chain(&layout.overview) {
                let over = part.origin.x < leading || part.origin.x + part.size.width > 800. - trailing;
                assert!(!over || part.origin.y >= 46., "{part:?} is under the window controls");
            }
            r.click(t[1], center(&layout.tabs[0]));
            assert_eq!(r.group(t[1]).selected, t[0], "a tab in the pane takes the press");
        }
    }

    /// With its title row in a pane that is away, a window's tab bar is its top row, beside the
    /// controls. No panel over the content takes the bar along.
    pub fn tabs_keep_clear_of_the_controls_when_the_title_row_folds() {
        let mut failed = Vec::new();
        for ((leading, trailing), count) in
            [(0., 114.), (114., 0.), (40., 80.)].into_iter().flat_map(|sides| [(sides, 2), (sides, 12)])
        {
            let insets = TitlebarInsets { leading, trailing, height: 46. };
            let mut f = open_folding(insets, nd_theme::Preset::Adwaita, count, false);
            let mut check = |f: &mut FoldingRig, width: f32, when: &str| {
                let case = format!("{when}, {width} wide, controls {leading} and {trailing}, {count} tabs");
                failed.extend(f.astray(width).into_iter().map(|wrong| format!("{case}: {wrong}")));
            };
            let bar = f.r.group(f.shown).layout.bar.expect("tab bar");
            assert!(bar.origin.y >= 46., "under the sidebar's title row");
            f.toggle_sidebar();
            for width in [800., 480., 360., 300.] {
                f.resize(width);
                check(&mut f, width, "sidebar away");
                f.show_panel(true);
                check(&mut f, width, "panel open");
                f.show_panel(false);
                if width < 540. {
                    f.toggle_sidebar();
                    check(&mut f, width, "sidebar over the content");
                    f.toggle_sidebar();
                }
            }
            let first = center(&f.r.group(f.shown).layout.tabs[0]);
            f.r.click(f.shown, first);
            if f.r.group(f.shown).selected != f.r.t[0] {
                failed
                    .push(format!("the first of {count} tabs beside controls {leading} and {trailing} takes no press"));
            }
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    pub fn tabs_stay_put_when_the_edge_reveals_the_sidebar() {
        let mut failed = Vec::new();
        for (leading, trailing) in [(0., 114.), (114., 0.), (40., 80.)] {
            let insets = TitlebarInsets { leading, trailing, height: 46. };
            let mut f = open_folding(insets, nd_theme::Preset::Adwaita, 2, true);
            for width in [800., 300.] {
                f.resize(width);
                for (on, when) in [(false, "away"), (true, "revealed")] {
                    f.reveal_sidebar(on);
                    let case = format!("sidebar {when}, {width} wide, controls {leading} and {trailing}");
                    failed.extend(f.astray(width).into_iter().map(|wrong| format!("{case}: {wrong}")));
                }
            }
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    /// A title row on a panel over the content is not the window's: OS chrome sizes its caption
    /// buttons by the height it is given.
    pub fn a_panels_title_row_stays_out_of_the_windows_title_height() {
        use nd_theme::Preset::{Adwaita, Fluent};
        let mut failed = Vec::new();
        for (preset, count) in [(Fluent, 1), (Fluent, 2), (Adwaita, 1), (Adwaita, 2)] {
            let mut check = |f: &FoldingRig, when: &str| {
                let height = f.frame.title_height.get();
                if height != 0. {
                    failed.push(format!("{preset:?}, {count} tabs, {when}: {height}"));
                }
            };
            let mut f = open_folding(TitlebarInsets::default(), preset, count, false);
            assert!(f.frame.title_height.get() >= 46., "{preset:?}: the docked sidebar's row is the window's");
            f.resize(480.);
            check(&f, "sidebar away");
            f.toggle_sidebar();
            assert!(by_test_id(&f.r.host, f.shown, "places").is_some_and(|n| n.visible));
            check(&f, "sidebar over the content");
            f.toggle_sidebar();
            f.show_panel(true);
            check(&f, "panel open");

            let mut f = open_folding(TitlebarInsets::default(), preset, count, true);
            f.reveal_sidebar(false);
            check(&f, "edge sidebar away");
            f.reveal_sidebar(true);
            check(&f, "edge sidebar revealed");
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    /// The highlight travels between tabs beside the window controls and under a title row, cut
    /// off where the tabs are.
    pub fn the_tab_highlight_slides_clear_of_the_controls() {
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for (leading, trailing) in [(0., 114.), (114., 0.), (40., 80.)] {
            for (count, width) in [(3, 800.), (3, 300.), (30, 480.), (30, 300.)] {
                for top_row in [true, false] {
                    if !top_row && width < 540. {
                        continue;
                    }
                    let insets = TitlebarInsets { leading, trailing, height: 46. };
                    let mut f = open_folding(insets, nd_theme::Preset::Adwaita, count, false);
                    if top_row {
                        f.fold_every_tab();
                    }
                    f.resize(width);
                    f.animate(1000.);
                    let (first, second, last) = (f.r.t[0], f.r.t[1], f.r.t[count - 1]);
                    f.select(first);
                    f.step(1.);
                    let room = if top_row { (leading, width - trailing) } else { (0., width) };
                    for to in [last, first, second, last] {
                        let case = format!(
                            "controls {leading} and {trailing}, {count} tabs, {width} wide, top row {top_row}, to {:?}",
                            f.r.t.iter().position(|t| *t == to)
                        );
                        let from = f.shown_tab();
                        f.select(to);
                        let mut frames = vec![f.highlight()];
                        for _ in 0..4 {
                            f.step(0.017);
                            frames.push(f.highlight());
                        }
                        f.step(1.);
                        let (end, tab) = (f.highlight(), f.shown_tab());
                        if !over(frames[0], from) {
                            failed.push(format!("{case}: starts at {:?}, not {from:?}", frames[0]));
                        }
                        if !over(end, tab) {
                            failed.push(format!("{case}: ends at {end:?}, not {tab:?}"));
                        }
                        if frames[2] == frames[0] || frames[2] == end {
                            failed.push(format!("{case}: jumps, {frames:?}"));
                        }
                        frames.push(end);
                        if frames.iter().flatten().any(|(a, b)| *a < room.0 || *b > room.1) {
                            failed.push(format!("{case}: leaves {room:?}, {frames:?}"));
                        }
                    }
                }
            }
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    /// A tab that moves because another closed takes the highlight along; closing the selected
    /// one sends it to the tab that takes over.
    pub fn the_tab_highlight_follows_its_tab_when_others_close() {
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for (count, width) in [(4, 800.), (4, 300.), (14, 480.)] {
            let insets = TitlebarInsets { leading: 40., trailing: 80., height: 46. };
            let mut f = open_folding(insets, nd_theme::Preset::Adwaita, count, false);
            f.fold_every_tab();
            f.resize(width);
            f.animate(1000.);
            let mut expect = |f: &mut FoldingRig, tab: Option<(f32, f32)>, when: &str| {
                let at = f.highlight();
                if tab.is_none() || !over(at, tab) {
                    failed.push(format!("{count} tabs, {width} wide, {when}: {at:?}, not {tab:?}"));
                }
            };
            f.select(f.r.t[2]);
            f.step(1.);
            let tab = f.shown_tab();
            expect(&mut f, tab, "at rest");
            f.close(f.r.t[0]);
            let tab = f.shown_tab();
            expect(&mut f, tab, "a tab before it closed");
            f.close(*f.r.t.last().expect("tab"));
            let tab = f.shown_tab();
            expect(&mut f, tab, "the last tab closed");
            while f.r.t.len() > 2 {
                let before = f.shown_tab();
                f.close(f.shown);
                expect(&mut f, before, "leaving the closed tab");
                f.step(1.);
                let tab = f.shown_tab();
                expect(&mut f, tab, "the selected tab closed");
            }
            f.close(f.shown);
            f.step(1.);
            assert!(f.r.group(f.shown).layout.bar.is_none());
            let view = &f.view;
            let (r, view) = (&mut f.r, view.clone());
            let joined = r.cx.update(|cx| {
                r.host.update(cx, |app| {
                    let options = WindowOptions::main("late").size(gpui::size(px(800.), px(600.)));
                    app.open_window(options.tab_group("t"), |_, _| view).id()
                })
            });
            r.settle();
            r.t.push(joined);
            f.shown = joined;
            let tab = f.shown_tab();
            expect(&mut f, tab, "a second tab joined");
        }
        for (style, preset) in [
            (TabStyle::Strip, nd_theme::Preset::Adwaita),
            (TabStyle::Automatic, nd_theme::Preset::Adwaita),
            (TabStyle::Strip, nd_theme::Preset::Fluent),
            (TabStyle::Automatic, nd_theme::Preset::Fluent),
        ] {
            let mut s = strip(style);
            s.host.backend().set_theme(theme(preset, false));
            s.settle();
            s.click(center(&s.layout().tabs[2]));
            // The pointer is over no tab, so none shows a hover fill.
            let away = Point { x: 600., y: 200. };
            s.press(away, MouseButton::Left);
            s.time.set(1001.);
            s.settle();
            s.state.borrow_mut().closed.push("a");
            let window = s.host.window_handle(s.window).expect("open");
            s.cx.update(|cx| s.host.update(cx, |app| app.refresh_window(s.window)));
            s.settle();
            let moved = s.cx.capture_screenshot(window).expect("frame");
            assert_eq!(s.layout().tabs.len(), 2);
            s.time.set(1003.);
            s.settle();
            if moved != s.cx.capture_screenshot(window).expect("frame") {
                failed.push(format!("{preset:?} {style:?}: the highlight trails its tab"));
            }
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    /// Moving the selected tab while its highlight is still on the way puts the highlight on it.
    pub fn the_tab_highlight_stays_on_a_reordered_tab() {
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for (from, to) in [(0, 3), (3, 0), (1, 2)] {
            let mut f = open_folding(TitlebarInsets::default(), nd_theme::Preset::Adwaita, 4, false);
            f.fold_every_tab();
            f.animate(1000.);
            let t = f.r.t.clone();
            f.select(t[3 - from]);
            f.step(1.);
            let tabs = f.r.group(f.shown).layout.tabs;
            let (start, end) = (center(&tabs[from]), &tabs[to]);
            let end = Point { x: end.origin.x + if to > from { end.size.width - 4. } else { 4. }, y: start.y };
            f.r.drag(f.shown, start, end);
            f.shown = t[from];
            let g = f.r.group(f.shown);
            assert_eq!((g.selected, g.tabs[to]), (t[from], t[from]), "the drag selects and moves the tab");
            for _ in 0..3 {
                let (at, tab) = (f.highlight(), f.shown_tab());
                if !over(at, tab) {
                    failed.push(format!("window tab {from} to {to}: {at:?}, not {tab:?}"));
                }
                f.step(0.017);
            }
            let (rest, next) = (f.shown_tab(), g.tabs[from]);
            f.select(next);
            let start = f.highlight();
            f.step(0.034);
            let mid = f.highlight();
            if !over(start, rest) || over(mid, rest) || over(mid, f.shown_tab()) {
                failed.push(format!("window tab {from} to {to}: then slides from {start:?} over {mid:?}"));
            }
        }
        for style in [TabStyle::Strip, TabStyle::Automatic] {
            for preset in [nd_theme::Preset::Adwaita, nd_theme::Preset::Fluent] {
                let mut s = strip(style);
                s.host.backend().set_theme(theme(preset, false));
                s.settle();
                s.click(center(&s.layout().tabs[2]));
                s.press(Point { x: 600., y: 200. }, MouseButton::Left);
                s.state.borrow_mut().reversed = true;
                let window = s.host.window_handle(s.window).expect("open");
                s.cx.update(|cx| s.host.update(cx, |app| app.refresh_window(s.window)));
                s.settle();
                let moved = s.cx.capture_screenshot(window).expect("frame");
                s.time.set(1003.);
                s.settle();
                if moved != s.cx.capture_screenshot(window).expect("frame") {
                    failed.push(format!("{preset:?} {style:?}: the highlight trails its tab"));
                }
            }
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    /// Document tabs keep the highlight off the add button however far the window shrank under
    /// it, and Fluent's keep the ears of a selected tab at either end.
    pub fn a_strips_highlight_stays_off_the_add_button() {
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for preset in [nd_theme::Preset::Adwaita, nd_theme::Preset::Fluent] {
            for width in [350., 260., 180.] {
                let mut s = strip(TabStyle::Strip);
                s.host.backend().set_theme(theme(preset, false));
                s.settle();
                let window = s.host.window_handle(s.window).expect("open");
                s.click(center(&s.layout().tabs[2]));
                s.time.set(1001.);
                s.settle();
                s.click(center(&s.layout().tabs[0]));
                resize(&mut s.cx, window, width);
                let frame = |s: &mut StripRig, t: f64| {
                    s.time.set(1001. + t);
                    s.settle();
                    s.cx.capture_screenshot(window).expect("frame")
                };
                let moving = [0., 0.017, 0.034, 0.051].map(|t| frame(&mut s, t));
                let rest = frame(&mut s, 2.);
                let layout = s.layout();
                let (add, bar) = (layout.add.expect("add button"), layout.bar.expect("bar"));
                let scale = rest.width() as f32 / width;
                let beyond = |image: &image::RgbaImage| {
                    let (x, y) = ((add.origin.x * scale) as u32, (bar.origin.y * scale) as u32);
                    let (to, height) = (((bar.origin.x + bar.size.width) * scale) as u32, bar.size.height * scale);
                    image::imageops::crop_imm(image, x, y, to - x, height as u32).to_image()
                };
                let over = moving.iter().filter(|image| beyond(image) != beyond(&rest)).count();
                if over > 0 {
                    failed.push(format!("{preset:?}, {width} wide: over the add button in {over} of 4 frames"));
                }
            }
        }
        let mut s = strip(TabStyle::Strip);
        s.host.backend().set_theme(theme(nd_theme::Preset::Fluent, true));
        s.settle();
        let window = s.host.window_handle(s.window).expect("open");
        let ears = [0, 2].map(|i| {
            s.click(center(&s.layout().tabs[i]));
            let image = s.cx.capture_screenshot(window).expect("frame");
            let scale = image.width() as f32 / 640.;
            let tab = s.layout().tabs[i];
            let y = ((tab.origin.y + tab.size.height - 1.) * scale) as u32;
            let (left, right) = (tab.origin.x - 1., tab.origin.x + tab.size.width + 0.5);
            let fill = *image.get_pixel(((tab.origin.x + 4.) * scale) as u32, y);
            [left, right].map(|x| *image.get_pixel((x * scale) as u32, y) == fill)
        });
        if ears.iter().flatten().any(|ear| !*ear) {
            failed.push(format!("the ears of the first and the last tab: {ears:?}"));
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    pub fn every_tab_knows_the_windows_origin() {
        let mut r = open(2, 0, false);
        let (first, second) = (r.t[0], r.t[1]);
        let origin = |r: &Rig, id| r.host.read(|app| app.window(id).expect("tab").origin());
        let on_screen = |r: &mut Rig, id| Some(r.bounds(id).origin);
        assert_eq!(origin(&r, second), on_screen(&mut r, second), "a tab joins at its window's place");

        let log = r.log.clone();
        let third = r.cx.update(|cx| r.host.update(cx, |app| open_tab(app, "t", 3, (640., 480.), &log)));
        r.settle();
        let moved = || std::mem::take(&mut log.borrow_mut().moved);
        moved();

        let handle = r.handle(first);
        let here = on_screen(&mut r, first);
        r.cx.update(|cx| {
            handle.update(cx, |_, w, cx| (w.resize(gpui::size(px(700.), px(500.))), w.bounds_changed(cx)))
        })
        .expect("window");
        r.settle();
        assert_eq!(moved(), [(third, here)], "the shown tab resized where the window is");

        // The headless platform cannot move a window, so the tabs are told a stale place instead.
        let elsewhere = Point { x: 1., y: 1. };
        let nudge = |r: &mut Rig| {
            r.cx.update(|cx| {
                r.host.update(cx, |app| [first, second, third].map(|id| app.set_window_origin(id, elsewhere)));
                handle.update(cx, |_, w, cx| w.bounds_changed(cx)).expect("window");
            });
            r.settle();
        };
        nudge(&mut r);
        assert_eq!(moved(), [(first, here), (second, here), (third, here)], "the shown tab hears it last");

        // The tab the window opened for leaves it.
        let from = center(&r.tab(first, first));
        r.drag(third, from, Point { x: from.x, y: from.y + 240. });
        let there = on_screen(&mut r, first);
        assert_ne!(there, here);
        assert!(moved().contains(&(first, there)), "tearing off moves it");
        assert_eq!(origin(&r, first), there);
        nudge(&mut r);
        assert_eq!(
            moved(),
            [(third, here), (second, here)],
            "only the tabs still in the window, now showing the second"
        );
        assert_eq!(origin(&r, first), Some(elsewhere));

        // Back onto the bar it left.
        r.cx.update(|cx| r.host.update(cx, |app| app.set_window_origin(first, there.expect("bounds"))));
        r.cx.update(|cx| {
            r.host.update(cx, |app| {
                app.activate_window(first);
                app.flush_effects();
                open_tab(app, "t", 4, (640., 480.), &log)
            })
        });
        r.settle();
        moved();
        let bar = r.group(second).layout.bar.expect("bar");
        let (at, to) = (there.expect("bounds"), here.expect("bounds"));
        let from = center(&r.tab(first, first));
        r.drag(first, from, Point { x: to.x - at.x + bar.origin.x + 8., y: to.y - at.y + center(&bar).y });
        assert_eq!(r.handle(first), handle);
        assert!(moved().contains(&(first, here)), "and so does dropping it on another bar");
    }

    /// Every tab of a crowded bar takes the press at its own middle, whatever its neighbours
    /// have no room for.
    pub fn crowded_tabs_take_their_own_presses() {
        struct Insets(TitlebarInsets);
        impl nd_backend_gpui::OsHooks for Insets {
            fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
                Some(self.0)
            }
        }
        let mut failed = Vec::new();
        for (leading, trailing) in [(0., 0.), (0., 114.), (114., 0.), (40., 80.)] {
            for count in [4, 8, 12] {
                let (mut cx, log) = (headless(), Shared::default());
                let host = cx.update(|cx| {
                    let hooks = Insets(TitlebarInsets { leading, trailing, height: 46. });
                    GpuiHost::builder().quit_when_empty(false).hooks(hooks).start(cx, |app| {
                        for n in 1..=count {
                            open_tab(app, "t", n, (480., 300.), &log);
                        }
                    })
                });
                host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
                let t = log.borrow().opened.clone();
                log.borrow_mut().held.extend(&t);
                let mut r = Rig { cx, host, log, t: t.clone(), u: vec![] };
                let handle = r.handle(t[0]);
                for width in [480., 360., 300.] {
                    resize(&mut r.cx, handle, width);
                    r.settle();
                    for (i, tab) in t.iter().enumerate() {
                        let shown = r.group(t[0]).selected;
                        let layout = r.group(shown).layout;
                        let at = layout.tabs[i];
                        if at.size.width < 1. {
                            continue;
                        }
                        assert!(at.size.width < 72. || layout.closes[i].is_some(), "room for the close button: {at:?}");
                        r.click(shown, center(&at));
                        let closes = std::mem::take(&mut r.log.borrow_mut().closes);
                        let selected = r.group(t[0]).selected;
                        if selected != *tab || !closes.is_empty() {
                            let closed: Vec<_> = closes.iter().map(|c| t.iter().position(|t| t == c)).collect();
                            let selected = t.iter().position(|t| *t == selected);
                            failed.push(format!(
                                "tab {i} of {count}, {width} wide, insets {leading} and {trailing}: \
                                 selected {selected:?}, closed {closed:?}"
                            ));
                        }
                    }
                }
            }
        }
        for preset in [nd_theme::Preset::current(), nd_theme::Preset::Adwaita, nd_theme::Preset::Fluent] {
            for width in [340., 260., 220., 180., 160., 140.] {
                let mut s = strip(TabStyle::Strip);
                s.host.backend().set_theme(theme(preset, false));
                let handle = s.host.window_handle(s.window).expect("open");
                resize(&mut s.cx, handle, width);
                s.settle();
                for (i, id) in [(1, "b"), (2, "c"), (0, "a")] {
                    // Fluent tabs keep a least width and scroll between two buttons, the others
                    // share the strip.
                    if preset == nd_theme::Preset::Fluent {
                        s.wheel(400.);
                        let layout = s.layout();
                        let (back, forward) = (layout.back.expect("back"), layout.forward.expect("forward"));
                        let view = forward.origin.x - back.origin.x - back.size.width;
                        for _ in 0..20 {
                            if s.layout().tabs[i].size.width >= view.min(80.) {
                                break;
                            }
                            s.wheel(-20.);
                        }
                    }
                    s.click(center(&s.layout().tabs[i]));
                    let log = s.take();
                    if log != [format!("select {id}")] {
                        failed.push(format!("{preset:?} strip tab {i}, {width} wide: {log:?}"));
                    }
                }
            }
        }
        assert!(failed.is_empty(), "{} presses went astray:\n{}", failed.len(), failed.join("\n"));
    }

    /// Fluent tabs past the strip's width scroll: a tab selected out of sight comes into view,
    /// the wheel then scrolls freely, and no tab runs over the add button.
    pub fn a_crowded_fluent_strip_scrolls_to_its_selected_tab() {
        let mut s = strip(TabStyle::Strip);
        s.host.backend().set_theme(theme(nd_theme::Preset::Fluent, false));
        let handle = s.host.window_handle(s.window).expect("open");
        resize(&mut s.cx, handle, 240.);
        s.settle();
        assert_eq!(s.layout().tabs[2].size.width, 0., "Gamma starts past the end");
        for (name, i, neighbour) in [("Gamma", 2, 0), ("Alpha", 0, 2)] {
            let node = s.node().id;
            s.cx.update(|cx| s.host.update(cx, |app| app.perform(node, &SemanticAction::SetValue(name.into()))))
                .expect("set");
            s.settle();
            let layout = s.layout();
            assert_eq!(layout.tabs[i].size.width, 102., "{name} shows whole: {layout:?}");
            assert_eq!(layout.tabs[neighbour].size.width, 0., "{layout:?}");
            let end = layout.forward.expect("scroll button").origin.x;
            assert!(layout.tabs.iter().all(|t| t.size.width == 0. || t.origin.x + t.size.width <= end), "{layout:?}");
        }
        s.wheel(-400.);
        assert_eq!(s.layout().tabs[0].size.width, 0., "the wheel leaves the selected tab");
        resize(&mut s.cx, handle, 640.);
        s.settle();
        assert_eq!(s.layout().tabs.iter().filter(|t| t.size.width > 100.).count(), 3, "all fit again");
    }

    /// Selecting a tab that shows whole scrolls nothing, at any width and scroll: a second press
    /// at the same place, just before the close button, lands on the same part of the same tab.
    pub fn selecting_a_whole_fluent_tab_keeps_the_scroll() {
        let mut s = strip(TabStyle::Strip);
        s.host.backend().set_theme(theme(nd_theme::Preset::Fluent, false));
        let handle = s.host.window_handle(s.window).expect("open");
        let (mut failed, mut pressed) = (Vec::new(), 0);
        for width in 200..=400 {
            resize(&mut s.cx, handle, width as f32);
            s.settle();
            for (i, id, turn) in [(1, "b", 400.), (2, "c", -400.), (0, "a", 400.), (1, "b", -400.), (0, "a", 400.)] {
                s.wheel(turn);
                let before = s.layout();
                let tab = before.tabs[i];
                if tab.size.width < 100. || s.state.borrow().selected == id {
                    continue;
                }
                pressed += 1;
                let at = Point { x: tab.origin.x + 62., y: tab.origin.y + 16. };
                s.take();
                s.click(at);
                let first = s.take();
                let after = s.layout();
                s.click(at);
                // The selected tab reaches 1 px over its neighbours, where the view does not cut it.
                let reach = tab.origin.x - after.tabs[i].origin.x;
                let close = |l: &nd_backend_gpui::tab_bar::BarLayout| l.closes[i].map(|r| r.origin.x);
                let kept = close(&after) == close(&before) && (0. ..=1.).contains(&reach);
                if first != [format!("select {id}")] || !kept || !s.take().is_empty() {
                    failed.push(format!("{id}, {width} wide: from {tab:?} to {:?}, {first:?}", after.tabs[i]));
                }
            }
        }
        assert!(pressed > 400, "{pressed} tabs showed whole");
        assert!(failed.is_empty(), "{} of {pressed}: {:#?}", failed.len(), &failed[..failed.len().min(6)]);
    }

    /// WinUI's scroll buttons: there while the tabs do not fit, 50 px a step, held to go on, off
    /// at the end they scroll to. The add button stays outside what scrolls.
    pub fn a_crowded_fluent_strip_has_scroll_buttons() {
        let mut s = strip(TabStyle::Strip);
        s.host.backend().set_theme(theme(nd_theme::Preset::Fluent, false));
        let handle = s.host.window_handle(s.window).expect("open");
        // Three tabs of 100 px and their separators, the add button and the strip's padding.
        for (width, shown) in [(640., false), (353., false), (352., true), (260., true)] {
            resize(&mut s.cx, handle, width);
            s.settle();
            let layout = s.layout();
            assert_eq!((layout.back.is_some(), layout.forward.is_some()), (shown, shown), "{width} wide: {layout:?}");
        }
        let layout = s.layout();
        let (back, forward) = (layout.back.expect("back"), layout.forward.expect("forward"));
        let add = layout.add.expect("+");
        let start = back.origin.x + back.size.width;
        assert_eq!((back.size.width, back.size.height, back.origin.y), (32., 24., add.origin.y));
        assert_eq!(add.origin.x, forward.origin.x + forward.size.width + 6., "beside the scrolled tabs");
        assert!(add.origin.x + add.size.width <= 260., "{layout:?}");
        // Where the second and the third tab start in the row, for how far it is scrolled.
        let scrolled = |s: &StripRig| {
            let tabs = s.layout().tabs;
            let (tab, at) = if tabs[1].origin.x > start { (tabs[1], 107.) } else { (tabs[2], 208.) };
            at - (tab.origin.x - start)
        };
        let end = 3. * 101. + 12. - (forward.origin.x - start);

        s.click(center(&back));
        assert_eq!(scrolled(&s), 0., "nothing before the first tab");
        s.click(center(&forward));
        assert_eq!(scrolled(&s), 50.);
        s.wait(1000);
        assert_eq!(scrolled(&s), 50., "a click is one step");
        s.click(center(&back));
        assert_eq!(scrolled(&s), 0.);

        s.pointer(PointerPhase::Down, center(&forward), MouseButton::Left);
        assert_eq!(scrolled(&s), 50., "at the press");
        s.wait(49);
        assert_eq!(scrolled(&s), 50.);
        s.wait(1);
        assert_eq!(scrolled(&s), 100., "after 50 ms");
        s.wait(99);
        assert_eq!(scrolled(&s), 100.);
        s.pointer(PointerPhase::Move, Point { x: 130., y: 100. }, MouseButton::Left);
        s.wait(1000);
        assert_eq!(scrolled(&s), 100., "not while the pointer is off the button");
        s.pointer(PointerPhase::Move, center(&forward), MouseButton::Left);
        s.wait(100);
        assert_eq!(scrolled(&s), 150., "then every 100 ms");
        s.wait(100);
        assert_eq!(scrolled(&s), end, "to the last tab");
        s.pointer(PointerPhase::Up, center(&forward), MouseButton::Left);
        s.click(center(&forward));
        assert_eq!(scrolled(&s), end, "nothing after the last tab");
        assert_eq!(s.take(), Vec::<String>::new(), "the buttons select nothing");

        s.pointer(PointerPhase::Down, center(&back), MouseButton::Left);
        s.pointer(PointerPhase::Up, Point { x: 130., y: 100. }, MouseButton::Left);
        s.wait(1000);
        assert_eq!(scrolled(&s), end - 50., "a release off the button lets go of it");
        s.click(center(&add));
        assert_eq!(s.take(), ["add"]);

        s.host.backend().set_theme(theme(nd_theme::Preset::Adwaita, false));
        s.settle();
        let layout = s.layout();
        assert_eq!((layout.back, layout.forward), (None, None), "Adwaita's tabs share the strip");
    }

    /// Ctrl-Tab goes around the tabs of a strip and shows the one it selects.
    pub fn ctrl_tab_cycles_a_strips_tabs() {
        use nd_theme::Preset::{Adwaita, Fluent, MacOs};
        for preset in [Fluent, Adwaita] {
            let mut s = strip(TabStyle::Strip);
            s.host.backend().set_theme(theme(preset, false));
            let handle = s.host.window_handle(s.window).expect("open");
            resize(&mut s.cx, handle, 240.);
            s.settle();
            s.key("ctrl-tab");
            assert_eq!(s.take(), Vec::<String>::new(), "{preset:?}: no focus");
            s.focus();
            for (key, i, id) in [
                ("ctrl-tab", 1, "b"),
                ("ctrl-tab", 2, "c"),
                ("ctrl-tab", 0, "a"),
                ("ctrl-shift-tab", 2, "c"),
                ("ctrl-shift-tab", 1, "b"),
            ] {
                s.key(key);
                assert_eq!(s.take(), [format!("select {id}")], "{preset:?} {key}");
                if preset == Fluent {
                    assert_eq!(s.layout().tabs[i].size.width, 102., "{id} shows whole after {key}");
                }
            }
            s.key("ctrl-pagedown");
            let paged: &[&str] = if preset == Adwaita { &["select c"] } else { &[] };
            assert_eq!(s.take(), paged, "{preset:?}");
            for key in ["ctrl-shift-pagedown", "ctrl-shift-pageup"] {
                s.key(key);
                assert_eq!(s.take(), Vec::<String>::new(), "{preset:?} {key}: AdwTabView moves the tab with it");
            }
        }
        for (preset, style) in [(MacOs, TabStyle::Strip), (Fluent, TabStyle::Automatic), (Adwaita, TabStyle::Automatic)]
        {
            let mut s = strip(style);
            s.host.backend().set_theme(theme(preset, false));
            s.settle();
            s.focus();
            s.key("ctrl-tab");
            assert_eq!(s.take(), Vec::<String>::new(), "{preset:?} {style:?}");
        }
    }

    /// Of several strips, Ctrl-Tab goes to the innermost shown one the focus is in, and to none
    /// where the focus names none.
    pub fn ctrl_tab_stays_in_the_focused_strip() {
        for preset in [nd_theme::Preset::Fluent, nd_theme::Preset::Adwaita] {
            let mut s = nested(preset, |log| Nested { log, outer: None });
            assert_eq!(s.key("ctrl-tab"), "", "no focus");
            for (id, next, previous) in
                [("in-outer", "outer o2", "outer o3"), ("in-inner", "inner i2", "inner i3"), ("side", "", "")]
            {
                s.focus(id);
                assert_eq!(s.key("ctrl-tab"), next, "{preset:?}, {id} focused");
                assert_eq!(s.key("ctrl-shift-tab"), previous, "{preset:?}, {id} focused");
            }

            let mut s = nested(preset, Siblings);
            s.focus("below");
            assert_eq!(s.key("ctrl-tab"), "", "{preset:?}: either strip could be meant");
        }
    }

    /// A page hidden with the focus in it keeps it. Its own strips are out of reach then, the one
    /// that shows is not.
    pub fn ctrl_tab_leaves_a_hidden_pages_strip() {
        for preset in [nd_theme::Preset::Fluent, nd_theme::Preset::Adwaita] {
            let mut s = nested(preset, |log| Nested { log, outer: Some("o1".into()) });
            let field = s.focus("in-inner");
            let outer = by_test_id(&s.host, s.window, "outer").expect("strip").id;
            s.cx.update(|cx| s.host.update(cx, |app| app.perform(outer, &SemanticAction::SetValue("o2".into()))))
                .expect("set");
            settle(&mut s.cx, &s.host);
            assert_eq!(s.take(), "outer o2");
            assert_eq!(s.host.read(|app| app.focused(s.window)), Some(field), "the hidden page keeps the focus");
            assert_eq!(s.key("ctrl-tab"), "outer o3", "{preset:?}");
            assert_eq!(s.key("ctrl-tab"), "outer o1", "{preset:?}");
            assert_eq!(s.key("ctrl-tab"), "inner i2", "{preset:?}: the page shows again");
        }
    }

    /// A focused view that takes Ctrl-Tab itself, as a terminal does, keeps it. One that lets it
    /// through leaves it to the strip.
    pub fn ctrl_tab_is_the_focused_views_first() {
        nd_backend_gpui::custom::register::<Keys>(KeysWidget::default());
        for preset in [nd_theme::Preset::Fluent, nd_theme::Preset::Adwaita] {
            let takes = Rc::new(Cell::new(true));
            let props = takes.clone();
            let mut s = nested(preset, |log| KeysView(log.clone(), KeysProps { log, takes: props }));
            s.focus("keys");
            assert_eq!(s.key("ctrl-tab"), "view tab", "{preset:?}");
            assert_eq!(s.key("ctrl-shift-tab"), "view tab", "{preset:?}");
            takes.set(false);
            assert_eq!(s.key("ctrl-tab"), "view tab,outer o2", "{preset:?}: the view passes it on");
        }
    }

    /// Ctrl-Tab in a window that shares its bar with others goes to the next window, whatever
    /// document strips the windows hold.
    pub fn ctrl_tab_cycles_grouped_windows_before_their_strips() {
        for preset in [nd_theme::Preset::Fluent, nd_theme::Preset::Adwaita] {
            for focused in [false, true] {
                let state = strip_state();
                let (mut cx, ids) = (headless(), Rc::new(RefCell::new(Vec::new())));
                let (view, out) = (state.clone(), ids.clone());
                let host = cx.update(|cx| {
                    GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                        let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
                        app.set_global(Chrome(nd_backend_gpui::GpuiChrome::new(backend)));
                        for n in 1..=2 {
                            let options = WindowOptions::main(format!("g{n}")).tab_group("g");
                            let (presentation, state) = (TabStyle::Strip, view.clone());
                            let w = app.open_window(options, |_, cx| cx.new(|_| StripView { presentation, state }));
                            out.borrow_mut().push(w.id());
                        }
                    })
                });
                host.backend().set_theme(theme(preset, false));
                settle(&mut cx, &host);
                let t = ids.borrow().clone();
                let mut r = Rig { cx, host, log: Rc::default(), t: t.clone(), u: vec![] };
                let shown = r.group(t[0]).selected;
                let next = *t.iter().find(|w| **w != shown).expect("two windows");
                if focused {
                    let field = by_test_id(&r.host, shown, "field").expect("field").id;
                    assert!(r.cx.update(|cx| r.host.update(cx, |app| app.focus(shown, field))));
                    r.settle();
                }
                r.input(shown, vec![SyntheticInput::Key(Keystroke::parse("ctrl-tab").expect("key"))]);
                assert_eq!(r.group(shown).selected, next, "{preset:?}, a field in the strip focused: {focused}");
                assert_eq!(state.borrow().log, Vec::<String>::new(), "{preset:?}, focused: {focused}");
            }
        }
    }

    /// A tab the strip's edge cuts through the close button of has none: a press on what is left
    /// of it selects.
    pub fn a_cut_fluent_close_button_takes_no_press() {
        for (left, width, shown) in [(false, 216., 72_f32..96.), (true, 160., 6_f32..30.)] {
            let mut s = strip(TabStyle::Strip);
            s.host.backend().set_theme(theme(nd_theme::Preset::Fluent, false));
            let handle = s.host.window_handle(s.window).expect("open");
            resize(&mut s.cx, handle, width);
            s.settle();
            // From whole at one edge to cut by it.
            s.wheel(if left { -101. } else { 101. });
            for _ in 0..60 {
                if shown.contains(&s.layout().tabs[1].size.width) {
                    break;
                }
                s.wheel(-4.);
            }
            let layout = s.layout();
            let tab = layout.tabs[1];
            assert!(shown.contains(&tab.size.width), "{layout:?}");
            assert_eq!(layout.closes[1], None, "{layout:?}");
            s.click(Point { x: tab.origin.x + tab.size.width - 6., y: tab.origin.y + 16. });
            assert_eq!(s.take(), ["select b"], "cut on the left: {left}");
        }
    }

    /// The selected tab gives up the space before its title, then its padding, for its close
    /// button, down to the button's own width.
    pub fn a_narrow_selected_tab_keeps_its_close_button() {
        let mut failed = Vec::new();
        let mut narrowest = f32::MAX;
        for count in [2, 4, 6, 8] {
            let (mut cx, log) = (headless(), Shared::default());
            let host = cx.update(|cx| {
                GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                    for n in 1..=count {
                        open_tab(app, "t", n, (480., 300.), &log);
                    }
                })
            });
            host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
            let t = log.borrow().opened.clone();
            log.borrow_mut().held.extend(&t);
            let mut r = Rig { cx, host, log, t: t.clone(), u: vec![] };
            let handle = r.handle(t[0]);
            for width in [480., 420., 380., 340., 320., 300., 280., 270., 260., 250.] {
                resize(&mut r.cx, handle, width);
                r.settle();
                for (i, tab) in [(0, t[0]), (count - 1, t[count - 1])] {
                    r.cx.update(|cx| r.host.update(cx, |app| app.activate_window(tab)));
                    r.settle();
                    let layout = r.group(tab).layout;
                    let at = layout.tabs[i];
                    if at.size.width < 24. {
                        continue;
                    }
                    narrowest = narrowest.min(at.size.width);
                    let case = format!("tab {i} of {count}, {} wide", at.size.width);
                    let Some(close) = layout.closes[i] else {
                        failed.push(format!("{case}: no close button"));
                        continue;
                    };
                    let inside = close.origin.x >= at.origin.x
                        && close.origin.x + close.size.width <= at.origin.x + at.size.width;
                    if !inside || close.size.width != 24. {
                        failed.push(format!("{case}: the button is {close:?} in {at:?}"));
                    }
                    r.click(tab, center(&close));
                    let closes = std::mem::take(&mut r.log.borrow_mut().closes);
                    if closes != [tab] {
                        failed.push(format!("{case}: the button closed {closes:?}"));
                    }
                }
            }
        }
        assert!(narrowest < 28., "the narrowest tab was {narrowest}");
        for (width, i, id) in [240., 200., 170., 150.].into_iter().flat_map(|w| [(w, 1, "b"), (w, 2, "c")]) {
            let mut s = strip(TabStyle::Strip);
            s.host.backend().set_theme(theme(nd_theme::Preset::Adwaita, true));
            let handle = s.host.window_handle(s.window).expect("open");
            resize(&mut s.cx, handle, width);
            s.settle();
            s.click(center(&s.layout().tabs[i]));
            s.take();
            let layout = s.layout();
            let Some(close) = layout.closes[i] else {
                failed.push(format!("strip tab {i}, {} wide: no close button", layout.tabs[i].size.width));
                continue;
            };
            s.click(center(&close));
            let log = s.take();
            if log != [format!("close {id}")] {
                failed.push(format!("strip tab {i}, {width} wide: {log:?}"));
            }
        }
        assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
    }

    pub fn gpui_window_tabs_group_by_name() {
        let r = open(3, 1, false);
        let handle = r.handle(r.t[0]);
        assert!(r.t.iter().all(|t| r.host.window_handle(*t) == Some(handle)), "the t tabs share one GPUI window");
        assert_ne!(r.handle(r.u[0]), handle, "another group gets its own window");
        let g = r.group(r.t[0]);
        assert_eq!(g.tabs, r.t);
        assert_eq!(g.selected, r.t[2], "the newest tab is selected");
        assert_eq!(g.layout.tabs.len(), 3, "the bar drew a tab per window");
        assert!(r.page(r.t[2], 3).and_then(|p| p.bounds).is_some(), "the selected tab's tree shows");
        let u = r.group(r.u[0]);
        assert_eq!(u.tabs, r.u);
        assert_eq!(u.layout.bar, None, "a one-tab group hides its bar, as AdwTabBar autohides");
        let bar = g.layout.bar.expect("bar");
        let page = r.page(r.t[2], 3).and_then(|p| p.bounds).expect("page");
        assert!(page.origin.y >= bar.origin.y + bar.size.height - 0.5, "content sits below the bar: {bar:?} {page:?}");
    }

    pub fn gpui_window_tabs_click_selects() {
        let mut r = open(3, 0, false);
        let first = center(&r.tab(r.t[0], r.t[0]));
        r.click(r.t[2], first);
        assert_eq!(r.group(r.t[0]).selected, r.t[0]);
        assert!(r.page(r.t[0], 1).and_then(|p| p.bounds).is_some());
        let state = nd_ui::backend::Backend::window_state(r.host.backend(), r.t[2]).expect("state");
        assert!(!state.visible, "a tab not shown is not visible");
        r.cx.update(|cx| r.host.update(cx, |app| app.window_command(r.t[1], WindowCommand::Activate)));
        r.settle();
        assert_eq!(r.group(r.t[0]).selected, r.t[1], "activating a window selects its tab");
        let keys = SyntheticInput::Key(Keystroke::parse("ctrl-tab").expect("key"));
        r.input(r.t[1], vec![keys]);
        assert_eq!(r.group(r.t[0]).selected, r.t[2], "ctrl-tab cycles to the next tab");
        for key in ["ctrl-shift-pagedown", "ctrl-shift-pageup"] {
            r.input(r.t[2], vec![SyntheticInput::Key(Keystroke::parse(key).expect("key"))]);
            assert_eq!(r.group(r.t[0]).selected, r.t[2], "{key} selects no tab");
        }
        let keys = SyntheticInput::Key(Keystroke::parse("ctrl-shift-tab").expect("key"));
        r.input(r.t[2], vec![keys]);
        assert_eq!(r.group(r.t[0]).selected, r.t[1]);
    }

    pub fn gpui_window_tabs_close_holds_or_closes() {
        let mut r = open(3, 0, false);
        let (t1, t2, t3) = (r.t[0], r.t[1], r.t[2]);
        r.log.borrow_mut().held.insert(t2);
        let close = r.group(t1).layout.closes[1].expect("close button");
        r.click(t3, center(&close));
        assert_eq!(r.log.borrow().closes, [t2], "the close asked the app once");
        assert_eq!(r.group(t1).tabs, [t1, t2, t3], "a held close keeps the tab");
        r.log.borrow_mut().held.clear();
        let middle = center(&r.tab(t1, t2));
        r.press(t3, middle, MouseButton::Middle);
        assert_eq!(r.group(t1).tabs, [t1, t3], "middle click closes");
        assert_eq!(r.host.window_handle(t2), None);
        // The selected tab's close selects the tab after it.
        let close = r.group(t1).layout.closes[1].expect("close button");
        r.click(t3, center(&close));
        assert_eq!(r.group(t1).tabs, [t1]);
        assert_eq!(r.group(t1).selected, t1);
        let handle = r.handle(t1);
        r.cx.update(|cx| r.host.request_window_close(cx, t1));
        r.settle();
        assert_eq!(r.host.window_handle(t1), None, "closing the last tab closes the group window");
        let still_open = r.cx.update(|cx| handle.update(cx, |_, _, _| ()).is_ok());
        assert!(!still_open, "the GPUI window is gone");
    }

    pub fn gpui_window_tabs_window_close_asks_every_tab() {
        let mut r = open(3, 0, false);
        r.log.borrow_mut().held.insert(r.t[0]);
        r.cx.update(|cx| r.host.request_window_close(cx, r.t[1]));
        r.settle();
        assert_eq!(r.log.borrow().closes, [r.t[2], r.t[0], r.t[1]], "the selected tab first, then in bar order");
        assert_eq!(r.group(r.t[0]).tabs, [r.t[0]], "the held tab stays");
        r.cx.update(|cx| r.host.update(cx, |app| app.close_window(r.t[0])));
        r.settle();
        assert_eq!(r.host.window_handle(r.t[0]), None, "the app closing a held tab closes it");
    }

    pub fn gpui_window_tabs_add_asks_for_a_new_tab() {
        let mut r = open(2, 0, false);
        let add = r.group(r.t[0]).layout.add.expect("the + shows for a window that handles new tabs");
        r.click(r.t[1], center(&add));
        assert_eq!(r.log.borrow().new_tabs, [r.t[1]], "the selected tab's handler ran");
        let new = *r.log.borrow().opened.last().expect("opened");
        let g = r.group(r.t[0]);
        assert_eq!(g.tabs, [r.t[0], r.t[1], new]);
        assert_eq!(g.selected, new, "the new tab is selected");
        assert_eq!(r.host.window_handle(new), Some(r.handle(r.t[0])));
    }

    pub fn gpui_window_tabs_drag_reorders() {
        let mut r = open(3, 0, false);
        let from = center(&r.tab(r.t[0], r.t[0]));
        let last = r.tab(r.t[0], r.t[2]);
        let to = Point { x: last.origin.x + last.size.width - 4., y: from.y };
        r.drag(r.t[2], from, to);
        let g = r.group(r.t[0]);
        assert_eq!(g.tabs, [r.t[1], r.t[2], r.t[0]], "the dragged tab moved to the end");
        assert_eq!(g.selected, r.t[0]);
        assert_eq!(r.handle(r.t[0]), r.handle(r.t[1]), "a reorder opens no window");
    }

    pub fn gpui_window_tabs_tear_off_and_drop() {
        let mut r = open(3, 2, false);
        let (t1, t2, t3) = (r.t[0], r.t[1], r.t[2]);
        let source = r.handle(t1);
        let page = r.page(t2, 2).map(|p| p.id);
        assert!(page.is_some(), "a hidden tab keeps its tree");
        let detail = by_test_id(&r.host, t2, "detail-2").map(|d| d.id);
        // Tear t2 out: dragged well below the bar and released inside the window.
        let from = center(&r.tab(t1, t2));
        let bar = r.group(t1).layout.bar.expect("bar");
        let to = Point { x: from.x, y: bar.origin.y + bar.size.height + 200. };
        r.drag(t1, from, to);
        let torn = r.handle(t2);
        assert_ne!(torn, source, "the torn tab has its own GPUI window");
        assert_eq!(r.group(t2).tabs, [t2], "with the same nd window");
        assert_eq!(r.group(t2).group, "t", "in the same group");
        assert_eq!(r.group(t1).tabs, [t1, t3]);
        assert_eq!(r.page(t2, 2).map(|p| p.id), page, "the content's node is the same node");
        assert_eq!(by_test_id(&r.host, t2, "detail-2").map(|d| d.id), detail, "and the nodes under it");
        let torn_at = r.bounds(t2);
        let source_at = r.bounds(t1);
        assert!(torn_at.origin.y > source_at.origin.y + 100., "it opened at the release point: {torn_at:?}");

        // A drop on another group's bar is refused.
        let u_bar = r.group(r.u[0]).layout.bar.expect("u bar");
        let u_at = r.bounds(r.u[0]);
        let global =
            Point { x: u_at.origin.x + u_bar.origin.x + u_bar.size.width - 20., y: u_at.origin.y + center(&u_bar).y };
        let local = Point { x: global.x - source_at.origin.x, y: global.y - source_at.origin.y };
        assert!(
            local.y > bar.size.height * 2. || local.x > source_at.size.width,
            "the drop point is off the source bar"
        );
        let windows = r.cx.update(|cx| cx.windows().len());
        r.drag(t1, center(&r.tab(t1, t3)), local);
        assert_eq!(r.group(t1).tabs, [t1, t3], "a tab never joins another group");
        assert_eq!(r.group(r.u[0]).tabs, r.u);
        assert_eq!(r.cx.update(|cx| cx.windows().len()), windows, "and no window opened");

        // A new tab of the group joins the window used last, here the torn one, so its bar shows.
        let log = r.log.clone();
        let t4 = r.cx.update(|cx| {
            r.host.update(cx, |app| {
                app.activate_window(t2);
                app.flush_effects();
                open_tab(app, "t", 4, (640., 480.), &log)
            })
        });
        r.settle();
        assert_eq!(r.group(t4).tabs, [t2, t4]);
        // Drop t3 on that bar: it moves there.
        let torn_bar = r.group(t2).layout.bar.expect("torn bar");
        let torn_at = r.bounds(t2);
        let global = Point { x: torn_at.origin.x + torn_bar.origin.x + 8., y: torn_at.origin.y + center(&torn_bar).y };
        let local = Point { x: global.x - source_at.origin.x, y: global.y - source_at.origin.y };
        let page3 = r.page(t3, 3).map(|p| p.id);
        r.drag(t1, center(&r.tab(t1, t3)), local);
        assert_eq!(r.group(t3).tabs, [t3, t2, t4], "dropped at the bar's start");
        assert_eq!(r.group(t3).selected, t3);
        assert_eq!(r.handle(t3), r.handle(t2));
        assert_eq!(r.group(t1).tabs, [t1]);
        assert_eq!(r.page(t3, 3).map(|p| p.id), page3, "the moved tab keeps its nodes");
    }

    pub fn gpui_window_tabs_overview() {
        let mut r = open(3, 0, false);
        r.cx.update(|cx| r.host.update(cx, |app| app.window_command(r.t[0], WindowCommand::ToggleTabOverview)));
        r.settle();
        let g = r.group(r.t[0]);
        assert!(g.overview);
        assert_eq!(g.layout.cards.len(), 3);
        r.click(r.t[2], center(&g.layout.cards[1]));
        let g = r.group(r.t[0]);
        assert!(!g.overview, "picking a card closes the overview");
        assert_eq!(g.selected, r.t[1]);
        let button = g.layout.overview.expect("overview button");
        r.click(r.t[1], center(&button));
        assert!(r.group(r.t[0]).overview, "the bar's button opens it");
        r.input(r.t[1], vec![SyntheticInput::Key(Keystroke::parse("escape").expect("key"))]);
        assert!(!r.group(r.t[0]).overview, "Esc closes it");
        assert_eq!(r.group(r.t[0]).selected, r.t[1]);
    }

    pub fn gpui_window_tabs_single_canvas() {
        let mut r = open(2, 1, true);
        let handle = r.handle(r.t[0]);
        assert_eq!(r.handle(r.u[0]), handle, "one canvas");
        assert_eq!(r.group(r.t[0]).tabs, r.t);
        assert!(r.group(r.t[0]).layout.bar.is_some(), "the group's in-canvas window draws its bar");
        let first = center(&r.tab(r.t[0], r.t[0]));
        r.click(r.t[1], first);
        assert_eq!(r.group(r.t[0]).selected, r.t[0]);
        assert!(r.page(r.t[0], 1).and_then(|p| p.bounds).is_some());
    }

    pub fn gpui_window_tabs_view_moves_between_windows() {
        let mut cx = headless();
        type Slot = Rc<RefCell<Option<(Entity<Shelf>, Entity<Shelf>, WindowId, WindowId)>>>;
        let slot: Slot = Rc::default();
        let out = slot.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let a = app.open_window(WindowOptions::main("a").size(gpui::size(px(400.), px(300.))), |_, cx| {
                    let page = cx.new(|_| Page { n: 7 });
                    cx.new(|_| Shelf { page: Some(page) })
                });
                let b = app.open_window(WindowOptions::main("b").size(gpui::size(px(400.), px(300.))), |_, cx| {
                    cx.new(|_| Shelf { page: None })
                });
                *out.borrow_mut() = Some((a.root().clone(), b.root().clone(), a.id(), b.id()));
            })
        });
        settle(&mut cx, &host);
        let (a, b, wa, wb) = slot.borrow_mut().take().expect("windows");
        let before = by_test_id(&host, wa, "page-7").expect("page in a");
        let detail = by_test_id(&host, wa, "detail-7").expect("detail in a").id;
        let live = host.backend().live_count();
        cx.update(|cx| {
            host.update(cx, |app| {
                let page = a.update(app, |s, cx| {
                    cx.notify();
                    s.page.take()
                });
                b.update(app, |s, cx| {
                    s.page = page;
                    cx.notify();
                });
            })
        });
        settle(&mut cx, &host);
        assert!(by_test_id(&host, wa, "page-7").is_none(), "the source window let it go");
        let after = by_test_id(&host, wb, "page-7").expect("page in b");
        assert_eq!(after.id, before.id, "the page keeps its node");
        assert_eq!(by_test_id(&host, wb, "detail-7").map(|d| d.id), Some(detail));
        assert_eq!(host.backend().live_count(), live, "nothing created or released");
        let bounds = host.backend().bounds(after.id).expect("drawn in b");
        assert!(bounds.size.width > 0., "it rendered in the target window");
        assert_eq!(after.bounds, Some(bounds), "at the bounds the target window laid it out at");
    }

    pub fn third_tab_tracks_each_resize_frame() {
        if crate::common::no_captures() {
            return;
        }
        let mut s = strip(TabStyle::Strip);
        s.host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        s.settle();
        s.click(center(&s.layout().tabs[2]));
        s.time.set(1001.);
        s.settle();
        let handle = s.host.window_handle(s.window).unwrap();
        let initial = s.layout().tabs[2];
        for i in 1..=6 {
            s.time.set(1001. + f64::from(i) / 60.);
            s.cx.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        window.resize(gpui::size(px(640. + 15. * i as f32), px(240.)));
                        window.bounds_changed(cx);
                    })
                    .unwrap()
            });
            s.settle();
        }
        assert!(s.layout().tabs[2].origin.x > initial.origin.x + 30.);
        let resized = s.cx.capture_screenshot(handle).unwrap();
        s.time.set(1003.);
        s.settle();
        assert!(resized == s.cx.capture_screenshot(handle).unwrap());
    }

    pub fn tabs_slide_on_each_drawn_preset() {
        if crate::common::no_captures() {
            return;
        }
        use nd_theme::Preset::*;
        for preset in [Adwaita, Fluent, MacOs, Plain] {
            for style in [TabStyle::Strip, TabStyle::Automatic] {
                let mut s = strip(style);
                s.host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
                s.settle();
                if style == TabStyle::Strip && preset != MacOs {
                    s.focus();
                    s.key("ctrl-shift-tab");
                } else {
                    s.click(center(&s.layout().tabs[2]));
                }
                let mut frame = |t| {
                    s.time.set(1000. + t);
                    s.settle();
                    s.cx.capture_screenshot(s.host.window_handle(s.window).unwrap()).unwrap()
                };
                let (start, mid, end) = (frame(0.), frame(0.034), frame(1.));
                assert!(start != mid && mid != end && start != end, "{preset:?} {style:?}");
            }
        }
    }

    pub fn gpui_tab_strip_both_presentations() {
        for presentation in [TabStyle::Strip, TabStyle::Automatic] {
            let mut s = strip(presentation);
            assert_eq!(s.node().value.as_deref(), Some("Alpha"));
            let tabs = s.layout().tabs;
            assert_eq!(tabs.len(), 3, "{presentation:?}");
            s.click(center(&tabs[1]));
            assert_eq!(s.take(), ["select b"], "{presentation:?}: one click, one event");
            assert_eq!(s.node().value.as_deref(), Some("Beta"));
            s.click(center(&s.layout().tabs[1]));
            assert_eq!(s.take(), Vec::<String>::new(), "the selected tab reports nothing");
            s.state.borrow_mut().accept = false;
            s.click(center(&s.layout().tabs[2]));
            assert_eq!(s.take(), ["select c"]);
            assert_eq!(s.node().value.as_deref(), Some("Beta"), "a refused change shows the old selection");
            s.state.borrow_mut().accept = true;
            let node = s.node().id;
            s.cx.update(|cx| s.host.update(cx, |app| app.perform(node, &SemanticAction::SetValue("Gamma".into()))))
                .expect("set");
            s.settle();
            assert_eq!(s.take(), ["select c"], "SetValue reports the change");
            assert_eq!(s.node().value.as_deref(), Some("Gamma"));
            if presentation == TabStyle::Strip {
                let layout = s.layout();
                assert!(layout.closes[0].is_none(), "Alpha is not closable");
                s.click(center(&layout.closes[1].expect("Beta closes")));
                assert_eq!(s.take(), ["close b"]);
                s.click(center(&layout.add.expect("+")));
                assert_eq!(s.take(), ["add"]);
            } else {
                assert!(s.layout().add.is_none(), "a view switcher has no +");
            }
        }
    }

    /// A right click opens the menu built for the tab under it and leaves the selection; a
    /// middle click closes a closable document tab.
    pub fn gpui_tab_strip_menus_and_middle_close() {
        use nd_ui::backend::Backend as _;
        for presentation in [TabStyle::Strip, TabStyle::Automatic] {
            let mut s = strip(presentation);
            let tabs = s.layout().tabs;
            s.press(center(&tabs[2]), MouseButton::Right);
            assert_eq!(s.take(), ["menu c"], "{presentation:?}: the menu is asked for Gamma, which is not selected");
            assert_eq!(s.node().value.as_deref(), Some("Alpha"), "a right click does not switch tabs");
            assert!(s.host.backend().menu_open(s.window), "{presentation:?}: the menu opens");
            let paints = s.host.backend().paints(s.window).expect("paints");
            assert!(paints.iter().any(|p| p.label == "Close c"), "the menu is the one built for c");
            let escape = SyntheticInput::Key(Keystroke::parse("escape").expect("key"));
            let window = s.window;
            s.cx.update(|cx| s.host.update(cx, |app| app.synthesize(window, &escape))).expect("posted");
            s.settle();
            assert!(!s.host.backend().menu_open(s.window));

            for (gone, stays) in [("b", true), ("c", false)] {
                s.press(center(&s.layout().tabs[2]), MouseButton::Right);
                assert!(s.host.backend().menu_open(s.window));
                s.state.borrow_mut().closed.push(gone);
                s.cx.update(|cx| s.host.update(cx, |app| app.refresh_window(window)));
                s.settle();
                assert_eq!(s.host.backend().menu_open(s.window), stays, "{presentation:?}: c's menu, {gone} gone");
                s.state.borrow_mut().closed.clear();
                s.cx.update(|cx| s.host.update(cx, |app| app.refresh_window(window)));
                s.cx.update(|cx| s.host.update(cx, |app| app.synthesize(window, &escape))).expect("posted");
                s.settle();
            }
            s.take();

            s.press(center(&tabs[1]), MouseButton::Middle);
            s.press(center(&tabs[0]), MouseButton::Middle);
            let closed: &[&str] = if presentation == TabStyle::Strip { &["close b"] } else { &[] };
            assert_eq!(s.take(), closed, "{presentation:?}: a middle click closes only a closable document tab");
        }
    }

    pub fn gpui_tab_goldens() {
        // GPUI renders headless only on macOS (Metal) and Linux (wgpu); Windows captures arrive
        // with the Fluent goldens (M3).
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for scheme in [Scheme::Light, Scheme::Dark] {
            for view in [GoldenView::Bar, GoldenView::Overview, GoldenView::Strip, GoldenView::Switcher] {
                if let Err(e) = golden(view, scheme) {
                    failed.push(e);
                }
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
}

type Picked = Rc<RefCell<Vec<String>>>;

fn logged_strip(id: &'static str, log: &Picked) -> TabView {
    let log = log.clone();
    tab_view(id)
        .presentation(TabStyle::Strip)
        .on_select(move |e: &TabChanged, _, _| log.borrow_mut().push(format!("{id} {}", e.id)))
}

/// A strip in a page of another, beside a field outside both. Each logs what it is asked to
/// select. The inner one stays on its first tab, and so does the outer one without `outer`.
struct Nested {
    log: Picked,
    outer: Option<SharedString>,
}

impl Render for Nested {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inner = logged_strip("inner", &self.log)
            .tab(tab_page("i1", "One").child(text_field("in-inner")))
            .tab(tab_page("i2", "Two"))
            .tab(tab_page("i3", "Three"));
        let outer = tab_view("outer")
            .presentation(TabStyle::Strip)
            .selected(self.outer.clone().unwrap_or("o1".into()))
            .on_select(cx.listener(|this, e: &TabChanged, _, cx| {
                this.log.borrow_mut().push(format!("outer {}", e.id));
                if this.outer.is_some() {
                    this.outer = Some(e.id.clone());
                }
                cx.notify();
            }))
            .tab(tab_page("o1", "One").child(v_flex().child(text_field("in-outer")).child(inner)))
            .tab(tab_page("o2", "Two"))
            .tab(tab_page("o3", "Three"));
        h_flex().size_full().child(text_field("side")).child(outer)
    }
}

/// Two strips over one field.
struct Siblings(Picked);

impl Render for Siblings {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let strip = |id: &'static str| {
            let log = self.0.clone();
            tab_strip(id)
                .tab("one", "One")
                .tab("two", "Two")
                .presentation(TabStyle::Strip)
                .on_select(move |e: &TabChanged, _, _| log.borrow_mut().push(format!("{id} {}", e.id)))
        };
        v_flex().size_full().child(strip("first")).child(strip("second")).child(text_field("below"))
    }
}

/// A view that hears raw keys while it has the focus, and logs Ctrl-Tab.
struct Keys;

#[derive(Clone, Debug)]
struct KeysProps {
    log: Picked,
    /// Whether it takes the key.
    takes: Rc<Cell<bool>>,
}

impl PartialEq for KeysProps {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.log, &other.log)
    }
}

impl nd_ui::semantics::WidgetSemantics for KeysProps {
    fn semantics(&self) -> nd_ui::semantics::Semantics {
        nd_ui::semantics::Semantics::new(nd_ui::Role::Group, "keys")
    }
}

#[derive(Default)]
struct KeysWidget(RefCell<HashMap<nd_ui::NodeId, Rc<std::cell::OnceCell<gpui::FocusHandle>>>>);

impl nd_backend_gpui::custom::CustomWidget for KeysWidget {
    fn element(&self, cx: &nd_backend_gpui::custom::CustomCx<'_>, _: &mut gpui::Window) -> gpui::AnyElement {
        use gpui::Styled as _;
        let KeysProps { log, takes } = cx.props().downcast_ref::<KeysProps>().expect("props").clone();
        let handle = self.0.borrow_mut().entry(cx.node()).or_default().clone();
        let asked = cx.take_focus_request();
        gpui::IntoElement::into_any_element(
            gpui::canvas(
                move |_, window, cx| {
                    let focus = handle.get_or_init(|| cx.focus_handle()).clone();
                    window.set_focus_handle(&focus, cx);
                    if asked {
                        window.focus(&focus, cx);
                    }
                    focus
                },
                move |_, focus, window, _| {
                    window.on_key_event(move |e: &gpui::KeyDownEvent, phase, window, cx| {
                        let tab = e.keystroke.key == "tab" && e.keystroke.modifiers.control;
                        if phase == gpui::DispatchPhase::Bubble && focus.is_focused(window) && tab {
                            log.borrow_mut().push("view tab".into());
                            if takes.get() {
                                cx.stop_propagation();
                            }
                        }
                    });
                },
            )
            .size(px(40.)),
        )
    }
}

struct KeysView(Picked, KeysProps);

impl Render for KeysView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let keys = NativeElement::described::<Keys>(nd_ui::Key::Id("keys".into()), self.1.clone()).focusable();
        logged_strip("outer", &self.0)
            .tab(tab_page("o1", "One").child(keys))
            .tab(tab_page("o2", "Two"))
            .tab(tab_page("o3", "Three"))
    }
}

struct NestedRig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    log: Picked,
}

fn nested<V: Render + 'static>(preset: nd_theme::Preset, view: impl FnOnce(Picked) -> V + 'static) -> NestedRig {
    let (mut cx, log, slot) = (headless(), Picked::default(), Rc::new(Cell::new(None)));
    let (view_log, out) = (log.clone(), slot.clone());
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
            let options = WindowOptions::main("nested").size(gpui::size(px(640.), px(300.)));
            out.set(Some(app.open_window(options, |_, cx| cx.new(|_| view(view_log))).id()));
        })
    });
    host.backend().set_theme(theme(preset, false));
    settle(&mut cx, &host);
    NestedRig { cx, host, window: slot.get().expect("window"), log }
}

impl NestedRig {
    fn focus(&mut self, id: &str) -> nd_ui::NodeId {
        let (window, node) = (self.window, by_test_id(&self.host, self.window, id).expect("a view to focus").id);
        assert!(self.cx.update(|cx| self.host.update(cx, |app| app.focus(window, node))), "{id} takes the focus");
        settle(&mut self.cx, &self.host);
        node
    }

    /// What pressing `key` reported.
    fn key(&mut self, key: &'static str) -> String {
        let (window, input) = (self.window, SyntheticInput::Key(Keystroke::parse(key).expect("key")));
        self.cx.update(|cx| self.host.update(cx, |app| app.synthesize(window, &input))).expect("posted");
        settle(&mut self.cx, &self.host);
        self.take()
    }

    fn take(&self) -> String {
        std::mem::take(&mut *self.log.borrow_mut()).join(",")
    }
}

struct Shelf {
    page: Option<Entity<Page>>,
}

impl Render for Shelf {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(text("shelf")).children(self.page.clone())
    }
}

struct StripState {
    selected: SharedString,
    accept: bool,
    closed: Vec<&'static str>,
    reversed: bool,
    log: Vec<String>,
}

struct StripView {
    presentation: TabStyle,
    state: Rc<RefCell<StripState>>,
}

impl Render for StripView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tabs = [("a", "Alpha", false), ("b", "Beta", true), ("c", "Gamma", true)];
        if self.state.borrow().reversed {
            tabs.reverse();
        }
        let tabs = tabs
            .into_iter()
            .filter(|(id, ..)| !self.state.borrow().closed.contains(id))
            .map(|(id, title, closable)| TabSpec { id: id.into(), title: title.into(), icon: None, closable });
        let (select, close, add) = (self.state.clone(), self.state.clone(), self.state.clone());
        let menu_log = self.state.clone();
        v_flex()
            .size_full()
            .child(
                tab_strip("strip")
                    .tabs(tabs)
                    .selected(self.state.borrow().selected.clone())
                    .presentation(self.presentation)
                    .add_button(true)
                    .label("Sections")
                    .on_select(cx.listener(move |_, e: &TabChanged, _, cx| {
                        let mut s = select.borrow_mut();
                        s.log.push(format!("select {}", e.id));
                        if s.accept {
                            s.selected = e.id.clone();
                        }
                        cx.notify();
                    }))
                    .on_close(move |e: &TabCloseRequested, _, _| close.borrow_mut().log.push(format!("close {}", e.id)))
                    .on_add(move |_: &TabAddRequested, _, _| add.borrow_mut().log.push("add".into()))
                    .context_menu(move |id, menu, _, _| {
                        menu_log.borrow_mut().log.push(format!("menu {id}"));
                        menu.item(format!("Close {id}"), CloseTab)
                    }),
            )
            .child(text_field("field"))
    }
}

gpui::actions!(test, [CloseTab]);

struct Display(Rc<std::cell::Cell<f64>>);

impl nd_backend_gpui::OsHooks for Display {
    fn frame_time(&self, _: &nd_backend_gpui::FrameRequest, _: &gpui::Window) -> Option<nd_ui::FrameTime> {
        Some(nd_ui::FrameTime { target: self.0.get(), ..Default::default() })
    }
}

struct StripRig {
    time: Rc<std::cell::Cell<f64>>,
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    state: Rc<RefCell<StripState>>,
}

fn strip_state() -> Rc<RefCell<StripState>> {
    Rc::new(RefCell::new(StripState {
        selected: "a".into(),
        accept: true,
        closed: Vec::new(),
        reversed: false,
        log: Vec::new(),
    }))
}

fn strip(presentation: TabStyle) -> StripRig {
    let mut cx = headless();
    let time = Rc::new(std::cell::Cell::new(1000.));
    let state = strip_state();
    let (s, slot) = (state.clone(), Rc::new(RefCell::new(None)));
    let out = slot.clone();
    let host = cx.update(|cx| {
        GpuiHost::builder().hooks(Display(time.clone())).quit_when_empty(false).start(cx, move |app| {
            let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
            app.set_global(Chrome(nd_backend_gpui::GpuiChrome::new(backend)));
            let w = app.open_window(WindowOptions::main("strip").size(gpui::size(px(640.), px(240.))), |_, cx| {
                cx.new(|_| StripView { presentation, state: s })
            });
            *out.borrow_mut() = Some(w.id());
        })
    });
    settle(&mut cx, &host);
    let window = slot.borrow_mut().take().expect("window");
    StripRig { cx, host, window, state, time }
}

impl StripRig {
    fn settle(&mut self) {
        settle(&mut self.cx, &self.host);
    }

    fn node(&self) -> SemanticNode {
        by_test_id(&self.host, self.window, "strip").expect("strip")
    }

    fn layout(&self) -> nd_backend_gpui::tab_bar::BarLayout {
        self.host.backend().tab_strip_layout(self.node().id).expect("drawn")
    }

    fn click(&mut self, at: Point) {
        self.press(at, MouseButton::Left);
    }

    fn press(&mut self, at: Point, button: MouseButton) {
        let window = self.window;
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                for phase in [PointerPhase::Down, PointerPhase::Up] {
                    let input = SyntheticInput::Pointer { phase, at, button, click_count: 1 };
                    app.synthesize(window, &input).expect("posted");
                }
            })
        });
        self.settle();
    }

    fn pointer(&mut self, phase: PointerPhase, at: Point, button: MouseButton) {
        self.synthesize(SyntheticInput::Pointer { phase, at, button, click_count: 1 });
    }

    /// Focuses the field under the strip.
    fn focus(&mut self) {
        let (window, node) = (self.window, by_test_id(&self.host, self.window, "field").expect("field").id);
        assert!(self.cx.update(|cx| self.host.update(cx, |app| app.focus(window, node))));
        self.settle();
    }

    fn key(&mut self, key: &'static str) {
        self.synthesize(SyntheticInput::Key(Keystroke::parse(key).expect("key")));
    }

    fn synthesize(&mut self, input: SyntheticInput) {
        let window = self.window;
        self.cx.update(|cx| self.host.update(cx, |app| app.synthesize(window, &input))).expect("posted");
        self.settle();
    }

    /// Lets GPUI's timers run for `ms`, one millisecond at a time: a timer set by another starts
    /// from when that one ran.
    fn wait(&mut self, ms: u64) {
        for _ in 0..ms {
            self.cx.advance_clock(std::time::Duration::from_millis(1));
            self.cx.run_until_parked();
        }
        self.settle();
    }

    /// Turns the wheel over the tabs, positive towards the first.
    fn wheel(&mut self, dy: f32) {
        let handle = self.host.window_handle(self.window).expect("open");
        let event = gpui::ScrollEvent {
            position: gpui::point(px(60.), px(24.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        };
        self.cx
            .update(|cx| handle.update(cx, |_, w, cx| w.dispatch_event(gpui::PlatformInput::Scroll(event), cx)))
            .expect("window");
        self.settle();
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().log)
    }
}

#[derive(Clone, Copy, Debug)]
enum GoldenView {
    /// A group window's bar: three tabs, the `+` and the overview button.
    Bar,
    Overview,
    /// `tab_strip` as document tabs.
    Strip,
    /// `tab_strip` as a view switcher.
    Switcher,
}

struct Golden {
    view: GoldenView,
    scheme: Scheme,
}

fn golden_tabs() -> Vec<BarTab> {
    ["Inbox", "Q3 planning notes", "Trips"].map(|t| BarTab { id: t.into(), title: t.into(), closable: true }).to_vec()
}

impl gpui::Render for Golden {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        let theme = theme_for(self.scheme);
        let marks = Marks::default();
        let mut bar = Bar {
            tabs: golden_tabs(),
            selected: Some(1),
            add: true,
            overview: true,
            enabled: true,
            insets: (0., 0.),
            drag_region: false,
            label: None,
            attached: false,
            menus: false,
        };
        let content = match self.view {
            GoldenView::Bar => tab_bar_view("golden", &bar, &theme, None, None, &marks),
            GoldenView::Overview => gpui::div()
                .relative()
                .size_full()
                .child(overview_view("golden", &bar.tabs, Some(1), &theme, None, None, &marks))
                .into_any_element(),
            GoldenView::Strip => {
                bar.overview = false;
                bar.attached = true;
                bar.tabs[0].closable = false;
                tab_bar_view("golden", &bar, &theme, None, None, &marks)
            }
            GoldenView::Switcher => {
                bar.tabs = ["General", "Appearance", "Accounts"]
                    .map(|t| BarTab { id: t.into(), title: t.into(), closable: false })
                    .to_vec();
                gpui::div()
                    .flex()
                    .justify_center()
                    .pt(gpui::px(24.))
                    .child(switcher_view("golden", &bar, &theme, None, None, &marks))
                    .into_any_element()
            }
        };
        gpui::div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface.base)
            .text_color(theme.text.primary)
            .child(content)
            .into_any_element()
    }
}

fn golden_size(view: GoldenView) -> (f32, f32) {
    match view {
        GoldenView::Overview => (800., 420.),
        _ => (640., 96.),
    }
}

fn golden_path(view: GoldenView, scheme: Scheme) -> PathBuf {
    let view = match view {
        GoldenView::Bar => "bar",
        GoldenView::Overview => "overview",
        GoldenView::Strip => "strip",
        GoldenView::Switcher => "switcher",
    };
    let scheme = if scheme.is_dark() { "dark" } else { "light" };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/goldens/{}/tabs-{view}-{scheme}.png", std::env::consts::OS))
}

/// Per channel, out of 255, and the share of pixels allowed past it: antialiasing drifts.
const CHANNEL_TOLERANCE: i16 = 24;
const PIXEL_TOLERANCE: f64 = 0.004;

fn golden(view: GoldenView, scheme: Scheme) -> Result<(), String> {
    use gpui::AppContext as _;
    let mut cx = headless();
    let (w, h) = golden_size(view);
    let handle = cx
        .open_window(gpui::size(gpui::px(w), gpui::px(h)), |_, cx| cx.new(|_| Golden { view, scheme }))
        .map_err(|e| e.to_string())?;
    cx.run_until_parked();
    let image = cx.capture_screenshot(handle.into()).map_err(|e| e.to_string())?;
    let path = golden_path(view, scheme);
    if std::env::var_os("ND_UPDATE_GOLDENS").is_some_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().expect("dir")).map_err(|e| e.to_string())?;
        image.save(&path).map_err(|e| e.to_string())?;
        println!("recorded {}", path.display());
        return Ok(());
    }
    if !path.exists() {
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
        ("gate_m6::the_tab_bar_replaces_the_automatic_header", gate_m6::the_tab_bar_replaces_the_automatic_header),
        #[cfg(target_os = "linux")]
        (
            "gate_m6::the_title_bar_and_the_tab_strip_move_the_window",
            gate_m6::the_title_bar_and_the_tab_strip_move_the_window,
        ),
        (
            "gate_m6::a_tab_never_selected_takes_a_new_content_size",
            gate_m6::a_tab_never_selected_takes_a_new_content_size,
        ),
        ("gate_m6::tabs_go_under_the_split_headers", gate_m6::tabs_go_under_the_split_headers),
        (
            "gate_m6::tabs_keep_clear_of_the_controls_when_the_title_row_folds",
            gate_m6::tabs_keep_clear_of_the_controls_when_the_title_row_folds,
        ),
        (
            "gate_m6::a_panels_title_row_stays_out_of_the_windows_title_height",
            gate_m6::a_panels_title_row_stays_out_of_the_windows_title_height,
        ),
        (
            "gate_m6::tabs_stay_put_when_the_edge_reveals_the_sidebar",
            gate_m6::tabs_stay_put_when_the_edge_reveals_the_sidebar,
        ),
        (
            "gate_m6::the_tab_highlight_slides_clear_of_the_controls",
            gate_m6::the_tab_highlight_slides_clear_of_the_controls,
        ),
        (
            "gate_m6::the_tab_highlight_follows_its_tab_when_others_close",
            gate_m6::the_tab_highlight_follows_its_tab_when_others_close,
        ),
        ("gate_m6::the_tab_highlight_stays_on_a_reordered_tab", gate_m6::the_tab_highlight_stays_on_a_reordered_tab),
        ("gate_m6::a_strips_highlight_stays_off_the_add_button", gate_m6::a_strips_highlight_stays_off_the_add_button),
        ("gate_m6::every_tab_knows_the_windows_origin", gate_m6::every_tab_knows_the_windows_origin),
        ("gate_m6::crowded_tabs_take_their_own_presses", gate_m6::crowded_tabs_take_their_own_presses),
        (
            "gate_m6::a_crowded_fluent_strip_scrolls_to_its_selected_tab",
            gate_m6::a_crowded_fluent_strip_scrolls_to_its_selected_tab,
        ),
        (
            "gate_m6::selecting_a_whole_fluent_tab_keeps_the_scroll",
            gate_m6::selecting_a_whole_fluent_tab_keeps_the_scroll,
        ),
        ("gate_m6::a_crowded_fluent_strip_has_scroll_buttons", gate_m6::a_crowded_fluent_strip_has_scroll_buttons),
        ("gate_m6::ctrl_tab_cycles_a_strips_tabs", gate_m6::ctrl_tab_cycles_a_strips_tabs),
        ("gate_m6::ctrl_tab_stays_in_the_focused_strip", gate_m6::ctrl_tab_stays_in_the_focused_strip),
        ("gate_m6::ctrl_tab_leaves_a_hidden_pages_strip", gate_m6::ctrl_tab_leaves_a_hidden_pages_strip),
        ("gate_m6::ctrl_tab_is_the_focused_views_first", gate_m6::ctrl_tab_is_the_focused_views_first),
        (
            "gate_m6::ctrl_tab_cycles_grouped_windows_before_their_strips",
            gate_m6::ctrl_tab_cycles_grouped_windows_before_their_strips,
        ),
        ("gate_m6::a_cut_fluent_close_button_takes_no_press", gate_m6::a_cut_fluent_close_button_takes_no_press),
        (
            "gate_m6::a_narrow_selected_tab_keeps_its_close_button",
            gate_m6::a_narrow_selected_tab_keeps_its_close_button,
        ),
        ("gate_m6::gpui_window_tabs_group_by_name", gate_m6::gpui_window_tabs_group_by_name),
        ("gate_m6::gpui_window_tabs_click_selects", gate_m6::gpui_window_tabs_click_selects),
        ("gate_m6::gpui_window_tabs_close_holds_or_closes", gate_m6::gpui_window_tabs_close_holds_or_closes),
        (
            "gate_m6::gpui_window_tabs_window_close_asks_every_tab",
            gate_m6::gpui_window_tabs_window_close_asks_every_tab,
        ),
        ("gate_m6::gpui_window_tabs_add_asks_for_a_new_tab", gate_m6::gpui_window_tabs_add_asks_for_a_new_tab),
        ("gate_m6::gpui_window_tabs_drag_reorders", gate_m6::gpui_window_tabs_drag_reorders),
        ("gate_m6::gpui_window_tabs_tear_off_and_drop", gate_m6::gpui_window_tabs_tear_off_and_drop),
        ("gate_m6::gpui_window_tabs_overview", gate_m6::gpui_window_tabs_overview),
        ("gate_m6::gpui_window_tabs_single_canvas", gate_m6::gpui_window_tabs_single_canvas),
        ("gate_m6::gpui_window_tabs_view_moves_between_windows", gate_m6::gpui_window_tabs_view_moves_between_windows),
        ("gate_m6::third_tab_tracks_each_resize_frame", gate_m6::third_tab_tracks_each_resize_frame),
        ("gate_m6::tabs_slide_on_each_drawn_preset", gate_m6::tabs_slide_on_each_drawn_preset),
        ("gate_m6::gpui_tab_strip_both_presentations", gate_m6::gpui_tab_strip_both_presentations),
        ("gate_m6::gpui_tab_strip_menus_and_middle_close", gate_m6::gpui_tab_strip_menus_and_middle_close),
        ("gate_m6::gpui_tab_goldens", gate_m6::gpui_tab_goldens),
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
