//! Tier 2: `nd-ui` apps on the GPUI backend inside GPUI's headless app, with the platform's real
//! text system and its headless renderer (Metal on macOS, wgpu on Linux). The reconciler drives
//! the seam exactly as `nd::Application::run` does; checks read GPUI's laid-out bounds, its input
//! path and rendered pixels back.

mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use nd_backend_gpui::{GpuiHost, Look, OsHooks};
use nd_gpui::gpui::{self, HeadlessAppContext};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SemanticAction, SyntheticInput};
use nd_ui::{CapturePrivacy, ForeignParent, KeyBinding, Keystroke, Role, SemanticNode, TitlebarInsets, WindowId};

gpui::actions!(test, [Bump]);

struct Counter {
    count: u32,
    bumps: Rc<Cell<u32>>,
}

impl Render for Counter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bumps = self.bumps.clone();
        v_flex()
            .size_full()
            .p(px(10.))
            .gap_2()
            .key_context("Counter")
            .focusable()
            .on_action(move |_: &Bump, _, _| bumps.set(bumps.get() + 1))
            .child(text(self.count.to_string()).id("count").tabular_nums())
            .child(button("add", "Add one").access_key("A").on_click(cx.listener(
                |this, _: &ClickEvent, _window, cx| {
                    this.count += 1;
                    cx.notify();
                },
            )))
            .child(div().id("box").w(px(120.)).h(px(40.)).rounded(px(8.)).bg(rgb(0x3366ff)))
    }
}

/// A box drawn at half its size about its centre, counting the taps that reach it.
struct Scaled {
    taps: Rc<Cell<u32>>,
}

impl Render for Scaled {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let taps = self.taps.clone();
        v_flex().size_full().p(px(20.)).bg(rgb(0xffffff)).child(
            div()
                .id("scaled")
                .w(px(120.))
                .h(px(80.))
                .rounded(px(8.))
                .bg(rgb(0x3366ff))
                .scale(0.5)
                .on_tap(move |_: &nd_ui::TapEvent, _, _| taps.set(taps.get() + 1)),
        )
    }
}

/// A row that reports its hover and its taps, with a button inside, as a list row and its close
/// button are.
struct RowWithButton {
    hovered: Rc<Cell<bool>>,
    moves: Rc<Cell<u32>>,
    row_taps: Rc<Cell<u32>>,
    clicks: Rc<Cell<u32>>,
}

impl Render for RowWithButton {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (hovered, row_taps, clicks) = (self.hovered.clone(), self.row_taps.clone(), self.clicks.clone());
        let moves = self.moves.clone();
        v_flex().size_full().p(px(20.)).child(
            h_flex()
                .id("row")
                .w(px(240.))
                .h(px(40.))
                .on_hover(move |over: &bool, _, _| hovered.set(*over))
                .on_pointer_move(move |_, _| moves.set(moves.get() + 1))
                .on_tap(move |_: &nd_ui::TapEvent, _, _| row_taps.set(row_taps.get() + 1))
                .child(div().flex_1())
                .child(button("close", "Close").on_click(move |_: &ClickEvent, _, _| clicks.set(clicks.get() + 1))),
        )
    }
}

struct TitleRow;

impl Render for TitleRow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(
                drag_region()
                    .id("title")
                    .titlebar_insets()
                    .flex()
                    .flex_row()
                    .px(px(8.))
                    .child(div().id("leading").w(px(20.)).h(px(10.)))
                    .child(div().flex_1())
                    .child(div().id("trailing").w(px(20.)).h(px(10.))),
            )
            .child(window_controls())
    }
}

/// Caption buttons on the trailing side, as `nd-os-windows` reports them.
struct Captions;

impl OsHooks for Captions {
    fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
        Some(TitlebarInsets { leading: 0., trailing: 138., height: 32. })
    }
}

/// An OS that leaves the title bar to the app, as `nd-os-linux` reports GNOME.
struct ClientDecorated;

impl OsHooks for ClientDecorated {
    fn titlebar_insets(&self, _: WindowId, _: &gpui::Window) -> Option<TitlebarInsets> {
        Some(TitlebarInsets { leading: 0., trailing: 40., height: 46. })
    }

    fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
        Some(47.)
    }
}

/// Keeps what each window asked GPUI for, after the backend filled the options in.
#[derive(Clone, Default)]
struct Asked(Rc<std::cell::RefCell<Vec<AskedFor>>>);

type AskedFor = (gpui::WindowKind, Option<gpui::ForeignParent>, bool);

impl OsHooks for Asked {
    fn window_options(&self, _: WindowId, options: &mut gpui::WindowOptions) {
        self.0.borrow_mut().push((options.kind.clone(), options.foreign_parent.clone(), options.is_resizable));
    }
}

/// Keeps what each window's captures were told (hidden or not), and how often before any window drew.
#[derive(Clone, Default)]
struct Captures(Rc<std::cell::RefCell<Vec<(gpui::WindowId, bool)>>>, Rc<Cell<Option<usize>>>);

impl OsHooks for Captures {
    fn capture_privacy(&self, window: &gpui::Window) -> Option<nd_backend_gpui::os::SetPrivate> {
        let (told, id) = (self.0.clone(), window.window_handle().window_id());
        Some(Rc::new(move |private| {
            told.borrow_mut().push((id, private));
            if private { CapturePrivacy::Hidden } else { CapturePrivacy::Shown }
        }))
    }

    fn window_overlay(&self, _: WindowId, _: Look, _: f32, _: &mut gpui::Window) -> Option<gpui::AnyElement> {
        self.1.set(self.1.get().or(Some(self.0.borrow().len())));
        None
    }
}

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn find<'a>(node: &'a SemanticNode, f: &impl Fn(&SemanticNode) -> bool) -> Option<&'a SemanticNode> {
    if f(node) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, f))
}

fn node(host: &GpuiHost, window: WindowId, f: impl Fn(&SemanticNode) -> bool) -> SemanticNode {
    host.read(|app| {
        let tree = app.semantic_window(window).expect("window");
        find(&tree.root, &f).cloned().expect("node")
    })
}

fn by_test_id(host: &GpuiHost, window: WindowId, id: &str) -> SemanticNode {
    node(host, window, |n| n.test_id.as_deref() == Some(id))
}

/// Pumps and draws until the app settles, the way GPUI's frame loop would.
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

struct Opened {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    bumps: Rc<Cell<u32>>,
}

fn open_counter() -> Opened {
    let mut cx = headless();
    let bumps = Rc::new(Cell::new(0));
    let b = bumps.clone();
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            app.bind_keys([KeyBinding::new("ctrl-k", Bump, Some("Counter"))]);
            let handle = app
                .open_window(WindowOptions::main("main").title("Counter").size(size(px(320.), px(240.))), |_, cx| {
                    cx.new(|_| Counter { count: 0, bumps: b })
                });
            window = Some(handle.id());
        })
    });
    settle(&mut cx, &host);
    Opened { cx, host, window: window.expect("window"), bumps }
}

fn count_text(host: &GpuiHost, window: WindowId) -> String {
    by_test_id(host, window, "count").name
}

mod gate_m2 {
    use super::*;

    pub fn gpui_lays_out_the_retained_tree() {
        let Opened { host, window, .. } = open_counter();
        assert!(host.window_handle(window).is_some(), "a GPUI window per app window");
        let root = host.read(|app| app.semantic_window(window).expect("window").root);
        assert_eq!(root.role, Role::Window);
        let button = node(&host, window, |n| n.role == Role::Button);
        assert_eq!(button.name, "Add one");
        let b = button.bounds.expect("button laid out by GPUI");
        assert!(b.size.width > 40. && b.size.height > 10., "{b:?}");
        let boxed = by_test_id(&host, window, "box").bounds.expect("box");
        assert_eq!((boxed.size.width, boxed.size.height), (120., 40.));
        // Padding 10, gap 8: the box sits below the text and the button.
        assert_eq!(boxed.origin.x, 10.);
        assert!(boxed.origin.y > b.origin.y + b.size.height);
        assert_eq!(count_text(&host, window), "0");
    }

    pub fn a_semantic_click_reaches_the_handler() {
        let Opened { mut cx, host, window, .. } = open_counter();
        let button = node(&host, window, |n| n.role == Role::Button).id;
        cx.update(|cx| host.update(cx, |app| app.perform(button, &SemanticAction::Click))).expect("click");
        settle(&mut cx, &host);
        assert_eq!(count_text(&host, window), "1");
    }

    pub fn a_pointer_click_goes_through_the_window_input_path() {
        let Opened { mut cx, host, window, .. } = open_counter();
        let b = node(&host, window, |n| n.role == Role::Button).bounds.expect("bounds");
        let at = nd_ui::Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. };
        cx.update(|cx| {
            host.update(cx, |app| {
                for phase in [PointerPhase::Down, PointerPhase::Up] {
                    let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                    app.synthesize(window, &input).expect("posted");
                }
            })
        });
        settle(&mut cx, &host);
        assert_eq!(count_text(&host, window), "1");
        // Missing the button clicks nothing.
        cx.update(|cx| {
            host.update(cx, |app| {
                let at = nd_ui::Point { x: 300., y: 230. };
                for phase in [PointerPhase::Down, PointerPhase::Up] {
                    let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                    app.synthesize(window, &input).expect("posted");
                }
            })
        });
        settle(&mut cx, &host);
        assert_eq!(count_text(&host, window), "1");
    }

    /// A button inside a row leaves the row hovered and keeps its press to itself: a list row
    /// shows its close button only while hovered, and a press on the button must not pick the row.
    pub fn a_button_keeps_its_row_hovered_and_its_press() {
        let mut cx = headless();
        let (hovered, row_taps, clicks) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (h, t, c) = (hovered.clone(), row_taps.clone(), clicks.clone());
        let moves = Rc::new(Cell::new(0));
        let m = moves.clone();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("row").title("Row").size(size(px(320.), px(120.)));
                window = Some(
                    app.open_window(options, |_, cx| {
                        cx.new(|_| RowWithButton { hovered: h, moves: m, row_taps: t, clicks: c })
                    })
                    .id(),
                );
            })
        });
        let window = window.expect("window");
        settle(&mut cx, &host);
        let pointer = |cx: &mut HeadlessAppContext, phase, at| {
            cx.update(|cx| {
                host.update(cx, |app| {
                    let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                    app.synthesize(window, &input).expect("posted");
                })
            });
            settle(cx, &host);
        };
        let row = by_test_id(&host, window, "row").bounds.expect("row");
        pointer(&mut cx, PointerPhase::Move, nd_ui::Point { x: row.origin.x + 10., y: row.origin.y + 20. });
        assert!(hovered.get(), "the pointer over the row hovers it");
        let over_row = moves.get();
        assert!(over_row > 0, "and the row hears it move");
        let b = node(&host, window, |n| n.role == Role::Button).bounds.expect("button");
        let at = nd_ui::Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. };
        pointer(&mut cx, PointerPhase::Move, at);
        assert!(hovered.get(), "the row stays hovered with the pointer over its own button");
        assert!(moves.get() > over_row, "and hears it move there too");
        pointer(&mut cx, PointerPhase::Down, at);
        pointer(&mut cx, PointerPhase::Up, at);
        assert_eq!(clicks.get(), 1, "the button took the click");
        assert_eq!(row_taps.get(), 0, "the row did not");
    }

    pub fn adwaita_hover_tips_follow_their_controls() {
        check_hover_tips(nd_theme::Preset::Adwaita);
    }

    pub fn fluent_hover_tips_follow_the_pointer() {
        check_hover_tips(nd_theme::Preset::Fluent);
    }

    fn check_hover_tips(preset: nd_theme::Preset) {
        use nd_components::{ButtonExt, Icon, icon_button, scaffold, tab_strip, toolbar};
        use std::time::Duration;

        if crate::common::no_captures() {
            return;
        }
        struct Tips;
        impl Render for Tips {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let grid = icon_button("grid", Icon::Image).tooltip("Grid View");
                scaffold().toolbar(toolbar().centered_item(grid)).content(
                    v_flex()
                        .size_full()
                        .items_center()
                        .pt(px(48.))
                        .gap(px(48.))
                        .child(button("home", "Home").tooltip("Go Home"))
                        .child(tab_strip("tabs").tab("one", "One").tab("two", "Two").tooltip("Switch Tab"))
                        .child(h_flex().w_full().child(icon_button("back", Icon::ArrowLeft).tooltip(
                            "Return to the folder you were viewing before you opened the current folder. This also works if you navigated there from another tab or window.",
                        ))),
                )
            }
        }
        let mut cx = headless();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("tips").size(size(px(400.), px(340.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| Tips)).id());
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
        settle(&mut cx, &host);
        let move_to = |cx: &mut HeadlessAppContext, x, y| {
            let at = nd_ui::Point { x, y };
            let input =
                SyntheticInput::Pointer { phase: PointerPhase::Move, at, button: MouseButton::Left, click_count: 1 };
            cx.update(|cx| host.update(cx, |app| app.synthesize(window, &input))).unwrap();
            settle(cx, &host);
        };
        let passive_tips = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                host.window_handle(window)
                    .unwrap()
                    .update(cx, |_, window, _| {
                        nd_backend_gpui::occlusion::occluders(window)
                            .into_iter()
                            .filter(|o| o.draws && !o.blocks_input && !o.takes_keys)
                            .map(|o| o.bounds)
                            .collect::<Vec<_>>()
                    })
                    .unwrap()
            })
        };
        for id in ["grid", "home", "tabs"] {
            let b = by_test_id(&host, window, id).bounds.unwrap();
            let bottom = b.origin.y + b.size.height;
            let center = b.origin.x + b.size.width / 2.;
            let (pointer_x, pointer_y) = (b.origin.x + 6., b.origin.y + b.size.height / 2.);
            move_to(&mut cx, pointer_x, pointer_y);
            if preset == nd_theme::Preset::Fluent {
                cx.advance_clock(Duration::from_secs(1));
                settle(&mut cx, &host);
                let tips = passive_tips(&mut cx);
                let y = if id == "grid" { pointer_y + 20. } else { pointer_y - 20. - 32. };
                assert!(
                    tips.iter().any(|tip| (tip.top().as_f32() - y).abs() <= 1.
                        && (tip.center().x.as_f32() - pointer_x).abs() <= 1.
                        && tip.size.height == gpui::px(32.)),
                    "{id}: {b:?}, {tips:?}"
                );
                move_to(&mut cx, 20., 315.);
                assert!(passive_tips(&mut cx).is_empty());
                continue;
            }
            let tip = || {
                let capture = host.job(|app| app.capture(window)).unwrap();
                let image = image::load_from_memory(&capture.png).unwrap().to_luma8();
                let scale = image.width() as f32 / 400.;
                let y = ((bottom + 8.) * scale) as u32;
                let dark = |x: &u32| image.get_pixel(*x, y).0[0] < 110;
                let mut pixels = (0..image.width()).filter(dark);
                let first = pixels.next()?;
                let last = pixels.next_back()?;
                let x = (first + last) / 2;
                let shade = |dy: f32| image.get_pixel(x, ((bottom + dy) * scale) as u32).0[0];
                assert!(shade(2.) > 150 && shade(6.) < 110, "{id} leaves a 4 px gap");
                assert!(shade(33.) < 110 && shade(37.) > 150, "{id} is 32 px tall");
                Some((first + last) as f32 / (2. * scale))
            };
            cx.advance_clock(Duration::from_millis(499));
            settle(&mut cx, &host);
            assert_eq!(tip(), None, "{id} before the hover delay");
            cx.advance_clock(Duration::from_millis(1));
            settle(&mut cx, &host);
            let x = tip().unwrap_or_else(|| panic!("no tip below {id} at {b:?}"));
            assert!((x - center).abs() <= 2., "{id}: centre {center}, tip {x}");
            let occlusion = passive_tips(&mut cx);
            assert!(
                occlusion.iter().any(|b| b.top() == gpui::px(bottom + 4.)
                    && b.size.height == gpui::px(32.)
                    && (b.center().x.as_f32() - center).abs() < 2.),
                "{id}: {occlusion:?}"
            );
            move_to(&mut cx, 20., 315.);
            assert!(passive_tips(&mut cx).is_empty());
            assert_eq!(tip(), None, "{id} after leaving");
        }
        let back = by_test_id(&host, window, "back").bounds.unwrap();
        move_to(&mut cx, back.origin.x + 10., back.origin.y + 10.);
        if preset == nd_theme::Preset::Fluent {
            cx.advance_clock(Duration::from_secs(1));
            settle(&mut cx, &host);
            let tips = passive_tips(&mut cx);
            assert!(
                tips.iter().any(|tip| tip.left() >= gpui::px(6.)
                    && tip.size.width <= gpui::px(320.)
                    && tip.size.height > gpui::px(32.)
                    && tip.bottom() == gpui::px(back.origin.y + 10. - 20.)),
                "{tips:?}"
            );
            return;
        }
        let frame = || image::load_from_memory(&host.job(|app| app.capture(window)).unwrap().png).unwrap().to_luma8();
        let before = frame();
        cx.advance_clock(Duration::from_millis(500));
        settle(&mut cx, &host);
        let after = frame();
        let scale = after.width() as f32 / 400.;
        let mut edges = (after.width(), after.height(), 0, 0);
        for (x, y, pixel) in after.enumerate_pixels() {
            if pixel[0] < 110 && before.get_pixel(x, y)[0] > 150 {
                edges.0 = edges.0.min(x);
                edges.1 = edges.1.min(y);
                edges.2 = edges.2.max(x + 1);
                edges.3 = edges.3.max(y + 1);
            }
        }
        let (left, top, right, bottom) = edges;
        assert!(bottom > top && (bottom - top) as f32 >= 64. * scale, "wrapped tip at {edges:?}, owner {back:?}");
        assert!(left as f32 >= 6. * scale && (after.width() - right) as f32 >= 6. * scale, "{edges:?}");
        assert!(top as f32 >= 6. * scale && bottom as f32 <= (back.origin.y - 4.) * scale, "{edges:?}");
        assert!(after.get_pixel(left, top)[0] > 150, "rounded corner");
    }

    pub fn keys_reach_nd_dispatch_before_gpui() {
        let Opened { mut cx, host, window, bumps } = open_counter();
        let root = node(&host, window, |n| n.role == Role::Group).id;
        cx.update(|cx| host.update(cx, |app| app.focus(window, root)));
        let key = Keystroke::parse("ctrl-k").expect("keystroke");
        cx.update(|cx| host.update(cx, |app| app.synthesize(window, &SyntheticInput::Key(key)))).expect("posted");
        settle(&mut cx, &host);
        assert_eq!(bumps.get(), 1, "the nd binding fired through GPUI's keystroke path");
    }

    /// WinUI's button shades its bottom row at rest (ControlElevationBorderBrush) and drops the
    /// shade while pressed, both edges then ControlStrokeColorDefault.
    pub fn fluent_pressed_button_drops_its_elevation() {
        let Opened { mut cx, host, window, .. } = open_counter();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Fluent));
        settle(&mut cx, &host);
        let b = by_test_id(&host, window, "add").bounds.expect("add");
        let edges = |host: &GpuiHost| {
            if crate::common::no_captures() {
                return None;
            }
            let capture = host.job(|app| app.capture(window)).expect("capture");
            let image = image::load_from_memory(&capture.png).expect("png").to_luma8();
            let scale = capture.width as f32 / 320.;
            let x = ((b.origin.x + 4.) * scale) as u32;
            let (top, bottom) = ((b.origin.y * scale) as u32, ((b.origin.y + b.size.height) * scale) as u32 - 1);
            Some((image.get_pixel(x, top).0[0], image.get_pixel(x, bottom).0[0]))
        };
        if let Some((top, bottom)) = edges(&host) {
            assert!(bottom + 10 < top, "at rest the bottom row is shaded: top {top}, bottom {bottom}");
        }
        let at = nd_ui::Point { x: b.origin.x + 4., y: b.origin.y + b.size.height / 2. };
        let down = SyntheticInput::Pointer { phase: PointerPhase::Down, at, button: MouseButton::Left, click_count: 1 };
        cx.update(|cx| host.update(cx, |app| app.synthesize(window, &down))).expect("posted");
        settle(&mut cx, &host);
        if let Some((top, bottom)) = edges(&host) {
            assert!(top.abs_diff(bottom) <= 3, "pressed, both edges match: top {top}, bottom {bottom}");
        }
    }

    pub fn fluent_focus_keeps_absolute_button_position() {
        struct Floating;
        impl Render for Floating {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(button("float", "Jump").focusable().absolute().right(px(24.)).bottom(px(36.)))
            }
        }
        let mut cx = headless();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("focus").size(size(px(320.), px(240.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| Floating)).id());
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Fluent));
        settle(&mut cx, &host);
        let button = || by_test_id(&host, window, "float");
        let before = button().bounds.unwrap();
        assert!(cx.update(|cx| host.update(cx, |app| app.focus_id(window, "float"))));
        settle(&mut cx, &host);
        assert!(button().focused);
        assert_eq!(button().bounds, Some(before));
    }

    pub fn fluent_access_keys_press_buttons() {
        let Opened { mut cx, host, window, .. } = open_counter();
        let mut alt = Keystroke::parse("a").expect("keystroke");
        alt.key = "alt".into();
        let send = |cx: &mut HeadlessAppContext, keys: &[Keystroke]| {
            cx.update(|cx| {
                host.update(cx, |app| {
                    for key in keys {
                        app.synthesize(window, &SyntheticInput::Key(key.clone())).expect("posted");
                    }
                })
            });
            settle(cx, &host);
        };
        let key = |k: &'static str| Keystroke::parse(k).expect("keystroke");
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        settle(&mut cx, &host);
        send(&mut cx, &[key("alt-a")]);
        assert_eq!(count_text(&host, window), "0", "access keys are the Fluent look's");

        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Fluent));
        settle(&mut cx, &host);
        send(&mut cx, &[alt.clone()]);
        let add = by_test_id(&host, window, "add").bounds.expect("add");
        let tip = (add.origin.x + add.size.width / 2., add.origin.y + add.size.height + 3.);
        let fill = |host: &GpuiHost| {
            if crate::common::no_captures() {
                return None;
            }
            let capture = host.job(|app| app.capture(window)).expect("capture");
            let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
            let scale = capture.width as f32 / 320.;
            Some(image.get_pixel((tip.0 * scale) as u32, (tip.1 * scale) as u32).0)
        };
        if let Some(p) = fill(&host) {
            assert!(p[..3].iter().all(|c| c.abs_diff(0x76) <= 2), "the key tip sits under the button: {p:?}");
        }
        send(&mut cx, &[key("a")]);
        assert_eq!(count_text(&host, window), "1", "typing the key presses the button");
        if let Some(p) = fill(&host) {
            assert!(p[..3].iter().any(|c| c.abs_diff(0x76) > 2), "the press hid the tips: {p:?}");
        }
        send(&mut cx, &[key("alt-a")]);
        assert_eq!(count_text(&host, window), "2", "Alt+A presses it without the tips");
        send(&mut cx, &[alt.clone(), key("escape"), key("a")]);
        assert_eq!(count_text(&host, window), "2", "Esc hides the tips and the key goes nowhere");
        send(&mut cx, &[alt, key("x"), key("a")]);
        assert_eq!(count_text(&host, window), "3", "a key no tip has is rejected and the tips stay");
    }

    pub fn windows_open_and_close_with_the_app() {
        let Opened { mut cx, host, window, .. } = open_counter();
        let second = cx.update(|cx| {
            host.update(cx, |app| {
                app.open_window(WindowOptions::main("second").size(size(px(200.), px(100.))), |_, cx| {
                    cx.new(|_| TitleRow)
                })
                .id()
            })
        });
        settle(&mut cx, &host);
        let (a, b) = (host.window_handle(window).expect("first"), host.window_handle(second).expect("second"));
        assert_ne!(a.window_id(), b.window_id());
        assert_eq!(cx.update(|cx| cx.windows().len()), 2);
        assert!(by_test_id(&host, second, "trailing").bounds.is_some(), "the second window draws its own tree");
        cx.update(|cx| host.update(cx, |app| app.close_window(second)));
        settle(&mut cx, &host);
        assert!(host.window_handle(second).is_none());
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
        assert_eq!(count_text(&host, window), "0", "the other window is untouched");
    }

    pub fn resizing_a_centred_window_reports_its_origin() {
        let mut cx = headless();
        let mut id = None;
        let reported = Rc::new(Cell::new(None));
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let observed = reported.clone();
                let handle = app.open_window(WindowOptions::main("main").size(size(px(400.), px(200.))), |w, cx| {
                    w.on_frame_changed(move |w, _| observed.set(Some(w.origin())));
                    cx.new(|_| TitleRow)
                });
                id = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        assert_eq!(reported.get(), None, "opening is not a frame change");
        let handle = host.window_handle(id.expect("window")).expect("handle");
        let origin = cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    let origin = window.bounds().origin;
                    window.resize(size(px(500.), px(300.)));
                    window.bounds_changed(cx);
                    assert_eq!(window.bounds().origin, origin);
                    nd_ui::Point { x: origin.x.as_f32(), y: origin.y.as_f32() }
                })
                .expect("window")
        });
        settle(&mut cx, &host);
        assert_eq!(reported.get(), Some(Some(origin)));
    }

    pub fn private_windows_are_hidden_before_they_draw() {
        let mut cx = headless();
        let captures = Captures::default();
        let mut ids = Vec::new();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(captures.clone()).start(cx, |app| {
                for name in ["a", "b"] {
                    let mut options = WindowOptions::main(name).tab_group("tabs");
                    options.private = name == "a";
                    ids.push(app.open_window(options, |_, cx| cx.new(|_| TitleRow)).id());
                }
            })
        });
        settle(&mut cx, &host);
        let (a, b) = (ids[0], ids[1]);
        let handle = host.window_handle(a).expect("a").window_id();
        assert_eq!(host.window_handle(b).expect("b").window_id(), handle, "two tabs of one window");
        let told = |captures: &Captures| std::mem::take(&mut *captures.0.borrow_mut());
        let opened = told(&captures);
        assert!(!opened.is_empty() && opened.iter().all(|t| *t == (handle, true)), "{opened:?}");
        assert!(captures.1.get().is_some_and(|told| told > 0), "it was hidden after its first draw");

        let mut set = |window, private| {
            let answer = cx.update(|cx| host.update(cx, |app| app.set_window_private(window, private)));
            (answer, told(&captures).last().copied())
        };
        assert_eq!(set(b, true), (CapturePrivacy::Hidden, Some((handle, true))));
        assert_eq!(set(a, false), (CapturePrivacy::Hidden, Some((handle, true))), "the other tab is private");
        assert_eq!(set(b, false), (CapturePrivacy::Shown, Some((handle, false))));
        assert_eq!(set(b, true), (CapturePrivacy::Hidden, Some((handle, true))));
        cx.update(|cx| host.update(cx, |app| app.close_window(b)));
        settle(&mut cx, &host);
        assert_eq!(told(&captures).last(), Some(&(handle, false)), "the private tab has closed");
    }

    pub fn titlebar_insets_come_from_the_os_hooks() {
        let mut cx = headless();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(Captions).start(cx, |app| {
                let handle = app.open_window(WindowOptions::main("main").size(size(px(400.), px(200.))), |_, cx| {
                    cx.new(|_| TitleRow)
                });
                window = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        let window = window.expect("window");
        let title = by_test_id(&host, window, "title").bounds.expect("title");
        let trailing = by_test_id(&host, window, "trailing").bounds.expect("trailing");
        assert_eq!(title.size.height, 32.);
        assert_eq!(trailing.origin.x, 400. - 8. - 138. - 20.);
        assert_eq!(by_test_id(&host, window, "leading").bounds.expect("leading").origin.x, 8.);
        let insets = host.read(|app| app.window(window).expect("window").titlebar_insets());
        assert_eq!(insets.trailing, 138.);
        // The test platform decorates on the server side: the controls draw nothing.
        let controls = node(&host, window, |n| n.role == Role::WindowControls);
        assert!(controls.bounds.is_none_or(|b| b.size.width == 0.), "{:?}", controls.bounds);
    }

    pub fn embedded_controls_inherit_the_title_rows_opacity() {
        struct Bar;
        impl Render for Bar {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                nd_components::toolbar().leading(window_controls().embedded()).title("Places")
            }
        }

        struct Controls(Rc<Cell<bool>>);
        impl OsHooks for Controls {
            fn window_controls(
                &self,
                cx: &nd_backend_gpui::ChromeContext,
                _: &mut gpui::Window,
            ) -> Option<gpui::AnyElement> {
                self.0.set(cx.embedded && cx.in_title_row);
                None
            }
        }

        let mut cx = headless();
        let embedded = Rc::new(Cell::new(false));
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(Controls(embedded.clone())).start(cx, |app| {
                app.open_window(WindowOptions::main("places"), |_, cx| cx.new(|_| Bar));
            })
        });
        settle(&mut cx, &host);
        assert!(embedded.get());
    }

    pub fn the_root_fills_the_first_frame_after_a_header_change() {
        struct Header(Rc<Cell<bool>>);
        impl OsHooks for Header {
            fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
                self.0.get().then_some(47.)
            }
        }
        struct Page;
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().id("page").size_full()
            }
        }

        let mut cx = headless();
        let shown = Rc::new(Cell::new(false));
        let mut id = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(Header(shown.clone())).start(cx, |app| {
                let options = WindowOptions::main("main").size(size(px(400.), px(200.)));
                id = Some(app.open_window(options, |_, cx| cx.new(|_| Page)).id());
            })
        });
        settle(&mut cx, &host);
        let id = id.expect("window");
        let handle = host.window_handle(id).expect("handle");
        for (visible, top) in [(true, 47.), (false, 0.)] {
            shown.set(visible);
            cx.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                    })
                    .expect("window")
            });
            let page = by_test_id(&host, id, "page").bounds.expect("page");
            assert_eq!((page.origin.y, page.size.height), (top, 200.));
        }
    }

    pub fn a_window_without_a_title_row_goes_under_a_title_bar() {
        let mut cx = headless();
        let mut windows = Vec::new();
        let changes = Rc::new(Cell::new(0));
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(ClientDecorated).start(cx, |app| {
                let options = |id: &'static str| WindowOptions::main(id).size(size(px(400.), px(200.)));
                let bare = |_: &mut Window, cx: &mut nd_ui::App| {
                    cx.new(|_| RowWithButton {
                        hovered: Rc::default(),
                        moves: Rc::default(),
                        row_taps: Rc::default(),
                        clicks: Rc::default(),
                    })
                };
                let observed = changes.clone();
                windows.push(
                    app.open_window(options("bare"), |window, cx| {
                        window.on_frame_changed(move |_, _| observed.set(observed.get() + 1));
                        bare(window, cx)
                    })
                    .id(),
                );
                windows.push(app.open_window(options("custom").titlebar(nd_ui::Titlebar::Custom), bare).id());
                windows.push(app.open_window(options("titled"), |_, cx| cx.new(|_| TitleRow)).id());
            })
        });
        let row_y = || by_test_id(&host, windows[0], "row").bounds.expect("row").origin.y;
        assert_eq!(row_y(), 67., "the first draw includes the header");
        settle(&mut cx, &host);
        let height = |w: WindowId| host.read(|app| app.window(w).expect("window").viewport_size().height);
        assert_eq!(height(windows[0]), 200., "restoring the viewport must preserve the content");
        let handle = host.window_handle(windows[0]).expect("bare window");
        let outer = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| handle.update(cx, |_, window, _| window.bounds().size.height).expect("bounds"))
        };
        assert_eq!(outer(&mut cx), px(247.));
        host.job(|_| cx.update(|cx| host.draw(cx)));
        assert_eq!(outer(&mut cx), px(247.));
        assert_eq!(row_y(), 67., "automation kept the header");
        cx.update(|cx| handle.update(cx, |_, window, cx| window.bounds_changed(cx)).unwrap());
        settle(&mut cx, &host);
        assert_eq!(changes.get(), 0, "the header was neither a move nor a content resize");
        assert_eq!(height(windows[1]), 200., "a custom title bar is the app's to draw");
        assert_eq!(height(windows[2]), 200., "the app drew a title row");
        let insets = host.read(|app| app.window(windows[0]).expect("window").titlebar_insets());
        assert_eq!(insets, TitlebarInsets::default(), "the controls are over the title bar, not the content");
    }

    /// A sheet is named once: in its header where nd draws one, above its body where none does.
    pub fn a_sheet_shows_its_title_once() {
        struct Header(bool);
        impl OsHooks for Header {
            fn title_bar(&self, _: WindowId, _: &gpui::Window) -> Option<f32> {
                self.0.then_some(47.)
            }
        }
        struct Sheet(Entity<SheetContent>);
        impl Render for Sheet {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        struct SheetContent(Rc<Cell<&'static str>>);
        impl Render for SheetContent {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                nd_components::sheet_layout(self.0.get()).child(div().id("body").w_full().h(px(20.)))
            }
        }

        for (header, titled) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut cx = headless();
            let name = Rc::new(Cell::new("Connect to Server"));
            let mut opened = None;
            let host = cx.update(|cx| {
                GpuiHost::builder().quit_when_empty(false).hooks(Header(header)).start(cx, |app| {
                    let main = app.open_window(WindowOptions::main("main"), |_, cx| cx.new(|_| TitleRow));
                    let options = WindowOptions::main("sheet").kind(nd_ui::WindowKind::Sheet { parent: main.id() });
                    let options = if titled { options.title("Connect to Server") } else { options };
                    let content = app.new(|_| SheetContent(name.clone()));
                    let shown = content.clone();
                    opened = Some((app.open_window(options, |_, cx| cx.new(|_| Sheet(shown))).id(), content));
                })
            });
            settle(&mut cx, &host);
            let (sheet, content) = opened.expect("sheet");
            for title in ["Connect to Server", "Sign In"] {
                name.set(title);
                cx.update(|cx| host.update(cx, |app| content.update(app, |_, cx| cx.notify())));
                settle(&mut cx, &host);
                let in_content = host.read(|app| {
                    let tree = app.semantic_window(sheet).expect("sheet");
                    // The root itself carries the window's title.
                    tree.root.children.iter().any(|child| find(child, &|n| n.name == title).is_some())
                });
                assert_eq!(in_content, !header, "{title}, header {header}, titled {titled}");
                let named = host.read(|app| app.window(sheet).expect("sheet").title().clone());
                assert_eq!(named, title, "header {header}, titled {titled}");
            }
        }
    }

    pub fn a_window_of_another_app_parents_a_modal_child() {
        let mut cx = headless();
        let asked = Asked::default();
        let parent = ForeignParent::from_portal("wayland:1f2e").expect("a handle");
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(asked.clone()).start(cx, |app| {
                let child = WindowOptions::main("child").child_of(parent.clone());
                app.open_window(child.clone().modal(), |_, cx| cx.new(|_| TitleRow));
                app.open_window(child, |_, cx| cx.new(|_| TitleRow));
                app.open_window(WindowOptions::main("main"), |_, cx| cx.new(|_| TitleRow));
            })
        });
        settle(&mut cx, &host);
        let asked = asked.0.borrow().clone();
        let expected = if cfg!(target_os = "linux") {
            vec![
                (gpui::WindowKind::Dialog, Some(parent.clone()), true),
                (gpui::WindowKind::Floating, Some(parent), true),
                (gpui::WindowKind::Normal, None, true),
            ]
        } else {
            vec![(gpui::WindowKind::Normal, None, true); 3]
        };
        assert_eq!(asked, expected);
    }

    /// The options of a floating window name its parent's window, and it opens in the middle of it.
    pub fn a_floating_window_opens_over_its_parent() {
        type Seen = (gpui::WindowKind, Option<gpui::AnyWindowHandle>, bool, Option<gpui::WindowBounds>);
        #[derive(Clone, Default)]
        struct Over(Rc<std::cell::RefCell<Vec<Seen>>>);
        impl OsHooks for Over {
            fn window_options(&self, _: WindowId, o: &mut gpui::WindowOptions) {
                self.0.borrow_mut().push((o.kind.clone(), o.parent, o.is_minimizable, o.window_bounds));
            }
        }
        let mut cx = headless();
        let seen = Over::default();
        let mut parent = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(seen.clone()).start(cx, |app| {
                let options = WindowOptions::main("main").size(size(px(600.), px(400.)));
                parent = Some(app.open_window(options, |_, cx| cx.new(|_| TitleRow)).id());
            })
        });
        settle(&mut cx, &host);
        let parent = parent.expect("window");
        let handle = host.window_handle(parent).expect("parent");
        let around = cx.update(|cx| handle.update(cx, |_, window, _| window.bounds()).expect("bounds"));
        let preview = cx.update(|cx| {
            host.update(cx, |app| {
                let options = WindowOptions::main("preview")
                    .kind(nd_ui::WindowKind::Floating { parent })
                    .size(size(px(300.), px(200.)));
                app.open_window(options, |_, cx| cx.new(|_| TitleRow)).id()
            })
        });
        settle(&mut cx, &host);
        {
            let seen = seen.0.borrow();
            assert_eq!((seen[0].1, seen[0].2), (None, true));
            assert_eq!((&seen[1].0, seen[1].1, seen[1].2), (&gpui::WindowKind::Floating, Some(handle), false));
            let bounds = seen[1].3.expect("placed").get_bounds();
            assert_eq!(bounds.center(), around.center(), "{bounds:?} over {around:?}");
        }
        cx.update(|cx| host.update(cx, |app| app.close_window(parent)));
        settle(&mut cx, &host);
        assert!(host.window_handle(parent).is_none() && host.window_handle(preview).is_none(), "both closed");
    }

    /// The frame a window's own draw runs closes that window.
    pub fn a_render_can_close_the_window_being_drawn() {
        struct Closes {
            now: Rc<Cell<bool>>,
        }
        impl Render for Closes {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                cx.notify();
                if self.now.get() {
                    cx.close_window(window.id());
                }
                div().size_full()
            }
        }
        let mut cx = headless();
        let mut id = None;
        let now = Rc::new(Cell::new(false));
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                app.open_window(WindowOptions::main("main"), |_, cx| cx.new(|_| TitleRow));
                let now = now.clone();
                id = Some(app.open_window(WindowOptions::main("closes"), |_, cx| cx.new(|_| Closes { now })).id());
            })
        });
        settle(&mut cx, &host);
        let id = id.expect("window");
        let handle = host.window_handle(id).expect("handle");
        now.set(true);
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .expect("window");
        });
        assert!(host.read(|app| app.window(id).is_none()), "the draw ran the frame that closed it");
        settle(&mut cx, &host);
        assert!(host.window_handle(id).is_none(), "the OS window closed");
    }

    pub fn an_open_window_takes_a_new_content_size() {
        let mut cx = headless();
        let mut id = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(ClientDecorated).start(cx, |app| {
                let options = WindowOptions::main("main").size(size(px(400.), px(200.)));
                let bare = |_: &mut Window, cx: &mut nd_ui::App| {
                    cx.new(|_| RowWithButton {
                        hovered: Rc::default(),
                        moves: Rc::default(),
                        row_taps: Rc::default(),
                        clicks: Rc::default(),
                    })
                };
                id = Some(app.open_window(options.min_size(size(px(300.), px(150.))), bare).id());
            })
        });
        settle(&mut cx, &host);
        let id = id.expect("window");
        let handle = host.window_handle(id).expect("handle");
        cx.update(|cx| {
            host.update(cx, |app| {
                app.set_window_size(id, size(px(640.), px(100.)));
            })
        });
        settle(&mut cx, &host);
        let outer = cx.update(|cx| handle.update(cx, |_, window, _| window.bounds().size).expect("bounds"));
        assert_eq!(outer, size(px(640.), px(197.)), "the header nd draws is on top of the content");
        cx.update(|cx| handle.update(cx, |_, window, cx| window.bounds_changed(cx)).expect("window"));
        settle(&mut cx, &host);
        let viewport = host.read(|app| app.window(id).expect("window").viewport_size());
        assert_eq!((viewport.width, viewport.height), (640., 150.));
    }

    /// Nothing else wakes the host: the title alone brings it to the OS window.
    pub fn a_title_set_in_a_render_reaches_the_os_window() {
        struct Titled(Rc<Cell<u32>>);
        impl Render for Titled {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                cx.set_window_title(window.id(), format!("doc {}", self.0.get()));
                div().size_full()
            }
        }
        let mut cx = headless();
        let n = Rc::new(Cell::new(1));
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let view = Titled(n.clone());
                opened = Some(app.open_window(WindowOptions::main("main").title("start"), |_, cx| cx.new(|_| view)));
            })
        });
        settle(&mut cx, &host);
        let window = opened.expect("window");
        let handle = host.window_handle(window.id()).expect("handle");
        let title = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| handle.update(cx, |_, window, _| window.window_title()).expect("window"))
        };
        assert_eq!(title(&mut cx), "doc 1");
        // Rendered by the host's own frame, then by the frame a draw of the window runs.
        n.set(2);
        cx.update(|cx| host.update(cx, |app| window.root().update(app, |_, cx| cx.notify())));
        cx.run_until_parked();
        assert_eq!(title(&mut cx), "doc 2");
        n.set(3);
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.resize(size(px(500.), px(400.)));
                    window.bounds_changed(cx);
                    window.draw(cx).clear(cx);
                })
                .expect("window")
        });
        cx.run_until_parked();
        assert_eq!(title(&mut cx), "doc 3");
    }

    /// The resize goes to a window the host has not opened yet.
    pub fn a_window_resized_in_the_update_that_opens_it_opens_at_that_size() {
        let open = |app: &mut nd_ui::App, id: &'static str| {
            let options = WindowOptions::main(id).size(size(px(400.), px(300.)));
            let window = app.open_window(options, |_, cx| cx.new(|_| TitleRow)).id();
            app.set_window_size(window, size(px(640.), px(480.)));
            window
        };
        let mut cx = headless();
        let mut first = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(ClientDecorated).start(cx, |app| {
                first = Some(open(app, "first"));
            })
        });
        settle(&mut cx, &host);
        let second = cx.update(|cx| host.update(cx, |app| open(app, "second")));
        settle(&mut cx, &host);
        for id in [first.expect("window"), second] {
            let viewport = host.read(|app| app.window(id).expect("window").viewport_size());
            assert_eq!((viewport.width, viewport.height), (640., 480.), "{id:?}");
        }
    }

    pub fn the_settings_window_asks_for_a_fixed_floating_window() {
        let mut cx = headless();
        let asked = Asked::default();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).hooks(asked.clone()).start(cx, |app| {
                app.open_window(WindowOptions::main("main"), |_, cx| cx.new(|_| TitleRow));
                let settings =
                    WindowOptions::main("settings").kind(nd_ui::WindowKind::Settings).size(size(px(560.), px(420.)));
                app.open_window(settings, |_, cx| cx.new(|_| TitleRow));
            })
        });
        settle(&mut cx, &host);
        let kind = if cfg!(target_os = "linux") { gpui::WindowKind::Floating } else { gpui::WindowKind::Normal };
        assert_eq!(asked.0.borrow().clone(), vec![(gpui::WindowKind::Normal, None, true), (kind, None, false)]);
    }

    pub fn capture_renders_the_window() {
        // GPUI renders headless only on macOS (Metal) and Linux (wgpu); Windows captures arrive
        // with the Fluent goldens (M3).
        if crate::common::no_captures() {
            return;
        }
        // The headless app has to outlive the capture.
        let Opened { cx: _cx, host, window, .. } = open_counter();
        let capture = host.job(|app| app.capture(window)).expect("capture");
        assert!(capture.width >= 320 && capture.height >= 240, "{}x{}", capture.width, capture.height);
        let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
        let scale = capture.width as f32 / 320.;
        let boxed = by_test_id(&host, window, "box").bounds.expect("box");
        let x = ((boxed.origin.x + boxed.size.width / 2.) * scale) as u32;
        let y = ((boxed.origin.y + boxed.size.height / 2.) * scale) as u32;
        let p = image.get_pixel(x, y).0;
        assert!(p[2] > 200 && p[0] < 100, "the blue box is painted where GPUI laid it out: {p:?}");
        let corner = image.get_pixel(2, (capture.height - 3).min(image.height() - 1)).0;
        assert!(corner[0] > 200 && corner[1] > 200, "light background: {corner:?}");
    }

    /// `.scale(0.5)` draws the box at half its size about its centre, its corners with it, and
    /// a tap lands only on what is drawn; its layout box stays where it was.
    pub fn a_scaled_element_paints_at_its_scaled_bounds() {
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let taps = Rc::new(Cell::new(0));
        let t = taps.clone();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("scaled").size(size(px(320.), px(240.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| Scaled { taps: t })).id());
            })
        });
        settle(&mut cx, &host);
        let window = window.expect("window");
        let layout = by_test_id(&host, window, "scaled").bounds.expect("bounds");
        assert_eq!((layout.size.width, layout.size.height), (120., 80.), "the layout keeps its size");
        let capture = host.job(|app| app.capture(window)).expect("capture");
        let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
        let scale = capture.width as f32 / 320.;
        let blue = |x: f32, y: f32| {
            let p = image.get_pixel(((layout.origin.x + x) * scale) as u32, ((layout.origin.y + y) * scale) as u32).0;
            p[2] > 200 && p[0] < 100
        };
        // Drawn over 30..90 by 20..60 of its 120 by 80 box.
        assert!(blue(60., 40.), "the centre is drawn");
        assert!(blue(33., 23.) && blue(87., 57.), "the drawn box reaches to near its scaled corners");
        assert!(!blue(26., 40.) && !blue(94., 40.) && !blue(60., 16.) && !blue(60., 64.), "nothing past them");
        // 2 pt in from the drawn corner: inside a 4 pt radius, outside an unscaled 8 pt one.
        assert!(blue(32., 22.), "the corner radius scaled with it");
        let tap = |cx: &mut HeadlessAppContext, x: f32, y: f32| {
            let at = nd_ui::Point { x: layout.origin.x + x, y: layout.origin.y + y };
            cx.update(|cx| {
                host.update(cx, |app| {
                    for phase in [PointerPhase::Down, PointerPhase::Up] {
                        let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                        app.synthesize(window, &input).expect("posted");
                    }
                })
            });
            settle(cx, &host);
        };
        tap(&mut cx, 10., 10.);
        assert_eq!(taps.get(), 0, "inside the layout box but outside what is drawn");
        tap(&mut cx, 40., 30.);
        assert_eq!(taps.get(), 1, "inside what is drawn");
    }

    pub fn the_backend_releases_what_the_reconciler_drops() {
        let Opened { mut cx, host, window, .. } = open_counter();
        let live = host.backend().live_count();
        assert!(live >= 5, "root, column, text, button, box: {live}");
        cx.update(|cx| host.update(cx, |app| app.close_window(window)));
        settle(&mut cx, &host);
        assert_eq!(host.backend().live_count(), 0);
    }
}

mod gate_m4 {
    use std::cell::RefCell;
    use std::time::Duration;

    use nd_gpui::gpui::{PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point};

    use super::*;

    struct Feed {
        log: Rc<RefCell<Vec<String>>>,
    }

    impl Render for Feed {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let (rotate, page) = (self.log.clone(), self.log.clone());
            let (pinch, drag, zoom) = (self.log.clone(), self.log.clone(), self.log.clone());
            v_flex()
                .size_full()
                .on_rotate(move |e: &nd_ui::RotateEvent, _, _| {
                    rotate.borrow_mut().push(format!("rotate {:?} {:.1}", e.phase, e.degrees))
                })
                .on_swipe_page(move |e: &nd_ui::SwipePageEvent, _, _| {
                    page.borrow_mut().push(format!("page {:?} {:?} {:.2}", e.direction, e.phase, e.progress))
                })
                .on_pinch(move |e: &PinchEvent, _, _| {
                    pinch.borrow_mut().push(format!("pinch {:?} {:.2}", e.phase, e.scale))
                })
                .child(
                    div()
                        .id("handle")
                        .h(px(20.))
                        .w(px(100.))
                        .on_drag(move |e: &DragEvent, _, _| drag.borrow_mut().push(format!("drag {:?}", e.phase))),
                )
                .child(
                    v_flex()
                        .id("list")
                        .h(px(200.))
                        .overflow_y_scroll()
                        .on_scroll_zoom(move |e: &ScrollZoomEvent, _, _| {
                            zoom.borrow_mut().push(format!("zoom {:.2} {}", e.steps, e.modifiers.secondary()))
                        })
                        .children(
                            (0..40)
                                .map(|i| div().id(format!("row-{i}")).h(px(30.)).flex_none().child(format!("Row {i}"))),
                        ),
                )
        }
    }

    fn open_feed() -> (HeadlessAppContext, GpuiHost, WindowId, Rc<RefCell<Vec<String>>>) {
        let mut cx = headless();
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("feed").title("Feed").size(size(px(320.), px(260.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| Feed { log: l })).id());
            })
        });
        settle(&mut cx, &host);
        (cx, host, window.expect("window"), log)
    }

    fn send(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, input: PlatformInput) {
        let handle = host.window_handle(window).expect("gpui window");
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_event(input, cx);
            });
        });
    }

    fn scroll(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, dy: f32, phase: TouchPhase) {
        let event = ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            modifiers: Default::default(),
            touch_phase: phase,
            source: ScrollSource::Pointer,
        };
        // Moves come 8 ms apart, and an end right after the last move: a slow CI runner can
        // oversleep, and a gap of 40 ms before the end would read as a pause with no fling.
        if phase == TouchPhase::Moved {
            std::thread::sleep(Duration::from_millis(8));
        }
        send(cx, host, window, PlatformInput::Scroll(event));
    }

    /// Draws frames in real time for `ms`, as the display link would while something animates.
    fn frames(cx: &mut HeadlessAppContext, host: &GpuiHost, ms: u64) {
        for _ in 0..ms / 16 {
            std::thread::sleep(Duration::from_millis(16));
            cx.update(|cx| {
                host.pump(cx);
                host.draw(cx);
            });
            cx.run_until_parked();
        }
    }

    fn row_top(host: &GpuiHost, window: WindowId) -> f32 {
        by_test_id(host, window, "row-0").bounds.expect("row bounds").origin.y
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_swipe_starts_at_the_revealed_caret() {
        struct Editor;
        impl Render for Editor {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                nd_components::forms::text_area("editor").text(format!("{}Last paragraph", "\n".repeat(80))).size_full()
            }
        }
        let mut cx = headless();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let opts = WindowOptions::main("editor").size(size(px(320.), px(180.)));
                window = Some(app.open_window(opts, |_, cx| cx.new(|_| Editor)).id());
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        settle(&mut cx, &host);
        let id = by_test_id(&host, window, "editor").id;
        assert!(cx.update(|cx| host.update(cx, |app| app.focus(window, id))));
        settle(&mut cx, &host);
        let end = SyntheticInput::Key(Keystroke::parse("ctrl-end").unwrap());
        cx.update(|cx| host.update(cx, |app| app.synthesize(window, &end))).unwrap();
        cx.update(|cx| host.pump(cx));
        scroll(&mut cx, &host, window, 5., TouchPhase::Started);
        scroll(&mut cx, &host, window, 5., TouchPhase::Moved);
        settle(&mut cx, &host);
        let image = image::load_from_memory(&host.job(|app| app.capture(window)).unwrap().png).unwrap().to_luma8();
        let scale = image.width() / 320;
        let ink = image.enumerate_pixels().filter(|(x, y, p)| {
            (20 * scale..90 * scale).contains(x) && (145 * scale..170 * scale).contains(y) && p[0] < 140
        });
        assert!(ink.count() > 25, "the last paragraph must still be visible after two 5 px deltas");
    }

    #[cfg(target_os = "linux")]
    fn sidebar_scrolls(preset: nd_theme::Preset, edge: bool) {
        use nd_components::forms::text_area;
        use nd_components::{
            Lyrics, ShelfHandle, form, lyrics_view, scaffold, shelf, sidebar, source_node, source_tree,
        };
        use nd_ui::backend::{Backend, WindowCommand};
        struct Panels {
            edge: bool,
            cards: ShelfHandle,
            pinches: Rc<Cell<usize>>,
        }
        impl Render for Panels {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let pinches = self.pinches.clone();
                let pane = sidebar().width(px(240.));
                let pane = if self.edge { pane.collapsed(true).edge_reveal() } else { pane };
                let rows = || (0..30).map(|i| format!("Line {i}\n")).collect::<String>();
                let slot = || div().w_full().h(px(100.)).flex_none();
                scaffold()
                    .sidebar(
                        pane.child(
                            v_flex()
                                .size_full()
                                .child(
                                    slot().id("tree-slot").child(
                                        source_tree("tree").nodes(
                                            (0..30).map(|i| source_node(format!("item-{i}"), format!("Item {i}"))),
                                        ),
                                    ),
                                )
                                .child(slot().child(
                                    form().children(
                                        (0..30).map(|i| div().flex_none().h(px(30.)).child(format!("Row {i}"))),
                                    ),
                                ))
                                .child(text_area("area").text(rows()).w_full().h(px(100.)).flex_none())
                                .child(
                                    lyrics_view("lyrics", Lyrics::plain(&rows()), Default::default())
                                        .w_full()
                                        .h(px(100.))
                                        .flex_none(),
                                )
                                .child(shelf("cards", &self.cards).free_scrolling().h(px(100.)).flex_none().children(
                                    (0..10).map(|i| div().flex_none().size(px(100.)).child(format!("Card {i}"))),
                                ))
                                .child(
                                    slot()
                                        .overflow_y_scroll()
                                        .on_pinch(move |_: &PinchEvent, _, _| pinches.set(pinches.get() + 1))
                                        .child(div().id("view-content").h(px(900.)).child("Scroll view")),
                                ),
                        ),
                    )
                    .content(div().size_full().overflow_y_scroll().child(div().id("page").h(px(2000.))))
            }
        }
        let mut cx = headless();
        let pinches = Rc::new(Cell::new(0));
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let opts = WindowOptions::main("panels").size(size(px(if edge { 800. } else { 480. }), px(640.)));
                window = Some(
                    app.open_window(opts, |_, cx| {
                        cx.new(|_| Panels { edge, cards: ShelfHandle::new(), pinches: pinches.clone() })
                    })
                    .id(),
                );
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
        settle(&mut cx, &host);
        if edge {
            for x in [300., 2.] {
                let input = SyntheticInput::Pointer {
                    phase: PointerPhase::Move,
                    at: nd_ui::Point { x, y: 50. },
                    button: MouseButton::Left,
                    click_count: 0,
                };
                cx.update(|cx| host.update(cx, |app| app.synthesize(window, &input))).unwrap();
                settle(&mut cx, &host);
            }
        } else {
            cx.update(|cx| host.update(cx, |app| app.window_command(window, WindowCommand::ToggleSidebar)));
            settle(&mut cx, &host);
        }
        cx.advance_clock(Duration::from_millis(350));
        settle(&mut cx, &host);
        let origin = by_test_id(&host, window, "tree-slot").bounds.unwrap().origin;
        let page = || by_test_id(&host, window, "page").bounds.unwrap();
        let behind = page();
        let handle = host.window_handle(window).unwrap();
        let capture = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| handle.update(cx, |_, w, _| w.render_to_image().unwrap()).unwrap())
        };
        let mut failed = Vec::new();
        for (row, name) in ["tree", "form", "area", "lyrics", "shelf", "view", "tree pixels"].into_iter().enumerate() {
            let y = origin.y + (row % 6) as f32 * 100.;
            let (delta, touch_phase) = match name {
                "tree pixels" => (ScrollDelta::Pixels(point(px(0.), px(-37.))), TouchPhase::Started),
                "shelf" => (ScrollDelta::Lines(point(-2., 0.)), TouchPhase::Moved),
                _ => (ScrollDelta::Lines(point(0., -2.)), TouchPhase::Moved),
            };
            let before = capture(&mut cx);
            send(
                &mut cx,
                &host,
                window,
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(origin.x + 100.), px(y + 50.)),
                    delta,
                    touch_phase,
                    modifiers: Default::default(),
                    source: ScrollSource::Pointer,
                }),
            );
            settle(&mut cx, &host);
            let after = capture(&mut cx);
            let scale = before.height() / 640;
            let changed = (y as u32 + 10..y as u32 + 90).any(|v| {
                (origin.x as u32 + 12..origin.x as u32 + 180).any(|u| {
                    before.get_pixel(u * scale, v * scale)[0].abs_diff(after.get_pixel(u * scale, v * scale)[0]) > 50
                })
            });
            if !changed {
                failed.push(name);
            }
            assert_eq!(page(), behind, "{name} scrolled the page underneath");
        }
        assert!(failed.is_empty(), "{preset:?} edge={edge} did not scroll {failed:?}");

        for (name, y) in [("view", 550.), ("tree", 50.)] {
            if name == "tree" && preset != nd_theme::Preset::Adwaita {
                continue;
            }
            let position = point(px(origin.x + 100.), px(origin.y + y));
            let top = || {
                if name == "tree" {
                    let tree = by_test_id(&host, window, "tree").id;
                    host.backend().probe(tree).parts[0].1.origin.y
                } else {
                    by_test_id(&host, window, "view-content").bounds.unwrap().origin.y
                }
            };
            cx.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        let mut finger = |touch_phase, dy| {
                            window.dispatch_event(
                                PlatformInput::Scroll(ScrollEvent {
                                    position,
                                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                                    touch_phase,
                                    modifiers: Default::default(),
                                    source: ScrollSource::Pointer,
                                }),
                                cx,
                            );
                        };
                        finger(TouchPhase::Started, 0.);
                        for _ in 0..4 {
                            std::thread::sleep(Duration::from_millis(12));
                            finger(TouchPhase::Moved, -6.);
                        }
                        finger(TouchPhase::Ended, 0.);
                    })
                    .unwrap();
            });
            frames(&mut cx, &host, 16);
            let lifted = top();
            frames(&mut cx, &host, 32);
            let held = top();
            assert!(held < lifted, "{name} did not fling ({lifted} -> {held})");
            send(
                &mut cx,
                &host,
                window,
                PlatformInput::Trackpad(gpui::TrackpadEvent {
                    position,
                    modifiers: Default::default(),
                    fingers: 2,
                    phase: TouchPhase::Started,
                    gesture: gpui::TrackpadGesture::Hold,
                }),
            );
            frames(&mut cx, &host, 64);
            assert_eq!(top(), held, "hold missed {name} in {preset:?} edge={edge}");
            assert_eq!(page(), behind);
        }

        for (phase, x) in [(TouchPhase::Started, 100.), (TouchPhase::Moved, 300.), (TouchPhase::Ended, 300.)] {
            let event = gpui::TrackpadEvent {
                position: point(px(origin.x + x), px(origin.y + 550.)),
                modifiers: Default::default(),
                fingers: 2,
                phase,
                gesture: gpui::TrackpadGesture::Pinch { scale: 1., rotation: 0. },
            };
            send(&mut cx, &host, window, PlatformInput::Trackpad(event));
        }
        settle(&mut cx, &host);
        assert_eq!(pinches.get(), 3, "the sidebar owns the pinch through lift");
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_overlaid_sidebar_scrolls() {
        sidebar_scrolls(nd_theme::Preset::Adwaita, false);
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_revealed_sidebar_scrolls() {
        sidebar_scrolls(nd_theme::Preset::Adwaita, true);
    }

    #[cfg(target_os = "linux")]
    pub fn fluent_sidebar_scrolls() {
        for edge in [false, true] {
            sidebar_scrolls(nd_theme::Preset::Fluent, edge);
        }
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_docked_sidebar_scrolls_under_an_empty_overlay() {
        use nd_components::{scaffold, sidebar, source_node, source_tree};
        use nd_ui::backend::Backend;
        struct Docked;
        impl Render for Docked {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let nodes = (0..40).map(|i| source_node(format!("item-{i}"), format!("Item {i}")));
                scaffold()
                    .sidebar(sidebar().width(px(240.)).child(source_tree("tree").nodes(nodes)))
                    .content(div().size_full())
                    .overlay(div().size_full())
            }
        }
        let mut cx = headless();
        let host = cx.update(|cx| GpuiHost::builder().quit_when_empty(false).start(cx, |_| {}));
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        let view = cx.update(|cx| {
            host.update(cx, |app| {
                let opts = WindowOptions::main("docked").size(size(px(800.), px(500.)));
                app.open_window(opts, |_, cx| cx.new(|_| Docked))
            })
        });
        settle(&mut cx, &host);
        let tree = by_test_id(&host, view.id(), "tree").id;
        let top = || host.backend().probe(tree).parts[0].1.origin.y;
        let before = top();
        send(
            &mut cx,
            &host,
            view.id(),
            PlatformInput::Scroll(ScrollEvent {
                position: point(px(100.), px(300.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Started,
                source: ScrollSource::Pointer,
            }),
        );
        settle(&mut cx, &host);
        assert_eq!(top(), before - 40.);
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_held_glow_clears_on_the_first_frame_that_fits() {
        use nd_components::{ShelfHandle, form, shelf, source_node, source_tree};

        struct Views {
            count: usize,
            cards: ShelfHandle,
        }
        impl Render for Views {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let slot = || div().w_full().h(px(100.)).flex_none();
                v_flex()
                    .size_full()
                    .bg(rgb(0xfafafb))
                    .child(slot().child(
                        source_tree("tree").nodes((0..self.count).map(|i| source_node(format!("item-{i}"), "Row"))),
                    ))
                    .child(slot().child(form().child(div().h(px(self.count as f32 * 40.)).flex_none())))
                    .child(
                        shelf("cards", &self.cards)
                            .free_scrolling()
                            .h(px(100.))
                            .flex_none()
                            .children((0..self.count).map(|_| div().size(px(100.)).flex_none())),
                    )
            }
        }
        let mut cx = headless();
        let host = cx.update(|cx| GpuiHost::builder().quit_when_empty(false).start(cx, |_| {}));
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        let mut stale = Vec::new();
        for (row, name) in ["tree", "form", "shelf"].into_iter().enumerate() {
            let view = cx.update(|cx| {
                host.update(cx, |app| {
                    let opts = WindowOptions::main(name).size(size(px(320.), px(300.)));
                    app.open_window(opts, |_, cx| cx.new(|_| Views { count: 20, cards: ShelfHandle::new() }))
                })
            });
            settle(&mut cx, &host);
            let y = row as u32 * 100;
            let horizontal = name == "shelf";
            let handle = host.window_handle(view.id()).unwrap();
            let rim = |w: &gpui::Window| {
                let image = w.render_to_image().unwrap();
                let scale = image.width() / 320;
                let (x, y) = if horizontal { (0, y + 50) } else { (160, y) };
                image.get_pixel(x * scale, y * scale)[0]
            };
            let idle = cx.update_window(handle, |_, w, _| rim(w)).unwrap();
            let (dx, dy) = if horizontal { (40., 0.) } else { (0., 40.) };
            send(
                &mut cx,
                &host,
                view.id(),
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(160.), px(y as f32 + 50.)),
                    delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Started,
                    source: ScrollSource::Pointer,
                }),
            );
            settle(&mut cx, &host);
            assert!(idle.abs_diff(cx.update_window(handle, |_, w, _| rim(w)).unwrap()) > 24, "{name} did not glow");
            host.job(|app| {
                view.root().update(app, |v, cx| {
                    v.count = 1;
                    cx.notify();
                })
            });
            // Read back before GPUI can flush effects and draw a second frame.
            let first = cx
                .update_window(handle, |_, w, cx| {
                    w.refresh();
                    w.draw(cx).clear(cx);
                    rim(w)
                })
                .unwrap();
            if first != idle {
                stale.push(name);
            }
        }
        assert!(stale.is_empty(), "held glow survived the new layout on {stale:?}");
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_lyrics_keep_following_as_the_glow_fades() {
        use nd_components::{LyricLine, Lyrics, LyricsFollowChanged, lyrics_view};

        struct Song(Rc<RefCell<Vec<bool>>>);
        impl Render for Song {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let changes = self.0.clone();
                let lines = (0..20).map(|i| LyricLine::new(Duration::from_secs(i), format!("Line {i}")));
                lyrics_view("lyrics", Lyrics::synced(lines), Default::default())
                    .size_full()
                    .on_follow_change(move |e: &LyricsFollowChanged, _, _| changes.borrow_mut().push(e.following))
            }
        }

        let mut cx = headless();
        let changes = Rc::default();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let opts = WindowOptions::main("song").size(size(px(320.), px(240.)));
                window = Some(app.open_window(opts, |_, cx| cx.new(|_| Song(Rc::clone(&changes)))).id());
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        settle(&mut cx, &host);
        scroll(&mut cx, &host, window, -40., TouchPhase::Started);
        scroll(&mut cx, &host, window, 100., TouchPhase::Moved);
        settle(&mut cx, &host);
        assert_eq!(*changes.borrow(), [false]);
        for phase in [PointerPhase::Down, PointerPhase::Up] {
            let input = SyntheticInput::Pointer {
                phase,
                at: nd_ui::Point { x: 286., y: 212. },
                button: MouseButton::Left,
                click_count: 1,
            };
            cx.update(|cx| host.update(cx, |app| app.synthesize(window, &input))).unwrap();
        }
        settle(&mut cx, &host);
        assert_eq!(*changes.borrow(), [false, true]);
        scroll(&mut cx, &host, window, 0., TouchPhase::Ended);
        std::thread::sleep(Duration::from_millis(32));
        settle(&mut cx, &host);
        assert_eq!(*changes.borrow(), [false, true], "the glow moved, the lyrics stayed at the first line");
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_overshoot() {
        use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
        struct Canvas(bool);
        impl Render for Canvas {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("view")
                    .size_full()
                    .overflow_scroll()
                    .bg(rgb(if self.0 { 0x222226 } else { 0xfafafb }))
                    .child(div().id("content").flex_none().w(px(640.)).h(px(480.)))
            }
        }
        for (mode, dark, pull, reference) in [
            ("light", false, 40., include_bytes!("goldens/linux/gtk-overshoot-light.png").as_slice()),
            ("dark", true, 40., include_bytes!("goldens/linux/gtk-overshoot-dark.png").as_slice()),
            ("partial", false, 16., include_bytes!("goldens/linux/gtk-overshoot-partial.png").as_slice()),
        ] {
            let gtk = image::load_from_memory(reference).unwrap().to_rgb8();
            for (i, (edge, dx, dy)) in
                [("top", 0., 1.), ("bottom", 0., -1.), ("left", 1., 0.), ("right", -1., 0.)].into_iter().enumerate()
            {
                let mut cx = headless();
                let mut window = None;
                let host = cx.update(|cx| {
                    GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                        let opts = WindowOptions::main("overshoot").size(size(px(320.), px(240.)));
                        window = Some(app.open_window(opts, |_, cx| cx.new(|_| Canvas(dark))).id());
                    })
                });
                let window = window.unwrap();
                let mut theme = ThemeRegistry::new(Preset::Adwaita);
                theme.set_os(OsTheme {
                    scheme: Some(if dark { Scheme::Dark } else { Scheme::Light }),
                    ..Default::default()
                });
                host.backend().set_theme(theme);
                settle(&mut cx, &host);
                let capture =
                    || image::load_from_memory(&host.job(|app| app.capture(window)).unwrap().png).unwrap().to_rgb8();
                let event = |delta, phase| {
                    PlatformInput::Scroll(ScrollEvent {
                        position: point(px(160.), px(120.)),
                        delta,
                        modifiers: Default::default(),
                        touch_phase: phase,
                        source: ScrollSource::Pointer,
                    })
                };
                if dx < 0. || dy < 0. {
                    let end = ScrollDelta::Lines(point(
                        dx * 320. / nd_gesture::WHEEL_LINE,
                        dy * 240. / nd_gesture::WHEEL_LINE,
                    ));
                    send(&mut cx, &host, window, event(end, TouchPhase::Moved));
                    settle(&mut cx, &host);
                }
                let before = capture();
                let content = || by_test_id(&host, window, "content").bounds.unwrap();
                let at = content();
                send(
                    &mut cx,
                    &host,
                    window,
                    event(ScrollDelta::Pixels(point(px(dx * pull), px(dy * pull))), TouchPhase::Started),
                );
                settle(&mut cx, &host);
                assert_eq!(at, content(), "content moved at {edge}");
                let result = capture();
                if let Some(dir) = std::env::var_os("ND_OVERSHOOT_SHOTS") {
                    result.save(std::path::Path::new(&dir).join(format!("nd-{mode}-{edge}.png"))).unwrap();
                }
                let scale = result.width() / 320;
                assert_eq!(result.dimensions(), (320 * scale, 240 * scale));
                let (x0, y0) = (i as u32 % 2 * 320, i as u32 / 2 * 240);
                let length = if i < 2 { 320 } else { 240 };
                let mut error = [0u64; 2];
                for u in 0..length {
                    for d in 0..50 {
                        let (x, y) = match i {
                            0 => (u, d),
                            1 => (u, 239 - d),
                            2 => (d, u),
                            _ => (319 - d, u),
                        };
                        let want = gtk.get_pixel(x + x0, y + y0);
                        let got = result.get_pixel(x * scale + scale / 2, y * scale + scale / 2);
                        if d == 0 && u == length / 2 {
                            let idle = before.get_pixel(x * scale + scale / 2, y * scale + scale / 2);
                            assert!(idle[0].abs_diff(got[0]) > 25, "{mode} {edge} needs a pull to light up");
                        }
                        for channel in 0..3 {
                            error[usize::from(d >= 3)] += u64::from(want[channel].abs_diff(got[channel]));
                        }
                    }
                }
                let mean = [error[0] as f32 / (length * 9) as f32, error[1] as f32 / (length * 141) as f32];
                assert!(mean[0] < 3. && mean[1] < 1.2, "{mode} {edge} rim and halo errors {mean:?}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_widget_edges() {
        use nd_components::forms::text_area;
        use nd_components::{Lyrics, ShelfHandle, lyrics_view, shelf, source_node, source_tree};
        use nd_virtual::{ListState, list};

        struct Views {
            shelf: ShelfHandle,
            rows: ListState<u64>,
        }
        impl Render for Views {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                v_flex()
                    .size_full()
                    .bg(rgb(0xfafafb))
                    .child(
                        shelf("cards", &self.shelf)
                            .free_scrolling()
                            .rounded(px(32.))
                            .flex_none()
                            .h(px(100.))
                            .children((0..10).map(|_| div().size(px(100.)).flex_none())),
                    )
                    .child(
                        div().h(px(100.)).w_full().flex_none().child(
                            source_tree("sources").nodes((0..20).map(|i| source_node(format!("item-{i}"), "Row"))),
                        ),
                    )
                    .child(
                        div()
                            .h(px(100.))
                            .w_full()
                            .flex_none()
                            .child(list("rows", &self.rows, |_, _, _| div().h(px(40.)))),
                    )
                    .child(div().h(px(100.)).w_full().flex_none().overflow_y_scroll().child(div().h(px(50.))))
                    .child(text_area("area").text("Line\n".repeat(20)).w_full().h(px(100.)).flex_none())
                    .child(
                        lyrics_view("lyrics", Lyrics::plain(&"Line\n".repeat(20)), Default::default())
                            .w_full()
                            .h(px(100.))
                            .flex_none(),
                    )
            }
        }
        let mut cx = headless();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let opts = WindowOptions::main("edges").size(size(px(320.), px(600.)));
                window = Some(
                    app.open_window(opts, |_, cx| {
                        cx.new(|cx| {
                            let mut rows = ListState::new(cx).estimated_row_height(px(40.));
                            rows.set_items(0..20, cx);
                            Views { shelf: ShelfHandle::new(), rows }
                        })
                    })
                    .id(),
                );
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        settle(&mut cx, &host);
        let capture = || image::load_from_memory(&host.job(|app| app.capture(window)).unwrap().png).unwrap().to_rgb8();
        let initial = capture();
        let scale = initial.width() / 320;
        for (row, name) in ["shelf", "source", "virtual", "fits", "area", "lyrics"].into_iter().enumerate() {
            let y = row as u32 * 100;
            let (dx, dy) = if row == 0 { (40., 0.) } else { (0., 40.) };
            let event = |touch_phase, dx, dy| {
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(160.), px(y as f32 + 50.)),
                    delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                    modifiers: Default::default(),
                    touch_phase,
                    source: ScrollSource::Touch,
                })
            };
            send(&mut cx, &host, window, event(TouchPhase::Started, dx, dy));
            settle(&mut cx, &host);
            let result = capture();
            if row == 0 {
                assert_eq!(
                    initial.get_pixel(0, 14 * scale),
                    result.get_pixel(0, 14 * scale),
                    "outside the shelf radius"
                );
            }
            let diff = (0..5 * scale)
                .map(|d| {
                    let (x, y) = if row == 0 { (d, 50 * scale) } else { (160 * scale, y * scale + d) };
                    initial.get_pixel(x, y)[0].abs_diff(result.get_pixel(x, y)[0])
                })
                .max()
                .unwrap();
            if name == "fits" {
                assert_eq!(diff, 0);
            } else {
                assert!(diff > 24, "{name} edge changed by {diff}");
            }
            send(&mut cx, &host, window, event(TouchPhase::Ended, 0., 0.));
        }

        struct Body(bool);
        impl Render for Body {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let body = nd_components::form().child(div().h(px(1200.)).flex_none());
                if self.0 { body.title("Settings").pin_title() } else { body }
            }
        }
        let sheet = WindowOptions::main("sheet").kind(nd_ui::WindowKind::Sheet { parent: window });
        let dialog =
            WindowOptions::main("dialog").child_of(ForeignParent::from_portal("wayland:1f2e").unwrap()).modal();
        for (name, opts, pinned) in [("sheet", sheet, true), ("dialog", dialog, false)] {
            let child = cx.update(|cx| {
                host.update(cx, |app| {
                    app.open_window(opts.size(size(px(320.), px(240.))), |_, cx| cx.new(|_| Body(pinned))).id()
                })
            });
            settle(&mut cx, &host);
            assert_top_glow(&mut cx, &host, child, name, 160., 120.);
        }

        struct Picker(u64);
        impl Render for Picker {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                v_flex().size_full().justify_end().child(text_area("field").emoji_picker(self.0).w_full())
            }
        }
        let picker = cx.update(|cx| {
            host.update(cx, |app| {
                let opts = WindowOptions::main("emoji").size(size(px(340.), px(520.)));
                app.open_window(opts, |_, cx| cx.new(|_| Picker(0)))
            })
        });
        settle(&mut cx, &host);
        cx.update(|cx| {
            host.update(cx, |app| {
                picker.root().update(app, |p, cx| {
                    p.0 += 1;
                    cx.notify();
                });
            })
        });
        settle(&mut cx, &host);
        let search = SyntheticInput::Key(Keystroke::parse("a").unwrap());
        cx.update(|cx| host.update(cx, |app| app.synthesize(picker.id(), &search))).unwrap();
        settle(&mut cx, &host);
        assert_top_glow(&mut cx, &host, picker.id(), "emoji", 170., 250.);
    }

    #[cfg(target_os = "linux")]
    fn assert_top_glow(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, name: &str, x: f32, y: f32) {
        let capture = || image::load_from_memory(&host.job(|app| app.capture(window)).unwrap().png).unwrap().to_rgb8();
        let initial = capture();
        send(
            cx,
            host,
            window,
            PlatformInput::Scroll(ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(0.), px(40.))),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Started,
                source: ScrollSource::Pointer,
            }),
        );
        settle(cx, host);
        let pulled = capture();
        let x = initial.width() / 2;
        let rim = (0..initial.height() / 2).any(|y| {
            (x - 30..x + 30).filter(|&x| initial.get_pixel(x, y)[0].abs_diff(pulled.get_pixel(x, y)[0]) > 20).count()
                >= 50
        });
        assert!(rim, "expected a top rim in {name}");
    }

    #[cfg(target_os = "linux")]
    pub fn adwaita_popup_scrolls() {
        struct Palette;
        impl Render for Palette {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                use nd_components::{command_palette, palette_item};
                div().size_full().child(
                    command_palette("picker").open(true).items(
                        (0..60).map(|i| palette_item(format!("{i}"), format!("Choice {i}"))).collect::<Vec<_>>(),
                    ),
                )
            }
        }
        let mut cx = headless();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let opts = WindowOptions::main("picker").size(size(px(800.), px(640.)));
                window = Some(app.open_window(opts, |_, cx| cx.new(|_| Palette)).id());
            })
        });
        let window = window.unwrap();
        host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        settle(&mut cx, &host);
        assert_top_glow(&mut cx, &host, window, "command palette", 400., 280.);
    }

    pub fn a_fling_carries_on_and_a_pull_springs_back() {
        let (mut cx, host, window, _) = open_feed();
        let top = by_test_id(&host, window, "list").bounds.expect("list").origin.y;
        assert_eq!(row_top(&host, window), top);

        // Fingers up 200 points quickly, then lift: momentum carries the list further.
        scroll(&mut cx, &host, window, 0., TouchPhase::Started);
        for _ in 0..10 {
            scroll(&mut cx, &host, window, -20., TouchPhase::Moved);
        }
        // Lifted straight away: a pause first would read as a stop, with no fling.
        scroll(&mut cx, &host, window, 0., TouchPhase::Ended);
        let at_lift = top - 200.;
        frames(&mut cx, &host, 2500);
        let rested = row_top(&host, window);
        assert!(rested < at_lift - 100., "the fling travelled on ({at_lift} -> {rested})");
        assert!(rested >= top - (40. * 30. - 200.) - 0.5, "and stopped at the end at most ({rested}, top {top})");

        // Back to the top and past it. Windows stops at the edge.
        scroll(&mut cx, &host, window, 0., TouchPhase::Started);
        for _ in 0..80 {
            scroll(&mut cx, &host, window, 25., TouchPhase::Moved);
        }
        frames(&mut cx, &host, 16);
        let stretched = row_top(&host, window);
        if cfg!(target_os = "macos")
            || (cfg!(target_os = "linux") && nd_theme::Preset::current() != nd_theme::Preset::Adwaita)
        {
            assert!(stretched > top, "pulled past the top ({stretched} > {top})");
            assert!(stretched < top + 200., "but resisted ({stretched})");
        } else {
            assert!((stretched - top).abs() < 0.5, "held at the top with no overshoot ({stretched}, top {top})");
        }
        std::thread::sleep(Duration::from_millis(80));
        scroll(&mut cx, &host, window, 0., TouchPhase::Ended);
        frames(&mut cx, &host, 1200);
        assert!((row_top(&host, window) - top).abs() < 0.5, "rests at the top");
    }

    pub fn linux_trackpad_routes_rotation_and_precise_page_swipes() {
        use gpui::TrackpadGesture;
        let (mut cx, host, window, log) = open_feed();
        let position = point(px(100.), px(100.));
        let mut native = |phase, fingers, gesture| {
            let event = gpui::TrackpadEvent { position, modifiers: Default::default(), fingers, phase, gesture };
            send(&mut cx, &host, window, PlatformInput::Trackpad(event));
        };
        for (phase, scale, rotation) in
            [(TouchPhase::Started, 1., 0.), (TouchPhase::Moved, 1.25, 12.), (TouchPhase::Cancelled, 1., 0.)]
        {
            native(phase, 2, TrackpadGesture::Pinch { scale, rotation });
        }
        for phase in [TouchPhase::Started, TouchPhase::Moved, TouchPhase::Ended] {
            native(phase, 3, TrackpadGesture::Swipe { delta: point(px(300.), px(0.)) });
        }
        for (touch_phase, dx) in [(TouchPhase::Started, 80.), (TouchPhase::Moved, 160.), (TouchPhase::Ended, 0.)] {
            let event = ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
                modifiers: Default::default(),
                touch_phase,
                source: ScrollSource::Pointer,
            };
            send(&mut cx, &host, window, PlatformInput::Scroll(event));
        }
        settle(&mut cx, &host);
        let log = log.borrow();
        assert_eq!(log.len(), 9, "{log:?}");
        assert_eq!(&log[2..5], ["pinch Changed 1.25", "rotate Changed -12.0", "pinch Cancelled 1.00"]);
        assert_eq!(&log[6..], ["page Back Began 0.25", "page Back Changed 0.75", "page Back Ended 1.00"]);
    }

    #[cfg(target_os = "linux")]
    fn shelf_swipes(cards: usize, swipes: &[&[(f32, f32)]]) -> (Vec<f32>, Vec<SwipeDirection>, f32) {
        shelf_swipes_from(cards, cards, swipes)
    }

    #[cfg(target_os = "linux")]
    fn shelf_swipes_from(
        initial: usize,
        cards: usize,
        swipes: &[&[(f32, f32)]],
    ) -> (Vec<f32>, Vec<SwipeDirection>, f32) {
        use nd_components::{ShelfHandle, shelf};

        struct Page {
            shelf: ShelfHandle,
            cards: usize,
            log: Rc<RefCell<Vec<SwipeDirection>>>,
        }
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let log = self.log.clone();
                v_flex()
                    .size_full()
                    .overflow_y_scroll()
                    .on_navigate(move |e: &nd_ui::NavigateEvent, _, _| log.borrow_mut().push(e.direction))
                    .child(
                        shelf("cards", &self.shelf)
                            .free_scrolling()
                            .flex_none()
                            .h(px(120.))
                            .children((0..self.cards).map(|_| div().size(px(120.)).flex_none())),
                    )
                    .child(div().h(px(800.)).flex_none())
            }
        }
        let mut cx = headless();
        let shelf = ShelfHandle::new();
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("page").size(size(px(320.), px(260.)));
                let page = Page { shelf: shelf.clone(), cards: initial, log: log.clone() };
                let handle = app.open_window(options, |_, cx| cx.new(|_| page));
                window = Some((handle.id(), handle.root().clone()));
            })
        });
        let (window, page) = window.expect("window");
        settle(&mut cx, &host);
        if initial != cards {
            cx.update(|cx| {
                host.update(cx, |app| {
                    page.update(app, |page, cx| {
                        page.cards = cards;
                        cx.notify();
                    })
                })
            });
            cx.run_until_parked();
        }
        let top = || by_test_id(&host, window, "cards").bounds.unwrap().origin.y;
        let y = top();
        let mut offsets = Vec::new();
        for swipe in swipes {
            for (i, &(x, y)) in swipe.iter().chain([(0., 0.)].iter()).enumerate() {
                let touch_phase = if i == 0 {
                    TouchPhase::Started
                } else if i == swipe.len() {
                    TouchPhase::Ended
                } else {
                    TouchPhase::Moved
                };
                let event = ScrollEvent {
                    position: point(px(100.), px(80.)),
                    delta: ScrollDelta::Pixels(point(px(x), px(y))),
                    modifiers: Default::default(),
                    touch_phase,
                    source: ScrollSource::Pointer,
                };
                send(&mut cx, &host, window, PlatformInput::Scroll(event));
                settle(&mut cx, &host);
                if touch_phase != TouchPhase::Ended {
                    offsets.push(shelf.offset());
                }
            }
        }
        (offsets, log.take(), top() - y)
    }

    #[cfg(target_os = "linux")]
    pub fn shelf_keeps_sideways_swipes_and_passes_vertical_scrolls_to_the_page() {
        let (offsets, log, dy) = shelf_swipes(6, &[&[(-3., 0.), (-217., 0.)], &[(100., 0.)], &[(0., -40.)]]);
        assert_eq!(offsets, [0., 220., 120., 120.]);
        assert!(log.is_empty());
        assert!(dy < 0.);
    }

    #[cfg(target_os = "linux")]
    pub fn shelf_takes_the_first_swipe_after_cards_load() {
        let (offsets, log, _) = shelf_swipes_from(0, 6, &[&[(-220., 0.)]]);
        assert_eq!(offsets, [220.]);
        assert!(log.is_empty());
    }

    #[cfg(target_os = "linux")]
    pub fn shelf_yields_at_either_edge() {
        let (offsets, log, _) = shelf_swipes(6, &[&[(220., 0.)]]);
        assert_eq!(offsets, [0.]);
        assert_eq!(log, [SwipeDirection::Back]);
        let (offsets, log, _) = shelf_swipes(6, &[&[(-600., 0.)], &[(-220., 0.)]]);
        assert_eq!(offsets, [400., 400.]);
        assert_eq!(log, [SwipeDirection::Forward]);
    }

    #[cfg(target_os = "linux")]
    pub fn shelf_that_fits_yields_in_both_directions() {
        for (dx, direction) in [(220., SwipeDirection::Back), (-220., SwipeDirection::Forward)] {
            let (offsets, log, _) = shelf_swipes(2, &[&[(dx, 0.)]]);
            assert_eq!(offsets, [0.]);
            assert_eq!(log, [direction]);
        }
    }

    #[cfg(target_os = "linux")]
    pub fn shelf_and_page_keep_their_swipes_on_reversal() {
        let (offsets, log, _) = shelf_swipes(6, &[&[(40., 0.), (-260., 0.)]]);
        assert_eq!(offsets, [0., 0.]);
        assert_eq!(log, [SwipeDirection::Forward]);
        let (offsets, log, _) = shelf_swipes(6, &[&[(-40., 0.), (260., 0.)]]);
        assert_eq!(offsets, [40., 0.]);
        assert!(log.is_empty());
    }

    #[cfg(target_os = "linux")]
    pub fn split_history_tracks_the_fingers_in_the_content_pane() {
        struct Split(Rc<RefCell<Vec<String>>>);
        impl Render for Split {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let log = self.0.clone();
                nd_components::split("panes", nd_components::split::Axis::Horizontal)
                    .size_full()
                    .ratio(0.25)
                    .first(div().id("sidebar").size_full())
                    .second(
                        div()
                            .size_full()
                            .on_navigate(move |e: &nd_ui::NavigateEvent, _, _| {
                                log.borrow_mut().push(format!("{:?}", e.direction))
                            })
                            .child(div().id("page").size_full()),
                    )
            }
        }
        let mut cx = headless();
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("split").size(size(px(320.), px(260.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| Split(log.clone()))).id());
            })
        });
        let window = window.expect("window");
        settle(&mut cx, &host);
        let x = |id| by_test_id(&host, window, id).bounds.unwrap().origin.x;
        let (sidebar, page) = (x("sidebar"), x("page"));
        for (touch_phase, dx) in [(TouchPhase::Started, 60.), (TouchPhase::Moved, 100.), (TouchPhase::Ended, 0.)] {
            let event = ScrollEvent {
                position: point(px(150.), px(100.)),
                delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
                modifiers: Default::default(),
                touch_phase,
                source: ScrollSource::Pointer,
            };
            send(&mut cx, &host, window, PlatformInput::Scroll(event));
            settle(&mut cx, &host);
            assert_eq!(x("sidebar"), sidebar);
            if touch_phase != TouchPhase::Ended {
                assert!(log.borrow().is_empty());
                assert_eq!(x("page") - page, if touch_phase == TouchPhase::Started { 60. } else { 160. });
            }
        }
        assert_eq!(*log.borrow(), ["Back"]);
    }

    pub fn pinch_and_drag_reach_their_handlers() {
        let (mut cx, host, window, log) = open_feed();
        for (phase, delta) in [(TouchPhase::Started, 0.), (TouchPhase::Moved, 0.1), (TouchPhase::Ended, 0.)] {
            let event =
                gpui::PinchEvent { position: point(px(150.), px(150.)), delta, modifiers: Default::default(), phase };
            send(&mut cx, &host, window, PlatformInput::Pinch(event));
        }
        let handle = by_test_id(&host, window, "handle").bounds.expect("handle");
        let from = nd_ui::Point { x: handle.origin.x + 10., y: handle.origin.y + 10. };
        let to = nd_ui::Point { x: from.x + 60., y: from.y };
        cx.update(|cx| host.update(cx, |app| app.synthesize(window, &SyntheticInput::Drag { from, to, steps: 6 })))
            .expect("posted");
        settle(&mut cx, &host);
        let log = log.borrow().clone();
        assert_eq!(&log[..3], ["pinch Began 1.00", "pinch Changed 1.10", "pinch Ended 1.00"], "{log:?}");
        assert_eq!(log.first_drag(), Some("drag Began"), "{log:?}");
        assert_eq!(log.last().map(String::as_str), Some("drag Ended"), "{log:?}");
    }

    pub fn a_wheel_with_the_secondary_key_zooms_instead_of_scrolling() {
        let (mut cx, host, window, log) = open_feed();
        let top = row_top(&host, window);
        let mac = cfg!(target_os = "macos");
        let wheel = |cx: &mut HeadlessAppContext, lines: f32, modifiers: gpui::Modifiers| {
            let event = ScrollEvent {
                position: point(px(100.), px(100.)),
                delta: ScrollDelta::Lines(point(0., lines)),
                modifiers,
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            send(cx, &host, window, PlatformInput::Scroll(event));
        };
        let held = gpui::Modifiers { control: !mac, platform: mac, ..Default::default() };
        wheel(&mut cx, 2., held);
        wheel(&mut cx, -1., held);
        frames(&mut cx, &host, 200);
        assert_eq!(*log.borrow(), ["zoom 2.00 true", "zoom -1.00 true"]);
        assert_eq!(row_top(&host, window), top, "nothing scrolled");

        wheel(&mut cx, -3., Default::default());
        frames(&mut cx, &host, 600);
        assert!(row_top(&host, window) < top, "without the key the wheel scrolls");
        assert_eq!(log.borrow().len(), 2);
    }

    trait FirstDrag {
        fn first_drag(&self) -> Option<&str>;
    }

    impl FirstDrag for Vec<String> {
        fn first_drag(&self) -> Option<&str> {
            self.iter().find(|l| l.starts_with("drag")).map(String::as_str)
        }
    }
}

mod motion {
    use std::time::Duration;

    use super::*;

    /// Blue rows that turn red under the pointer and leave on a slow fade.
    struct Rows {
        rows: Vec<&'static str>,
    }

    impl Render for Rows {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().size_full().p(px(10.)).bg(rgb(0xffffff)).children(self.rows.iter().map(|&row| {
                div()
                    .id(row)
                    .h(px(40.))
                    .flex_none()
                    .bg(rgb(0x3366ff))
                    .hover(|s| s.bg(rgb(0xff0000)))
                    .animate(Animation::linear(Duration::from_secs(20)))
                    .exit_to(|p| p.opacity(0.))
            }))
        }
    }

    fn point_at(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, at: nd_ui::Point) {
        cx.update(|cx| {
            host.update(cx, |app| {
                let input = SyntheticInput::Pointer {
                    phase: PointerPhase::Move,
                    at,
                    button: MouseButton::Left,
                    click_count: 0,
                };
                app.synthesize(window, &input).expect("posted");
            })
        });
        settle(cx, host);
    }

    /// The colour drawn at `at`, in points.
    fn pixel(host: &GpuiHost, window: WindowId, at: nd_ui::Point) -> [u8; 4] {
        let capture = host.job(|app| app.capture(window)).expect("capture");
        let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
        let scale = capture.width as f32 / 320.;
        image.get_pixel((at.x * scale) as u32, (at.y * scale) as u32).0
    }

    /// A row on its way out (`exit_to`) is drawn where it stood, but GPUI hit-tests nothing in
    /// it: the pointer over it no longer lights its hover style.
    pub fn a_leaving_element_takes_no_pointer() {
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("rows").size(size(px(320.), px(240.)));
                let handle = app.open_window(options, |_, cx| cx.new(|_| Rows { rows: vec!["a", "b"] }));
                opened = Some((handle.id(), handle.root().clone()));
            })
        });
        let (window, view) = opened.expect("window");
        settle(&mut cx, &host);
        let row = by_test_id(&host, window, "b");
        let b = row.bounds.expect("row bounds");
        let centre = nd_ui::Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. };
        point_at(&mut cx, &host, window, centre);
        let lit = pixel(&host, window, centre);
        assert!(lit[0] > 200 && lit[2] < 100, "the row lights under the pointer: {lit:?}");

        cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |rows, cx| {
                    rows.rows.pop();
                    cx.notify();
                })
            })
        });
        settle(&mut cx, &host);
        point_at(&mut cx, &host, window, nd_ui::Point { x: centre.x + 1., y: centre.y });
        assert!(host.backend().is_live(row.id), "the row is still leaving");
        assert_eq!(host.backend().bounds(row.id), Some(b), "drawn where it stood");
        let leaving = pixel(&host, window, centre);
        assert!(leaving[2] > 200 && leaving[0] < 100, "the leaving row is drawn unlit: {leaving:?}");
    }

    /// A blue card that fades out while a press on it is held.
    struct Card;

    impl Render for Card {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(px(10.)).bg(rgb(0xffffff)).child(
                div()
                    .id("card")
                    .size(px(100.))
                    .bg(rgb(0x3366ff))
                    .active(|p| p.opacity(0.))
                    .animate(Animation::linear(Duration::from_millis(1))),
            )
        }
    }

    fn press(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId, phase: PointerPhase, at: nd_ui::Point) {
        cx.update(|cx| {
            host.update(cx, |app| {
                let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                app.synthesize(window, &input).expect("posted");
            })
        });
        for _ in 0..3 {
            settle(cx, host);
            std::thread::sleep(Duration::from_millis(5));
        }
        settle(cx, host);
    }

    /// GPUI reports a press on an `.active` div down and up, so its pose shows while it is held.
    pub fn an_active_pose_shows_while_a_press_is_held() {
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("card").size(size(px(320.), px(240.)));
                let handle = app.open_window(options, |_, cx| cx.new(|_| Card));
                opened = Some(handle.id());
            })
        });
        let window = opened.expect("window");
        settle(&mut cx, &host);
        let at = nd_ui::Point { x: 60., y: 60. };
        assert!(pixel(&host, window, at)[2] > 200, "the card at rest");
        press(&mut cx, &host, window, PointerPhase::Down, at);
        let held = pixel(&host, window, at);
        assert!(held[0] > 200 && held[1] > 200, "faded out while held: {held:?}");
        press(&mut cx, &host, window, PointerPhase::Up, at);
        let up = pixel(&host, window, at);
        assert!(up[2] > 200 && up[0] < 100, "back when the button comes up: {up:?}");
    }

    const SLOW: Duration = Duration::from_secs(20);

    /// A box that glides when a row is put above it.
    struct Glide {
        top: bool,
    }

    impl Render for Glide {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().size_full().when(self.top, |d| d.child(div().id("top").h(px(30.)).flex_none())).child(
                div()
                    .id("moving")
                    .h(px(20.))
                    .flex_none()
                    .animate_layout(Animation::linear(SLOW))
                    .child(div().id("inside").size_full().bg(rgb(0x3366ff))),
            )
        }
    }

    fn open<V: Render>(view: impl FnOnce() -> V + 'static) -> (HeadlessAppContext, GpuiHost, WindowId, Entity<V>) {
        let mut cx = headless();
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("motion").size(size(px(320.), px(240.)));
                let handle = app.open_window(options, |_, cx| cx.new(|_| view()));
                opened = Some((handle.id(), handle.root().clone()));
            })
        });
        let (window, view) = opened.expect("window");
        settle(&mut cx, &host);
        (cx, host, window, view)
    }

    /// GPUI lays out as it paints, so nd hears of a move only after the paint that made it; that
    /// paint already draws the element where it was, and the glide starts from there.
    pub fn a_layout_glide_starts_from_the_old_place_in_its_first_frame() {
        let (mut cx, host, window, view) = open(|| Glide { top: false });
        let inside = by_test_id(&host, window, "inside");
        let was = inside.bounds.expect("bounds").origin.y;
        cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |g, cx| {
                    g.top = true;
                    cx.notify();
                })
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
        let first = host.backend().bounds(inside.id).expect("drawn").origin.y;
        assert!((first - was).abs() < 0.01, "the first frame draws it where it was: {was} then {first}");
        settle(&mut cx, &host);
        let moving = by_test_id(&host, window, "moving").bounds.expect("bounds").origin.y;
        assert!((moving - (was + 30.)).abs() < 0.01, "laid out at its new place: {moving}");
        let gliding = host.backend().bounds(inside.id).expect("drawn").origin.y;
        assert!(gliding < was + 1., "and glides from the old one: {gliding}");
    }

    /// nd runs no frame between a button going up and hearing of it. What moves in a draw then stays
    /// where it was through the next ones too, and glides from there afterwards.
    pub fn a_glide_that_starts_as_a_button_goes_up_does_not_jump() {
        use nd_gpui::gpui::{MouseButton, MouseUpEvent, PlatformInput};
        let (mut cx, host, window, view) = open(|| Glide { top: false });
        let inside = by_test_id(&host, window, "inside");
        let was = inside.bounds.expect("bounds").origin.y;
        let y = || host.backend().bounds(inside.id).expect("drawn").origin.y;
        cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |g, cx| {
                    g.top = true;
                    cx.notify();
                })
            });
            host.pump(cx);
            let up = MouseUpEvent { button: MouseButton::Left, click_count: 1, ..MouseUpEvent::default() };
            let handle = host.window_handle(window).expect("gpui window");
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseUp(up), cx));
            for draw in 0..4 {
                host.draw(cx);
                assert!((y() - was).abs() < 0.01, "draw {draw} has it where it was: {was} then {}", y());
            }
        });
        settle(&mut cx, &host);
        assert!((was..was + 1.).contains(&y()), "and it glides from there: {was} then {}", y());
    }

    /// Rows in a scroll view that glide and leave slowly.
    struct Scrolled {
        rows: Vec<usize>,
    }

    impl Render for Scrolled {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().id("list").h(px(120.)).overflow_y_scroll().children(self.rows.iter().map(|&i| {
                div()
                    .id(SharedString::from(format!("row-{i}")))
                    .h(px(30.))
                    .flex_none()
                    .animate(Animation::linear(SLOW))
                    .animate_layout(Animation::linear(SLOW))
                    .exit_to(|p| p.opacity(0.))
                    .child(div().id(SharedString::from(format!("inside-{i}"))).size_full())
            }))
        }
    }

    /// Inside a scrolled parent a leaving row stays where it stood and the row below glides up
    /// from its old place, the scroll offset taken out of both.
    pub fn an_exit_and_a_glide_inside_a_scrolled_parent() {
        let (mut cx, host, window, view) = open(|| Scrolled { rows: (0..10).collect() });
        let row6 = by_test_id(&host, window, "row-6");
        cx.update(|cx| host.update(cx, |app| app.perform(row6.id, &SemanticAction::ScrollIntoView))).expect("scrolled");
        settle(&mut cx, &host);
        let list = by_test_id(&host, window, "list").bounds.expect("list").origin.y;
        let row0 = by_test_id(&host, window, "row-0").bounds.expect("row 0").origin.y;
        assert!(row0 < list - 1., "the list is scrolled: row 0 at {row0}, list at {list}");
        let leaving = by_test_id(&host, window, "inside-5");
        let below = by_test_id(&host, window, "inside-6");
        let (stood, was) = (leaving.bounds.expect("row 5"), below.bounds.expect("row 6").origin.y);

        cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |s, cx| {
                    s.rows.retain(|i| *i != 5);
                    cx.notify();
                })
            })
        });
        settle(&mut cx, &host);
        assert!(host.backend().is_live(leaving.id), "row 5 is leaving, not gone");
        assert_eq!(host.backend().bounds(leaving.id), Some(stood), "drawn where it stood");
        let laid = by_test_id(&host, window, "row-6").bounds.expect("row 6").origin.y;
        assert!((laid - (was - 30.)).abs() < 0.01, "row 6 is laid out in row 5's place: {laid}");
        let drawn = host.backend().bounds(below.id).expect("drawn").origin.y;
        assert!(drawn > was - 1., "and glides up from its old place: {was} then {drawn}");
    }
}

fn main() {
    // libtest-style listing and filtering for nextest, one test per process.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        ("gate_m2::fluent_focus_keeps_absolute_button_position", gate_m2::fluent_focus_keeps_absolute_button_position),
        ("gate_m2::fluent_hover_tips_follow_the_pointer", gate_m2::fluent_hover_tips_follow_the_pointer),
        ("gate_m2::adwaita_hover_tips_follow_their_controls", gate_m2::adwaita_hover_tips_follow_their_controls),
        ("gate_m2::gpui_lays_out_the_retained_tree", gate_m2::gpui_lays_out_the_retained_tree),
        ("gate_m2::a_semantic_click_reaches_the_handler", gate_m2::a_semantic_click_reaches_the_handler),
        (
            "gate_m2::a_pointer_click_goes_through_the_window_input_path",
            gate_m2::a_pointer_click_goes_through_the_window_input_path,
        ),
        (
            "gate_m2::a_button_keeps_its_row_hovered_and_its_press",
            gate_m2::a_button_keeps_its_row_hovered_and_its_press,
        ),
        ("gate_m2::keys_reach_nd_dispatch_before_gpui", gate_m2::keys_reach_nd_dispatch_before_gpui),
        ("gate_m2::fluent_access_keys_press_buttons", gate_m2::fluent_access_keys_press_buttons),
        ("gate_m2::fluent_pressed_button_drops_its_elevation", gate_m2::fluent_pressed_button_drops_its_elevation),
        ("gate_m2::windows_open_and_close_with_the_app", gate_m2::windows_open_and_close_with_the_app),
        (
            "gate_m2::resizing_a_centred_window_reports_its_origin",
            gate_m2::resizing_a_centred_window_reports_its_origin,
        ),
        ("gate_m2::private_windows_are_hidden_before_they_draw", gate_m2::private_windows_are_hidden_before_they_draw),
        ("gate_m2::titlebar_insets_come_from_the_os_hooks", gate_m2::titlebar_insets_come_from_the_os_hooks),
        (
            "gate_m2::embedded_controls_inherit_the_title_rows_opacity",
            gate_m2::embedded_controls_inherit_the_title_rows_opacity,
        ),
        (
            "gate_m2::the_root_fills_the_first_frame_after_a_header_change",
            gate_m2::the_root_fills_the_first_frame_after_a_header_change,
        ),
        (
            "gate_m2::a_window_without_a_title_row_goes_under_a_title_bar",
            gate_m2::a_window_without_a_title_row_goes_under_a_title_bar,
        ),
        ("gate_m2::a_sheet_shows_its_title_once", gate_m2::a_sheet_shows_its_title_once),
        (
            "gate_m2::a_window_of_another_app_parents_a_modal_child",
            gate_m2::a_window_of_another_app_parents_a_modal_child,
        ),
        ("gate_m2::a_floating_window_opens_over_its_parent", gate_m2::a_floating_window_opens_over_its_parent),
        ("gate_m2::a_render_can_close_the_window_being_drawn", gate_m2::a_render_can_close_the_window_being_drawn),
        ("gate_m2::an_open_window_takes_a_new_content_size", gate_m2::an_open_window_takes_a_new_content_size),
        (
            "gate_m2::a_title_set_in_a_render_reaches_the_os_window",
            gate_m2::a_title_set_in_a_render_reaches_the_os_window,
        ),
        (
            "gate_m2::a_window_resized_in_the_update_that_opens_it_opens_at_that_size",
            gate_m2::a_window_resized_in_the_update_that_opens_it_opens_at_that_size,
        ),
        (
            "gate_m2::the_settings_window_asks_for_a_fixed_floating_window",
            gate_m2::the_settings_window_asks_for_a_fixed_floating_window,
        ),
        ("gate_m2::capture_renders_the_window", gate_m2::capture_renders_the_window),
        (
            "gate_m2::a_scaled_element_paints_at_its_scaled_bounds",
            gate_m2::a_scaled_element_paints_at_its_scaled_bounds,
        ),
        (
            "gate_m2::the_backend_releases_what_the_reconciler_drops",
            gate_m2::the_backend_releases_what_the_reconciler_drops,
        ),
        #[cfg(target_os = "linux")]
        ("gate_m4::adwaita_swipe_starts_at_the_revealed_caret", gate_m4::adwaita_swipe_starts_at_the_revealed_caret),
        #[cfg(target_os = "linux")]
        ("gate_m4::adwaita_overlaid_sidebar_scrolls", gate_m4::adwaita_overlaid_sidebar_scrolls),
        #[cfg(target_os = "linux")]
        ("gate_m4::adwaita_revealed_sidebar_scrolls", gate_m4::adwaita_revealed_sidebar_scrolls),
        #[cfg(target_os = "linux")]
        ("gate_m4::fluent_sidebar_scrolls", gate_m4::fluent_sidebar_scrolls),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::adwaita_docked_sidebar_scrolls_under_an_empty_overlay",
            gate_m4::adwaita_docked_sidebar_scrolls_under_an_empty_overlay,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::adwaita_held_glow_clears_on_the_first_frame_that_fits",
            gate_m4::adwaita_held_glow_clears_on_the_first_frame_that_fits,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::adwaita_lyrics_keep_following_as_the_glow_fades",
            gate_m4::adwaita_lyrics_keep_following_as_the_glow_fades,
        ),
        #[cfg(target_os = "linux")]
        ("gate_m4::adwaita_overshoot", gate_m4::adwaita_overshoot),
        #[cfg(target_os = "linux")]
        ("gate_m4::adwaita_widget_edges", gate_m4::adwaita_widget_edges),
        #[cfg(target_os = "linux")]
        ("gate_m4::adwaita_popup_scrolls", gate_m4::adwaita_popup_scrolls),
        ("gate_m4::a_fling_carries_on_and_a_pull_springs_back", gate_m4::a_fling_carries_on_and_a_pull_springs_back),
        (
            "gate_m4::linux_trackpad_routes_rotation_and_precise_page_swipes",
            gate_m4::linux_trackpad_routes_rotation_and_precise_page_swipes,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::shelf_keeps_sideways_swipes_and_passes_vertical_scrolls_to_the_page",
            gate_m4::shelf_keeps_sideways_swipes_and_passes_vertical_scrolls_to_the_page,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::shelf_takes_the_first_swipe_after_cards_load",
            gate_m4::shelf_takes_the_first_swipe_after_cards_load,
        ),
        #[cfg(target_os = "linux")]
        ("gate_m4::shelf_yields_at_either_edge", gate_m4::shelf_yields_at_either_edge),
        #[cfg(target_os = "linux")]
        ("gate_m4::shelf_that_fits_yields_in_both_directions", gate_m4::shelf_that_fits_yields_in_both_directions),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::shelf_and_page_keep_their_swipes_on_reversal",
            gate_m4::shelf_and_page_keep_their_swipes_on_reversal,
        ),
        #[cfg(target_os = "linux")]
        (
            "gate_m4::split_history_tracks_the_fingers_in_the_content_pane",
            gate_m4::split_history_tracks_the_fingers_in_the_content_pane,
        ),
        ("gate_m4::pinch_and_drag_reach_their_handlers", gate_m4::pinch_and_drag_reach_their_handlers),
        (
            "gate_m4::a_wheel_with_the_secondary_key_zooms_instead_of_scrolling",
            gate_m4::a_wheel_with_the_secondary_key_zooms_instead_of_scrolling,
        ),
        ("motion::a_leaving_element_takes_no_pointer", motion::a_leaving_element_takes_no_pointer),
        ("motion::an_active_pose_shows_while_a_press_is_held", motion::an_active_pose_shows_while_a_press_is_held),
        (
            "motion::a_layout_glide_starts_from_the_old_place_in_its_first_frame",
            motion::a_layout_glide_starts_from_the_old_place_in_its_first_frame,
        ),
        (
            "motion::a_glide_that_starts_as_a_button_goes_up_does_not_jump",
            motion::a_glide_that_starts_as_a_button_goes_up_does_not_jump,
        ),
        ("motion::an_exit_and_a_glide_inside_a_scrolled_parent", motion::an_exit_and_a_glide_inside_a_scrolled_parent),
    ];
    harness(&args, &tests);
}

/// The libtest command line, enough for `cargo test` and nextest. GPUI's headless app holds
/// thread-local state, so every test runs on the main thread of its own process when nextest
/// drives it, and one after another under `cargo test`.
fn harness(args: &[String], tests: &[(&str, fn())]) {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in tests {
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
    for (name, test) in tests {
        let selected =
            filters.is_empty() || filters.iter().any(|f| if exact { *f == name } else { name.contains(f.as_str()) });
        if !selected {
            continue;
        }
        match std::panic::catch_unwind(*test) {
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
