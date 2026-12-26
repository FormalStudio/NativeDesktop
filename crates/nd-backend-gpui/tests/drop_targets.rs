//! Tier 2: drag and drop onto the parts of a window in GPUI's headless app. Rows dragged out of
//! a table carry the selection, and their files once they leave the window; files dragged in
//! from outside land on a table row, a source list item or a tab, each named in what the app
//! receives, and skip `on_file_drop`. A drag over a list marks the slot between rows it would drop
//! into: `tests/goldens/<os>/list-drop-slot-light.png` (`ND_UPDATE_GOLDENS=1` rewrites it).

mod common;
#[path = "common/golden.rs"]
mod golden;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::{GpuiBackend, GpuiHost};
use nd_components::{
    FilesDropped, SubtreeOverrides, TabStyle, TileMoved, scaffold, sidebar, source_item, source_list, tab_strip,
    text_area, tile, tile_grid, toast, toast_overlay,
};
use nd_gpui::gpui::{
    self, ExternalPaths, FileDropEvent, HeadlessAppContext, KeyDownEvent, Keystroke, Modifiers, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource,
    TouchPhase, point,
};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::backend::WindowCommand;
use nd_ui::prelude::*;
use nd_ui::{DragEnded, DragItem, DragOutcome, DragOver, DropAction, DropSlot, Dropped, SpringLoaded, WindowId};
use nd_virtual::{ListState, RowDropped, Selection, column, grid, list, table};

type Log = Rc<RefCell<Vec<String>>>;

struct Targets {
    list: ListState<u32>,
    log: Log,
    /// Where in the source list a drag over it would land.
    over: Over,
}

type Over = Rc<RefCell<Option<DropSlot>>>;

impl Render for Targets {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (tabs, places, rows) = (self.log.clone(), self.log.clone(), self.log.clone());
        let over = self.over.clone();
        let dropped = |e: &Dropped| format!("{:?} {:?}", e.slot.as_ref().and_then(|s| s.on.clone()), e.item.ids);
        v_flex()
            .size_full()
            .child(
                tab_strip("tabs")
                    .presentation(TabStyle::Strip)
                    .tab("one", "One")
                    .tab("two", "Two")
                    .selected("one")
                    .accepts_drops([DragItem::FILES])
                    .on_drop(move |e: &Dropped, _, _| tabs.borrow_mut().push(format!("tab {}", dropped(e)))),
            )
            .child(
                h_flex()
                    .flex_1()
                    .child(
                        div().id("sidebar").w(px(160.)).h_full().child(
                            source_list("places")
                                .section("Places", [source_item("home", "Home"), source_item("disk", "Disk")])
                                .drops_onto_rows()
                                .accepts_drops([DragItem::FILES])
                                .on_drag_over(move |e: &DragOver, _, _| {
                                    over.borrow_mut().clone_from(&e.slot);
                                })
                                .on_drop(move |e: &Dropped, _, _| {
                                    places.borrow_mut().push(format!("place {}", dropped(e)))
                                }),
                        ),
                    )
                    .child(
                        table("files", &self.list, vec![column("name", "Name").width(300.)], |row: u32, _, _, _| {
                            div().h(px(24.)).child(format!("file-{row}"))
                        })
                        .selection(Selection::Multiple)
                        .drag_rows("file", |k| Some(format!("file-{k}").into()))
                        .drag_out_files(|k| (k % 4 != 3).then(|| PathBuf::from(format!("/tmp/file-{k}"))))
                        .accepts_drops(["file", DragItem::FILES])
                        .drop_on(|k| k % 2 == 0)
                        .on_drop(move |e: &RowDropped<u32>, _, _| {
                            rows.borrow_mut().push(format!("row {:?} {:?} alt {}", e.key, e.item.ids, e.modifiers.alt))
                        }),
                    ),
            )
    }
}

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

/// Longer than a drag rests on a folder before it opens.
fn rest(cx: &mut HeadlessAppContext, host: &GpuiHost) {
    let since = std::time::Instant::now();
    while since.elapsed().as_secs_f64() < nd_ui::SPRING_LOAD_DELAY + 0.1 {
        frames(cx, host, 1);
    }
}

/// Moves the drag to `at`, outside the window, where the platform takes it over: GPUI carries it no
/// more. The test platform refuses every drag.
fn hand_over(cx: &mut HeadlessAppContext, host: &GpuiHost, handle: gpui::AnyWindowHandle, at: (f32, f32)) {
    cx.update(|cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.dispatch_event(left(TouchPhase::Moved, at), cx);
            assert!(cx.stop_active_drag(window), "a drag of files");
        });
    });
    frames(cx, host, 2);
}

type Fallback = Rc<RefCell<Vec<Vec<PathBuf>>>>;

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    list: ListState<u32>,
    log: Log,
    fallback: Fallback,
    over: Over,
}

fn open() -> Rig {
    let mut cx = headless();
    let log: Log = Rc::default();
    let l = log.clone();
    let over: Over = Rc::default();
    let o = over.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(WindowOptions::main("drops").size(size(px(500.), px(400.))), |_, cx| {
                cx.new(|cx| {
                    let mut list = ListState::new(cx);
                    list.set_items(0..8, cx);
                    Targets { list, log: l, over: o }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    let fallback: Fallback = Rc::default();
    let f = fallback.clone();
    host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
    frames(&mut cx, &host, 6);
    let list = host.read(|app| view.read(app).list.clone());
    Rig { cx, host, window, list, log, fallback, over }
}

impl Rig {
    fn dispatch(&mut self, events: Vec<PlatformInput>) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        for e in events {
            self.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.dispatch_event(e, cx);
                });
            });
            frames(&mut self.cx, &self.host, 2);
        }
    }

    /// The bounds of the node with `test_id`, or of the first node named `name` inside it.
    fn bounds(&self, test_id: &str, name: Option<&str>) -> nd_core::Rect {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            let node = tree.root.iter().find(|n| n.test_id.as_deref() == Some(test_id)).expect(test_id);
            let node = match name {
                Some(name) => node.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("{name} in {node:#?}")),
                None => node,
            };
            node.bounds.expect("laid out")
        })
    }

    fn files(&mut self, paths: &[&str], to: (f32, f32)) {
        let paths = ExternalPaths(paths.iter().map(PathBuf::from).collect());
        let position = point(px(to.0), px(to.1));
        self.dispatch(vec![
            PlatformInput::FileDrop(FileDropEvent::Entered { position: point(px(2.), px(2.)), paths }),
            PlatformInput::FileDrop(FileDropEvent::Pending { position }),
            PlatformInput::FileDrop(FileDropEvent::Submit { position }),
        ]);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
}

fn row_y(table: nd_core::Rect, row: u32) -> f32 {
    let header = if nd_theme::Preset::current() == nd_theme::Preset::Adwaita { 30. } else { 24. };
    table.origin.y + header + 24. * row as f32 + 12.
}

fn files_land_on_rows_items_and_tabs() {
    let mut r = open();
    let table = r.bounds("files", None);
    let x = table.origin.x + 40.;
    r.files(&["/tmp/a.txt", "/tmp/b.txt"], (x, row_y(table, 2)));
    assert_eq!(r.take(), [r#"row Some(2) ["/tmp/a.txt", "/tmp/b.txt"] alt false"#]);
    r.files(&["/tmp/a.txt"], (x, row_y(table, 3)));
    assert_eq!(r.take(), [r#"row None ["/tmp/a.txt"] alt false"#], "row 3 takes nothing on itself");

    // Source list rows have no semantic nodes: find Disk's band by moving down the list.
    let places = r.bounds("places", None);
    let x = places.origin.x + 30.;
    let paths = ExternalPaths(vec![PathBuf::from("/tmp/c.txt")].into());
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Entered {
        position: point(px(x), px(places.origin.y)),
        paths,
    })]);
    let (mut band, mut slots) = (Vec::new(), Vec::new());
    for step in 0..120 {
        let y = places.origin.y + step as f32;
        r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Pending { position: point(px(x), px(y)) })]);
        let Some(slot) = r.over.borrow().clone() else { continue };
        if slot.on.as_deref() == Some("disk") {
            band.push(y);
        }
        slots.push(slot.index);
    }
    assert!(slots.is_sorted() && slots.contains(&2), "the way down passes the slots in order: {slots:?}");
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Exited)]);
    let (first, last) = (*band.first().expect("a band lands on Disk"), *band.last().expect("band"));
    assert!(last - first < 24., "only the row's middle lands on it: {band:?}");
    r.files(&["/tmp/c.txt"], (x, (first + last) / 2.));
    assert_eq!(r.take(), [r#"place Some("disk") ["/tmp/c.txt"]"#]);
    r.files(&["/tmp/c.txt"], (x, last + 6.));
    assert_eq!(r.take(), [r#"place None ["/tmp/c.txt"]"#], "past the middle it lands between rows");

    let strip = r.bounds("tabs", None);
    r.files(&["/tmp/d.txt"], (strip.origin.x + strip.size.width * 0.75, strip.origin.y + strip.size.height / 2.));
    assert_eq!(r.take(), [r#"tab Some("two") ["/tmp/d.txt"]"#]);
    assert!(r.fallback.borrow().is_empty(), "a drop a target took skips on_file_drop");
}

fn rows_drag_out_with_the_selection() {
    let mut r = open();
    let table = r.bounds("files", None);
    let x = table.origin.x + 40.;
    let press = |y: f32, modifiers: Modifiers| {
        let position = point(px(x), px(y));
        vec![
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count: 1 }),
        ]
    };
    let (down, up) = {
        let mut both = press(row_y(table, 1), Modifiers::none());
        let up = both.pop().expect("release");
        (both, up)
    };
    r.dispatch(down);
    assert!(r.list.selected().is_empty(), "a press on a row that drags selects nothing yet");
    r.dispatch(vec![up]);
    assert_eq!(r.list.selected(), vec![1], "the release selects it");
    r.dispatch(press(row_y(table, 5), Modifiers { shift: true, ..Modifiers::none() }));
    assert_eq!(r.list.selected(), vec![1, 2, 3, 4, 5]);

    let alt = Modifiers { alt: true, ..Modifiers::none() };
    let moved = |y: f32, modifiers: Modifiers| {
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: Some(MouseButton::Left),
            modifiers,
        })
    };
    let at = point(px(x), px(row_y(table, 6)));
    r.dispatch(vec![
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(row_y(table, 3))),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }),
        moved(row_y(table, 3) + 12., Modifiers::none()),
        moved(row_y(table, 6), alt),
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: alt,
            click_count: 1,
        }),
    ]);
    assert_eq!(
        r.take(),
        [r#"row Some(6) ["file-1", "file-2", "file-3", "file-4", "file-5"] alt true"#],
        "pressing a selected row drags the whole selection"
    );
    assert_eq!(r.list.selected(), vec![1, 2, 3, 4, 5], "the drag changed no selection");

    r.dispatch(vec![
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(row_y(table, 7))),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }),
        moved(row_y(table, 7) - 12., Modifiers::none()),
        moved(row_y(table, 0), Modifiers::none()),
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(row_y(table, 0))),
            modifiers: Modifiers::none(),
            click_count: 1,
        }),
    ]);
    assert_eq!(r.take(), [r#"row Some(0) ["file-7"] alt false"#]);
    assert_eq!(r.list.selected(), vec![1, 2, 3, 4, 5], "an unselected row drags alone and leaves the selection");
}

/// A row drag that leaves the window offers the rows' files to the platform's drag, which then
/// holds the pointer: nd's drag runs on until the platform says its drag is over (a drop in
/// another app), and ends there with nothing in the app taking it. A drag that never left the
/// window offered nothing, so that end leaves it alone.
fn rows_carry_files_out_of_the_window() {
    let mut r = open();
    let table = r.bounds("files", None);
    let x = table.origin.x + 40.;
    let dragging = |r: &Rig| r.host.read(|app| app.is_dragging());
    let down = |y: f32| {
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        })
    };
    let moved = |x: f32, y: f32| {
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        })
    };
    let up = |x: f32, y: f32| {
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            click_count: 1,
        })
    };

    r.dispatch(vec![down(row_y(table, 1)), moved(x, row_y(table, 1) + 12.)]);
    assert!(dragging(&r), "the row drags");
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Ended)]);
    assert!(dragging(&r), "a drag still inside the window handed nothing to the platform");
    r.dispatch(vec![moved(x, row_y(table, 4)), up(x, row_y(table, 4))]);
    assert_eq!(r.take(), [r#"row Some(4) ["file-1"] alt false"#], "and drops inside the app as before");

    r.dispatch(vec![down(row_y(table, 2)), moved(x, row_y(table, 2) + 12.)]);
    let handle = r.host.window_handle(r.window).expect("gpui window");
    hand_over(&mut r.cx, &r.host, handle, (-20., row_y(table, 2)));
    assert!(dragging(&r), "the drag runs on while the platform holds the pointer");
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Ended)]);
    assert!(!dragging(&r), "the platform's drag ending ends it");
    assert!(r.take().is_empty(), "nothing in the app took it");

    // Row 3 carries no file: leaving the window offers nothing, and the drag is the app's alone.
    r.dispatch(vec![down(row_y(table, 3)), moved(x, row_y(table, 3) + 12.), moved(-20., row_y(table, 3))]);
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Ended)]);
    assert!(dragging(&r), "a drag with no files was never the platform's");
    r.dispatch(vec![up(-20., row_y(table, 3))]);
    assert!(!dragging(&r));
}

/// A picture whose file a drag carries out, beside one that has none.
struct Carried;

impl Render for Carried {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let place = || div().w(px(100.)).h(px(100.));
        h_flex()
            .size_full()
            .child(place().drag_out_files(["/tmp/picture.png"]))
            .child(place().drag_out_files(Vec::<PathBuf>::new()))
    }
}

fn an_element_carries_its_files_out() {
    let mut cx = headless();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("carried").size(size(px(300.), px(200.)));
            opened = Some(app.open_window(options, |_, cx| cx.new(|_| Carried)).id());
        })
    });
    frames(&mut cx, &host, 6);
    let handle = host.window_handle(opened.expect("window")).expect("gpui window");
    for (x, drags) in [(20., true), (120., false)] {
        let mut send = |event: PlatformInput| {
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
            });
            frames(&mut cx, &host, 2);
            cx.update(|cx| cx.has_active_drag())
        };
        let button = MouseButton::Left;
        let modifiers = Modifiers::none();
        let at = |x: f32| point(px(x), px(50.));
        let down = MouseDownEvent { button, position: at(x), modifiers, click_count: 1, first_mouse: false };
        assert!(!send(PlatformInput::MouseDown(down)), "a press alone is no drag");
        let moved = |x| MouseMoveEvent { position: at(x), pressed_button: Some(button), modifiers };
        assert_eq!(send(PlatformInput::MouseMove(moved(x + 12.))), drags);
        assert!(!host.read(|app| app.is_dragging()), "the app's own drops are not asked");
        let up = MouseUpEvent { button, position: at(x + 12.), modifiers, click_count: 1 };
        assert!(!send(PlatformInput::MouseUp(up)));
    }
}

/// A picture that the app drags too, and what became of that drag.
struct CarriedBoth {
    ends: Rc<RefCell<Vec<DragOutcome>>>,
}

impl Render for CarriedBoth {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let ends = self.ends.clone();
        let picture = div()
            .w(px(100.))
            .h(px(100.))
            .draggable(DragItem::new("picture", "one"))
            .drag_out_files(["/tmp/picture.png"])
            .on_drag_end(move |e: &DragEnded, _, _| ends.borrow_mut().push(e.outcome));
        h_flex().size_full().child(picture)
    }
}

/// The app's own drag from the same press ends with the platform's, which keeps the release. One
/// that never left the window is not the platform's to end.
fn an_elements_own_drag_ends_with_the_platforms() {
    let mut cx = headless();
    let (mut opened, ends) = (None, Rc::new(RefCell::new(Vec::new())));
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("carried").size(size(px(300.), px(200.)));
            opened = Some(app.open_window(options, |_, cx| cx.new(|_| CarriedBoth { ends: ends.clone() })).id());
        })
    });
    frames(&mut cx, &host, 6);
    let handle = host.window_handle(opened.expect("window")).expect("gpui window");
    let (button, modifiers) = (MouseButton::Left, Modifiers::none());
    let at = |x: f32| point(px(x), px(50.));
    let send = |cx: &mut HeadlessAppContext, event: PlatformInput| {
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
        });
        frames(cx, &host, 2);
        host.read(|app| app.is_dragging())
    };
    let down = || {
        let position = at(20.);
        PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false })
    };
    let moved =
        |x| PlatformInput::MouseMove(MouseMoveEvent { position: at(x), pressed_button: Some(button), modifiers });
    let up = |x| PlatformInput::MouseUp(MouseUpEvent { button, position: at(x), modifiers, click_count: 1 });
    let ended = || PlatformInput::FileDrop(FileDropEvent::Ended);

    send(&mut cx, down());
    // The move that starts GPUI's own drag goes no further.
    send(&mut cx, moved(50.));
    assert!(send(&mut cx, moved(60.)), "the app drags it");
    assert!(send(&mut cx, ended()), "the platform has none of it yet");
    hand_over(&mut cx, &host, handle, (-20., 50.));
    assert!(host.read(|app| app.is_dragging()), "it runs on while the platform holds the pointer");
    assert!(!send(&mut cx, ended()), "and ends with the platform's");
    assert!(matches!(ends.take()[..], [DragOutcome::Outside { .. }]));
    assert!(!send(&mut cx, ended()));
    assert!(ends.take().is_empty(), "once");

    send(&mut cx, down());
    send(&mut cx, moved(50.));
    assert!(send(&mut cx, moved(60.)), "the next press drags again");
    assert!(!send(&mut cx, up(60.)));
    assert!(!send(&mut cx, ended()));
}

/// While the platform carries an element's files, the window losing focus and a move without the button
/// say nothing of the drag: its end comes from the platform. The next drag is the app's own again.
fn an_elements_drag_the_platform_took_over_ends_only_with_it() {
    let mut cx = headless();
    let (mut opened, ends) = (Vec::new(), Rc::new(RefCell::new(Vec::new())));
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            for name in ["carried", "other"] {
                let options = WindowOptions::main(name).size(size(px(300.), px(200.)));
                opened.push(app.open_window(options, |_, cx| cx.new(|_| CarriedBoth { ends: ends.clone() })).id());
            }
        })
    });
    frames(&mut cx, &host, 6);
    let [handle, other] = [0, 1].map(|i| host.window_handle(opened[i]).expect("gpui window"));
    let activate = |cx: &mut HeadlessAppContext, handle: nd_gpui::gpui::AnyWindowHandle| {
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        frames(cx, &host, 2);
    };
    let send = |cx: &mut HeadlessAppContext, event: PlatformInput| {
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
        });
        frames(cx, &host, 2);
        host.read(|app| app.is_dragging())
    };
    let unpressed = |x: f32| {
        let (position, modifiers) = (point(px(x), px(50.)), Modifiers::none());
        PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers })
    };
    let ended = || PlatformInput::FileDrop(FileDropEvent::Ended);
    let lift = |cx: &mut HeadlessAppContext| {
        activate(cx, handle);
        send(cx, left(TouchPhase::Started, (20., 50.)));
        send(cx, left(TouchPhase::Moved, (50., 50.)));
        assert!(send(cx, left(TouchPhase::Moved, (60., 50.))), "the app drags it");
    };

    for (from_focus, back) in [(true, false), (false, false), (true, true), (false, true)] {
        lift(&mut cx);
        hand_over(&mut cx, &host, handle, (-20., 50.));
        assert!(host.read(|app| app.is_dragging()), "the platform has its files");
        if from_focus {
            activate(&mut cx, other);
            assert!(host.read(|app| app.is_dragging()), "the platform's drag can take the focus");
        }
        assert!(send(&mut cx, unpressed(-20.)), "nor does the window know of the button");
        if back {
            assert!(send(&mut cx, unpressed(150.)), "also where the pointer comes back");
        }
        assert!(ends.borrow().is_empty());
        assert!(!send(&mut cx, ended()), "the platform's end is the drag's");
        let outcomes = ends.take();
        let [outcome] = outcomes[..] else { panic!("{outcomes:?}") };
        assert_eq!(matches!(outcome, DragOutcome::Outside { .. }), !back, "{outcome:?}");
        send(&mut cx, left(TouchPhase::Ended, (150., 50.)));
    }

    lift(&mut cx);
    activate(&mut cx, other);
    assert!(!host.read(|app| app.is_dragging()), "the platform has none of this one");
    assert_eq!(ends.take(), [DragOutcome::Cancelled]);
    send(&mut cx, left(TouchPhase::Ended, (60., 50.)));
    lift(&mut cx);
    assert!(!send(&mut cx, unpressed(60.)));
    assert_eq!(ends.take(), [DragOutcome::Cancelled]);
}

/// Three rows in a sidebar's list that takes files.
struct Slots {
    onto: bool,
    list: ListState<u32>,
    log: Log,
}

impl Render for Slots {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        div().size_full().child(
            list("slots", &self.list, |row: u32, _, _| div().h(px(32.)).px(px(12.)).child(format!("Tab {row}")))
                .inset()
                .when(self.onto, |list| list.drop_on(|row| *row == 2))
                .accepts_drops([DragItem::FILES])
                .on_drop(move |e: &RowDropped<u32>, _, _| {
                    log.borrow_mut().push(format!("{:?} at {}", e.key, e.index));
                }),
        )
    }
}

fn open_slots(onto: bool, preset: Preset) -> Rig {
    let mut cx = headless();
    let log: Log = Rc::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().expect("GPUI backend").clone();
            let mut registry = ThemeRegistry::new(preset);
            let os =
                OsTheme { scheme: Some(Scheme::Light), fonts: nd_theme::fonts::resolve(), ..registry.os().clone() };
            registry.set_os(os);
            backend.set_theme(registry);
            let handle = app.open_window(WindowOptions::main("slots").size(size(px(240.), px(140.))), |_, cx| {
                cx.new(|cx| {
                    let mut list = ListState::new(cx);
                    list.set_items(0..3, cx);
                    Slots { list, log: l, onto }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    frames(&mut cx, &host, 6);
    let (window, view) = opened.expect("window");
    let list = host.read(|app| view.read(app).list.clone());
    Rig { cx, host, window, list, log, fallback: Rc::default(), over: Rc::default() }
}

/// The lower half of a row is the slot after it: the line sits between it and the next, and the
/// drop reports that slot with the row it was over.
fn drag_over_a_list_marks_the_slot() {
    let mut r = open_slots(false, Preset::Adwaita);
    let slots = r.bounds("slots", None);
    let (x, y) = (slots.origin.x + 40., slots.origin.y + 24.);
    let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
    r.dispatch(vec![
        PlatformInput::FileDrop(FileDropEvent::Entered { position: point(px(x), px(y)), paths }),
        PlatformInput::FileDrop(FileDropEvent::Pending { position: point(px(x), px(y)) }),
    ]);
    if !crate::common::no_captures() {
        let handle = r.host.window_handle(r.window).expect("gpui window");
        let image = r.cx.capture_screenshot(handle).expect("capture");
        if let Err(e) = golden::golden(&image, "list-drop-slot-light") {
            panic!("{e}");
        }
    }
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Submit { position: point(px(x), px(y)) })]);
    assert_eq!(r.take(), ["Some(0) at 1"]);
    r.files(&["/tmp/a.txt"], (x, slots.origin.y + 40.));
    assert_eq!(r.take(), ["Some(1) at 1"], "the upper half of a row is the slot before it");
    r.files(&["/tmp/a.txt"], (x, slots.origin.y + 120.));
    assert_eq!(r.take(), ["None at 3"], "past the last row");
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let mut r = open_slots(true, preset);
        let position = point(px(x), px(slots.origin.y + 80.));
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
        r.dispatch(vec![
            PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }),
            PlatformInput::FileDrop(FileDropEvent::Pending { position }),
        ]);
        if !crate::common::no_captures() {
            let handle = r.host.window_handle(r.window).unwrap();
            let image = r.cx.capture_screenshot(handle).unwrap();
            let scale = image.width() / 240;
            let ink = |x: u32, y: u32| *image.get_pixel(x * scale, y * scale);
            let bg = ink(12, 80);
            if preset != Preset::Adwaita {
                let ring = ink(0, 80);
                assert_ne!(ring, bg);
                assert_eq!(ink(120, 64), ring);
                assert_eq!(ink(0, 64), bg);
                assert_eq!(ink(6, 64), ring);
                assert_ne!(ink(1, 65), ring);
                continue;
            }
            let ring = ink(24, 80);
            assert_ne!(ring, bg);
            assert_eq!(ink(0, 80), bg);
            assert_eq!(ink(120, 64), bg);
            assert_eq!(ink(120, 65), ring);
            assert_eq!(ink(26, 66), bg);
        }
    }
}

/// A file manager's window: a folder's rows, wider than the window with what is beside them.
struct Browser {
    folder: SharedString,
    list: ListState<u32>,
    second: ListState<u32>,
    log: Log,
}

impl Render for Browser {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (log, plain, text) = (self.log.clone(), self.log.clone(), self.log.clone());
        let (folder, me) = (self.folder.clone(), cx.weak_entity());
        let rows = list("rows", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
            .selection(Selection::Multiple)
            .drag_rows("row", |row| Some(row.to_string().into()))
            .drag_out_files(|row| Some(format!("/rows/{row}").into()))
            .drop_on(|row| row % 2 == 0)
            .size_full()
            .empty(div().child("No rows"))
            .accepts_drops(["row", DragItem::FILES])
            .on_drop_files(move |e, files, window, cx| {
                let onto = format!("{folder}/{:?} copy {}", e.key, e.modifiers.control);
                let log = log.clone();
                files.then(window, cx, move |item, answer, _, _| {
                    log.borrow_mut().push(format!("{:?} into {onto}", item.ids));
                    answer.taken();
                });
            })
            .on_spring_load(move |row, _, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.log.borrow_mut().push(format!("opens {row}"));
                    cx.notify();
                });
            });
        let plain = list("plain", &self.second, |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
            .drop_on(|row| row % 2 == 0)
            .size_full()
            .empty(div().child("No rows"))
            .accepts_drops([DragItem::FILES])
            .on_drop(move |e: &RowDropped<u32>, _, _| plain.borrow_mut().push(format!("plain {:?}", e.key)));
        let area = text_area("message").accepts_media().on_files(move |e: &FilesDropped, _, _| {
            text.borrow_mut().push(format!("text {:?}", e.paths));
        });
        let column = |child: AnyElement| div().flex_shrink_0().w(px(200.)).h_full().child(child);
        h_flex()
            .id("columns")
            .size_full()
            .overflow_x_scroll()
            .child(column(rows.into_any_element()))
            .child(column(plain.into_any_element()))
            .child(column(area.into_any_element()))
    }
}

fn open_browser() -> (Rig, Entity<Browser>) {
    let mut cx = headless();
    let log: Log = Rc::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("browser").size(size(px(450.), px(200.)));
            let handle = app.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let mut lists = [ListState::new(cx), ListState::new(cx)];
                    lists.iter_mut().for_each(|list| {
                        list.set_items(0..40, cx);
                    });
                    let [list, second] = lists;
                    Browser { folder: "alpha".into(), list, second, log: l }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    let fallback: Fallback = Rc::default();
    let f = fallback.clone();
    host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
    frames(&mut cx, &host, 6);
    let list = host.read(|app| view.read(app).list.clone());
    (Rig { cx, host, window, list, log, fallback, over: Rc::default() }, view)
}

impl Rig {
    /// The mouse takes what is at `from`, away and then to `to`, and lets go there at once.
    fn drag_row(&mut self, from: (f32, f32), to: (f32, f32)) {
        let at = |p: (f32, f32)| point(px(p.0), px(p.1));
        let modifiers = Modifiers::none();
        let button = MouseButton::Left;
        let moved =
            |p| PlatformInput::MouseMove(MouseMoveEvent { position: at(p), pressed_button: Some(button), modifiers });
        self.dispatch(vec![
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: at(from),
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            moved((from.0 + 12., from.1)),
            moved((from.0 + 30., from.1 + 72.)),
            moved(to),
            moved((to.0 + 1., to.1)),
            PlatformInput::MouseUp(MouseUpEvent { button, position: at(to), modifiers, click_count: 1 }),
        ]);
    }

    /// Files with no name yet come over `to` and are let go there.
    fn hold(&mut self, to: (f32, f32), modifiers: Modifiers) {
        let position = point(px(to.0), px(to.1));
        self.dispatch(vec![
            PlatformInput::FileDrop(FileDropEvent::Awaited(Some((position, modifiers)))),
            PlatformInput::FileDrop(FileDropEvent::Held { position, modifiers }),
        ]);
    }

    fn arrive(&mut self) {
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
        self.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Arrived(Some(paths)))]);
    }

    fn show(&mut self, view: &Entity<Browser>, folder: &'static str, rows: Vec<u32>) {
        let view = view.clone();
        let host = &self.host;
        self.cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |this, cx| {
                    this.folder = folder.into();
                    this.list.set_items(rows.clone(), cx);
                    this.second.set_items(rows, cx);
                    cx.notify();
                });
            });
        });
        frames(&mut self.cx, &self.host, 3);
    }

    fn drag_over(&mut self, to: (f32, f32)) {
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
        let position = point(px(to.0), px(to.1));
        self.dispatch(vec![
            PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }),
            PlatformInput::FileDrop(FileDropEvent::Pending { position }),
        ]);
    }

    /// Runs frames until `done`, for at most a minute: a busy machine draws few of them.
    fn until(&mut self, what: &str, done: impl Fn(&Rig) -> bool) {
        let started = std::time::Instant::now();
        while !done(self) {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{what}, the list at {}",
                self.list.handle().0.borrow().scroll_top()
            );
            frames(&mut self.cx, &self.host, 1);
        }
    }
}

/// Files let go before they are known land on the row that was under the pointer then: not on the
/// one that took its place, and not at all once it has gone.
fn a_waiting_drop_keeps_its_target() {
    let (mut r, view) = open_browser();
    let rows = r.bounds("rows", None);
    let row = |n: u32| rows.origin.y + 24. * n as f32 + 12.;
    let (x, beside) = (rows.origin.x + 40., rows.origin.x + 240.);
    let copy = Modifiers { control: true, ..Modifiers::none() };

    r.hold((x, row(2)), copy);
    r.show(&view, "beta", (100..140).collect());
    assert!(r.take().is_empty());
    r.arrive();
    assert_eq!(r.take(), [r#"["/tmp/a.txt"] into alpha/Some(2) copy true"#], "the folder shown at the release");

    r.show(&view, "alpha", (0..40).collect());
    r.hold((beside, row(2)), Modifiers::none());
    r.show(&view, "alpha", (0..40).rev().collect());
    r.arrive();
    assert_eq!(r.take(), ["plain Some(2)"], "another row is under the pointer after the sort");

    r.show(&view, "alpha", (0..40).collect());
    r.hold((beside, row(2)), Modifiers::none());
    r.show(&view, "beta", (100..140).collect());
    r.arrive();
    assert!(r.take().is_empty(), "the row has gone, and with it the drop");
    assert!(r.fallback.borrow().is_empty());

    r.hold((beside, row(2)), Modifiers::none());
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Arrived(None))]);
    r.arrive();
    assert!(r.take().is_empty(), "the files never came");

    // The area starts past the second column, where the window still shows it.
    let message = r.bounds("message", None);
    r.hold((message.origin.x + 10., message.origin.y + 10.), Modifiers::none());
    r.arrive();
    assert_eq!(r.take(), [r#"text ["/tmp/a.txt"]"#]);
}

/// What the platform settled with the source comes with a drop.
fn a_drop_says_whether_it_copies() {
    let (mut r, _) = open_browser();
    let rows = r.bounds("rows", None);
    let to = (rows.origin.x + 40., rows.origin.y + 12.);
    let copy = Modifiers { control: true, ..Modifiers::none() };
    for (modifiers, copies) in [(copy, true), (Modifiers::none(), false)] {
        r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Modifiers(modifiers))]);
        r.files(&["/tmp/a.txt"], to);
        assert_eq!(r.take(), [format!(r#"["/tmp/a.txt"] into alpha/Some(0) copy {copies}"#)]);
    }
}

/// What a list shows while it has no rows takes the drops its rows would, held ones too.
fn an_empty_list_takes_files() {
    let (mut r, view) = open_browser();
    let rows = r.bounds("rows", None);
    let to = (rows.origin.x + 40., rows.origin.y + 60.);
    r.show(&view, "empty", Vec::new());
    r.files(&["/tmp/a.txt"], to);
    assert_eq!(r.take(), [r#"["/tmp/a.txt"] into empty/None copy false"#]);
    r.hold(to, Modifiers::none());
    r.arrive();
    assert_eq!(r.take(), [r#"["/tmp/a.txt"] into empty/None copy false"#]);
    r.files(&["/tmp/a.txt"], (to.0 + 200., to.1));
    assert_eq!(r.take(), ["plain None"]);
}

/// A drag held near an edge scrolls what is under it, and one that rests on a folder opens it.
fn a_resting_drag_scrolls_and_opens() {
    let (mut r, _) = open_browser();
    let rows = r.bounds("rows", None);
    let x = rows.origin.x + 40.;
    let top = |r: &Rig| r.list.handle().0.borrow().scroll_top();
    r.drag_over((x, rows.origin.y + 100.));
    frames(&mut r.cx, &r.host, 10);
    assert_eq!(top(&r), 0., "away from the edges nothing scrolls");

    r.drag_over((x, rows.origin.y + rows.size.height - 4.));
    r.until("the list scrolls down", |r| top(r) > 100.);
    r.drag_over((x, rows.origin.y + 4.));
    r.until("and back up to its start", |r| top(r) < 0.5);
    r.take();

    let shift = |r: &Rig| rows.origin.x - r.bounds("rows", None).origin.x;
    r.drag_over((440., rows.origin.y + 100.));
    r.until("the columns scroll sideways", |r| shift(r) >= 150.);
    r.drag_over((4., rows.origin.y + 100.));
    r.until("and back", |r| shift(r) < 0.5);
    r.take();

    r.drag_over((x, rows.origin.y + 24. * 3. + 12.));
    // The folder it left may have been due.
    r.take();
    rest(&mut r.cx, &r.host);
    assert_eq!(r.take(), [""; 0], "row 3 is no folder");
    r.drag_over((x, rows.origin.y + 24. * 4. + 12.));
    r.until("row 4 opens", |r| !r.log.borrow().is_empty());
    assert_eq!(r.take(), ["opens 4"]);
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Exited)]);
}

/// A folder does not go into itself nor into another of the folders dragged with it, whether the
/// drag is the list's own or comes back as files.
fn a_dragged_folder_neither_opens_nor_takes_the_drag() {
    let (mut r, _) = open_browser();
    let rows = r.bounds("rows", None);
    let at = |n: f32| (rows.origin.x + 40., rows.origin.y + 24. * n + 12.);
    let files = |r: &mut Rig, to: (f32, f32), end| {
        let position = point(px(to.0), px(to.1));
        let paths = ExternalPaths(vec![PathBuf::from("/rows/2"), PathBuf::from("/rows/4")].into());
        r.dispatch(vec![
            PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }),
            PlatformInput::FileDrop(FileDropEvent::Pending { position }),
        ]);
        rest(&mut r.cx, &r.host);
        r.dispatch(vec![PlatformInput::FileDrop(end)]);
    };
    let drop = |to: (f32, f32)| FileDropEvent::Submit { position: point(px(to.0), px(to.1)) };
    files(&mut r, at(2.), FileDropEvent::Exited);
    files(&mut r, at(4.), drop(at(4.)));
    assert!(r.take().is_empty(), "both are part of the drag");
    assert!(r.fallback.borrow().is_empty(), "nor does the window get what a row refused");
    r.hold(at(4.), Modifiers::none());
    let paths = ExternalPaths(vec![PathBuf::from("/rows/2"), PathBuf::from("/rows/4")].into());
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Arrived(Some(paths)))]);
    assert!(r.take().is_empty(), "nor when the files are named after the release");
    files(&mut r, at(0.), drop(at(0.)));
    assert_eq!(r.take(), ["opens 0", r#"["/rows/2", "/rows/4"] into alpha/Some(0) copy false"#]);

    for (to, heard) in [
        (4., Some(r#"["2"] into alpha/Some(4) copy false"#)),
        (2., None),
        (4., Some(r#"["2"] into alpha/Some(4) copy false"#)),
    ] {
        r.drag_row(at(2.), at(to));
        assert_eq!(r.take(), Vec::from_iter(heard));
    }
}

/// A folder's rows, taking files for the folder as a whole or for the folders in it.
struct Folder {
    list: ListState<u32>,
    log: Log,
    /// The space beside the rows takes nothing.
    rows_only: Rc<Cell<bool>>,
}

impl Render for Folder {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (log, rows_only) = (self.log.clone(), self.rows_only.clone());
        list("folder", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
            .size_full()
            .empty(div().child("No rows"))
            .drop_on(|row| row % 2 == 0)
            .accepts_drops([DragItem::FILES])
            .drops_into_list()
            .refuses_drops(move |item, row| {
                row.is_none() && rows_only.get() || row.is_some_and(|r| item.ids.contains(&format!("/rows/{r}").into()))
            })
            .on_drop(move |e: &RowDropped<u32>, _, _| {
                log.borrow_mut().push(format!("{:?} at {} without {}", e.key, e.index, e.item.left_out));
            })
    }
}

fn open_folder() -> (Rig, Rc<Cell<bool>>) {
    let mut cx = headless();
    let (log, rows_only) = (Log::default(), Rc::<Cell<bool>>::default());
    let (l, only) = (log.clone(), rows_only.clone());
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("folder").size(size(px(240.), px(200.)));
            let handle = app.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let mut list = ListState::new(cx);
                    list.set_items(0..5, cx);
                    Folder { list, log: l, rows_only: only }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    let fallback: Fallback = Rc::default();
    let f = fallback.clone();
    host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
    frames(&mut cx, &host, 6);
    let list = host.read(|app| view.read(app).list.clone());
    (Rig { cx, host, window, list, log, fallback, over: Rc::default() }, rows_only)
}

impl Rig {
    /// What a drag is marked to drop on: the list as a whole, or one of its rows.
    fn marked(&self) -> (bool, Option<u32>) {
        let mark = self.host.backend().drop_mark();
        (mark.is_some_and(|(_, row)| row.is_none()), mark.and_then(|(_, row)| self.list.items().get(row?).copied()))
    }

    fn set_rows(&mut self, rows: Vec<u32>) {
        let (host, mut list) = (&self.host, self.list.clone());
        self.cx.update(|cx| {
            host.update(cx, |app| {
                list.set_items(rows, app);
            })
        });
    }

    /// Lets go with no frame before it.
    fn let_go(&mut self, to: (f32, f32)) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        let event = PlatformInput::FileDrop(FileDropEvent::Submit { position: point(px(to.0), px(to.1)) });
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
        });
        frames(&mut self.cx, &self.host, 2);
    }
}

/// The folder in a list that a drop would go to is outlined, else the list the rows are in, and
/// where neither is, nothing takes the drop.
fn a_drop_goes_where_the_outline_is() {
    let (mut r, rows_only) = open_folder();
    let at = |n: f32| (40., 24. * n + 12.);
    for (to, marked, heard) in [
        (at(2.), (false, Some(2)), "Some(2) at 2 without 0"),
        (at(3.), (true, None), "None at 0 without 0"),
        (at(6.), (true, None), "None at 0 without 0"),
    ] {
        r.drag_over(to);
        assert_eq!(r.marked(), marked);
        r.let_go(to);
        assert_eq!(r.take(), [heard]);
        assert_eq!(r.marked(), (false, None), "the outline goes with the drag");
    }

    rows_only.set(true);
    for to in [at(3.), at(6.)] {
        r.drag_over(to);
        assert_eq!(r.marked(), (false, None));
        r.let_go(to);
        assert!(r.take().is_empty());
    }
    let (position, paths) = (point(px(40.), px(60.)), ExternalPaths(vec![PathBuf::from("/rows/2")].into()));
    r.dispatch(vec![
        PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }),
        PlatformInput::FileDrop(FileDropEvent::Pending { position }),
    ]);
    assert_eq!(r.marked(), (false, None), "the folder dragged");
    r.let_go((40., 60.));
    assert!(r.take().is_empty());
    assert!(r.fallback.borrow().is_empty(), "nor does the window get what the list refused");

    rows_only.set(false);
    r.set_rows(Vec::new());
    frames(&mut r.cx, &r.host, 4);
    r.drag_over(at(1.));
    assert_eq!(r.marked(), (true, None), "an empty folder");
    r.let_go(at(1.));
    assert_eq!(r.take(), ["None at 0 without 0"]);
}

/// Rows that come and go under a pointer at rest take the outline along. A drop goes to the row
/// outlined on screen or to the new one painted under the pointer, whichever frame it falls in.
fn rows_that_change_under_a_drag_move_its_outline() {
    let to = (40., 60.);
    for (wait, shake) in (0..6).flat_map(|wait| [(wait, 0.), (wait, 1.)]) {
        let (mut r, _) = open_folder();
        r.drag_over(to);
        assert_eq!(r.marked(), (false, Some(2)));
        r.set_rows(vec![10, 11, 0, 1, 2]);
        frames(&mut r.cx, &r.host, wait);
        let marked = r.marked().1.expect("a row is outlined");
        r.let_go((to.0 + shake, to.1));
        match r.take().as_slice() {
            // Row 0 is under the pointer once the new rows are painted, before the outline follows.
            [heard] => assert!(
                heard.starts_with(&format!("Some({marked}) ")) || heard.starts_with("Some(0) "),
                "{heard} with {marked} outlined"
            ),
            other => panic!("{other:?} with {marked} outlined"),
        }
        if wait == 5 {
            assert_eq!(marked, 0, "the row now under the pointer");
        }
    }
}

/// While a drag at the edge scrolls the list, a drop goes to the folder outlined.
fn a_drop_while_the_list_scrolls_goes_to_the_outlined_folder() {
    for wait in 0..16 {
        let (mut r, _) = open_folder();
        r.set_rows((0..200).map(|row| row * 2).collect());
        frames(&mut r.cx, &r.host, 4);
        r.drag_over((40., 190.));
        frames(&mut r.cx, &r.host, 20 + wait);
        assert!(r.list.handle().0.borrow().scroll_top() > 0.);
        let marked = r.marked().1.expect("a row is outlined");
        r.let_go((40. + (wait % 2) as f32, 190.));
        match r.take().as_slice() {
            [heard] => assert!(heard.starts_with(&format!("Some({marked}) ")), "{heard} with {marked} outlined"),
            other => panic!("{other:?} with {marked} outlined"),
        }
    }
}

/// Runs `run` inside one GPUI update: in test mode GPUI draws every dirty window as the outermost
/// update ends, which an app does not.
fn undrawn<R>(cx: &mut HeadlessAppContext, run: impl FnOnce(&mut nd_gpui::gpui::App) -> R) -> R {
    use nd_gpui::gpui::AppContext as _;
    cx.update(|cx| cx.new(|_| ()).update(cx, |_, cx| run(cx)))
}

/// The row `host` outlines among those of `list`, drawn as a `kind`.
fn outlined_in(host: &GpuiHost, list: &ListState<u32>, kind: &str) -> Option<String> {
    let (_, row) = host.backend().drop_mark()?;
    // The header of the section is the first item of a source list.
    Some(list.items().get(row? - usize::from(kind == "source list"))?.to_string())
}

/// A line of text beside a folder, in a view of its own.
struct Status(u32);

impl Render for Status {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().h(px(24.)).child(format!("{} items", self.0))
    }
}

/// An open folder that takes files as a whole, as an element or as a list.
struct Open {
    list: ListState<u32>,
    as_list: bool,
    path: &'static str,
    named: bool,
    /// Shown above the folder.
    free: u32,
    status: Entity<Status>,
    log: Log,
}

impl Render for Open {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (log, path) = (self.log.clone(), self.path);
        let folder = match self.as_list {
            true => {
                let mut l = list("open", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
                    .flex_1()
                    .accepts_drops([DragItem::FILES])
                    .drop_on(|_| false)
                    .drops_into_list()
                    .on_drop(move |e: &RowDropped<u32>, _, _| log.borrow_mut().push(format!("{:?}", e.destination)));
                if self.named {
                    l = l.drop_destination(path);
                }
                l.into_any_element()
            }
            false => {
                let mut d = div()
                    .id("open")
                    .flex_1()
                    .accepts_drops([DragItem::FILES])
                    .outline_drops()
                    .on_drop(move |e: &Dropped, _, _| log.borrow_mut().push(format!("{:?}", e.destination)));
                if self.named {
                    d = d.drop_destination(path);
                }
                d.into_any_element()
            }
        };
        let title = div().h(px(24.)).child(format!("{path}, {} GB free", self.free));
        v_flex().size_full().child(title).child(folder).child(self.status.clone())
    }
}

/// A drop on a folder outlined on screen lands while a change waits to be drawn if the folder has a
/// name and it is the same.
fn a_drop_on_an_outline_lands_unless_its_folder_changed() {
    #[derive(Clone, Copy, Debug)]
    enum Change {
        Beside,
        Redrawn,
        Moved,
    }
    let changes = [
        (Change::Beside, true, true),
        (Change::Beside, false, false),
        (Change::Redrawn, true, true),
        (Change::Redrawn, false, false),
        (Change::Moved, true, false),
        (Change::Moved, false, false),
    ];
    for (as_list, (change, named, lands)) in [false, true].into_iter().flat_map(|l| changes.map(|c| (l, c))) {
        let what = format!("list: {as_list}, named: {named}, {change:?}");
        let mut cx = headless();
        let log = Log::default();
        let l = log.clone();
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("open").size(size(px(240.), px(200.)));
                let handle = app.open_window(options, |_, cx| {
                    let status = cx.new(|_| Status(3));
                    cx.new(|cx| {
                        let mut state = ListState::new(cx);
                        state.set_items(0..3, cx);
                        Open { list: state, as_list, path: "/here", named, free: 9, status, log: l }
                    })
                });
                opened = Some((handle.id(), handle.root().clone()));
            })
        });
        let (window, view) = opened.expect("window");
        frames(&mut cx, &host, 6);
        let to = (40., 120.);
        let list = host.read(|app| view.read(app).list.clone());
        let mut r = Rig { cx, host, window, list, log, fallback: Rc::default(), over: Rc::default() };
        r.drag_over(to);
        assert!(r.host.backend().drop_mark().is_some_and(|(_, row)| row.is_none()), "{what}: outlined");

        let handle = r.host.window_handle(window).expect("gpui window");
        undrawn(&mut r.cx, |cx| {
            r.host.update(cx, |app| {
                view.update(app, |view, cx| match change {
                    Change::Beside => view.status.update(cx, |status, cx| {
                        status.0 += 1;
                        cx.notify();
                    }),
                    Change::Redrawn => {
                        view.free -= 1;
                        cx.notify();
                    }
                    Change::Moved => {
                        view.path = "/there";
                        cx.notify();
                    }
                })
            });
            let position = point(px(to.0), px(to.1));
            let event = PlatformInput::FileDrop(FileDropEvent::Submit { position });
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
        });
        frames(&mut r.cx, &r.host, 3);
        assert_eq!(r.take(), if lands { vec![r#"Some("/here")"#] } else { vec![] }, "{what}");
    }
}

/// Folders in each of the views that take drops, all taller than the window.
struct Views {
    kind: &'static str,
    list: ListState<u32>,
    beside: ListState<u32>,
    log: Log,
}

const VIEWS: [&str; 5] = ["list", "table", "grid", "column", "source list"];

impl Render for Views {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (log, opened) = (self.log.clone(), self.log.clone());
        let cell = |row: u32| div().h(px(24.)).child(format!("Row {row}"));
        let view = match self.kind {
            "source list" => {
                let rows = self.list.items();
                let items: Vec<_> = rows.iter().map(|k| source_item(k.to_string(), format!("Row {k}"))).collect();
                let places = source_list("view").section("Places", items);
                let places = places.drops_onto_rows().accepts_drops([DragItem::FILES]);
                let places = places.on_drop(move |e: &Dropped, _, _| {
                    let on = e.slot.as_ref().and_then(|s| s.on.clone());
                    log.borrow_mut().push(on.map_or("none".into(), |on| on.to_string()))
                });
                return div().size_full().child(places).into_any_element();
            }
            "table" => {
                table("view", &self.list, vec![column("name", "Name").width(200.)], move |row: u32, _, _, _| cell(row))
            }
            "grid" => grid("view", &self.list, (px(60.), px(40.)), move |row: u32, _, _| cell(row)),
            _ => list("view", &self.list, move |row: u32, _, _| cell(row)),
        };
        let view = view
            .size_full()
            .drop_on(|row| row % 2 == 0)
            .accepts_drops([DragItem::FILES])
            .on_spring_load(move |row, _, _| opened.borrow_mut().push(format!("opens {row}")))
            .on_drop(move |e: &RowDropped<u32>, _, _| {
                log.borrow_mut().push(e.key.map_or("none".into(), |key| key.to_string()))
            });
        if self.kind != "column" {
            return view.into_any_element();
        }
        let beside = list("beside", &self.beside, move |row: u32, _, _| cell(row)).size_full();
        h_flex()
            .size_full()
            .child(div().w(px(20.)).h_full().child(beside))
            .child(div().w(px(200.)).h_full().child(view))
            .into_any_element()
    }
}

fn open_views(kind: &'static str) -> Rig {
    let mut cx = headless();
    let log = Log::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("views").size(size(px(240.), px(200.)));
            let handle = app.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let [mut list, mut beside] = [ListState::new(cx), ListState::new(cx)];
                    list.set_items((0..400).map(|row| row * 2), cx);
                    beside.set_items(0..400, cx);
                    Views { kind, list, beside, log: l }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    let fallback: Fallback = Rc::default();
    let f = fallback.clone();
    host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
    frames(&mut cx, &host, 6);
    let list = host.read(|app| view.read(app).list.clone());
    Rig { cx, host, window, list, log, fallback, over: Rc::default() }
}

impl Rig {
    /// The folder outlined in the view.
    fn outlined(&self, kind: &str) -> Option<String> {
        outlined_in(&self.host, &self.list, kind)
    }

    /// The middle of the folder at or below `y`, and the folder. How tall rows are, and how much of
    /// one takes a drop, is the look's.
    fn folder_below(&mut self, kind: &str, y: f32) -> (f32, String) {
        let mut found: Option<(String, f32, f32)> = None;
        self.drag_over((40., y));
        // Fine enough for the middle: the bands are 10 points and up.
        for y in (0..24).map(|step| y + 3. * step as f32) {
            self.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Pending { position: point(px(40.), px(y)) })]);
            match (&mut found, self.outlined(kind)) {
                (None, Some(folder)) => found = Some((folder, y, y)),
                (Some((folder, _, end)), Some(on)) if *folder == on => *end = y,
                (Some(_), _) => break,
                (None, None) => {}
            }
        }
        let (folder, start, end) = found.unwrap_or_else(|| panic!("{kind}: a folder is outlined"));
        ((start + end) / 2., folder)
    }

    /// What was dropped on. On a slow machine the drag rests long enough to open folders too.
    fn landed(&mut self) -> Vec<String> {
        self.take().into_iter().filter(|heard| !heard.starts_with("opens")).collect()
    }

    /// Sends `events` with the screen drawn `draws` times before nd hears of them.
    fn drawn_first(&mut self, events: Vec<FileDropEvent>, draws: usize) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        undrawn(&mut self.cx, |cx| {
            for event in events {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::FileDrop(event), cx));
            }
            for _ in 0..draws {
                std::thread::sleep(Duration::from_millis(16));
                self.host.draw(cx);
            }
        });
        frames(&mut self.cx, &self.host, 3);
    }
}

/// Every view that scrolls under a drag drops on the folder outlined as the button went up, also when
/// the screen is drawn again before nd hears of the release.
fn a_release_while_a_view_scrolls_keeps_its_folder(kind: &'static str) {
    for draws in [0, 1, 6] {
        let mut r = open_views(kind);
        let to = (40., 190.);
        r.drag_over(to);
        let first = r.outlined(kind);
        frames(&mut r.cx, &r.host, 40);
        // The space between the cells of a grid comes by too.
        r.until(&format!("{kind}: a folder is outlined"), |r| r.outlined(kind).is_some());
        let marked = r.outlined(kind).expect("a folder is outlined");
        assert_ne!(first.as_ref(), Some(&marked), "{kind} scrolls");
        r.drawn_first(vec![FileDropEvent::Submit { position: point(px(to.0), px(to.1)) }], draws);
        assert_eq!(r.take(), [marked], "{kind}, {draws} draws");
        assert!(r.fallback.borrow().is_empty());
    }
}

/// A drag held near the edge scrolls a source list in every look, the ones that draw no scroll bar too.
fn a_drag_scrolls_a_source_list_in_every_look() {
    for preset in [Preset::Adwaita, Preset::MacOs, Preset::Fluent] {
        let mut r = open_views("source list");
        r.cx.update(|_| r.host.backend().set_theme(ThemeRegistry::new(preset)));
        frames(&mut r.cx, &r.host, 6);
        let at = |r: &Rig| r.outlined("source list").map_or(0, |row| row.parse::<u32>().expect("a number"));
        r.drag_over((40., 190.));
        r.until(&format!("{preset:?} scrolls down"), |r| at(r) > 16);
        r.drag_over((40., 10.));
        r.until(&format!("{preset:?} scrolls back up"), |r| at(r) == 2);
    }
}

/// WinUI's icon rail leaves the section heading out. Every row in it takes a drop, also where the heading
/// was before the pane closed.
fn a_rail_without_its_heading_takes_drops_on_every_row() {
    let (mut r, _, _) = open_shuts("source list", false);
    r.cx.update(|_| r.host.backend().set_theme(ThemeRegistry::new(Preset::Fluent)));
    frames(&mut r.cx, &r.host, 6);
    r.cx.update(|cx| r.host.update(cx, |app| app.window_command(r.window, WindowCommand::ToggleSidebar)));
    rest(&mut r.cx, &r.host);
    let mut rows = Vec::new();
    for y in (0..130).step_by(3) {
        r.drag_over((20., y as f32));
        rows.extend(r.host.backend().drop_mark().and_then(|(_, row)| row));
    }
    let height = |row: usize| rows.iter().filter(|on| **on == row).count();
    assert!(height(2) > 3 && height(1).abs_diff(height(2)) < 2, "the heading is 0, row 1 is under it: {rows:?}");
}

/// A folder due to open under a drag that is let go on it takes the drop and stays shut.
fn a_release_on_a_folder_about_to_open_drops_on_it() {
    let mut r = open_views("list");
    let to = (40., 60.);
    r.drag_over(to);
    let marked = r.outlined("list").expect("a folder is outlined");
    std::thread::sleep(Duration::from_secs_f64(nd_ui::SPRING_LOAD_DELAY + 0.1));
    r.drawn_first(vec![FileDropEvent::Submit { position: point(px(to.0), px(to.1)) }], 3);
    assert_eq!(r.landed(), [marked]);
}

/// Longer than a view that moved counts as moving.
const SETTLED: Duration = Duration::from_millis(200);

/// A folder the pointer came to just before the button went up gets the files, though no frame came to
/// outline it, however many are drawn before nd hears of the release.
fn a_quick_drop_lands_on_the_folder_under_the_pointer() {
    for kind in VIEWS {
        let mut r = open_views(kind);
        let (y, folder) = r.folder_below(kind, 100.);
        for draws in [0, 1, 6] {
            r.drag_over((40., 60.));
            assert_ne!(r.outlined(kind).as_ref(), Some(&folder), "{kind}");
            r.take();
            std::thread::sleep(SETTLED);
            let position = point(px(40.), px(y));
            r.drawn_first(vec![FileDropEvent::Pending { position }, FileDropEvent::Submit { position }], draws);
            assert_eq!(r.landed(), [folder.as_str()], "{kind}, {draws} draws");
            assert!(r.fallback.borrow().is_empty());
            assert_eq!(r.outlined(kind), None, "{kind}: the drag is over");
        }
    }

    let mut r = open_views("column");
    r.drag_over((40., 60.));
    std::thread::sleep(SETTLED);
    let position = point(px(5.), px(60.));
    r.drawn_first(vec![FileDropEvent::Pending { position }, FileDropEvent::Submit { position }], 2);
    assert!(r.landed().is_empty(), "the column beside it, at the height of the folder outlined");
}

/// While a view scrolls, or has rows it has not painted yet, only a folder that is outlined gets a
/// drop. New rows it has painted take one at once.
fn a_quick_drop_on_what_moves_needs_the_outline() {
    let position = point(px(40.), px(20.));
    let events = || [FileDropEvent::Pending { position }, FileDropEvent::Submit { position }];
    let cases = |kind| [(kind, false, false), (kind, false, true), (kind, true, false)];
    for (kind, changes, late) in VIEWS.into_iter().flat_map(cases) {
        if changes && kind == "source list" {
            // Its rows are props: they change with a frame, which paints them too.
            continue;
        }
        let mut r = open_views(kind);
        r.drag_over((40., if changes { 100. } else { 190. }));
        if !changes {
            // Far from the end, where the view would come to rest.
            let first = r.outlined(kind);
            r.until(&format!("{kind} scrolls"), |r| r.outlined(kind).is_some_and(|row| Some(row) != first));
        }
        r.take();
        if late {
            // The next frame of the scroll is overdue.
            r.cx.update(|cx| r.host.draw(cx));
            std::thread::sleep(Duration::from_millis(1100));
        }
        let handle = r.host.window_handle(r.window).expect("gpui window");
        let mut list = r.list.clone();
        let outlined = undrawn(&mut r.cx, |cx| {
            if changes {
                r.host.update(cx, |app| list.set_items(reversed(), app));
            }
            for event in events() {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::FileDrop(event), cx));
            }
            let outlined = outlined_in(&r.host, &r.list, kind);
            r.host.draw(cx);
            outlined
        });
        frames(&mut r.cx, &r.host, 3);
        let heard = r.landed();
        let fair = heard.is_empty() || heard.first() == outlined.as_ref();
        assert!(fair, "{kind}, rows change: {changes}, late: {late}: {heard:?} with {outlined:?} outlined");
        assert!(r.fallback.borrow().is_empty());

        if changes {
            let mut r = open_views(kind);
            r.drag_over((40., 130.));
            let folder = r.outlined(kind).unwrap_or_else(|| panic!("{kind}: a folder is outlined"));
            r.drag_over((40., 60.));
            std::thread::sleep(SETTLED);
            r.set_rows(reversed());
            r.take();
            let position = point(px(40.), px(130.));
            r.drawn_first(vec![FileDropEvent::Pending { position }, FileDropEvent::Submit { position }], 0);
            let there = 798 - folder.parse::<u32>().expect("a number");
            assert_eq!(r.landed(), [there.to_string()], "{kind}, new rows on screen");
        }
    }
}

fn reversed() -> Vec<u32> {
    (0..400).rev().map(|row| row * 2).collect()
}

/// A sidebar with folders over the folders of the content, which take its place once it is shut.
struct Shuts {
    side: &'static str,
    folders: ListState<u32>,
    main: ListState<u32>,
    log: Log,
    shut: bool,
    shuts_on_drop: bool,
}

const SIDES: [&str; 3] = ["list", "source list", "tabs"];

impl Shuts {
    fn drops<T>(&self, cx: &mut Context<Self>) -> impl Fn(&T, &mut Window, &mut App) + 'static {
        let (log, me) = (self.log.clone(), cx.weak_entity());
        move |_, _, cx| {
            log.borrow_mut().push("side".into());
            let _ = me.update(cx, |this, cx| {
                this.shut |= this.shuts_on_drop;
                cx.notify();
            });
        }
    }
}

impl Render for Shuts {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cell = |row: u32| div().h(px(24.)).child(format!("Row {row}"));
        let names = ["one", "two", "three", "four", "five", "six"];
        let side = match self.side {
            "list" => list("side", &self.folders, move |row: u32, _, _| cell(row))
                .size_full()
                .drop_on(|_| true)
                .accepts_drops([DragItem::FILES])
                .on_drop(self.drops::<RowDropped<u32>>(cx))
                .into_any_element(),
            "tabs" => names
                .into_iter()
                .fold(tab_strip("side").presentation(TabStyle::Strip), |strip, name| strip.tab(name, name))
                .selected("one")
                .accepts_drops([DragItem::FILES])
                .on_drop(self.drops::<Dropped>(cx))
                .into_any_element(),
            _ => source_list("side")
                .section("Places", names.map(|name| source_item(name, name)))
                .drops_onto_rows()
                .accepts_drops([DragItem::FILES])
                .on_drop(self.drops::<Dropped>(cx))
                .into_any_element(),
        };
        let log = self.log.clone();
        let main = list("main", &self.main, move |row: u32, _, _| cell(row))
            .size_full()
            .drop_on(|_| true)
            .accepts_drops([DragItem::FILES])
            .on_drop(move |e: &RowDropped<u32>, _, _| log.borrow_mut().push(format!("main {:?}", e.key)));
        scaffold()
            .sidebar(sidebar().w(px(200.)).collapsed(self.shut).child(div().w_full().h(px(200.)).child(side)))
            .content(main)
    }
}

fn open_shuts(side: &'static str, shuts_on_drop: bool) -> (Rig, Entity<Shuts>, (f32, f32)) {
    let mut cx = headless();
    let log = Log::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("shuts").size(size(px(700.), px(400.)));
            let handle = app.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let [mut folders, mut main] = [ListState::new(cx), ListState::new(cx)];
                    folders.set_items(0..8, cx);
                    main.set_items(100..115, cx);
                    Shuts { side, folders, main, log: l, shut: false, shuts_on_drop }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    let mut theme = ThemeRegistry::new(Preset::Adwaita);
    let mut os = theme.os().clone();
    os.metrics.reduce_motion = Some(true);
    theme.set_os(os);
    cx.update(|_| host.backend().set_theme(theme));
    let fallback: Fallback = Rc::default();
    let f = fallback.clone();
    host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
    frames(&mut cx, &host, 6);
    let list = host.read(|app| view.read(app).main.clone());
    let r = Rig { cx, host, window, list, log, fallback, over: Rc::default() };
    let side = r.bounds("side", None);
    // Tabs share a row; the others are on top of each other.
    let down = if r.host.read(|app| view.read(app).side) == "tabs" { side.size.height / 2. } else { 60. };
    let to = (side.origin.x + 60., side.origin.y + down);
    (r, view, to)
}

/// A sidebar shut under a drag takes no more drops: the row of the content that is outlined does.
fn a_sidebar_shut_under_a_drag_takes_no_drop() {
    for (side, draws) in SIDES.into_iter().flat_map(|side| [(side, 0), (side, 2)]) {
        let (mut r, view, to) = open_shuts(side, false);
        r.drag_over(to);
        let marked = r.host.backend().drop_mark().unwrap_or_else(|| panic!("{side} is outlined"));
        let (host, v) = (&r.host, view.clone());
        r.cx.update(|cx| {
            host.update(cx, |app| {
                v.update(app, |this, cx| {
                    this.shut = true;
                    cx.notify();
                })
            })
        });
        frames(&mut r.cx, &r.host, 20);
        let (node, row) = r.host.backend().drop_mark().expect("a row of the content is outlined");
        assert_ne!(node, marked.0, "{side}");
        let row = r.list.items()[row.expect("a row")];
        r.drawn_first(vec![FileDropEvent::Submit { position: point(px(to.0), px(to.1)) }], draws);
        assert_eq!(r.take(), [format!("main Some({row})")], "{side}, {draws} draws");
    }
}

/// Nor does one that the drop before shut, wherever near that drop the next one is let go.
fn a_sidebar_shut_by_a_drop_takes_no_other() {
    for side in SIDES {
        let (mut r, _, to) = open_shuts(side, true);
        r.files(&["/tmp/first.txt"], to);
        assert_eq!(r.take(), ["side"]);
        frames(&mut r.cx, &r.host, 20);
        assert_eq!(r.host.backend().drop_mark(), None, "{side}: the drag is over");
        std::thread::sleep(SETTLED);
        for (beside, quick) in [(0., true), (0., false), (5., true), (5., false), (40., false)] {
            let to = (to.0 + beside, to.1);
            if quick {
                let position = point(px(to.0), px(to.1));
                let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
                let entered = FileDropEvent::Entered { position, paths };
                r.drawn_first(vec![entered, FileDropEvent::Submit { position }], 1);
            } else {
                r.files(&["/tmp/second.txt"], to);
            }
            let heard = r.take();
            assert!(heard.len() == 1 && heard[0].starts_with("main Some("), "{side}, {beside}, {quick}: {heard:?}");
        }
    }
}

/// A drag made up by automation lands as a user's does, though its press, moves and release come at
/// once.
fn an_automated_drag_lands_on_the_row_it_ends_on() {
    for _ in 0..3 {
        let mut r = open();
        let table = r.bounds("files", None);
        let at = |row| nd_core::Point { x: table.origin.x + 40., y: row_y(table, row) };
        for (to, heard) in [(4, Some(4)), (6, Some(6)), (0, Some(0))] {
            let input = nd_ui::semantics::SyntheticInput::Drag { from: at(1), to: at(to), steps: 12 };
            let window = r.window;
            undrawn(&mut r.cx, |cx| {
                r.host.update(cx, |app| app.synthesize(window, &input).expect("a window"));
                for _ in 0..6 {
                    r.host.pump(cx);
                }
            });
            assert_eq!(r.take(), [format!(r#"row {heard:?} ["file-1"] alt false"#)]);
        }
    }
}

/// Files whose names are still to come show where they would land. The ones the other app could not
/// give are counted.
fn files_without_names_are_outlined_and_the_missing_counted() {
    let (mut r, _) = open_folder();
    let to = (40., 60.);
    let position = point(px(to.0), px(to.1));
    let modifiers = Modifiers::none();
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Awaited(Some((position, modifiers))))]);
    assert_eq!(r.marked(), (false, Some(2)));
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Awaited(None))]);
    assert_eq!(r.marked(), (false, None));

    r.dispatch(vec![
        PlatformInput::FileDrop(FileDropEvent::Awaited(Some((position, modifiers)))),
        PlatformInput::FileDrop(FileDropEvent::LeftOut(3)),
    ]);
    r.files(&["/tmp/a.txt"], to);
    assert_eq!(r.take(), ["Some(2) at 2 without 3"]);
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::LeftOut(0))]);
    r.files(&["/tmp/a.txt"], to);
    assert_eq!(r.take(), ["Some(2) at 2 without 0"]);

    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Awaited(Some((position, modifiers))))]);
    r.hold(to, modifiers);
    r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::LeftOut(1))]);
    r.arrive();
    assert_eq!(r.take(), ["Some(2) at 2 without 1"]);
}

struct Pins {
    order: Vec<&'static str>,
}

impl Render for Pins {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tiles = self.order.iter().map(|id| {
            let face = div()
                .id(format!("pin-{id}"))
                .role(nd_core::semantic::Role::Button, *id)
                .size_full()
                .active(|pose| pose.scale(0.96))
                .on_tap(|_: &TapEvent, _, _| {});
            tile(*id, face)
        });
        div().size_full().child(tile_grid("pinned").max_columns(3).tiles(tiles).draggable_tiles("tab").on_move(
            cx.listener(|this, e: &TileMoved, _, cx| {
                let at = this.order.iter().position(|i| *i == e.id.as_ref()).expect("a tile of the grid");
                let id = this.order.remove(at);
                this.order.insert(e.index.min(this.order.len()), id);
                cx.notify();
            }),
        ))
    }
}

/// A tile held again right where the last drop let it go, as soon as it lands: the press is the
/// second of a double click on Wayland, and the tile under the pointer still makes room.
fn a_tile_lifts_again_where_it_was_dropped() {
    let mut cx = headless();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(WindowOptions::main("pins").size(size(px(300.), px(160.))), |_, cx| {
                cx.new(|_| Pins { order: vec!["a", "b", "c"] })
            });
            opened = Some(handle.id());
        })
    });
    frames(&mut cx, &host, 8);
    let window = opened.expect("window");
    let dispatch = |cx: &mut HeadlessAppContext, events: Vec<PlatformInput>| {
        let handle = host.window_handle(window).expect("gpui window");
        for e in events {
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.dispatch_event(e, cx);
                });
            });
            frames(cx, &host, 1);
        }
        // The tiles slide on the frame clock; let them land.
        frames(cx, &host, 120);
    };
    let centre = |id: &str| {
        host.read(|app| {
            let tree = app.semantic_window(window).expect("window");
            let id = format!("pin-{id}");
            let b =
                tree.root.iter().find(|n| n.test_id.as_deref() == Some(&id)).and_then(|n| n.bounds).expect("a tile");
            (b.origin.x + b.size.width / 2., b.origin.y + b.size.height / 2.)
        })
    };
    let slots: Vec<f32> = ["a", "b", "c"].iter().map(|id| centre(id).0).collect();
    let lift = |cx: &mut HeadlessAppContext, from: (f32, f32), to: (f32, f32), clicks: usize| {
        let mut events = vec![PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(from.0), px(from.1)),
            modifiers: Modifiers::none(),
            click_count: clicks,
            first_mouse: false,
        })];
        for step in 1..=12 {
            let f = step as f32 / 12.;
            events.push(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(from.0 + (to.0 - from.0) * f), px(from.1 + (to.1 - from.1) * f)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            }));
        }
        dispatch(cx, events);
    };
    let release = |cx: &mut HeadlessAppContext, at: (f32, f32), clicks: usize| {
        dispatch(
            cx,
            vec![PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(at.0), px(at.1)),
                modifiers: Modifiers::none(),
                click_count: clicks,
            })],
        );
    };

    let (c, a) = (centre("c"), centre("a"));
    lift(&mut cx, c, a, 1);
    assert_eq!((centre("a").0, centre("b").0), (slots[1], slots[2]), "a and b made room for c");
    release(&mut cx, a, 1);
    assert_eq!(centre("c").0, slots[0], "the drop kept c first");

    let b = centre("b");
    lift(&mut cx, a, b, 2);
    assert_eq!(centre("b").0, slots[1], "b made room for c held a second time");
    release(&mut cx, b, 2);
    assert_eq!(["a", "b", "c"].map(|id| centre(id).0), [slots[0], slots[1], slots[2]], "the second drop put c last");
}

/// The space between the cells of a grid marks nothing. While the grid scrolls, files let go there go
/// nowhere, whatever cell comes under the pointer next.
fn a_drop_between_the_cells_of_a_moving_grid_goes_nowhere() {
    let mut r = open_views("grid");
    let to = (40., 190.);
    r.drag_over(to);
    let first = r.outlined("grid");
    r.until("the grid scrolls", |r| r.outlined("grid").is_some_and(|row| Some(row) != first));
    r.until("the space between two cells is under the pointer", |r| r.outlined("grid").is_none());
    r.take();
    r.drawn_first(vec![FileDropEvent::Submit { position: point(px(to.0), px(to.1)) }], 0);
    assert!(r.landed().is_empty(), "nothing was marked");
    assert!(r.fallback.borrow().is_empty());
}

/// Lists and a drop zone, with something of `kind` over them once `open`.
struct Covered {
    kind: &'static str,
    open: bool,
    lists: [ListState<u32>; 2],
    log: Log,
}

impl Render for Covered {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let takes = |name: &'static str, i: usize| {
            let log = self.log.clone();
            list(name, &self.lists[i], |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
                .size_full()
                .drop_on(|_| true)
                .accepts_drops([DragItem::FILES])
                .on_drop(move |_: &RowDropped<u32>, _, _| log.borrow_mut().push(name.into()))
        };
        let zone = |name: &'static str, height: f32| {
            let log = self.log.clone();
            div()
                .id(name)
                .w_full()
                .h(px(height))
                .accepts_drops([DragItem::FILES])
                .outline_drops()
                .on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(name.into()))
        };
        // Its upper half takes drops, its lower half does not.
        let inside = || v_flex().size_full().child(zone("inside", 60.)).child(div().w_full().h(px(60.)));
        match self.kind {
            "popover" => {
                v_flex()
                    .size_full()
                    .child(
                        div().id("anchor").w(px(200.)).h(px(30.)).when(self.open, |d| {
                            d.child(nd_ui::popover("over").w(px(180.)).h(px(130.)).child(inside()))
                        }),
                    )
                    .child(div().w_full().h(px(300.)).child(takes("under", 0)))
                    .into_any_element()
            }
            "cover" => div()
                .size_full()
                .child(takes("under", 0))
                .when(self.open, |d| d.child(nd_ui::cover("over").child(inside())))
                .into_any_element(),
            "clip" => v_flex()
                .size_full()
                .child(
                    div()
                        .id("scroll")
                        .w_full()
                        .h(px(100.))
                        .overflow_y_scroll()
                        .child(v_flex().w_full().child(div().h(px(50.)).w_full()).child(zone("under", 250.))),
                )
                .child(div().id("over").w_full().h(px(200.)).child("footer"))
                .into_any_element(),
            "toast" => v_flex()
                .size_full()
                .child(takes("under", 0))
                .when(self.open, |d| d.child(toast_overlay("toasts").toasts([toast("saved", "Saved").persistent()])))
                .into_any_element(),
            // The one on top is the larger of the two.
            "overlap" => div()
                .relative()
                .size_full()
                .child(div().absolute().top(px(0.)).left(px(0.)).w(px(200.)).h(px(200.)).child(takes("under", 0)))
                .child(div().absolute().top(px(50.)).left(px(0.)).w(px(300.)).h(px(250.)).child(takes("over", 1)))
                .into_any_element(),
            _ => div().size_full().child(takes("under", 0)).into_any_element(),
        }
    }
}

fn open_covered(kind: &'static str) -> Rig {
    let mut cx = headless();
    let log = Log::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(WindowOptions::main("covered").size(size(px(400.), px(400.))), |_, cx| {
                cx.new(|cx| {
                    let mut lists = [ListState::new(cx), ListState::new(cx)];
                    lists.iter_mut().for_each(|list| list.set_items(0..40, cx));
                    Covered { kind, open: false, lists, log: l }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.expect("window");
    let fallback: Fallback = Rc::default();
    let f = fallback.clone();
    host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
    frames(&mut cx, &host, 6);
    let list = host.read(|app| view.read(app).lists[0].clone());
    let mut rig = Rig { cx, host, window, list, log, fallback, over: Rc::default() };
    let under = if kind == "clip" { (100., 80.) } else { (100., 120.) };
    if kind != "overlap" {
        assert_eq!(rig.drops_at(under), ["under"; 2], "{kind}: nothing is over it yet");
    }
    let host = &rig.host;
    rig.cx.update(|cx| {
        host.update(cx, |app| {
            if kind == "alert" {
                app.set_global(nd_components::Chrome(nd_backend_gpui::GpuiChrome::new(host.backend().clone())));
                let alert = nd_components::dialogs::Alert::new("Delete?").button("OK");
                nd_components::services::alert(app, window, alert, |_, _| {});
            }
            view.update(app, |view, cx| {
                view.open = true;
                cx.notify();
            });
        })
    });
    rest(&mut rig.cx, &rig.host);
    rig
}

impl Rig {
    /// What takes files dropped at `to` after a rest there, and as soon as they come.
    fn drops_at(&mut self, to: (f32, f32)) -> Vec<String> {
        self.files(&["/tmp/a"], to);
        let mut heard = self.take();
        std::thread::sleep(SETTLED);
        let position = point(px(to.0), px(to.1));
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/a")].into());
        self.drawn_first(vec![FileDropEvent::Entered { position, paths }, FileDropEvent::Submit { position }], 1);
        heard.extend(self.take());
        heard
    }

    /// Nothing takes a drop at `to`, slow or quick, and nothing is outlined on the way.
    fn drops_nothing_at(&mut self, to: (f32, f32), what: &str) {
        self.drag_over(to);
        assert_eq!(self.host.backend().drop_mark(), None, "{what}: no outline");
        self.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Exited)]);
        assert!(self.drops_at(to).is_empty(), "{what}: no drop");
    }
}

/// Files dropped on a popover, a cover or an alert go to what is in there and takes them, or nowhere:
/// not to the list under it, and not to the window either.
fn a_drop_on_an_overlay_stays_in_it() {
    for kind in ["popover", "cover"] {
        let mut r = open_covered(kind);
        let over = r.bounds("over", None);
        let x = over.origin.x + 90.;
        assert_eq!(r.drops_at((x, over.origin.y + 30.)), ["inside"; 2], "{kind}");
        r.drops_nothing_at((x, over.origin.y + 90.), kind);
        assert!(r.fallback.borrow().is_empty(), "{kind}: a drop on it is none on the window");
    }
    let mut r = open_covered("popover");
    assert_eq!(r.drops_at((300., 120.)), ["under"; 2], "beside the popover the list is in sight");

    let mut r = open_covered("alert");
    // On its card, and on the dimmed window around it.
    for to in [(200., 200.), (20., 120.)] {
        r.drops_nothing_at(to, "alert");
    }
    assert!(r.fallback.borrow().is_empty());
}

/// What a scroll view clips away takes no drop where it would have been.
fn a_drop_misses_what_is_scrolled_out_of_view() {
    let mut r = open_covered("clip");
    r.drops_nothing_at((100., 200.), "the footer");
    assert_eq!(r.fallback.borrow().len(), 2, "the footer is the window's");
}

/// Of two lists that overlap the one painted on top takes the drop, also when it is the larger.
fn a_drop_goes_to_the_topmost_of_two() {
    let mut r = open_covered("overlap");
    for (to, list) in [((100., 120.), "over"), ((250., 120.), "over"), ((100., 20.), "under")] {
        assert_eq!(r.drops_at(to), [list; 2], "at {to:?}");
    }
}

/// A toast is not the row under it.
fn a_drop_on_a_toast_misses_the_row_under_it() {
    let mut r = open_covered("toast");
    let mut marked = |x: f32| -> Vec<bool> {
        let at = (250..400).step_by(5).map(|y| (x, y as f32));
        at.map(|at| (r.drag_over(at), r.host.backend().drop_mark().is_some()).1).collect()
    };
    let (beside, middle) = (marked(4.), marked(200.));
    assert!(beside.iter().all(|marked| *marked), "beside it the list is in sight");
    let hidden = middle.iter().filter(|marked| !**marked).count();
    assert!((4..=14).contains(&hidden), "a toast is some 40 px high: {middle:?}");
}

/// A list under a cover does not scroll as a drag rests near its edge.
fn a_drag_over_a_cover_scrolls_nothing_under_it() {
    let mut r = open_covered("cover");
    let top = |r: &Rig| r.list.handle().0.borrow().scroll_top();
    let before = top(&r);
    r.drag_over((100., 392.));
    rest(&mut r.cx, &r.host);
    assert_eq!(top(&r), before);
    let mut r = open_covered("popover");
    let list = r.bounds("under", None);
    r.drag_over((300., list.origin.y + list.size.height - 6.));
    r.until("the list beside a popover scrolls", |r| top(r) > before);
}

/// A drop zone around a scaffold.
struct Zoned {
    edge: bool,
    list: ListState<u32>,
    log: Log,
}

impl Render for Zoned {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        let pane = sidebar().width(px(200.)).child(div().id("side").w_full().h(px(300.)));
        div()
            .id("zone")
            .size_full()
            .accepts_drops([DragItem::FILES])
            .outline_drops()
            .on_drop(move |_: &Dropped, _, _| log.borrow_mut().push("zone".into()))
            .child(
                scaffold()
                    .sidebar(if self.edge { pane.collapsed(true).edge_reveal() } else { pane })
                    .content(div().id("page").size_full()),
            )
    }
}

/// A sidebar in a drop zone is part of it, docked or floating over the content.
fn a_zone_takes_drops_on_the_sidebar_in_it() {
    for (kind, width) in [("docked", 800.), ("overlaid", 380.), ("revealed", 800.)] {
        let mut cx = headless();
        let log = Log::default();
        let l = log.clone();
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("zoned").size(size(px(width), px(400.)));
                let handle = app.open_window(options, |_, cx| {
                    cx.new(|cx| Zoned { edge: kind == "revealed", list: ListState::new(cx), log: l })
                });
                opened = Some((handle.id(), handle.root().read(app).list.clone()));
            })
        });
        let (window, list) = opened.expect("window");
        let fallback: Fallback = Rc::default();
        let f = fallback.clone();
        host.backend().on_file_drop(move |_, paths, _| f.borrow_mut().push(paths));
        frames(&mut cx, &host, 6);
        match kind {
            "overlaid" => {
                cx.update(|cx| host.update(cx, |app| app.window_command(window, WindowCommand::ToggleSidebar)));
            }
            // The headless pointer starts on the edge.
            "revealed" => {
                let handle = host.window_handle(window).expect("gpui window");
                for x in [290., 2.] {
                    let position = point(px(x), px(200.));
                    let event = MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::none() };
                    cx.update(|cx| {
                        let _ = handle
                            .update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(event), cx));
                    });
                    cx.advance_clock(Duration::from_millis(270));
                    frames(&mut cx, &host, 6);
                }
            }
            _ => {}
        }
        cx.advance_clock(Duration::from_millis(350));
        rest(&mut cx, &host);
        let mut r = Rig { cx, host, window, list, log, fallback, over: Rc::default() };
        let side = r.bounds("side", None);
        assert!(side.size.width > 100. && side.origin.x >= 0., "{kind}: the sidebar is out: {side:?}");
        let to = (side.origin.x + 60., 250.);
        r.drag_over(to);
        assert!(r.host.backend().drop_mark().is_some(), "{kind}: the zone is outlined");
        r.files(&["/tmp/a"], to);
        assert_eq!(r.take(), ["zone"], "{kind}");
        assert!(r.fallback.borrow().is_empty(), "{kind}");
    }
}

/// A folder in a view of its own, whose handler also looks up where the window is.
struct Inner {
    dir: Rc<RefCell<String>>,
    name: Option<&'static str>,
    outline: bool,
    accepts: bool,
    log: Log,
}

impl Render for Inner {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (dir, log) = (self.dir.clone(), self.log.clone());
        let mut folder = div().id("open").flex_1().on_drop(move |e: &Dropped, _, _| {
            log.borrow_mut().push(format!("{} in {}", e.destination.as_deref().unwrap_or("?"), dir.borrow()));
        });
        if self.outline {
            folder = folder.outline_drops();
        }
        if self.accepts {
            folder = folder.accepts_drops([DragItem::FILES]);
        }
        if let Some(name) = self.name {
            folder = folder.drop_destination(name);
        }
        v_flex().size_full().child(folder)
    }
}

/// A window that shows the path of its folder.
struct Outer {
    dir: Rc<RefCell<String>>,
    inner: Entity<Inner>,
}

impl Render for Outer {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(div().h(px(24.)).child(self.dir.borrow().clone())).child(self.inner.clone())
    }
}

/// Opens `root` in a small window.
fn open_root<V: Render>(
    log: Log,
    options: WindowOptions,
    root: impl FnOnce(&mut Context<V>, Log) -> V + 'static,
) -> (Rig, Entity<V>) {
    let mut cx = headless();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = options.size(size(px(240.), px(200.)));
            let handle = app.open_window(options, |_, cx| cx.new(|cx| root(cx, l)));
            let list = app.new(|cx| Held(ListState::new(cx)));
            opened = Some((handle.id(), handle.root().clone(), list.read(app).0.clone()));
        })
    });
    let chrome = nd_components::Chrome(nd_backend_gpui::GpuiChrome::new(host.backend().clone()));
    cx.update(|cx| host.update(cx, |app| app.set_global(chrome)));
    let (window, view, list) = opened.expect("window");
    frames(&mut cx, &host, 6);
    (Rig { cx, host, window, list, log, fallback: Rc::default(), over: Rc::default() }, view)
}

/// The list a [`Rig`] asks for, where the window shows none.
struct Held(ListState<u32>);

/// The window is somewhere else by the time a drop on its folder is handled: the drop goes to the
/// folder that was on screen, by name, or nowhere. Without a name or an outline, the folder is one
/// place.
fn a_drop_goes_to_the_folder_that_was_on_screen() {
    #[derive(Clone, Copy, Debug)]
    enum Now {
        /// The same folder view, not drawn anew.
        Same,
        Named(Option<&'static str>),
        NoFiles,
    }
    use Now::*;
    const HERE: Option<&str> = Some("/here");
    // The name drawn, whether the window shows another path, what became of the folder.
    let cases: [(Option<&str>, bool, Now, &[&str]); 14] = [
        (HERE, true, Same, &["/here in /there"]),
        (None, true, Same, &[]),
        (None, true, Named(None), &[]),
        (Some(""), true, Same, &[]),
        (Some(""), true, Named(Some("")), &[]),
        (None, false, Named(HERE), &[]),
        (HERE, false, Named(HERE), &["/here in /here"]),
        (HERE, true, Named(HERE), &["/here in /there"]),
        // Nothing the window shows changes with these, only what a drop does.
        (HERE, false, Named(Some("/there")), &[]),
        (HERE, false, Named(None), &[]),
        (HERE, false, NoFiles, &[]),
        (HERE, true, Named(Some("/there")), &[]),
        (HERE, true, Named(None), &[]),
        (HERE, true, NoFiles, &[]),
    ];
    for ((name, moved, now, lands), outline) in cases.into_iter().flat_map(|c| [(c, true), (c, false)]) {
        let one_place = !outline && matches!((name, now), (None | Some(""), Same | Named(None | Some(""))));
        let lands = if one_place { &["? in /there"] } else { lands };
        let what = format!("outlined: {outline}, drawn as {name:?}, path changed: {moved}, now {now:?}");
        let (mut r, view) = open_root(Log::default(), WindowOptions::main("open"), move |cx, log| {
            let dir = Rc::new(RefCell::new("/here".to_string()));
            let inner = cx.new(|_| Inner { dir: dir.clone(), name, outline, accepts: true, log });
            Outer { dir, inner }
        });
        r.drag_over((40., 120.));
        assert_eq!(r.host.backend().drop_mark().is_some(), outline, "{what}");
        let handle = r.host.window_handle(r.window).expect("gpui window");
        undrawn(&mut r.cx, |cx| {
            r.host.update(cx, |app| {
                view.update(app, |outer, cx| {
                    if moved {
                        *outer.dir.borrow_mut() = "/there".into();
                        cx.notify();
                    }
                    outer.inner.update(cx, |inner, cx| {
                        match now {
                            Same => return,
                            Named(name) => inner.name = name,
                            NoFiles => inner.accepts = false,
                        }
                        cx.notify();
                    });
                })
            });
            let event = PlatformInput::FileDrop(FileDropEvent::Submit { position: point(px(40.), px(120.)) });
            let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
        });
        frames(&mut r.cx, &r.host, 3);
        assert_eq!(r.take(), lands, "{what}");
    }
}

/// A folder that got another name under a still pointer takes drops under that one once it is painted,
/// also where the window looks as before.
fn a_folder_renamed_under_the_pointer_takes_drops_once_drawn() {
    for outline in [true, false] {
        let (mut r, view) = open_root(Log::default(), WindowOptions::main("open"), move |cx, log| {
            let dir = Rc::new(RefCell::new("/here".to_string()));
            let inner = cx.new(|_| Inner { dir: dir.clone(), name: Some("/here"), outline, accepts: true, log });
            Outer { dir, inner }
        });
        r.drag_over((40., 120.));
        r.cx.update(|cx| {
            r.host.update(cx, |app| {
                let inner = view.read(app).inner.clone();
                inner.update(app, |inner, cx| {
                    inner.name = Some("/there");
                    cx.notify();
                })
            })
        });
        // `frames` would draw the window whether or not the name asked for it.
        for _ in 0..6 {
            r.cx.run_until_parked();
            r.cx.update(|cx| r.host.pump(cx));
            std::thread::sleep(Duration::from_millis(4));
        }
        r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Submit { position: point(px(40.), px(120.)) })]);
        assert_eq!(r.take(), ["/there in /here"], "outlined: {outline}");
    }
}

/// How folders that each have a name, and no outline, lie in a window.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lie {
    Column,
    List,
    Scroll,
    /// `/0` in `/1`.
    Nested,
}

struct Folders {
    lie: Lie,
    order: Vec<u32>,
    list: ListState<u32>,
    log: Log,
}

impl Render for Folders {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        let folder = move |k: u32| {
            let log = log.clone();
            let d = div().id(format!("folder-{k}")).w_full().h(px(60.)).flex_none();
            d.accepts_drops([DragItem::FILES]).drop_destination(format!("/{k}")).on_drop(move |e: &Dropped, _, _| {
                log.borrow_mut().push(e.destination.as_deref().unwrap_or("?").into());
            })
        };
        let folders = self.order.iter().map(|k| folder(*k));
        match self.lie {
            Lie::Column => v_flex().size_full().children(folders).into_any_element(),
            Lie::Scroll => v_flex().id("rows").size_full().overflow_y_scroll().children(folders).into_any_element(),
            Lie::List => list("rows", &self.list, move |k: u32, _, _| folder(k)).size_full().into_any_element(),
            Lie::Nested => {
                let inner = self.order.contains(&0).then(|| folder(0));
                folder(1).h_full().children(inner).into_any_element()
            }
        }
    }
}

/// Another folder is under the pointer by the time nd handles a release: it takes no drop that was on
/// the one the screen showed there, whether or not the window was drawn in between.
fn a_drop_never_goes_to_the_neighbour_of_the_folder_on_screen() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Change {
        Nothing,
        Swap,
        Remove,
        Scroll,
    }
    use Change::*;
    let lies: [(Lie, &[Change]); 4] = [
        (Lie::Column, &[Nothing, Swap, Remove]),
        (Lie::List, &[Nothing, Swap, Remove, Scroll]),
        (Lie::Scroll, &[Nothing, Swap, Remove, Scroll]),
        (Lie::Nested, &[Nothing, Remove]),
    ];
    let mut wrong = Vec::new();
    for (lie, change) in lies.into_iter().flat_map(|(lie, changes)| changes.iter().map(move |c| (lie, *c))) {
        // Whether nd's frame, which moves the folders, comes before the release, and the draws between that
        // and nd: none for files that have no names yet, which nd takes before anything is drawn.
        for (framed, draws) in [(false, Some(0)), (false, Some(1)), (true, Some(1)), (true, None)] {
            if framed && change == Nothing {
                continue;
            }
            let order: Vec<u32> = if matches!(lie, Lie::Column | Lie::Nested) { vec![0, 1] } else { (0..20).collect() };
            let (mut r, view) = open_root(Log::default(), WindowOptions::main("folders"), move |cx, log| {
                let mut list = ListState::new(cx);
                list.set_items(order.clone(), cx);
                Folders { lie, order, list, log }
            });
            r.drag_over((40., 40.));
            let handle = r.host.window_handle(r.window).expect("gpui window");
            let send = |cx: &mut nd_gpui::gpui::App, event| {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
            };
            undrawn(&mut r.cx, |cx| {
                match change {
                    Nothing => {}
                    Swap | Remove => r.host.update(cx, |app| {
                        view.update(app, |view, cx| {
                            match change {
                                Swap => view.order.swap(0, 1),
                                _ => drop(view.order.remove(0)),
                            }
                            view.list.set_items(view.order.clone(), cx);
                            cx.notify();
                        });
                        if framed {
                            app.drain_events();
                            app.frame();
                        }
                    }),
                    Scroll => {
                        let wheel = ScrollEvent {
                            position: point(px(40.), px(40.)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
                            modifiers: Modifiers::none(),
                            touch_phase: TouchPhase::Moved,
                            source: ScrollSource::Pointer,
                        };
                        send(cx, PlatformInput::Scroll(wheel));
                        if framed {
                            r.host.pump(cx);
                        }
                    }
                }
                let position = point(px(40.), px(20.));
                let modifiers = Modifiers::none();
                let events = match draws {
                    Some(_) => vec![FileDropEvent::Pending { position }, FileDropEvent::Submit { position }],
                    None => vec![
                        FileDropEvent::Exited,
                        FileDropEvent::Awaited(Some((position, modifiers))),
                        FileDropEvent::Held { position, modifiers },
                    ],
                };
                for event in events {
                    send(cx, PlatformInput::FileDrop(event));
                }
                if draws.is_none() {
                    r.host.pump(cx);
                }
                for _ in 0..draws.unwrap_or(0) {
                    std::thread::sleep(Duration::from_millis(16));
                    r.host.draw(cx);
                }
            });
            frames(&mut r.cx, &r.host, 3);
            if draws.is_none() {
                r.arrive();
            }
            let heard = r.take();
            if !(heard == ["/0"] || heard.is_empty() && change != Nothing) {
                wrong.push(format!("{lie:?}, {change:?}, framed: {framed}, draws: {draws:?}: {heard:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Folder `/0` in `/1`, which fades out when it goes.
struct Fades {
    shown: bool,
    log: Log,
}

impl Render for Fades {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let folder = |k: u32| {
            let log = self.log.clone();
            let d = div().id(format!("folder-{k}")).w_full().accepts_drops([DragItem::FILES]);
            d.drop_destination(format!("/{k}")).on_drop(move |e: &Dropped, _, _| {
                log.borrow_mut().push(e.destination.as_deref().unwrap_or("?").into());
            })
        };
        let slow = nd_ui::Animation::linear(Duration::from_secs(60));
        let over = folder(0).absolute().top_0().left_0().h(px(60.)).animate(slow).exit_to(|pose| pose.opacity(0.));
        folder(1).relative().h_full().children(self.shown.then_some(over))
    }
}

/// A folder that fades out lets drops through to what is under it once the screen shows it fading, and
/// takes them again when it is back.
fn a_folder_that_fades_out_is_no_target() {
    let (mut r, view) = open_root(Log::default(), WindowOptions::main("fades"), |_, log| Fades { shown: true, log });
    let show = |r: &mut Rig, shown: bool| {
        r.cx.update(|cx| {
            r.host.update(cx, |app| {
                view.update(app, |view, cx| {
                    view.shown = shown;
                    cx.notify();
                })
            })
        });
        frames(&mut r.cx, &r.host, 6);
    };
    let to = (40., 20.);
    r.drag_over(to);
    r.let_go(to);
    assert_eq!(r.take(), ["/0"]);
    show(&mut r, false);
    r.drag_over(to);
    r.let_go(to);
    assert_eq!(r.take(), ["/1"], "fading");
    show(&mut r, true);
    r.drag_over(to);
    r.let_go(to);
    assert_eq!(r.take(), ["/0"], "back");
}

/// Folder `/under`, and an invisible target over the top of it.
struct Veiled {
    name: Option<&'static str>,
    shown: bool,
    log: Log,
}

impl Render for Veiled {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let target = |id: &'static str| {
            let log = self.log.clone();
            let d = div().id(id).w_full().accepts_drops([DragItem::FILES]);
            d.on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(id.into()))
        };
        let mut over = target("over").absolute().top_0().left_0().h(px(60.));
        if let Some(name) = self.name {
            over = over.drop_destination(name);
        }
        if !self.shown {
            over = over.invisible();
        }
        div().relative().size_full().child(target("under").h_full().drop_destination("/under")).child(over)
    }
}

/// An invisible target takes no drop: the folder under it does, also right as the pointer gets there.
/// Shown again it takes them.
fn an_invisible_target_lets_drops_through() {
    for name in [None, Some("/over")] {
        let (mut r, view) =
            open_root(Log::default(), WindowOptions::main("veiled"), move |_, log| Veiled { name, shown: false, log });
        let to = (40., 20.);
        for (shown, lands) in [(false, "under"), (true, "over"), (false, "under")] {
            r.cx.update(|cx| {
                r.host.update(cx, |app| {
                    view.update(app, |view, cx| {
                        view.shown = shown;
                        cx.notify();
                    })
                })
            });
            frames(&mut r.cx, &r.host, 6);
            r.drag_over(to);
            r.let_go(to);
            assert_eq!(r.take(), [lands], "{name:?}, shown: {shown}, at rest");
            r.drag_over((40., 120.));
            let position = point(px(to.0), px(to.1));
            r.drawn_first(vec![FileDropEvent::Pending { position }, FileDropEvent::Submit { position }], 1);
            assert_eq!(r.take(), [lands], "{name:?}, shown: {shown}, at once");
        }
    }
}

/// What a window painted last goes with it.
fn a_closed_window_keeps_no_targets() {
    let (mut r, _) = open_root(Log::default(), WindowOptions::main("main"), |_, _| Status(0));
    let before = r.host.backend().drop_targets_held();
    for _ in 0..3 {
        let log = r.log.clone();
        let mut opened = None;
        r.cx.update(|cx| {
            r.host.update(cx, |app| {
                let options = WindowOptions::main("folders").size(size(px(240.), px(200.)));
                let handle = app.open_window(options, |_, cx| {
                    cx.new(|cx| Folders { lie: Lie::Column, order: vec![0, 1, 2], list: ListState::new(cx), log })
                });
                opened = Some(handle.id());
            })
        });
        frames(&mut r.cx, &r.host, 4);
        assert_eq!(r.host.backend().drop_targets_held(), before + 3);
        r.cx.update(|cx| r.host.update(cx, |app| app.close_window(opened.expect("window"))));
        frames(&mut r.cx, &r.host, 4);
        assert_eq!(r.host.backend().drop_targets_held(), before);
    }
}

/// A window that closes while a drag is over another takes only its own targets with it: the release
/// still lands, though the other window is not drawn again in between.
fn a_window_closing_beside_a_drag_leaves_its_target() {
    for (rested, draws) in [(true, 0), (true, 1), (false, 0), (false, 1)] {
        let veiled = |log| Veiled { name: Some("/over"), shown: true, log };
        let (mut r, _) = open_root(Log::default(), WindowOptions::main("main"), move |_, log| veiled(log));
        let log = r.log.clone();
        let mut opened = None;
        r.cx.update(|cx| {
            r.host.update(cx, |app| {
                let options = WindowOptions::main("other").size(size(px(240.), px(200.)));
                opened = Some(app.open_window(options, |_, cx| cx.new(|_| veiled(log))).id());
            })
        });
        frames(&mut r.cx, &r.host, 4);
        let held = r.host.backend().drop_targets_held();
        let to = (40., 20.);
        if rested {
            r.drag_over(to);
        }
        let handle = r.host.window_handle(r.window).expect("gpui window");
        let position = point(px(to.0), px(to.1));
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
        undrawn(&mut r.cx, |cx| {
            r.host.update(cx, |app| app.close_window(opened.expect("window")));
            r.host.pump(cx);
            assert_eq!(r.host.backend().drop_targets_held(), held / 2, "the open window's stay");
            let mut events = vec![FileDropEvent::Submit { position }];
            if !rested {
                events.insert(0, FileDropEvent::Entered { position, paths });
            }
            for event in events {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::FileDrop(event), cx));
            }
            for _ in 0..draws {
                r.host.draw(cx);
            }
        });
        frames(&mut r.cx, &r.host, 3);
        assert_eq!(r.take(), ["over"], "rested: {rested}, {draws} draws");
    }
}

/// A folder, and a cover or popover on a page over it.
struct Paged {
    kind: &'static str,
    shown: bool,
    log: Log,
}

impl Render for Paged {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let target = |id: &'static str| {
            let log = self.log.clone();
            let d = div().id(id).size_full().accepts_drops([DragItem::FILES]);
            d.on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(id.into()))
        };
        let inside = target("inside").bg(nd_gpui::gpui::red());
        let page = div().id("page").absolute().top_0().left_0().w_full().h(px(10.));
        let page = match self.kind {
            "cover" => page.child(nd_ui::cover("over").child(inside)),
            _ => page.child(nd_ui::popover("over").w(px(200.)).h(px(120.)).child(inside)),
        };
        let page = if self.shown { page } else { page.invisible() };
        div().relative().size_full().child(target("under").bg(nd_gpui::gpui::blue())).child(page)
    }
}

/// An overlay on an invisible page is not drawn, and what is under it takes the drops.
fn an_overlay_on_an_invisible_page_is_not_there() {
    for kind in ["cover", "popover"] {
        for shown in [false, true] {
            let (mut r, _) =
                open_root(Log::default(), WindowOptions::main("paged"), move |_, log| Paged { kind, shown, log });
            // Longer than an overlay takes to fade in.
            r.cx.advance_clock(Duration::from_millis(500));
            frames(&mut r.cx, &r.host, 4);
            let image = r.cx.capture_screenshot(r.host.window_handle(r.window).unwrap()).expect("capture");
            let scale = image.width() as f32 / 240.;
            let pixel = image.get_pixel((60. * scale) as u32, (70. * scale) as u32).0;
            let red = pixel[0] > pixel[2];
            r.drag_over((60., 70.));
            r.let_go((60., 70.));
            let lands = if shown { "inside" } else { "under" };
            assert_eq!((red, r.take()), (shown, vec![lands.to_owned()]), "{kind}, shown: {shown}, {pixel:?}");
        }
    }
}

struct Keys(Log);

impl Render for Keys {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.0.clone();
        div().id("keys").size_full().accepts_drops([DragItem::FILES]).on_drop(move |e: &Dropped, _, _| {
            log.borrow_mut().push(format!("control {}, {:?}", e.modifiers.control, e.action));
        })
    }
}

/// The keys that changed last count, also when nothing moved between them and the release.
fn a_drop_has_the_keys_of_its_release() {
    // X11 reports the keys and the drop, Wayland a move between them, in one batch or in two.
    let orders = [("x11", false, true), ("wayland", true, false), ("wayland at once", true, true)];
    for (takes_moves, (order, moved, at_once), copies) in [false, true]
        .into_iter()
        .flat_map(|t| orders.map(|o| (t, o)))
        .flat_map(|(t, o)| [false, true].map(|c| (t, o, c)))
    {
        let mut options = WindowOptions::main("keys");
        if takes_moves {
            options = options.takes_file_moves();
        }
        let (mut r, _) = open_root(Log::default(), options, |_, log| Keys(log));
        let position = point(px(40.), px(120.));
        let keys =
            |control| PlatformInput::FileDrop(FileDropEvent::Modifiers(Modifiers { control, ..Modifiers::default() }));
        let pending = || PlatformInput::FileDrop(FileDropEvent::Pending { position });
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
        r.dispatch(vec![keys(!copies), PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }), pending()]);
        let mut events = vec![keys(copies)];
        if moved {
            events.push(pending());
        }
        if !at_once {
            r.dispatch(std::mem::take(&mut events));
        }
        events.push(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
        let handle = r.host.window_handle(r.window).expect("gpui window");
        undrawn(&mut r.cx, |cx| {
            for event in events {
                let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
            }
        });
        frames(&mut r.cx, &r.host, 3);
        let moves = takes_moves && !copies && cfg!(not(target_os = "macos"));
        let action = if moves { DropAction::Move } else { DropAction::Copy };
        let says = format!("control {copies}, Some({action:?})");
        assert_eq!(r.take(), [says], "{order}, takes moves: {takes_moves}");
    }
}

gpui::actions!(drops, [OpenFolder]);

/// A page with a card, a list's row and a folder, which shows its own page once it springs open.
struct Page {
    list: ListState<u32>,
    opened: bool,
    does: Option<DropAction>,
    log: Log,
    /// What the folder hears while the drag is over it.
    over: Log,
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (log, does, me, over) = (self.log.clone(), self.does, cx.weak_entity(), self.over.clone());
        let copy_key = |m: &KeyModifiers| if cfg!(target_os = "macos") { m.alt } else { m.control };
        let name = if self.opened { "opened" } else { "folder" };
        let folder = div()
            .id(name)
            .w_full()
            .h(px(100.))
            .accepts_drops(["row"])
            .drop_action(move |_| does)
            .on_drag_over(move |e: &DragOver, _, _| {
                over.borrow_mut().push(format!("{name}, copy key {}", copy_key(&e.modifiers)));
            })
            .on_drop(move |e: &Dropped, _, _| {
                log.borrow_mut().push(format!("{name}, copy key {}, {:?}", copy_key(&e.modifiers), e.action));
            })
            .context_menu(|menu, _, _| menu.item("Open", OpenFolder));
        if self.opened {
            return v_flex().size_full().child(div().h(px(100.))).child(folder);
        }
        let rows = list("rows", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
            .selection(Selection::Multiple)
            .drag_rows("row", |row| Some(row.to_string().into()))
            .drag_out_files(|row| Some(PathBuf::from(format!("/tmp/{row}"))))
            .size_full();
        let over = self.over.clone();
        let folder = folder.on_spring_load(move |_: &SpringLoaded, _, cx| {
            over.borrow_mut().push("sprang".into());
            let _ = me.update(cx, |this, cx| {
                this.opened = true;
                cx.notify();
            });
        });
        v_flex()
            .size_full()
            .child(div().id("card").w_full().h(px(40.)).draggable(DragItem::new("row", "card")))
            .child(div().w_full().h(px(60.)).child(rows))
            .child(folder)
    }
}

/// The app's own drag drops with the keys held at the release, though nothing moved since they changed
/// and the folder that opened took away what is dragged. The folder under it hears of the key before that.
fn an_own_drag_has_the_keys_of_its_release(from: f32) {
    let keys = [(true, true), (false, true), (true, false), (false, false)];
    let cases = keys
        .map(|k| (k, None))
        .into_iter()
        .chain([((false, true), Some(DropAction::Move)), ((true, false), Some(DropAction::Copy))]);
    for (springs, ((before, after), does)) in [false, true].into_iter().flat_map(|s| cases.clone().map(move |c| (s, c)))
    {
        let over = Log::default();
        let heard = over.clone();
        let (mut r, _) = open_root(Log::default(), WindowOptions::main("page"), move |cx, log| {
            let mut list = ListState::new(cx);
            list.set_items(0..2, cx);
            Page { list, opened: false, does, log, over: heard }
        });
        let mac = cfg!(target_os = "macos");
        let held = |copy: bool| Modifiers { control: copy && !mac, alt: copy && mac, ..Modifiers::default() };
        let at = |x: f32, y: f32| point(px(x), px(y));
        let button = MouseButton::Left;
        let moved = |position| {
            PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(button), modifiers: held(before) })
        };
        let press = MouseDownEvent {
            button,
            position: at(40., from),
            modifiers: held(before),
            click_count: 1,
            first_mouse: false,
        };
        let to = at(100., 150.);
        r.dispatch(vec![PlatformInput::MouseDown(press), moved(at(52., from)), moved(at(90., 140.)), moved(to)]);
        if springs {
            rest(&mut r.cx, &r.host);
            while !over.borrow().iter().any(|heard| heard == "sprang") {
                frames(&mut r.cx, &r.host, 1);
            }
            // The folder that opened is drawn, and a preset can have it hear of the drag then.
            frames(&mut r.cx, &r.host, 10);
        }
        over.borrow_mut().clear();
        let keys = |copy| {
            let modifiers = held(copy);
            PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, ..Default::default() })
        };
        let onto = if springs { "opened" } else { "folder" };
        r.dispatch(vec![keys(after)]);
        let hears = (before != after).then(|| format!("{onto}, copy key {after}"));
        assert_eq!(over.take(), Vec::from_iter(hears), "held before: {before}");
        r.dispatch(vec![keys(!after), keys(after)]);
        assert_eq!(over.take(), [!after, after].map(|copy| format!("{onto}, copy key {copy}")));
        let up = MouseUpEvent { button, position: to, modifiers: held(after), click_count: 1 };
        r.dispatch(vec![PlatformInput::MouseUp(up)]);
        let by_keys = if after { DropAction::Copy } else { DropAction::Move };
        let action = if mac && after { by_keys } else { does.unwrap_or(by_keys) };
        let says = format!("{onto}, copy key {after}, {:?}", Some(action));
        assert_eq!(r.take(), [says], "held before: {before}, target: {does:?}");
    }
}

/// A tree of folders that drag, beside a target.
struct Rows(Log);

impl Render for Rows {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.0.clone();
        let places = source_list("places")
            .section("Places", [source_item("home", "Home"), source_item("disk", "Disk")])
            .draggable_rows("row");
        h_flex().size_full().child(div().w(px(120.)).h_full().child(places)).child(
            div().id("folder").flex_1().h_full().accepts_drops(["row"]).on_drop(move |_: &Dropped, _, _| {
                log.borrow_mut().push("dropped".into());
            }),
        )
    }
}

fn left(phase: TouchPhase, at: (f32, f32)) -> PlatformInput {
    let (button, position, modifiers) = (MouseButton::Left, point(px(at.0), px(at.1)), Modifiers::none());
    match phase {
        TouchPhase::Started => {
            PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false })
        }
        TouchPhase::Moved => {
            PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(button), modifiers })
        }
        _ => PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }),
    }
}

/// Opens a second window beside the one of `r`, with the same page, and leaves the first active.
fn beside(r: &mut Rig) -> WindowId {
    let log = r.log.clone();
    let mut opened = None;
    r.cx.update(|cx| {
        r.host.update(cx, |app| {
            let options = WindowOptions::main("other").size(size(px(240.), px(200.)));
            let handle = app.open_window(options, |_, cx| {
                cx.new(|cx| Page { list: ListState::new(cx), opened: false, does: None, log, over: Log::default() })
            });
            opened = Some(handle.id());
        })
    });
    frames(&mut r.cx, &r.host, 4);
    let first = r.window;
    activate(r, first);
    opened.expect("window")
}

fn activate(r: &mut Rig, window: WindowId) {
    let handle = r.host.window_handle(window).expect("gpui window");
    r.cx.update(|cx| {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    });
    frames(&mut r.cx, &r.host, 2);
}

/// Ends a drag that started on the card or a row (`from`) in the way `end` names, whether or not the
/// folder it rests on sprang open and took its source away. Neither that end nor the click that follows
/// drops anything, whether the click's press and release come apart or at once.
fn an_own_drag_ends(from: f32, end: &str) {
    let folder = (100., 150.);
    for (springs, at_once) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("{end}, sprang open: {springs}, at once: {at_once}");
        let (mut r, _) = open_root(Log::default(), WindowOptions::main("page"), |cx, log| {
            let mut list = ListState::new(cx);
            list.set_items(0..2, cx);
            Page { list, opened: false, does: None, log, over: Log::default() }
        });
        let dragging = |r: &Rig| r.host.read(|app| app.is_dragging());
        let other = beside(&mut r);
        r.dispatch(vec![
            left(TouchPhase::Started, (40., from)),
            left(TouchPhase::Moved, (52., from)),
            left(TouchPhase::Moved, (90., 140.)),
            left(TouchPhase::Moved, folder),
        ]);
        if springs {
            rest(&mut r.cx, &r.host);
        }
        assert!(dragging(&r), "{case}");
        let outside = (-20., 150.);
        match end {
            "outside" => r.dispatch(vec![left(TouchPhase::Moved, outside), left(TouchPhase::Ended, outside)]),
            "platform" => {
                let handle = r.host.window_handle(r.window).expect("gpui window");
                hand_over(&mut r.cx, &r.host, handle, outside);
                activate(&mut r, other);
                assert!(dragging(&r), "the platform's drag can take the focus: {case}");
                r.dispatch(vec![PlatformInput::FileDrop(FileDropEvent::Ended)]);
            }
            "focus" => activate(&mut r, other),
            "closed" => {
                let window = std::mem::replace(&mut r.window, other);
                r.cx.update(|cx| r.host.update(cx, |app| app.close_window(window)));
                frames(&mut r.cx, &r.host, 3);
            }
            "escape" | "menu" => {
                if end == "menu" {
                    let (button, position, modifiers) =
                        (MouseButton::Right, point(px(100.), px(150.)), Modifiers::none());
                    r.dispatch(vec![
                        PlatformInput::MouseDown(MouseDownEvent {
                            button,
                            position,
                            modifiers,
                            click_count: 1,
                            first_mouse: false,
                        }),
                        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }),
                    ]);
                    assert!(!dragging(&r), "the menu takes the input: {case}");
                }
                let keystroke = Keystroke::parse("escape").expect("a key");
                let key = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
                r.dispatch(vec![PlatformInput::KeyDown(key)]);
            }
            "move" => r.dispatch(vec![PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(folder.0), px(folder.1)),
                pressed_button: None,
                modifiers: Modifiers::none(),
            })]),
            _ => {}
        }
        assert_eq!(dragging(&r), end == "unseen", "{case}");
        assert!(r.take().is_empty(), "{case}");
        let click = vec![left(TouchPhase::Started, folder), left(TouchPhase::Ended, folder)];
        if at_once {
            let handle = r.host.window_handle(r.window).expect("gpui window");
            undrawn(&mut r.cx, |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    for event in click {
                        window.dispatch_event(event, cx);
                    }
                });
            });
            frames(&mut r.cx, &r.host, 3);
        } else {
            r.dispatch(click);
        }
        assert!(!dragging(&r), "{case}");
        assert!(r.take().is_empty(), "the click dropped it: {case}");
        if !springs {
            let to = [left(TouchPhase::Moved, (90., 140.)), left(TouchPhase::Moved, folder)];
            r.dispatch(vec![left(TouchPhase::Started, (40., 20.)), left(TouchPhase::Moved, (52., 20.))]);
            r.dispatch(to.into());
            r.dispatch(vec![left(TouchPhase::Ended, folder)]);
            assert_eq!(r.take().len(), 1, "the next drag drops: {case}");
        }
    }
}

/// The same for a source list's row, whose release no window saw.
fn a_source_list_row_let_go_unseen_drops_nothing() {
    for moves in [false, true] {
        let (mut r, _) = open_root(Log::default(), WindowOptions::main("rows"), |_, log| Rows(log));
        let home = r.bounds("places", Some("Home"));
        let from = (home.origin.x + 40., home.origin.y + home.size.height / 2.);
        let to = (190., 100.);
        let drag = |r: &mut Rig| {
            r.dispatch(vec![
                left(TouchPhase::Started, from),
                left(TouchPhase::Moved, (from.0 + 20., from.1)),
                left(TouchPhase::Moved, to),
            ]);
            assert!(r.host.read(|app| app.is_dragging()));
        };
        drag(&mut r);
        if moves {
            let position = point(px(to.0), px(to.1));
            r.dispatch(vec![PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::none(),
            })]);
            assert!(!r.host.read(|app| app.is_dragging()));
        }
        let handle = r.host.window_handle(r.window).expect("gpui window");
        undrawn(&mut r.cx, |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                for phase in [TouchPhase::Started, TouchPhase::Ended] {
                    window.dispatch_event(left(phase, to), cx);
                }
            });
        });
        frames(&mut r.cx, &r.host, 3);
        assert!(!r.host.read(|app| app.is_dragging()));
        assert!(r.take().is_empty(), "moves: {moves}");
        drag(&mut r);
        r.dispatch(vec![left(TouchPhase::Ended, to)]);
        assert_eq!(r.take(), ["dropped"]);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        ("gpui_drops::files_land_on_rows_items_and_tabs", files_land_on_rows_items_and_tabs),
        ("gpui_drops::rows_drag_out_with_the_selection", rows_drag_out_with_the_selection),
        ("gpui_drops::rows_carry_files_out_of_the_window", rows_carry_files_out_of_the_window),
        ("gpui_drops::an_element_carries_its_files_out", an_element_carries_its_files_out),
        ("gpui_drops::an_elements_own_drag_ends_with_the_platforms", an_elements_own_drag_ends_with_the_platforms),
        (
            "gpui_drops::an_elements_drag_the_platform_took_over_ends_only_with_it",
            an_elements_drag_the_platform_took_over_ends_only_with_it,
        ),
        ("gpui_drops::drag_over_a_list_marks_the_slot", drag_over_a_list_marks_the_slot),
        ("gpui_drops::a_waiting_drop_keeps_its_target", a_waiting_drop_keeps_its_target),
        ("gpui_drops::a_drop_says_whether_it_copies", a_drop_says_whether_it_copies),
        ("gpui_drops::an_empty_list_takes_files", an_empty_list_takes_files),
        ("gpui_drops::a_resting_drag_scrolls_and_opens", a_resting_drag_scrolls_and_opens),
        (
            "gpui_drops::a_dragged_folder_neither_opens_nor_takes_the_drag",
            a_dragged_folder_neither_opens_nor_takes_the_drag,
        ),
        ("gpui_drops::a_drop_goes_where_the_outline_is", a_drop_goes_where_the_outline_is),
        ("gpui_drops::rows_that_change_under_a_drag_move_its_outline", rows_that_change_under_a_drag_move_its_outline),
        (
            "gpui_drops::a_drop_while_the_list_scrolls_goes_to_the_outlined_folder",
            a_drop_while_the_list_scrolls_goes_to_the_outlined_folder,
        ),
        (
            "gpui_drops::a_drop_on_an_outline_lands_unless_its_folder_changed",
            a_drop_on_an_outline_lands_unless_its_folder_changed,
        ),
        ("gpui_drops::a_drop_goes_to_the_folder_that_was_on_screen", a_drop_goes_to_the_folder_that_was_on_screen),
        (
            "gpui_drops::a_folder_renamed_under_the_pointer_takes_drops_once_drawn",
            a_folder_renamed_under_the_pointer_takes_drops_once_drawn,
        ),
        (
            "gpui_drops::a_drop_never_goes_to_the_neighbour_of_the_folder_on_screen",
            a_drop_never_goes_to_the_neighbour_of_the_folder_on_screen,
        ),
        ("gpui_drops::a_folder_that_fades_out_is_no_target", a_folder_that_fades_out_is_no_target),
        ("gpui_drops::an_invisible_target_lets_drops_through", an_invisible_target_lets_drops_through),
        ("gpui_drops::a_closed_window_keeps_no_targets", a_closed_window_keeps_no_targets),
        (
            "gpui_drops::a_window_closing_beside_a_drag_leaves_its_target",
            a_window_closing_beside_a_drag_leaves_its_target,
        ),
        ("gpui_drops::an_overlay_on_an_invisible_page_is_not_there", an_overlay_on_an_invisible_page_is_not_there),
        ("gpui_drops::a_drop_has_the_keys_of_its_release", a_drop_has_the_keys_of_its_release),
        ("gpui_drops::an_own_drag_of_a_card_has_the_keys_of_its_release", || {
            an_own_drag_has_the_keys_of_its_release(20.)
        }),
        ("gpui_drops::an_own_drag_of_a_row_has_the_keys_of_its_release", || {
            an_own_drag_has_the_keys_of_its_release(60.)
        }),
        ("gpui_drops::an_own_drag_let_go_outside_drops_nothing", || {
            an_own_drag_ends(20., "outside");
            an_own_drag_ends(60., "outside");
        }),
        ("gpui_drops::an_own_drag_whose_window_loses_focus_drops_nothing", || {
            an_own_drag_ends(20., "focus");
            an_own_drag_ends(60., "focus");
        }),
        ("gpui_drops::an_own_drag_whose_window_closes_drops_nothing", || {
            an_own_drag_ends(20., "closed");
            an_own_drag_ends(60., "closed");
        }),
        ("gpui_drops::an_own_drag_that_escape_ends_drops_nothing", || {
            an_own_drag_ends(20., "escape");
            an_own_drag_ends(60., "escape");
            an_own_drag_ends(20., "menu");
        }),
        ("gpui_drops::an_own_drag_whose_pointer_comes_back_let_go_drops_nothing", || {
            an_own_drag_ends(20., "move");
            an_own_drag_ends(60., "move");
        }),
        ("gpui_drops::an_own_drag_let_go_unseen_drops_nothing", || {
            an_own_drag_ends(20., "unseen");
            an_own_drag_ends(60., "unseen");
        }),
        ("gpui_drops::an_own_drag_the_platform_ended_drops_nothing", || an_own_drag_ends(60., "platform")),
        ("gpui_drops::a_source_list_row_let_go_unseen_drops_nothing", a_source_list_row_let_go_unseen_drops_nothing),
        ("gpui_drops::a_drag_scrolls_a_source_list_in_every_look", a_drag_scrolls_a_source_list_in_every_look),
        (
            "gpui_drops::a_rail_without_its_heading_takes_drops_on_every_row",
            a_rail_without_its_heading_takes_drops_on_every_row,
        ),
        ("gpui_drops::a_release_while_a_list_scrolls_keeps_its_folder", || {
            a_release_while_a_view_scrolls_keeps_its_folder("list")
        }),
        ("gpui_drops::a_release_while_a_table_scrolls_keeps_its_folder", || {
            a_release_while_a_view_scrolls_keeps_its_folder("table")
        }),
        ("gpui_drops::a_release_while_a_grid_scrolls_keeps_its_folder", || {
            a_release_while_a_view_scrolls_keeps_its_folder("grid")
        }),
        ("gpui_drops::a_release_while_a_column_scrolls_keeps_its_folder", || {
            a_release_while_a_view_scrolls_keeps_its_folder("column")
        }),
        ("gpui_drops::a_release_while_a_source_list_scrolls_keeps_its_folder", || {
            a_release_while_a_view_scrolls_keeps_its_folder("source list")
        }),
        (
            "gpui_drops::a_release_on_a_folder_about_to_open_drops_on_it",
            a_release_on_a_folder_about_to_open_drops_on_it,
        ),
        (
            "gpui_drops::a_quick_drop_lands_on_the_folder_under_the_pointer",
            a_quick_drop_lands_on_the_folder_under_the_pointer,
        ),
        ("gpui_drops::a_quick_drop_on_what_moves_needs_the_outline", a_quick_drop_on_what_moves_needs_the_outline),
        ("gpui_drops::a_sidebar_shut_under_a_drag_takes_no_drop", a_sidebar_shut_under_a_drag_takes_no_drop),
        ("gpui_drops::a_sidebar_shut_by_a_drop_takes_no_other", a_sidebar_shut_by_a_drop_takes_no_other),
        ("gpui_drops::an_automated_drag_lands_on_the_row_it_ends_on", an_automated_drag_lands_on_the_row_it_ends_on),
        (
            "gpui_drops::files_without_names_are_outlined_and_the_missing_counted",
            files_without_names_are_outlined_and_the_missing_counted,
        ),
        (
            "gpui_drops::a_drop_between_the_cells_of_a_moving_grid_goes_nowhere",
            a_drop_between_the_cells_of_a_moving_grid_goes_nowhere,
        ),
        ("gpui_drops::a_drop_on_an_overlay_stays_in_it", a_drop_on_an_overlay_stays_in_it),
        ("gpui_drops::a_drop_misses_what_is_scrolled_out_of_view", a_drop_misses_what_is_scrolled_out_of_view),
        ("gpui_drops::a_drop_goes_to_the_topmost_of_two", a_drop_goes_to_the_topmost_of_two),
        ("gpui_drops::a_drop_on_a_toast_misses_the_row_under_it", a_drop_on_a_toast_misses_the_row_under_it),
        ("gpui_drops::a_drag_over_a_cover_scrolls_nothing_under_it", a_drag_over_a_cover_scrolls_nothing_under_it),
        ("gpui_drops::a_zone_takes_drops_on_the_sidebar_in_it", a_zone_takes_drops_on_the_sidebar_in_it),
        ("gpui_drops::a_tile_lifts_again_where_it_was_dropped", a_tile_lifts_again_where_it_was_dropped),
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
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let mut failed = 0;
    for (name, test) in &tests {
        if !filters.is_empty() && !filters.iter().any(|f| name.contains(f.as_str())) {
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
