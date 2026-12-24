//! The overlay leak gate on GPUI, in-process (ARCHITECTURE.md 6.3): a popover, a modal panel and
//! a context menu over a native button and a GPU surface. Presses, moves and scrolls inside an
//! overlay never reach what lies under it; a press outside a light-dismiss overlay closes it and
//! is consumed; Esc closes the innermost overlay. Every event goes through the GPUI window's own
//! input path, as the platform would deliver it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use nd_backend_gpui::{GpuiBackend, GpuiChrome, GpuiHost};
use nd_components::{Chrome, Menu, MenuItem, SubtreeOverrides};
use nd_gpui::gpui::{
    self, HeadlessAppContext, Modifiers, MouseButton as GpuiButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point,
};
use nd_ui::backend::Backend;
use nd_ui::prelude::*;
use nd_ui::{InputCounts, KeyBinding, Keystroke, SemanticNode, SurfaceSource, WindowId};
use nd_virtual::{ListState, Selection, column, table};

gpui::actions!(test, [Chosen]);

#[derive(Default)]
struct Scene {
    popover: bool,
    panel: bool,
    cover: bool,
    cover_light: bool,
    cover_field: bool,
    cover_taps: u32,
    under: u32,
    chosen: u32,
    taps: u32,
    files: Option<ListState<u32>>,
    log: Rc<RefCell<Vec<String>>>,
}

impl Render for Scene {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("scene")
            .size_full()
            .p(px(10.))
            .on_action(cx.listener(|this, _: &Chosen, _, cx| {
                this.chosen += 1;
                cx.notify();
            }))
            .child(div().id("anchor").w(px(300.)).h(px(30.)).when(self.popover, |d| {
                d.child(
                    popover("pop")
                        .w(px(280.))
                        .h(px(160.))
                        .child(
                            v_flex().id("pop-list").size_full().overflow_y_scroll().child(text("inside")).children(
                                (0..20).map(|i| {
                                    div().id(format!("pop-row-{i}")).h(px(20.)).child(text(format!("row {i}")))
                                }),
                            ),
                        )
                        .on_dismiss(cx.listener(|this, e: &Dismissed, _, cx| {
                            this.log.borrow_mut().push(format!("popover {:?}", e.reason));
                            this.popover = false;
                            cx.notify();
                        })),
                )
            }))
            .child(
                h_flex()
                    .items_start()
                    .gap(px(10.))
                    .child(button("under", "Under").w(px(140.)).h(px(220.)).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.under += 1;
                            cx.notify();
                        },
                    )))
                    .child(
                        div()
                            .id("menu-zone")
                            .on_tap(cx.listener(|this, _: &TapEvent, _, cx| {
                                this.taps += 1;
                                cx.notify();
                            }))
                            .context_menu(|menu, _, _| {
                                menu.item("Choose", Chosen)
                                    .separator()
                                    .item("Again", Chosen)
                                    .submenu(Menu::new("More").item(MenuItem::action("Deeper", Chosen)))
                            })
                            .child(
                                native_surface("surface", SurfaceSource::TestPattern)
                                    .count_input()
                                    .w(px(140.))
                                    .h(px(220.)),
                            ),
                    ),
            )
            .child(nd_components::menu_button("more", nd_icons::Icon::Menu, |menu, _, _| menu.item("Choose", Chosen)))
            .child(div().absolute().bottom(px(4.)).right(px(4.)).child(nd_components::menu_button(
                "footer",
                nd_icons::Icon::Menu,
                |menu, _, _| menu.item("Choose", Chosen),
            )))
            .child(text(format!("under={} chosen={}", self.under, self.chosen)).id("status"))
            .when(self.cover, |d| {
                let light = self.cover_light;
                let field = self.cover_field;
                d.child(
                    cover("cover")
                        .when(light, |c| c.modality(Modality::LightDismiss))
                        .on_dismiss(cx.listener(|this, e: &Dismissed, _, cx| {
                            this.log.borrow_mut().push(format!("cover {:?}", e.reason));
                            this.cover = false;
                            cx.notify();
                        }))
                        .child(
                            v_flex()
                                .size_full()
                                .p(px(40.))
                                .child(div().id("cover-zone").size_full().on_tap(cx.listener(
                                    |this, _: &TapEvent, _, cx| {
                                        this.cover_taps += 1;
                                        cx.notify();
                                    },
                                )))
                                .when(field, |v| v.child(nd_components::forms::text_field("cover-field").w(px(100.)))),
                        ),
                )
            })
            .when_some(self.files.clone(), |d, files| {
                d.child(
                    v_flex()
                        .id("files-zone")
                        .absolute()
                        .top(px(10.))
                        .left(px(320.))
                        .w(px(240.))
                        .h(px(200.))
                        .context_menu(|menu, _, _| menu.item("All Files", Chosen))
                        .child(div().id("path").focusable().h(px(20.)).child(text("path")))
                        .child(
                            table("files", &files, vec![column("name", "Name").width(240.)], |row: u32, _, _, _| {
                                div().id(format!("file-{row}")).h(px(24.)).child(format!("file-{row}")).when(
                                    row == 2,
                                    |d| {
                                        d.context_menu(|menu, _, _| {
                                            menu.entry(MenuItem::action("Open", Chosen).enabled(false))
                                                .item("Rename", Chosen)
                                        })
                                    },
                                )
                            })
                            .selection(Selection::Multiple)
                            .h(px(150.)),
                        ),
                )
            })
            .when(self.panel, |d| {
                d.child(panel("panel").w(px(200.)).h(px(80.)).child(text("panel")).on_dismiss(cx.listener(
                    |this, e: &Dismissed, _, cx| {
                        this.log.borrow_mut().push(format!("panel {:?}", e.reason));
                        this.panel = false;
                        cx.notify();
                    },
                )))
            })
    }
}

struct Opened {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    scene: Entity<Scene>,
}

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

/// The scene window's width: room for a menu and its submenu side by side.
const WIDTH: f32 = 600.;

fn open() -> Opened {
    let mut cx = headless();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().expect("GPUI backend").clone();
            app.set_global(Chrome(GpuiChrome::new(backend)));
            app.bind_keys([KeyBinding::new("ctrl-k", Chosen, None)]);
            let handle = app.open_window(WindowOptions::main("main").size(size(px(WIDTH), px(360.))), |_, cx| {
                cx.new(|_| Scene::default())
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    settle(&mut cx, &host);
    let (window, scene) = opened.expect("window");
    Opened { cx, host, window, scene }
}

/// The open menu's rows, read from the window's semantic tree.
fn menu_rows(o: &Opened) -> Option<Vec<String>> {
    o.host.read(|app| {
        let tree = app.semantic_window(o.window).expect("window");
        let menu = tree.root.children.iter().find(|n| n.kind == "Menu")?;
        assert!(menu.bounds.is_some_and(|b| b.size.width > 0.), "laid out");
        Some(menu.children.iter().map(|n| n.name.clone()).collect())
    })
}

fn find<'a>(node: &'a SemanticNode, test_id: &str) -> Option<&'a SemanticNode> {
    if node.test_id.as_deref() == Some(test_id) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, test_id))
}

fn by_test_id(host: &GpuiHost, window: WindowId, test_id: &str) -> Option<SemanticNode> {
    host.read(|app| find(&app.semantic_window(window).expect("window").root, test_id).cloned())
}

fn center(host: &GpuiHost, window: WindowId, test_id: &str) -> nd_ui::Point {
    let b = by_test_id(host, window, test_id).and_then(|n| n.bounds).unwrap_or_else(|| panic!("{test_id} bounds"));
    nd_ui::Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. }
}

fn counts(host: &GpuiHost, window: WindowId) -> InputCounts {
    let value = by_test_id(host, window, "surface").and_then(|n| n.value).expect("surface counts");
    InputCounts::parse(&value).expect("counts")
}

fn taps(o: &Opened) -> u32 {
    o.host.read(|app| o.scene.read(app).taps)
}

fn under(o: &Opened) -> u32 {
    o.host.read(|app| o.scene.read(app).under)
}

/// Posts platform events to the window, as the OS would deliver them, and settles.
fn post(o: &mut Opened, events: Vec<PlatformInput>) {
    let handle = o.host.window_handle(o.window).expect("handle");
    for event in events {
        o.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_event(event, cx);
            });
        });
        settle(&mut o.cx, &o.host);
    }
}

/// Lets the pointer rest past the menu's submenu delay (Windows' 400 ms MenuShowDelay).
fn rest(o: &mut Opened) {
    o.cx.advance_clock(std::time::Duration::from_millis(500));
    settle(&mut o.cx, &o.host);
}

fn key(o: &mut Opened, name: &'static str) {
    let key = Keystroke::parse(name).expect("keystroke");
    o.cx.update(|cx| o.host.update(cx, |app| app.synthesize(o.window, &nd_ui::semantics::SyntheticInput::Key(key))))
        .expect("posted");
    settle(&mut o.cx, &o.host);
}

fn click(at: nd_ui::Point, button: GpuiButton) -> Vec<PlatformInput> {
    let position = point(px(at.x), px(at.y));
    let modifiers = Modifiers::default();
    vec![
        PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }),
        PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false }),
        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }),
    ]
}

fn wiggle_and_scroll(at: nd_ui::Point) -> Vec<PlatformInput> {
    let modifiers = Modifiers::default();
    let mut events: Vec<PlatformInput> = (0..4)
        .map(|i| {
            let position = point(px(at.x + i as f32 * 3.), px(at.y));
            PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers })
        })
        .collect();
    events.push(PlatformInput::Scroll(ScrollEvent {
        position: point(px(at.x), px(at.y)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
        modifiers,
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    }));
    events
}

fn wiggle(at: nd_ui::Point) -> Vec<PlatformInput> {
    let modifiers = Modifiers::default();
    (0..3)
        .map(|i| {
            let position = point(px(at.x + i as f32), px(at.y));
            PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers })
        })
        .collect()
}

fn set(o: &mut Opened, f: impl FnOnce(&mut Scene)) {
    let scene = o.scene.clone();
    o.cx.update(|cx| {
        o.host.update(cx, |app| {
            scene.update(app, |s, cx| {
                f(s);
                cx.notify();
            })
        })
    });
    settle(&mut o.cx, &o.host);
}

fn log(o: &Opened) -> Vec<String> {
    o.host.read(|app| o.scene.read(app).log.borrow().clone())
}

mod gate_m4_overlays {
    use super::*;

    pub fn gpui_popover_captures_input_over_button_and_surface() {
        let mut o = open();
        // The surface and button are live: one probe each before the overlay opens.
        let surface = center(&o.host, o.window, "surface");
        let button = center(&o.host, o.window, "under");
        set(&mut o, |s| s.popover = true);
        let pop = by_test_id(&o.host, o.window, "pop").and_then(|n| n.bounds).expect("popover bounds");
        let inside = |p: nd_ui::Point| {
            p.x > pop.origin.x
                && p.x < pop.origin.x + pop.size.width
                && p.y > pop.origin.y
                && p.y < pop.origin.y + pop.size.height
        };
        // Points inside the popover that lie over the button and over the surface.
        let over_button = nd_ui::Point { x: button.x, y: pop.origin.y + pop.size.height / 2. };
        let over_surface = nd_ui::Point { x: surface.x.min(pop.origin.x + pop.size.width - 10.), y: over_button.y };
        assert!(inside(over_button) && inside(over_surface), "the popover covers both: {pop:?}");

        for at in [over_button, over_surface] {
            post(&mut o, click(at, GpuiButton::Left));
            post(&mut o, click(at, GpuiButton::Right));
            post(&mut o, wiggle_and_scroll(at));
        }
        assert_eq!(under(&o), 0, "the button under the popover was clicked");
        assert_eq!(taps(&o), 0, "a tap recognizer under the popover fired");
        assert_eq!(counts(&o.host, o.window), InputCounts::default(), "input reached the surface under the popover");
        assert!(log(&o).is_empty(), "a press inside closed the popover: {:?}", log(&o));

        // Outside, on the surface below the popover: closes it, consumed.
        let outside = nd_ui::Point { x: surface.x, y: pop.origin.y + pop.size.height + 20. };
        assert!(!inside(outside));
        post(&mut o, click(outside, GpuiButton::Left));
        assert_eq!(log(&o), ["popover OutsidePress"]);
        assert!(by_test_id(&o.host, o.window, "pop").is_none(), "the popover closed");
        let after = counts(&o.host, o.window);
        assert_eq!((after.down, after.up), (0, 0), "the dismissing press passed through: {after}");

        assert_eq!(taps(&o), 0, "the dismissing press reached a tap recognizer");

        // With it gone, the same press reaches the surface, its tap recognizer and the button.
        post(&mut o, click(outside, GpuiButton::Left));
        assert_eq!(counts(&o.host, o.window).down, 1);
        assert_eq!(taps(&o), 1);
        post(&mut o, click(button, GpuiButton::Left));
        assert_eq!(under(&o), 1);
    }

    /// A closed popover keeps drawing its content for the look's exit, takes no input while it
    /// does, and is gone once the exit is over. libadwaita's look has no exit: GTK 4's popovers
    /// close at once.
    pub fn gpui_a_closed_popover_animates_out_then_is_gone() {
        let mut o = open();
        let button = center(&o.host, o.window, "under");
        set(&mut o, |s| s.popover = true);
        let inside =
            |o: &Opened| o.host.backend().paints(o.window).expect("paints").iter().any(|p| p.label == "inside");
        assert!(inside(&o), "the open popover is drawn");
        set(&mut o, |s| s.popover = false);
        if nd_theme::Preset::forced().unwrap_or(nd_theme::Preset::native()) == nd_theme::Preset::Adwaita {
            assert!(!inside(&o), "a closed libadwaita popover is gone at once");
            return;
        }
        assert!(inside(&o), "right after closing, the popover is still drawn, leaving");
        post(&mut o, click(button, GpuiButton::Left));
        assert_eq!(o.host.read(|app| o.scene.read(app).under), 1, "the leaving popover takes no input");
        std::thread::sleep(std::time::Duration::from_millis(300));
        settle(&mut o.cx, &o.host);
        assert!(!inside(&o), "after its exit the popover is gone");
    }

    pub fn gpui_modal_panel_blocks_outside_and_escape_closes() {
        let mut o = open();
        let button = center(&o.host, o.window, "under");
        let surface = center(&o.host, o.window, "surface");
        set(&mut o, |s| s.panel = true);
        assert!(by_test_id(&o.host, o.window, "panel").and_then(|n| n.bounds).is_some(), "panel laid out");
        post(&mut o, click(button, GpuiButton::Left));
        post(&mut o, click(surface, GpuiButton::Left));
        post(&mut o, wiggle_and_scroll(surface));
        assert_eq!(under(&o), 0);
        let c = counts(&o.host, o.window);
        assert_eq!((c.down, c.up, c.moved, c.wheel), (0, 0, 0, 0), "a modal panel lets nothing outside it through");
        assert!(log(&o).is_empty(), "outside presses never close a modal panel");
        let escape = Keystroke::parse("escape").expect("escape");
        o.cx.update(|cx| {
            o.host.update(cx, |app| app.synthesize(o.window, &nd_ui::semantics::SyntheticInput::Key(escape)))
        })
        .expect("posted");
        settle(&mut o.cx, &o.host);
        assert_eq!(log(&o), ["panel Escape"]);
        post(&mut o, click(button, GpuiButton::Left));
        assert_eq!(under(&o), 1, "the button works once the panel is gone");
    }

    pub fn gpui_cover_fills_the_window_and_taps_reach_its_content() {
        let mut o = open();
        let button = center(&o.host, o.window, "under");
        set(&mut o, |s| s.cover = true);
        let bounds = by_test_id(&o.host, o.window, "cover").and_then(|n| n.bounds).expect("cover bounds");
        assert_eq!((bounds.size.width, bounds.size.height), (WIDTH, 360.), "the cover fills the window");
        post(&mut o, click(button, GpuiButton::Left));
        assert_eq!(under(&o), 0, "nothing under the cover takes a press");
        assert_eq!(o.host.read(|app| o.scene.read(app).cover_taps), 1, "a tap inside the cover reaches its content");
    }

    /// A light-dismiss cover closes on a press on its scrim, the padding around its content
    /// here, and the press goes no further; a press on what it holds reaches that.
    pub fn gpui_a_light_dismiss_cover_closes_on_its_scrim_only() {
        let mut o = open();
        let button = center(&o.host, o.window, "under");
        set(&mut o, |s| {
            s.cover = true;
            s.cover_light = true;
        });
        post(&mut o, click(button, GpuiButton::Left));
        assert_eq!(o.host.read(|app| o.scene.read(app).cover_taps), 1, "a tap on its content reaches it");
        assert!(log(&o).is_empty(), "a press on the content leaves the cover open");
        post(&mut o, click(nd_ui::Point { x: 20., y: 20. }, GpuiButton::Left));
        assert_eq!(log(&o), ["cover OutsidePress"], "a press on the scrim closes it");
        assert!(by_test_id(&o.host, o.window, "cover").is_none(), "the cover is gone");
        assert_eq!(under(&o), 0, "the press closed the cover and went no further");
        post(&mut o, click(button, GpuiButton::Left));
        assert_eq!(under(&o), 1, "the button works once the cover is gone");
    }

    pub fn gpui_menu_button_anchors_at_its_bottom_edge() {
        let mut o = open();
        let button = by_test_id(&o.host, o.window, "more").unwrap().bounds.unwrap();
        let at = center(&o.host, o.window, "more");
        post(&mut o, click(at, GpuiButton::Left));
        let menu = o.host.read(|app| {
            let tree = app.semantic_window(o.window).unwrap();
            tree.root.children.iter().find(|n| n.kind == "Menu").unwrap().bounds.unwrap()
        });
        assert_eq!(menu.origin.y, button.origin.y + button.size.height);
    }

    pub fn gpui_menu_button_flips_above_the_footer() {
        let mut o = open();
        let button = by_test_id(&o.host, o.window, "footer").unwrap().bounds.unwrap();
        let at = center(&o.host, o.window, "footer");
        post(&mut o, click(at, GpuiButton::Left));
        let menu = o.host.read(|app| {
            let tree = app.semantic_window(o.window).unwrap();
            tree.root.children.iter().find(|n| n.kind == "Menu").unwrap().bounds.unwrap()
        });
        assert_eq!(menu.origin.y + menu.size.height, button.origin.y);
        assert!(menu.origin.x + menu.size.width <= WIDTH);
    }

    /// GNOME's menus: a submenu is a page of the same popover, opened by a click or a key and
    /// never by hovering, under a back row that takes the keyboard.
    pub fn gpui_adwaita_submenu_slides_in_place() {
        let mut o = open();
        o.host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
        settle(&mut o.cx, &o.host);
        let surface = by_test_id(&o.host, o.window, "surface").and_then(|n| n.bounds).expect("surface bounds");
        let open_at = nd_ui::Point { x: surface.origin.x + 10., y: surface.origin.y + 20. };
        let menu = |o: &Opened| {
            let tree = o.host.read(|app| app.semantic_window(o.window)).expect("window");
            tree.root.children.into_iter().find(|n| n.kind == "Menu").expect("a menu")
        };
        let on = |o: &Opened| menu(o).children.iter().find(|n| n.focused).map(|n| n.name.clone());
        let chosen = |o: &Opened| o.host.read(|app| o.scene.read(app).chosen);
        // The slide runs on the frame clock, 200 ms of real time.
        let slid = |o: &mut Opened| {
            settle(&mut o.cx, &o.host);
            std::thread::sleep(std::time::Duration::from_millis(250));
            settle(&mut o.cx, &o.host);
        };
        // 6 px of padding, 32 px rows, and a separator 13 px high with its margins.
        let at = |y: f32| nd_ui::Point { x: open_at.x + 30., y: open_at.y + 6. + y };
        let (choose, more, second) = (at(16.), at(32. + 13. + 32. + 16.), at(32. + 16.));

        post(&mut o, click(open_at, GpuiButton::Right));
        let b = menu(&o).bounds.expect("laid out");
        assert_eq!((b.origin.x, b.origin.y), (open_at.x.round(), open_at.y.round() + 1.), "it hangs from the pointer");
        assert_eq!(b.size.height, 12. + 3. * 32. + 13.);
        post(&mut o, wiggle(more));
        rest(&mut o);
        assert_eq!(menu_rows(&o).expect("open"), ["Choose", "Again", "More"], "hovering opens nothing");
        assert_eq!(on(&o).as_deref(), Some("More"), "the highlight follows the pointer");
        key(&mut o, "up");
        settle(&mut o.cx, &o.host);
        assert_eq!(on(&o).as_deref(), Some("Again"), "a key takes it from a pointer that rests");
        post(&mut o, wiggle(choose));
        assert_eq!(on(&o).as_deref(), Some("Choose"), "and the pointer takes it back");
        let out = MouseExitEvent {
            position: point(px(choose.x + 2.), px(choose.y)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        };
        post(&mut o, vec![PlatformInput::MouseExited(out)]);
        assert_eq!(on(&o), None, "none once the pointer left the window");
        key(&mut o, "up");
        post(&mut o, wiggle(choose));
        assert_eq!(on(&o).as_deref(), Some("Choose"), "back over the row it had left");

        post(&mut o, click(more, GpuiButton::Left));
        assert_eq!(menu_rows(&o).expect("open"), ["More", "Deeper"], "a click turns to the submenu's page");
        assert_eq!(on(&o).as_deref(), Some("More"), "on its back row");
        slid(&mut o);
        assert_eq!(on(&o).as_deref(), Some("More"), "with the pointer at rest over the page");
        let page = menu(&o).bounds.expect("laid out");
        assert_eq!((page.origin.x, page.origin.y, page.size.height), (b.origin.x, b.origin.y, 12. + 64.));
        post(&mut o, click(choose, GpuiButton::Left));
        assert_eq!(menu_rows(&o).expect("open"), ["Choose", "Again", "More"], "the back row goes back");
        slid(&mut o);
        post(&mut o, click(more, GpuiButton::Left));
        slid(&mut o);
        post(&mut o, click(second, GpuiButton::Left));
        assert!(!o.host.backend().menu_open(o.window));
        assert_eq!(chosen(&o), 1);

        post(&mut o, click(open_at, GpuiButton::Right));
        for name in ["up", "right", "down", "left"] {
            key(&mut o, name);
        }
        assert_eq!(menu_rows(&o).expect("open"), ["More", "Deeper"], "left on an item stays");
        for name in ["down", "left", "enter", "down", "enter"] {
            key(&mut o, name);
        }
        assert_eq!(chosen(&o), 2, "back by left, in again by enter, and Deeper chosen");
        post(&mut o, click(open_at, GpuiButton::Right));
        for name in ["up", "right", "escape"] {
            key(&mut o, name);
        }
        assert!(!o.host.backend().menu_open(o.window), "Esc closes the menu from any page");
    }

    pub fn gpui_context_menu_is_drawn_above_and_consumes() {
        let mut o = open();
        let surface = center(&o.host, o.window, "surface");
        let button = center(&o.host, o.window, "under");
        let open_at = nd_ui::Point { x: surface.x - 50., y: surface.y - 60. };
        post(&mut o, click(open_at, GpuiButton::Right));
        assert!(o.host.backend().menu_open(o.window), "a right click on the zone opens its menu");
        assert_eq!(
            menu_rows(&o),
            Some(vec!["Choose".into(), "Again".into(), "More".into()]),
            "the menu is in the semantic tree, its rows as items"
        );
        let before = counts(&o.host, o.window);
        // The first item sits just below the press, over the surface.
        let item = nd_ui::Point { x: open_at.x + 30., y: open_at.y + 14. };
        post(&mut o, wiggle_and_scroll(item));
        post(&mut o, click(item, GpuiButton::Left));
        assert!(!o.host.backend().menu_open(o.window), "choosing an item closes the menu");
        assert_eq!(menu_rows(&o), None, "the node went with the menu");
        assert_eq!(o.host.read(|app| o.scene.read(app).chosen), 1, "the item dispatched its action");
        assert_eq!(counts(&o.host, o.window), before, "input on the menu reached the surface under it");

        post(&mut o, click(open_at, GpuiButton::Right));
        assert!(o.host.backend().menu_open(o.window));
        post(&mut o, click(button, GpuiButton::Left));
        assert!(!o.host.backend().menu_open(o.window), "a press outside closes the menu");
        assert_eq!(under(&o), 0, "and is consumed");

        post(&mut o, click(open_at, GpuiButton::Right));
        let escape = Keystroke::parse("escape").expect("escape");
        o.cx.update(|cx| {
            o.host.update(cx, |app| app.synthesize(o.window, &nd_ui::semantics::SyntheticInput::Key(escape)))
        })
        .expect("posted");
        settle(&mut o.cx, &o.host);
        assert!(!o.host.backend().menu_open(o.window), "Esc closes the menu");
    }

    /// A row whose action has a key binding shows the binding as the platform writes it, read
    /// from the app's bindings: Choose and Again are both bound to Ctrl+K, the submenu is not.
    pub fn gpui_context_menu_rows_show_their_shortcut() {
        let mut o = open();
        let surface = center(&o.host, o.window, "surface");
        post(&mut o, click(surface, GpuiButton::Right));
        assert!(o.host.backend().menu_open(o.window));
        let texts: Vec<String> =
            o.host.backend().paints(o.window).expect("paints").iter().map(|p| p.label.clone()).collect();
        assert_eq!(texts.iter().filter(|t| *t == "Ctrl+K").count(), 2, "a shortcut beside each bound row in {texts:?}");
    }

    /// The Menu key and Shift-F10 open the menu of the focused element, or of what holds it, under
    /// that element, with the keyboard on the first item it can choose.
    #[cfg(not(target_os = "macos"))]
    pub fn gpui_the_menu_keys_open_the_focused_elements_menu() {
        for preset in [nd_theme::Preset::Adwaita, nd_theme::Preset::Fluent, nd_theme::Preset::MacOs] {
            let mut o = open();
            o.host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
            key(&mut o, "menu");
            assert_eq!(menu_rows(&o), None, "{preset:?}: nothing has the focus");

            let scene = o.scene.clone();
            o.cx.update(|cx| {
                o.host.update(cx, |app| {
                    scene.update(app, |s, cx| {
                        let mut files = ListState::new(cx);
                        files.set_items(0..40, cx);
                        s.files = Some(files);
                        cx.notify();
                    })
                })
            });
            settle(&mut o.cx, &o.host);
            focus(&mut o, "path");
            for name in ["menu", "shift-f10"] {
                key(&mut o, name);
                assert_eq!(menu_rows(&o), Some(vec!["All Files".into()]), "{preset:?}: {name}");
                opens_under(&o, "path");
                key(&mut o, name);
                assert_eq!(menu_rows(&o), Some(vec!["All Files".into()]), "{preset:?}: {name} on the open menu");
                key(&mut o, "escape");
                assert_eq!(menu_rows(&o), None);
            }
            key(&mut o, "f10");
            key(&mut o, "ctrl-shift-f10");
            assert_eq!(menu_rows(&o), None, "{preset:?}: other chords open nothing");

            focus(&mut o, "files");
            key(&mut o, "down");
            key(&mut o, "menu");
            assert_eq!(
                menu_rows(&o),
                Some(vec!["All Files".into()]),
                "{preset:?}: a row without a menu has its list's"
            );
            opens_under(&o, "file-0");
            key(&mut o, "escape");
            key(&mut o, "down");
            key(&mut o, "down");
            key(&mut o, "shift-f10");
            assert_eq!(menu_rows(&o), Some(vec!["Open".into(), "Rename".into()]), "{preset:?}: the row's own menu");
            opens_under(&o, "file-2");
            key(&mut o, "enter");
            assert_eq!(o.host.read(|app| o.scene.read(app).chosen), 1, "{preset:?}: the first enabled item ran");

            for (row, menu) in [("up", None), ("down", Some(vec!["Open".into(), "Rename".into()]))] {
                key(&mut o, row);
                scroll_files(&mut o, f64::MAX);
                assert!(by_test_id(&o.host, o.window, "file-2").and_then(|n| n.bounds).is_none(), "out of view");
                key(&mut o, "menu");
                assert_eq!(menu_rows(&o), menu, "{preset:?}: {row}: the row's own menu, never the list's");
                key(&mut o, "escape");
            }
            opens_from_out_of_view(&mut o);

            // A right click leaves the keyboard on no item.
            let row = center(&o.host, o.window, "file-2");
            post(&mut o, click(row, GpuiButton::Right));
            key(&mut o, "enter");
            assert_eq!(o.host.read(|app| o.scene.read(app).chosen), 2, "{preset:?}: a right click highlights nothing");
        }
    }

    /// The row scrolls in, its menu opens under it, and Enter runs its first enabled item.
    #[cfg(not(target_os = "macos"))]
    fn opens_from_out_of_view(o: &mut Opened) {
        let chosen = o.host.read(|app| o.scene.read(app).chosen);
        scroll_files(o, f64::MAX);
        key(o, "contextmenu");
        opens_under(o, "file-2");
        key(o, "enter");
        assert_eq!(o.host.read(|app| o.scene.read(app).chosen), chosen + 1);
    }

    #[cfg(not(target_os = "macos"))]
    fn scroll_files(o: &mut Opened, to: f64) {
        let files = o.host.read(|app| o.scene.read(app).files.clone()).expect("files");
        files.handle().0.borrow_mut().scroll_to_offset(to);
        let scene = o.scene.clone();
        o.cx.update(|cx| o.host.update(cx, |app| scene.update(app, |_, cx| cx.notify())));
        settle(&mut o.cx, &o.host);
    }

    #[cfg(not(target_os = "macos"))]
    fn focus(o: &mut Opened, id: &str) {
        assert!(o.cx.update(|cx| o.host.update(cx, |app| app.focus_id(o.window, id))), "{id} takes the focus");
        settle(&mut o.cx, &o.host);
    }

    #[cfg(not(target_os = "macos"))]
    fn opens_under(o: &Opened, id: &str) {
        let of = by_test_id(&o.host, o.window, id).and_then(|n| n.bounds).expect("bounds");
        let menu = o.host.read(|app| {
            let tree = app.semantic_window(o.window).expect("window");
            tree.root.children.iter().find(|n| n.kind == "Menu").and_then(|n| n.bounds).expect("menu")
        });
        let (dx, dy) = (menu.origin.x - of.origin.x, menu.origin.y - (of.origin.y + of.size.height));
        assert!(dx.abs() <= 16. && dy.abs() <= 4., "the menu at {menu:?} opens under {id} at {of:?}");
    }

    /// The scene under a look whose submenus open beside their row; Adwaita's slide in place.
    fn open_cascading() -> Opened {
        let mut o = open();
        o.host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::MacOs));
        settle(&mut o.cx, &o.host);
        o
    }

    /// A submenu opens beside its row on hover, and its items dispatch like the menu's own.
    pub fn gpui_context_submenu_opens_on_hover() {
        let mut o = open_cascading();
        let surface = by_test_id(&o.host, o.window, "surface").and_then(|n| n.bounds).expect("surface bounds");
        // Far enough from the window's edge for the menu and its submenu side by side.
        let open_at = nd_ui::Point { x: surface.origin.x + 10., y: surface.origin.y + 20. };
        assert!(open_at.x + 2. * 180. <= WIDTH - 8., "the scene leaves room after the menu");
        post(&mut o, click(open_at, GpuiButton::Right));
        assert!(o.host.backend().menu_open(o.window));
        let drawn = |o: &Opened, label: &str| {
            o.host.backend().paints(o.window).expect("paints").iter().any(|p| p.label == label)
        };
        assert!(drawn(&o, "More"), "the submenu's row is drawn");
        assert!(!drawn(&o, "Deeper"), "the submenu stays shut until its row is hovered");
        // Choose, a separator, Again, then More: 28 px rows, a 9 px separator, under the menu's
        // 4 px inset and 1 px border.
        let more = nd_ui::Point { x: open_at.x + 30., y: open_at.y + 5. + 28. + 9. + 28. + 14. };
        post(&mut o, wiggle(more));
        assert!(drawn(&o, "Deeper"), "hovering More opens its submenu");
        // The submenu's first row is level with More, past the menu's 180 px.
        let deeper = nd_ui::Point { x: open_at.x + 220., y: more.y };
        post(&mut o, wiggle(deeper));
        assert!(drawn(&o, "Deeper"), "the submenu stays open under the pointer");
        post(&mut o, click(deeper, GpuiButton::Left));
        assert!(!o.host.backend().menu_open(o.window), "choosing a submenu item closes the menu");
        assert_eq!(o.host.read(|app| o.scene.read(app).chosen), 1, "the submenu item dispatched its action");

        post(&mut o, click(open_at, GpuiButton::Right));
        post(&mut o, wiggle(more));
        assert!(drawn(&o, "Deeper"));
        post(&mut o, wiggle(nd_ui::Point { x: open_at.x + 30., y: open_at.y + 5. + 14. }));
        assert!(!drawn(&o, "Deeper"), "moving to another row away from the submenu shuts it at once");
    }

    /// A submenu shuts once the pointer has left the whole menu for the menu delay, and stays
    /// while the pointer is in it.
    pub fn gpui_context_submenu_closes_when_the_pointer_leaves_the_menu() {
        let mut o = open_cascading();
        let surface = by_test_id(&o.host, o.window, "surface").and_then(|n| n.bounds).expect("surface bounds");
        let open_at = nd_ui::Point { x: surface.origin.x + 10., y: surface.origin.y + 20. };
        post(&mut o, click(open_at, GpuiButton::Right));
        let drawn = |o: &Opened, label: &str| {
            o.host.backend().paints(o.window).expect("paints").iter().any(|p| p.label == label)
        };
        let more = nd_ui::Point { x: open_at.x + 30., y: open_at.y + 5. + 28. + 9. + 28. + 14. };
        post(&mut o, wiggle(more));
        assert!(drawn(&o, "Deeper"));
        // Below the menu, still in the window.
        let outside = nd_ui::Point { x: open_at.x + 30., y: open_at.y + 160. };
        post(&mut o, wiggle(outside));
        assert!(drawn(&o, "Deeper"), "the submenu waits out the menu delay");
        rest(&mut o);
        assert!(!drawn(&o, "Deeper"), "the pointer left the menu, so the submenu shuts");
        assert!(o.host.backend().menu_open(o.window), "the menu itself stays open");

        // Into the submenu by way of its row: it stays.
        post(&mut o, wiggle(more));
        let deeper = nd_ui::Point { x: open_at.x + 220., y: more.y };
        post(&mut o, wiggle(deeper));
        rest(&mut o);
        assert!(drawn(&o, "Deeper"), "the pointer is in the submenu");
    }

    /// WinUI's MenuFlyoutSubItem under the Fluent look: a click opens the submenu, another row
    /// shuts it, its item fires, and the keyboard walks into and out of it.
    pub fn gpui_fluent_submenu_opens_and_its_item_fires() {
        let mut o = open();
        o.host.backend().set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Fluent));
        settle(&mut o.cx, &o.host);
        let surface = by_test_id(&o.host, o.window, "surface").and_then(|n| n.bounds).expect("surface bounds");
        let open_at = nd_ui::Point { x: surface.origin.x + 10., y: surface.origin.y + 20. };
        let drawn = |o: &Opened, label: &str| {
            o.host.backend().paints(o.window).expect("paints").iter().any(|p| p.label == label)
        };
        // MenuFlyout: a 1 px border and 2 px padding, then rows 29 px tall (4 + 20 + 5) inset 2
        // along, and a separator 1 px clear of them: Choose, the separator, Again, More.
        let row = |n: f32, separators: f32| open_at.y + 1. + 2. + n * 33. + separators * 3. + 2. + 14.5;
        let (again, more) = (row(1., 1.), row(2., 1.));
        let chosen = |o: &Opened| o.host.read(|app| o.scene.read(app).chosen);

        post(&mut o, click(open_at, GpuiButton::Right));
        assert!(!drawn(&o, "Deeper"));
        post(&mut o, click(nd_ui::Point { x: open_at.x + 30., y: more }, GpuiButton::Left));
        assert!(o.host.backend().menu_open(o.window), "a click on a submenu's row keeps the menu");
        assert!(drawn(&o, "Deeper"), "and opens the submenu");

        // Straight up to Again heads away from the submenu beside More.
        post(&mut o, wiggle(nd_ui::Point { x: open_at.x + 30., y: again }));
        assert!(!drawn(&o, "Deeper"), "another row away from the submenu shuts it at once");
        post(&mut o, wiggle(nd_ui::Point { x: open_at.x + 30., y: more }));
        assert!(drawn(&o, "Deeper"), "back on More, it opens again");
        let deeper = nd_ui::Point { x: open_at.x + 220., y: more };
        post(&mut o, wiggle(deeper));
        rest(&mut o);
        assert!(drawn(&o, "Deeper"), "reaching the submenu cancels the switch");
        post(&mut o, click(deeper, GpuiButton::Left));
        assert!(!o.host.backend().menu_open(o.window), "choosing the submenu's item closes the menu");
        assert_eq!(chosen(&o), 1, "the submenu's item fired");

        // Keyboard: Up lands on More (the last row), Right opens it on Deeper, Left closes it,
        // Enter on More opens it again and Enter on Deeper fires.
        post(&mut o, click(open_at, GpuiButton::Right));
        key(&mut o, "up");
        key(&mut o, "right");
        assert!(drawn(&o, "Deeper"), "Right opens the submenu");
        key(&mut o, "left");
        assert!(!drawn(&o, "Deeper"), "Left closes it");
        assert!(o.host.backend().menu_open(o.window), "and keeps the menu");
        key(&mut o, "enter");
        assert!(drawn(&o, "Deeper"), "Enter opens it");
        key(&mut o, "escape");
        assert!(!drawn(&o, "Deeper") && o.host.backend().menu_open(o.window), "Esc closes only the submenu");
        key(&mut o, "right");
        key(&mut o, "enter");
        assert!(!o.host.backend().menu_open(o.window));
        assert_eq!(chosen(&o), 2, "Enter fires the submenu's item");
    }

    /// A submenu with no room past the menu's trailing edge opens past its leading edge, beside
    /// the menu rather than over it: the menu's own rows stay under the pointer.
    pub fn gpui_a_submenu_at_the_window_edge_opens_on_the_other_side() {
        let mut o = open_cascading();
        let surface = by_test_id(&o.host, o.window, "surface").and_then(|n| n.bounds).expect("surface bounds");
        // A 180 px menu ending near the window's edge leaves no room after it.
        let x = (WIDTH - 8. - 180. - 10.).min(surface.origin.x + surface.size.width - 10.);
        let open_at = nd_ui::Point { x, y: surface.origin.y + 20. };
        assert!(
            open_at.x + 2. * 180. > WIDTH - 8. && open_at.x - 180. >= 8.,
            "the scene leaves room only before the menu"
        );
        post(&mut o, click(open_at, GpuiButton::Right));
        assert!(o.host.backend().menu_open(o.window));
        let drawn = |o: &Opened, label: &str| {
            o.host.backend().paints(o.window).expect("paints").iter().any(|p| p.label == label)
        };
        let more = nd_ui::Point { x: open_at.x + 30., y: open_at.y + 5. + 28. + 9. + 28. + 14. };
        post(&mut o, wiggle(more));
        assert!(drawn(&o, "Deeper"), "hovering More opens its submenu");
        // Again, a row above More: still the menu's own, not covered by the submenu.
        let again = nd_ui::Point { x: open_at.x + 30., y: more.y - 28. };
        post(&mut o, wiggle(again));
        rest(&mut o);
        assert!(!drawn(&o, "Deeper"), "the menu's rows stay uncovered, so resting on Again shuts the submenu");
        post(&mut o, wiggle(more));
        assert!(drawn(&o, "Deeper"));
        // The submenu's first row, level with More, before the menu's leading edge.
        let deeper = nd_ui::Point { x: open_at.x - 60., y: more.y };
        post(&mut o, wiggle(deeper));
        post(&mut o, click(deeper, GpuiButton::Left));
        assert!(!o.host.backend().menu_open(o.window), "choosing a submenu item closes the menu");
        assert_eq!(o.host.read(|app| o.scene.read(app).chosen), 1, "the submenu item dispatched its action");
    }

    /// A closed cover still draws its controls while it animates out, but keeps no state for
    /// them once their nodes are released: a control drawn then must not start anything that
    /// outlives the exit (a video would play on unheard).
    pub fn gpui_a_closed_cover_keeps_no_control_state() {
        let mut o = open();
        set(&mut o, |s| {
            s.cover = true;
            s.cover_field = true;
        });
        let field = by_test_id(&o.host, o.window, "cover-field").expect("the field is drawn").id;
        assert!(o.host.backend().holds_control_state(field), "the open cover's field keeps its state");
        set(&mut o, |s| s.cover = false);
        settle(&mut o.cx, &o.host);
        assert!(!o.host.backend().holds_control_state(field), "the leaving cover's field keeps none");
        std::thread::sleep(std::time::Duration::from_millis(300));
        settle(&mut o.cx, &o.host);
        assert!(!o.host.backend().holds_control_state(field), "nor after its exit");
    }

    /// A wheel over a scroll view inside a popover scrolls it: the popover's surface hides the
    /// window root, which feeds the wheel everywhere else.
    pub fn gpui_a_scroll_view_in_a_popover_scrolls() {
        let mut o = open();
        set(&mut o, |s| s.popover = true);
        let pop = by_test_id(&o.host, o.window, "pop").and_then(|n| n.bounds).expect("popover bounds");
        let row = |o: &Opened| by_test_id(&o.host, o.window, "pop-row-19").and_then(|n| n.bounds).expect("row bounds");
        let before = row(&o);
        let at = nd_ui::Point { x: pop.origin.x + pop.size.width / 2., y: pop.origin.y + pop.size.height / 2. };
        post(&mut o, wiggle_and_scroll(at));
        std::thread::sleep(std::time::Duration::from_millis(300));
        settle(&mut o.cx, &o.host);
        let after = row(&o);
        assert!(after.origin.y < before.origin.y - 20., "the list scrolled: {before:?} to {after:?}");
        assert!(log(&o).is_empty(), "the wheel closed the popover: {:?}", log(&o));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        (
            "gate_m4_overlays::gpui_popover_captures_input_over_button_and_surface",
            gate_m4_overlays::gpui_popover_captures_input_over_button_and_surface,
        ),
        (
            "gate_m4_overlays::gpui_a_scroll_view_in_a_popover_scrolls",
            gate_m4_overlays::gpui_a_scroll_view_in_a_popover_scrolls,
        ),
        (
            "gate_m4_overlays::gpui_a_closed_popover_animates_out_then_is_gone",
            gate_m4_overlays::gpui_a_closed_popover_animates_out_then_is_gone,
        ),
        (
            "gate_m4_overlays::gpui_modal_panel_blocks_outside_and_escape_closes",
            gate_m4_overlays::gpui_modal_panel_blocks_outside_and_escape_closes,
        ),
        (
            "gate_m4_overlays::gpui_cover_fills_the_window_and_taps_reach_its_content",
            gate_m4_overlays::gpui_cover_fills_the_window_and_taps_reach_its_content,
        ),
        (
            "gate_m4_overlays::gpui_a_light_dismiss_cover_closes_on_its_scrim_only",
            gate_m4_overlays::gpui_a_light_dismiss_cover_closes_on_its_scrim_only,
        ),
        (
            "gate_m4_overlays::gpui_menu_button_flips_above_the_footer",
            gate_m4_overlays::gpui_menu_button_flips_above_the_footer,
        ),
        (
            "gate_m4_overlays::gpui_menu_button_anchors_at_its_bottom_edge",
            gate_m4_overlays::gpui_menu_button_anchors_at_its_bottom_edge,
        ),
        (
            "gate_m4_overlays::gpui_context_menu_is_drawn_above_and_consumes",
            gate_m4_overlays::gpui_context_menu_is_drawn_above_and_consumes,
        ),
        (
            "gate_m4_overlays::gpui_adwaita_submenu_slides_in_place",
            gate_m4_overlays::gpui_adwaita_submenu_slides_in_place,
        ),
        (
            "gate_m4_overlays::gpui_context_menu_rows_show_their_shortcut",
            gate_m4_overlays::gpui_context_menu_rows_show_their_shortcut,
        ),
        #[cfg(not(target_os = "macos"))]
        (
            "gate_m4_overlays::gpui_the_menu_keys_open_the_focused_elements_menu",
            gate_m4_overlays::gpui_the_menu_keys_open_the_focused_elements_menu,
        ),
        (
            "gate_m4_overlays::gpui_context_submenu_opens_on_hover",
            gate_m4_overlays::gpui_context_submenu_opens_on_hover,
        ),
        (
            "gate_m4_overlays::gpui_context_submenu_closes_when_the_pointer_leaves_the_menu",
            gate_m4_overlays::gpui_context_submenu_closes_when_the_pointer_leaves_the_menu,
        ),
        (
            "gate_m4_overlays::gpui_fluent_submenu_opens_and_its_item_fires",
            gate_m4_overlays::gpui_fluent_submenu_opens_and_its_item_fires,
        ),
        (
            "gate_m4_overlays::gpui_a_submenu_at_the_window_edge_opens_on_the_other_side",
            gate_m4_overlays::gpui_a_submenu_at_the_window_edge_opens_on_the_other_side,
        ),
        (
            "gate_m4_overlays::gpui_a_closed_cover_keeps_no_control_state",
            gate_m4_overlays::gpui_a_closed_cover_keeps_no_control_state,
        ),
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
            filters.is_empty() || filters.iter().any(|f| if exact { *f == *name } else { name.contains(f.as_str()) });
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
