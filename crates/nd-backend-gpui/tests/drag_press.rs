//! Tier 2: a drag of the app's own drops only on the release of the press it began with, whatever
//! comes between the two. Each case drags an element, a list's row and a source list's row, and
//! `nothing_drops_outside_the_rule` plays random input against a model of the rule. A failing
//! sequence is printed with its seed: `ND_DRAG_SEED=<seed>` plays that one alone, and
//! `ND_DRAG_SEEDS=<count>` plays more of them.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::GpuiHost;
use nd_components::{SubtreeOverrides, source_item, source_list};
use nd_gpui::gpui::{
    self, AnyWindowHandle, AppContext as _, ExternalPaths, FileDropEvent, HeadlessAppContext, KeyDownEvent, Keystroke,
    Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    TouchEvent, TouchId, TouchPhase, point,
};
use nd_ui::prelude::*;
use nd_ui::{DragEnded, DragEvent, DragItem, DragOutcome, DragOver, Dropped, GesturePhase, KeyModifiers, WindowId};
use nd_virtual::{ListState, RowDropped, Selection, list};

gpui::actions!(drops, [OpenFolder]);

type Log = Rc<RefCell<Vec<String>>>;
type At = (f32, f32);

/// A source list beside a card, two rows, and a folder and a shelf of rows that take all of them. The
/// card and the rows have files to carry out of the window.
struct Page {
    list: ListState<u32>,
    shelf: ListState<u32>,
    drops: Log,
    ends: Rc<RefCell<Vec<DragOutcome>>>,
    /// What the card hears of the gesture.
    phases: Rc<RefCell<Vec<GesturePhase>>>,
    /// The keys the folder hears of.
    keys: Rc<RefCell<Vec<KeyModifiers>>>,
    /// Only the folder is left.
    opened: Rc<Cell<bool>>,
    /// Where the folder leads.
    leads: Option<&'static str>,
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (drops, ends, phases) = (self.drops.clone(), self.ends.clone(), self.phases.clone());
        let (keys, shelved) = (self.keys.clone(), self.drops.clone());
        let places = source_list("places").section("Places", [source_item("home", "Home")]).draggable_rows("row");
        let card = div()
            .id("card")
            .w_full()
            .h(px(40.))
            .draggable(DragItem::new("row", "card"))
            .drag_out_files(["/tmp/card"])
            .on_drag(move |e: &DragEvent, _, _| phases.borrow_mut().push(e.phase))
            .on_drag_end(move |e: &DragEnded, _, _| ends.borrow_mut().push(e.outcome));
        let rows = list("rows", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("Row {row}")))
            .selection(Selection::Multiple)
            .drag_rows("row", |row| Some(row.to_string().into()))
            .drag_out_files(|row| Some(PathBuf::from(format!("/tmp/{row}"))))
            .size_full();
        let folder = div()
            .id("folder")
            .w_full()
            .h(px(100.))
            .accepts_drops(["row", DragItem::FILES])
            .on_drag_over(move |e: &DragOver, _, _| keys.borrow_mut().push(e.modifiers))
            .on_drop(move |e: &Dropped, _, _| drops.borrow_mut().push(e.item.ids.join(" ")))
            .context_menu(|menu, _, _| menu.item("Open", OpenFolder));
        let folder = match self.leads {
            Some(to) => folder.drop_destination(to),
            None => folder,
        };
        let shelf = list("shelf", &self.shelf, |row: u32, _, _| div().h(px(24.)).child(format!("Shelf {row}")))
            .accepts_drops(["row", DragItem::FILES])
            .drop_on(|_| true)
            .on_drop(move |e: &RowDropped<u32>, _, _| {
                shelved.borrow_mut().push(on_row(&e.item.ids.join(" "), e.key));
            })
            .size_full();
        if self.opened.get() {
            return h_flex().size_full().child(div().w(px(120.))).child(v_flex().flex_1().pt(px(100.)).child(folder));
        }
        let side = v_flex().flex_1().h_full().child(card).child(div().w_full().h(px(60.)).child(rows)).child(folder);
        let side = side.child(div().w_full().h(px(100.)).child(shelf));
        h_flex().size_full().child(div().w(px(120.)).h_full().child(places)).child(side)
    }
}

/// What is logged of a drop on a row of the shelf.
fn on_row(item: &str, row: Option<u32>) -> String {
    row.map_or_else(|| format!("{item} between"), |row| format!("{item} on {row}"))
}

/// The middle of a row of the shelf.
fn shelf(row: u32) -> At {
    (200., 212. + 24. * row as f32)
}

const FOLDER: At = (200., 150.);
const SHELF: u32 = 4;
const OUTSIDE: At = (-20., 150.);
/// A file of another app.
const OTHER: &str = "/tmp/other";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Card,
    Row,
    Place,
}

const SOURCES: [Source; 3] = [Source::Card, Source::Row, Source::Place];

impl Source {
    fn item(self) -> &'static str {
        match self {
            Source::Card => "card",
            Source::Row => "0",
            Source::Place => "home",
        }
    }

    fn has_files(self) -> bool {
        self != Source::Place
    }
}

/// Two windows with the same page. The first is active.
struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    windows: [WindowId; 2],
    handles: [AnyWindowHandle; 2],
    place: At,
    drops: Log,
    ends: Rc<RefCell<Vec<DragOutcome>>>,
    /// What the card hears of the gesture.
    phases: Rc<RefCell<Vec<GesturePhase>>>,
    /// The keys the folder hears of.
    keys: Rc<RefCell<Vec<KeyModifiers>>>,
    opened: Rc<Cell<bool>>,
    /// The page of the first window.
    page: Entity<Page>,
}

fn open() -> Rig {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    let mut cx =
        HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer);
    let (drops, ends) = (Log::default(), Rc::new(RefCell::new(Vec::new())));
    let (opened, phases) = (Rc::new(Cell::new(false)), Rc::new(RefCell::new(Vec::new())));
    let keys = Rc::new(RefCell::new(Vec::new()));
    let (mut windows, mut pages) = (Vec::new(), Vec::new());
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            for name in ["first", "second"] {
                let options = WindowOptions::main(name).size(size(px(300.), px(300.)));
                let (drops, ends) = (drops.clone(), ends.clone());
                let (opened, phases, keys) = (opened.clone(), phases.clone(), keys.clone());
                let pages = &mut pages;
                let window = app.open_window(options, |_, cx| {
                    let page = cx.new(|cx| {
                        let mut list = ListState::new(cx);
                        list.set_items(0..2, cx);
                        let mut shelf = ListState::new(cx);
                        shelf.set_items(0..SHELF, cx);
                        Page { list, shelf, drops, ends, opened, phases, keys, leads: None }
                    });
                    pages.push(page.clone());
                    page
                });
                windows.push(window.id());
            }
        })
    });
    // What a view's menus come from.
    let chrome = nd_components::Chrome(nd_backend_gpui::GpuiChrome::new(host.backend().clone()));
    cx.update(|cx| host.update(cx, |app| app.set_global(chrome)));
    let windows = [windows[0], windows[1]];
    let mut r = Rig {
        handles: [host_handle(&mut cx, &host, windows[0]), host_handle(&mut cx, &host, windows[1])],
        cx,
        host,
        windows,
        place: (0., 0.),
        drops,
        ends,
        opened,
        phases,
        keys,
        page: pages.remove(0),
    };
    r.settle();
    let home = r.host.read(|app| {
        let tree = app.semantic_window(r.windows[0]).expect("window");
        tree.root.iter().find(|n| n.name == "Home").and_then(|n| n.bounds).expect("laid out")
    });
    r.place = (home.origin.x + 20., home.origin.y + home.size.height / 2.);
    r.activate(1);
    r.activate(0);
    r
}

fn host_handle(cx: &mut HeadlessAppContext, host: &GpuiHost, window: WindowId) -> AnyWindowHandle {
    for _ in 0..6 {
        frame(cx, host);
    }
    host.window_handle(window).expect("gpui window")
}

fn frame(cx: &mut HeadlessAppContext, host: &GpuiHost) {
    cx.run_until_parked();
    cx.update(|cx| {
        host.pump(cx);
        host.draw(cx);
    });
}

impl Rig {
    fn settle(&mut self) {
        for _ in 0..2 {
            frame(&mut self.cx, &self.host);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn at(&self, source: Source) -> At {
        match source {
            Source::Card => (160., 20.),
            Source::Row => (160., 52.),
            Source::Place => self.place,
        }
    }

    /// Plays `events` in one GPUI update, as events that arrive before the app gets to run. `takes`
    /// is what the platform answers when one of them asks it to take the drag.
    fn at_once(&mut self, events: Vec<(usize, PlatformInput)>, takes: bool) {
        let handles = self.handles;
        // Inside an entity, GPUI does not draw between two events.
        self.cx.update(|cx| {
            cx.new(|_| ()).update(cx, |_, cx| {
                for (window, event) in events {
                    dispatch(cx, handles[window], event, takes);
                }
            })
        });
        self.settle();
    }

    fn each(&mut self, window: usize, events: Vec<PlatformInput>, takes: bool) {
        for event in events {
            self.at_once(vec![(window, event)], takes);
        }
    }

    fn activate(&mut self, window: usize) {
        let handle = self.handles[window];
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        self.settle();
    }

    fn dragging(&self) -> bool {
        self.host.read(|app| app.is_dragging())
    }

    fn menu_open(&self, window: usize) -> bool {
        self.host.backend().menu_open(self.windows[window])
    }

    fn drops(&self) -> Vec<String> {
        self.drops.take()
    }

    /// Drags `source` over the folder and holds it there.
    fn drag(&mut self, source: Source) {
        // A click on the edge of a menu leaves it open in some looks.
        if self.menu_open(0) {
            self.each(0, vec![escape()], false);
        }
        self.each(0, carried(self.at(source), FOLDER), false);
        assert!(self.dragging(), "{source:?}");
    }

    /// Nothing is left over: the next drag of `source` drops, once.
    fn drags_again(&mut self, source: Source, case: &str) {
        assert_eq!(self.drops(), Vec::<String>::new(), "{case}");
        self.drag(source);
        self.each(0, vec![up(FOLDER)], false);
        assert_eq!(self.drops(), [source.item()], "the next drag: {case}");
        assert!(!self.dragging(), "{case}");
    }
}

/// The platform takes a drag by GPUI no longer carrying it, which the test platform never does itself.
/// Returns whether it took one.
fn dispatch(cx: &mut gpui::App, handle: AnyWindowHandle, event: PlatformInput, takes: bool) -> bool {
    let leaves = matches!(&event, PlatformInput::MouseMove(e) if e.position.x < px(0.));
    handle
        .update(cx, |_, window, cx| {
            window.dispatch_event(event, cx);
            leaves && takes && !cx.has_platform_drag() && cx.stop_active_drag(window)
        })
        .unwrap_or(false)
}

fn position(at: At) -> gpui::Point<gpui::Pixels> {
    point(px(at.0), px(at.1))
}

fn press(button: MouseButton, at: At) -> PlatformInput {
    let modifiers = Modifiers::none();
    PlatformInput::MouseDown(MouseDownEvent {
        button,
        position: position(at),
        modifiers,
        click_count: 1,
        first_mouse: false,
    })
}

fn release(button: MouseButton, at: At) -> PlatformInput {
    let modifiers = Modifiers::none();
    PlatformInput::MouseUp(MouseUpEvent { button, position: position(at), modifiers, click_count: 1 })
}

fn down(at: At) -> PlatformInput {
    press(MouseButton::Left, at)
}

fn up(at: At) -> PlatformInput {
    release(MouseButton::Left, at)
}

fn moved(at: At, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent { position: position(at), pressed_button, modifiers: Modifiers::none() })
}

fn held(at: At) -> PlatformInput {
    moved(at, Some(MouseButton::Left))
}

/// A press at `from` and the moves to `to`. GPUI keeps the move that starts a drag of files to itself.
fn carried(from: At, to: At) -> Vec<PlatformInput> {
    vec![down(from), held((from.0 + 12., from.1)), held((from.0 + 14., from.1)), held((190., 140.)), held(to)]
}

fn tap(at: At) -> [PlatformInput; 2] {
    [TouchPhase::Started, TouchPhase::Ended].map(|phase| {
        PlatformInput::Touch(TouchEvent {
            phase,
            id: TouchId(1),
            position: position(at),
            predicted_position: None,
            force: None,
        })
    })
}

fn escape() -> PlatformInput {
    let keystroke = Keystroke::parse("escape").expect("a key");
    PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held: false, prefer_character_input: false })
}

fn platform_done() -> PlatformInput {
    PlatformInput::FileDrop(FileDropEvent::Ended)
}

/// Files from another app that come in over the folder and leave.
fn files_pass() -> [PlatformInput; 3] {
    let paths = ExternalPaths([PathBuf::from("/tmp/other")].into_iter().collect());
    [
        FileDropEvent::Entered { position: position((190., 140.)), paths },
        FileDropEvent::Pending { position: position(FOLDER) },
        FileDropEvent::Exited,
    ]
    .map(PlatformInput::FileDrop)
}

/// Files of another app over the window at `at`, for the first time.
fn files_at(at: At) -> [PlatformInput; 2] {
    let paths = ExternalPaths([PathBuf::from(OTHER)].into_iter().collect());
    let entered = FileDropEvent::Entered { position: position((190., 140.)), paths };
    [entered, FileDropEvent::Pending { position: position(at) }].map(PlatformInput::FileDrop)
}

/// The platform drops what it drags.
fn delivered(at: At) -> PlatformInput {
    PlatformInput::FileDrop(FileDropEvent::Submit { position: position(at) })
}

/// What a drag of the platform's over the folder has to do with nothing of. `on` is what drags.
fn beside(on: At) -> [(&'static str, Vec<PlatformInput>); 6] {
    let [middle, right] = [MouseButton::Middle, MouseButton::Navigate(gpui::NavigationDirection::Back)];
    [
        ("a tap", tap(FOLDER).into()),
        ("a tap elsewhere", tap(on).into()),
        ("a click", vec![down(FOLDER), up(FOLDER)]),
        ("a release alone", vec![up(FOLDER)]),
        ("the middle button", vec![press(middle, FOLDER), release(middle, FOLDER)]),
        ("another release", vec![release(right, FOLDER)]),
    ]
}

fn all(events: Vec<PlatformInput>) -> Vec<(usize, PlatformInput)> {
    events.into_iter().map(|event| (0, event)).collect()
}

/// A menu that opens over a held drag ends it. The click that shuts the menu is a press of its own.
fn a_click_in_a_menu_never_drops_the_old_drag() {
    for (source, touch) in SOURCES.into_iter().flat_map(|s| [(s, false), (s, true)]) {
        let case = format!("{source:?}, touch: {touch}");
        let mut r = open();
        r.drag(source);
        r.each(0, vec![press(MouseButton::Right, FOLDER), release(MouseButton::Right, FOLDER)], false);
        assert!(r.menu_open(0));
        assert!(!r.dragging(), "{case}");
        r.at_once(all(if touch { tap(FOLDER).into() } else { vec![down(FOLDER), up(FOLDER)] }), false);
        assert!(!r.dragging(), "{case}");
        r.drags_again(source, &case);

        // The menu, the click in it and a move at once.
        r.drag(source);
        let open = [press(MouseButton::Right, FOLDER), release(MouseButton::Right, FOLDER)];
        let click = [down(FOLDER), held((202., 150.)), held((215., 150.)), up((215., 150.))];
        r.at_once(all(open.into_iter().chain(click).collect()), false);
        assert!(!r.dragging(), "{case}");
        r.each(0, vec![escape()], false);
        r.drags_again(source, &case);
    }
}

/// A press that never moved far enough to drag, and whose release no window saw, says nothing of the
/// click after it, even with a finger that slips a little.
fn a_click_elsewhere_never_drags_what_was_pressed_before() {
    for source in SOURCES {
        for lost in ["focus", "unseen", "menu"] {
            let case = format!("{source:?}, {lost}");
            let mut r = open();
            r.each(0, vec![down(r.at(source))], false);
            match lost {
                "focus" => {
                    r.activate(1);
                    r.activate(0);
                }
                "menu" => {
                    r.each(0, vec![press(MouseButton::Right, FOLDER), release(MouseButton::Right, FOLDER)], false);
                }
                _ => {}
            }
            r.each(0, vec![down(FOLDER), held((201., 150.)), held((215., 150.)), up((215., 150.))], false);
            assert!(!r.dragging(), "{case}");
            r.drags_again(source, &case);
        }
    }
}

/// The app keeps a drag that the platform refuses to take: it still drops, and still ends as any.
fn a_drag_the_platform_refuses_stays_the_apps() {
    for source in [Source::Card, Source::Row] {
        for end in ["drop", "focus", "move", "escape", "press"] {
            let case = format!("{source:?}, {end}");
            let mut r = open();
            r.each(0, carried(r.at(source), OUTSIDE), false);
            assert!(r.dragging(), "{case}");
            r.each(0, vec![platform_done()], false);
            assert!(r.dragging(), "the platform has nothing to end: {case}");
            match end {
                "drop" => {
                    r.each(0, vec![held(FOLDER), up(FOLDER)], false);
                    assert_eq!(r.drops(), [source.item()]);
                }
                "focus" => r.activate(1),
                "move" => r.each(0, vec![moved(OUTSIDE, None)], false),
                "escape" => r.each(0, vec![escape()], false),
                _ => r.each(0, vec![down(FOLDER), up(FOLDER)], false),
            }
            assert!(!r.dragging(), "{case}");
            r.activate(0);
            r.each(0, vec![up(FOLDER)], false);
            r.drags_again(source, &case);
        }
    }
}

/// Only the platform ends a drag it took, whatever the window sees of the pointer and the keys.
fn a_drag_the_platform_has_ends_only_with_it() {
    for source in [Source::Card, Source::Row] {
        for at_once in [false, true] {
            let case = format!("{source:?}, at once: {at_once}");
            let mut r = open();
            let play = |r: &mut Rig, events: Vec<PlatformInput>| {
                if at_once { r.at_once(all(events), true) } else { r.each(0, events, true) }
            };
            let out = carried(r.at(source), OUTSIDE);
            play(&mut r, out.clone());
            r.activate(1);
            assert!(r.dragging(), "focus: {case}");
            r.activate(0);
            for (what, events) in [
                ("a move", vec![moved(FOLDER, None)]),
                ("Escape", vec![escape()]),
                ("a click", vec![down(FOLDER), held((201., 150.)), up((201., 150.))]),
                ("a touch", tap(FOLDER).into()),
            ] {
                play(&mut r, events);
                assert!(r.dragging(), "{what}: {case}");
            }
            // The platform is not asked again about another drag from there.
            r.each(0, out.clone(), false);
            r.each(0, vec![moved(FOLDER, None), up(FOLDER)], false);
            assert!(r.dragging(), "the same again: {case}");
            r.ends.take();
            play(&mut r, vec![platform_done()]);
            assert!(!r.dragging(), "{case}");
            if source == Source::Card {
                assert_eq!(r.ends.take().len(), 1, "{case}");
            }
            r.drags_again(source, &case);

            // It comes back, and is let go in its window.
            play(&mut r, out);
            play(&mut r, vec![held((190., 140.)), held(FOLDER)]);
            for (what, events) in beside(r.at(source)) {
                play(&mut r, events);
                assert!(r.drops().is_empty() && r.dragging(), "{what}: {case}");
            }
            play(&mut r, vec![delivered(FOLDER), platform_done()]);
            assert_eq!(r.drops(), [source.item()], "{case}");
            assert!(!r.dragging(), "{case}");
            r.drags_again(source, &case);
        }
    }
}

/// A press made while the platform has a drag starts none of its own, and no row follows the pointer.
fn a_press_beside_a_drag_the_platform_has_drags_no_rows() {
    for source in [Source::Row, Source::Place] {
        let mut r = open();
        r.each(0, carried(r.at(Source::Card), OUTSIDE), true);
        r.each(0, carried(r.at(source), FOLDER), true);
        assert!(!r.host.backend().carries_rows(), "{source:?}");
        r.each(0, vec![up(FOLDER), platform_done()], false);
        assert!(!r.dragging(), "{source:?}");
        r.drags_again(source, "after the platform's drag");

        // The release of that press goes unseen.
        r.each(0, carried(r.at(Source::Card), OUTSIDE), true);
        r.each(0, vec![down(r.at(source)), platform_done()], false);
        r.drags_again(source, "after a press that was never let go");
    }
}

/// An element that also listens for the gesture hears that it is over, when no release comes.
fn a_gesture_is_cancelled_with_its_press() {
    for end in ["focus", "platform"] {
        let mut r = open();
        r.each(0, carried(r.at(Source::Card), OUTSIDE), end == "platform");
        r.phases.take();
        if end == "focus" {
            r.activate(1)
        } else {
            r.each(0, vec![platform_done()], false)
        }
        assert_eq!(r.phases.take(), [GesturePhase::Cancelled], "{end}");
    }
}

/// The keys of a drag that the platform has are the ones the platform tells.
fn a_drag_the_platform_has_goes_by_its_keys() {
    let keys = |control| {
        let modifiers = Modifiers { control, ..Modifiers::default() };
        PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, ..Default::default() })
    };
    for taken in [false, true] {
        let mut r = open();
        r.each(0, carried(r.at(Source::Card), OUTSIDE), taken);
        r.each(0, vec![held((190., 140.)), held(FOLDER)], false);
        r.keys.take();
        r.each(0, vec![keys(true), keys(false)], false);
        assert_eq!(r.keys.take().is_empty(), taken);
    }
}

/// The window a drag went to the platform from closes, and no end comes. The next press is one again.
fn a_window_that_closes_takes_the_platforms_drag_with_it() {
    for source in [Source::Card, Source::Row] {
        let mut r = open();
        r.each(0, carried(r.at(source), OUTSIDE), true);
        assert!(r.dragging());
        let window = r.windows[0];
        r.cx.update(|cx| r.host.update(cx, |app| app.close_window(window)));
        r.settle();
        assert!(!r.dragging());
        r.each(1, carried(r.at(source), FOLDER), false);
        r.each(1, vec![up(FOLDER)], false);
        assert_eq!(r.drops(), [source.item()]);
    }
}

/// A release that another window hears drops nothing and leaves no drag behind.
fn a_release_in_another_window_ends_the_drag() {
    for source in SOURCES {
        for at_once in [false, true] {
            let case = format!("{source:?}, at once: {at_once}");
            let mut r = open();
            if at_once {
                let events = carried(r.at(source), FOLDER).into_iter().map(|e| (0, e)).chain([(1, up(FOLDER))]);
                r.at_once(events.collect(), false);
            } else {
                r.drag(source);
                r.each(1, vec![up(FOLDER)], false);
            }
            assert!(!r.dragging(), "{case}");
            r.drags_again(source, &case);
        }
    }
}

/// So does one whose source has gone, which the window carries on.
fn a_release_in_another_window_drops_nothing_of_a_source_that_has_gone() {
    for source in SOURCES {
        for window in [0, 1] {
            let mut r = open();
            r.drag(source);
            r.opened.set(true);
            let windows = r.windows;
            r.cx.update(|cx| r.host.update(cx, |app| windows.map(|w| app.refresh_window(w))));
            r.settle();
            assert!(r.dragging(), "{source:?}");
            r.each(window, vec![up(FOLDER)], false);
            let drops = if window == 0 { vec![source.item()] } else { Vec::new() };
            assert_eq!(r.drops(), drops, "{source:?}");
            assert!(!r.dragging(), "{source:?}");
        }
    }
}

/// Escape before a press has moved far enough ends that press: nothing drags from it any more.
fn a_press_that_escape_ended_drags_nothing() {
    for source in SOURCES {
        let mut r = open();
        r.each(0, vec![down(r.at(source)), escape()], false);
        r.each(0, carried(r.at(source), FOLDER).split_off(1), false);
        assert!(!r.dragging(), "{source:?}");
        r.each(0, vec![up(FOLDER)], false);
        r.drags_again(source, "Escape");
    }
}

/// A drag that begins and is given up before the app hears of either, with the click that follows it.
fn a_drag_and_the_next_click_at_once_drop_nothing() {
    for source in SOURCES {
        for end in ["press", "escape", "move"] {
            let case = format!("{source:?}, {end}");
            let mut r = open();
            let end = match end {
                "press" => vec![],
                "escape" => vec![escape(), up(FOLDER)],
                _ => vec![moved(FOLDER, None)],
            };
            let click = [down(FOLDER), held((201., 150.)), up((201., 150.))];
            let events = carried(r.at(source), FOLDER).into_iter().chain(end).chain(click);
            r.at_once(all(events.collect()), false);
            assert!(!r.dragging(), "{case}");
            r.drags_again(source, &case);

            // A drop before the click, or before Escape, still counts.
            r.drag(source);
            r.at_once(all(vec![up(FOLDER), escape()]), false);
            assert_eq!(r.drops(), [source.item()], "Escape: {case}");
            let events = carried(r.at(source), FOLDER).into_iter().chain([up(FOLDER), down(FOLDER), up(FOLDER)]);
            r.at_once(all(events.collect()), false);
            assert_eq!(r.drops(), [source.item()], "{case}");
            assert!(!r.dragging(), "{case}");
        }
        // So does one before files come in from outside.
        let mut r = open();
        r.drag(source);
        r.at_once(all([up(FOLDER)].into_iter().chain(files_pass()).collect()), false);
        assert_eq!(r.drops(), [source.item()], "{source:?}, then files");
        assert!(!r.dragging(), "{source:?}, then files");
        // And a drag that begins once they left.
        r.at_once(all(files_pass().into_iter().chain(carried(r.at(source), FOLDER)).collect()), false);
        r.each(0, vec![up(FOLDER)], false);
        assert_eq!(r.drops(), [source.item()], "files, then {source:?}");
        // And files that drop right before Escape, or before a drag of the app's own.
        let files: Vec<_> = files_at(FOLDER).into_iter().chain([delivered(FOLDER)]).collect();
        r.at_once(all([files.clone(), vec![escape()]].concat()), false);
        assert_eq!(r.drops(), [OTHER], "then Escape");
        r.at_once(all([files, carried(r.at(source), FOLDER), vec![up(FOLDER)]].concat()), false);
        assert_eq!(r.drops(), [OTHER, source.item()], "files that drop, then {source:?}");
    }
}

/// Each drop goes to where its own button went up, whatever the app hears of in the same update.
fn drops_at_once_land_each_on_their_own_row() {
    for (source, held) in SOURCES.into_iter().flat_map(|s| [(s, false), (s, true)]) {
        for (to, then) in [(1, 3), (3, 0)] {
            let mut r = open();
            let next = SOURCES[(source as usize + 1) % 3];
            let click = [down(shelf(then)), up(shelf(then))];
            let away = [down(FOLDER), up(FOLDER)];
            let again = [carried(r.at(next), shelf(then)), vec![up(shelf(then))]].concat();
            let files = files_at(shelf(then)).into_iter().chain([delivered(shelf(then))]).collect();
            let own = on_row(source.item(), Some(to));
            let other = |item| vec![own.clone(), on_row(item, Some(then))];
            for (what, events, drops) in [
                ("a click", click.to_vec(), vec![own.clone()]),
                ("a tap", tap(shelf(then)).into(), vec![own.clone()]),
                ("a click on the folder", away.to_vec(), vec![own.clone()]),
                ("clicks", [click.to_vec(), away.to_vec(), click.to_vec()].concat(), vec![own.clone()]),
                ("a drag", again.clone(), other(next.item())),
                ("a click and a drag", [click.to_vec(), again].concat(), other(next.item())),
                ("files", files, other(OTHER)),
            ] {
                let case = format!("{source:?} on row {to}, then {what} on row {then}, held before: {held}");
                let mut batch = carried(r.at(source), shelf(to));
                if held {
                    r.each(0, std::mem::take(&mut batch), false);
                }
                batch.push(up(shelf(to)));
                r.at_once(all([batch, events].concat()), false);
                assert_eq!(r.drops(), drops, "{case}");
                assert!(!r.dragging(), "{case}");
            }
        }
    }
}

/// A drop is on the folder that was marked as it was let go. One that leads elsewhere by the time the app
/// hears of it gets nothing, also when the platform drops what it had.
fn a_drop_is_on_the_folder_that_was_marked() {
    for (platforms, changes) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut r = open();
        let (page, handle, host) = (r.page.clone(), r.handles[0], r.host.clone());
        let lead = |cx: &mut gpui::App, to: &'static str| {
            host.update(cx, |app| {
                page.update(app, |page, cx| {
                    page.leads = Some(to);
                    cx.notify();
                })
            });
        };
        r.cx.update(|cx| lead(cx, "/here"));
        r.settle();
        r.each(0, carried(r.at(Source::Card), if platforms { OUTSIDE } else { FOLDER }), platforms);
        if platforms {
            r.each(0, vec![held((190., 140.)), held(FOLDER)], false);
        }
        assert!(r.dragging());
        r.cx.update(|cx| {
            cx.new(|_| ()).update(cx, |_, cx| {
                if changes {
                    lead(cx, "/there");
                }
                dispatch(cx, handle, if platforms { delivered(FOLDER) } else { up(FOLDER) }, false);
            })
        });
        r.settle();
        let drops: &[&str] = if changes { &[] } else { &["card"] };
        assert_eq!(r.drops(), drops, "the platform's: {platforms}, changes: {changes}");
    }
}

/// nd's frames wait for the app to hear of a release, and no longer.
fn a_click_holds_no_frame_up() {
    let mut r = open();
    r.each(0, vec![down(FOLDER), up(FOLDER)], false);
    assert!(!r.host.backend().waits_for_release());
}

/// A platform that names the last button that went down still has the first one held.
fn a_second_button_leaves_a_held_drag_alone() {
    for source in SOURCES {
        let mut r = open();
        r.drag(source);
        let middle = MouseButton::Middle;
        r.each(0, vec![press(middle, FOLDER), moved((201., 150.), Some(middle))], false);
        assert!(r.dragging(), "{source:?}");
        r.each(0, vec![up(FOLDER)], false);
        assert_eq!(r.drops(), [source.item()]);
        r.each(0, vec![release(middle, FOLDER)], false);
        // Only while it is down.
        r.drag(source);
        r.each(0, vec![moved((201., 150.), Some(middle))], false);
        assert!(!r.dragging(), "{source:?}");
        r.drags_again(source, "after a second button");
    }
}

/// The rows stop being drawn under the pointer as soon as their drag ends, before the pointer moves.
fn rows_are_let_go_of_as_their_drag_ends() {
    let mut r = open();
    r.drag(Source::Row);
    assert!(r.host.backend().carries_rows());
    r.each(0, vec![escape()], false);
    assert!(!r.host.backend().carries_rows(), "Escape");
    r.each(0, vec![up(FOLDER)], false);
    r.drag(Source::Row);
    r.cx.update(|cx| r.host.update(cx, |app| app.cancel_drag()));
    r.settle();
    assert!(!r.host.backend().carries_rows(), "the app ended it");
    r.each(0, vec![up(FOLDER)], false);
    r.drags_again(Source::Row, "the app ended it");
    r.drag(Source::Row);
    r.activate(1);
    assert!(!r.host.backend().carries_rows(), "focus");
}

/// GPUI starts a drag of what was pressed before, when it never saw that release. Its files go nowhere.
fn files_of_an_old_press_stay_in_the_window() {
    for source in [Source::Card, Source::Row] {
        for on in [FOLDER, open().at(Source::Place)] {
            let mut r = open();
            let queue = r.host.read(|app| app.events().clone());
            r.each(0, vec![down(r.at(source))], false);
            r.activate(1);
            r.activate(0);
            r.each(0, vec![down(on), held((on.0 + 12., on.1)), held((190., 140.))], false);
            let handle = r.handles[0];
            // The answer comes at the end of the update.
            let offered = r.cx.update(|cx| {
                cx.new(|_| ()).update(cx, |_, cx| {
                    dispatch(cx, handle, held(OUTSIDE), true);
                    queue.press_offered()
                })
            });
            assert!(!offered, "{source:?}, then {on:?}");
            r.settle();
            r.each(0, vec![up(OUTSIDE)], false);
            r.drags_again(source, "an old press");
        }
        // The release of a drag that goes on in GPUI alone was lost. The next one still leaves the window.
        let next = if source == Source::Card { Source::Row } else { Source::Card };
        let mut r = open();
        r.drag(source);
        r.activate(1);
        r.activate(0);
        r.each(0, carried(r.at(next), OUTSIDE), true);
        r.each(0, vec![escape()], false);
        assert!(r.dragging(), "the platform has it: {next:?}");
        r.each(0, vec![platform_done()], false);
        r.drags_again(next, "a second drag out");
    }
}

/// Files of another app that come in while a press is taken for held: its button is theirs.
fn files_from_outside_end_a_press_that_was_never_let_go() {
    for source in SOURCES {
        let mut r = open();
        r.each(0, vec![down(r.at(source))], false);
        r.each(0, files_at(FOLDER).into(), false);
        assert!(r.phases.take().is_empty() && r.ends.take().is_empty(), "nothing of the app's drags: {source:?}");
        assert!(!r.host.backend().carries_rows(), "{source:?}");
        r.each(0, vec![delivered(FOLDER)], false);
        assert_eq!(r.drops(), [OTHER], "{source:?}");
        assert!(!r.dragging(), "{source:?}");
        r.drags_again(source, "files from outside");
    }
}

/// Files of another app drop once, when the platform says so, and only then. Nothing else drags
/// meanwhile, not even from a finger that is down when they drop.
fn files_from_outside_drop_only_when_the_platform_drops_them() {
    for (source, at_once) in SOURCES.into_iter().flat_map(|s| [(s, false), (s, true)]) {
        for window in [0, 1] {
            let case = format!("{source:?}, at once: {at_once}, window {window}");
            let mut r = open();
            let play = |r: &mut Rig, events: Vec<PlatformInput>| {
                if at_once {
                    r.at_once(events.into_iter().map(|e| (window, e)).collect(), false);
                } else {
                    r.each(window, events, false);
                }
            };
            play(&mut r, files_at(FOLDER).into());
            for (what, events) in beside(r.at(source)) {
                play(&mut r, events);
                assert!(r.drops().is_empty() && r.dragging(), "{what}: {case}");
            }
            play(&mut r, vec![delivered(FOLDER)]);
            assert_eq!(r.drops(), [OTHER], "{case}");
            assert!(!r.dragging(), "{case}");

            play(&mut r, files_at(FOLDER).into());
            let from = r.at(source);
            play(&mut r, carried(from, FOLDER));
            play(&mut r, vec![delivered(FOLDER)]);
            assert_eq!(r.drops(), [OTHER], "beside a press: {case}");
            play(&mut r, vec![up(FOLDER)]);
            assert!(!r.dragging(), "{case}");
            r.drags_again(source, &case);
        }
    }
}

/// The press that shut a menu, whose release no window saw, takes nothing from files that drop later.
fn files_drop_after_a_menu_was_shut() {
    let mut r = open();
    r.each(0, vec![press(MouseButton::Right, FOLDER), release(MouseButton::Right, FOLDER)], false);
    assert!(r.menu_open(0));
    r.each(0, vec![down(r.at(Source::Card))], false);
    assert!(!r.menu_open(0));
    r.each(0, files_at(FOLDER).into_iter().chain([delivered(FOLDER)]).collect(), false);
    assert_eq!(r.drops(), [OTHER]);
    assert!(!r.dragging());
}

/// They are where the platform has them, whatever a finger or the pointer does in any window.
fn files_from_outside_move_only_with_the_platform() {
    for (over, other) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        for end in [FileDropEvent::Exited, FileDropEvent::Submit { position: position(FOLDER) }] {
            let case = format!("over window {over}, input in {other}, {end:?}");
            let mut r = open();
            r.each(over, files_at(FOLDER).into(), false);
            assert!(!r.keys.take().is_empty(), "{case}");
            let [start, lift] = tap(shelf(1));
            let mut swipe = start.clone();
            if let PlatformInput::Touch(touch) = &mut swipe {
                (touch.phase, touch.position) = (TouchPhase::Moved, position(shelf(3)));
            }
            let moves = [held(shelf(1)), moved(shelf(2), None), start, swipe, lift];
            r.each(other, moves.into(), false);
            assert!(r.keys.take().is_empty(), "the folder heard of it: {case}");
            assert!(r.host.read(|app| app.drag_has_target()), "{case}");
            let drops = if matches!(end, FileDropEvent::Exited) { vec![] } else { vec![OTHER] };
            r.each(over, vec![PlatformInput::FileDrop(end)], false);
            assert_eq!(r.drops(), drops, "{case}");
            assert!(!r.dragging(), "{case}");
            r.drags_again(Source::Card, &case);
        }
    }
}

/// A drag of the app's own that the platform has over another window of the app is files there.
fn a_drag_the_platform_has_over_another_window_drops_when_it_says_so() {
    for source in [Source::Card, Source::Row] {
        let mut r = open();
        r.each(0, carried(r.at(source), OUTSIDE), true);
        r.each(1, files_at(FOLDER).into(), false);
        for (what, events) in beside(r.at(source)) {
            r.each(1, events, false);
            assert!(r.drops().is_empty(), "{what}: {source:?}");
        }
        r.each(1, vec![delivered(FOLDER)], false);
        assert_eq!(r.drops(), [OTHER], "{source:?}");
        // The platform has yet to say that it is over.
        r.each(0, carried(r.at(source), FOLDER), false);
        r.each(0, vec![up(FOLDER), platform_done()], false);
        assert_eq!(r.drops(), Vec::<String>::new(), "{source:?}");
        assert!(!r.dragging(), "{source:?}");
        r.drags_again(source, "dropped in another window");
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Down(Source),
    /// On what drags nothing.
    DownOn(Spot),
    Move(Spot, Held),
    Up(Spot),
    Middle(bool),
    /// A right click on the folder, which opens its menu.
    Menu,
    Tap(Option<Source>, Spot),
    Escape,
    /// Files of another app that pass.
    Files,
    /// Files of another app that stay over the window.
    FilesOver(Spot),
    FilesLeave,
    /// The platform drops what it has, be it files of another app or a drag of the app's own.
    Delivered(Spot),
    PlatformDone,
    /// The first window becomes active, or the second.
    Focus(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Near,
    Way,
    Folder,
    Shelf(u32),
    Outside,
}

impl Spot {
    /// What is logged of a drop of `item` here.
    fn takes(self, item: &str) -> Option<String> {
        match self {
            Spot::Folder => Some(item.to_owned()),
            Spot::Shelf(row) => Some(on_row(item, Some(row))),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Left,
    Middle,
    Nothing,
}

/// One input in a window. `joined` to the one before when the app has had no time between them.
#[derive(Clone, Copy, Debug)]
struct Input {
    step: Step,
    window: usize,
    joined: bool,
    /// The platform's answer, should this take a drag out of the window.
    takes: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Owner {
    #[default]
    Over,
    App,
    Platform,
}

/// The rule, on its own: which releases can drop, and what of.
#[derive(Default)]
struct Model {
    owner: Owner,
    window: usize,
    source: Option<Source>,
    /// Moves since the press with nothing else between. A drag that is all of these has to drop.
    plain: Option<u32>,
    middle: bool,
    /// A press made while the platform has the drag.
    stranger: bool,
    /// The platform was asked about this press's drag, which happens once.
    offered: bool,
    active: usize,
    /// The window files of another app are over, and whether they were moved there with nothing
    /// since. Those have to drop.
    files: Option<(usize, bool)>,
}

/// What a step may drop.
enum Drop {
    Nothing,
    May(String),
    Must(String),
}

impl Model {
    fn end(&mut self) {
        if self.owner != Owner::Platform {
            self.owner = Owner::Over;
        }
        self.plain = None;
        self.disturb_files();
    }

    fn disturb_files(&mut self) {
        if let Some((_, plain)) = &mut self.files {
            *plain = false;
        }
    }

    fn down(&mut self, window: usize, source: Option<Source>) {
        if self.owner == Owner::Platform || self.files.is_some() {
            self.stranger = true;
            self.plain = None;
            return;
        }
        let owner = Owner::App;
        *self = Self { owner, window, source, plain: Some(0), stranger: false, offered: false, ..*self };
    }

    fn up(&mut self, window: usize, spot: Spot) -> Drop {
        if std::mem::take(&mut self.stranger) || self.owner == Owner::Platform {
            self.plain = None;
            return Drop::Nothing;
        }
        let live = self.owner != Owner::Over && self.window == window;
        let plain = self.plain.take().is_some_and(|moves| moves >= 3);
        self.owner = Owner::Over;
        match self.source.filter(|_| live).and_then(|source| spot.takes(source.item())) {
            Some(drop) if plain => Drop::Must(drop),
            Some(drop) => Drop::May(drop),
            None => Drop::Nothing,
        }
    }

    fn delivered(&mut self, window: usize, spot: Spot) -> Drop {
        self.plain = None;
        if let Some((over, plain)) = self.files.take() {
            return match spot.takes(OTHER).filter(|_| over == window) {
                Some(drop) if plain => Drop::Must(drop),
                Some(drop) => Drop::May(drop),
                None => Drop::Nothing,
            };
        }
        if self.owner != Owner::Platform || self.window != window {
            self.end();
            return Drop::Nothing;
        }
        self.owner = Owner::Over;
        match self.source.and_then(|source| spot.takes(source.item())) {
            Some(drop) => Drop::May(drop),
            None => Drop::Nothing,
        }
    }

    /// The platform was asked to take the drag. Returns whether it could be.
    fn offer(&mut self, taken: bool) -> bool {
        let can = self.owner == Owner::App && self.source.is_some_and(Source::has_files) && !self.offered;
        self.offered = true;
        if taken {
            self.owner = Owner::Platform;
        }
        can
    }

    /// `menus`: whether a menu has a window's input.
    fn step(&mut self, input: Input, menus: [bool; 2]) -> Drop {
        let Input { step, window, .. } = input;
        if menus[self.window] {
            self.end();
        }
        let menu = menus[window];
        if !matches!(step, Step::FilesOver(_) | Step::Delivered(_)) {
            self.disturb_files();
        }
        match step {
            Step::Down(source) => self.down(window, (!menu).then_some(source)),
            Step::DownOn(_) => self.down(window, None),
            Step::Move(spot, held) => {
                let seen = held == Held::Left || held == Held::Middle && self.middle;
                if !seen {
                    self.end();
                }
                let app = held == Held::Left && self.owner == Owner::App;
                if self.window != window || !app || spot == Spot::Outside {
                    self.plain = None;
                }
                self.plain = self.plain.map(|moves| moves + 1);
            }
            Step::Up(spot) => return self.up(window, spot),
            Step::Middle(down) => {
                self.middle = down;
                self.plain = None;
            }
            // The menu shows once the step is over.
            Step::Menu => self.plain = None,
            Step::Tap(source, _) => {
                self.down(window, source.filter(|_| !menu));
                self.plain = None;
                self.up(window, Spot::Near);
            }
            Step::Escape => self.end(),
            Step::Files => self.end(),
            Step::FilesOver(_) => {
                // The app gave up a drag that is still over it when Escape was pressed.
                let still = self.files.is_none_or(|(_, plain)| plain);
                self.end();
                self.files = Some((window, still && !menu));
            }
            Step::FilesLeave => self.files = None,
            Step::Delivered(spot) => return self.delivered(window, spot),
            Step::PlatformDone => {
                if self.owner == Owner::Platform {
                    self.owner = Owner::Over;
                }
                self.plain = None;
            }
            Step::Focus(to) => {
                if to != self.active && self.active == self.window {
                    self.end();
                }
                self.active = to;
            }
        }
        Drop::Nothing
    }
}

/// Numbers that are the same on every run of a seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }

    fn one_in(&mut self, sides: u64) -> bool {
        self.roll(sides) == 0
    }
}

fn sequence(seed: u64) -> Vec<Input> {
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    for _ in 0..8 {
        dice.roll(2);
    }
    let batched = !dice.one_in(3);
    let mut inputs: Vec<Input> = Vec::new();
    let mut main = 0;
    while inputs.len() < 26 {
        let mut push = |dice: &mut Dice, step| {
            let window = if dice.one_in(12) { 1 - main } else { main };
            let takes = dice.one_in(2);
            inputs.push(Input { step, window, joined: batched && !dice.one_in(4), takes });
        };
        let source = SOURCES[dice.roll(3) as usize];
        let to = if dice.one_in(3) { Spot::Folder } else { Spot::Shelf(dice.roll(SHELF.into()) as u32) };
        match dice.roll(30) {
            // Most of what the others end or complete has to be a drag.
            0..=5 => {
                push(&mut dice, Step::Down(source));
                for spot in [Spot::Near, Spot::Way, to] {
                    push(&mut dice, Step::Move(spot, Held::Left));
                }
            }
            6 => push(&mut dice, Step::Down(source)),
            7 => push(&mut dice, Step::DownOn(to)),
            8..=11 => push(&mut dice, Step::Up(to)),
            12 => push(&mut dice, Step::Up(Spot::Outside)),
            13 => push(&mut dice, Step::Move(to, Held::Left)),
            14 | 15 => push(&mut dice, Step::Move(Spot::Outside, Held::Left)),
            16 => {
                let held = [Held::Nothing, Held::Middle][dice.roll(2) as usize];
                push(&mut dice, Step::Move(to, held));
            }
            17 => {
                let down = dice.one_in(2);
                push(&mut dice, Step::Middle(down));
            }
            18 => push(&mut dice, Step::Menu),
            19 => {
                let on = dice.one_in(2).then_some(source);
                push(&mut dice, Step::Tap(on, to));
            }
            20 => push(&mut dice, Step::Escape),
            21 => push(&mut dice, Step::Files),
            22 => push(&mut dice, Step::PlatformDone),
            23..=25 => push(&mut dice, Step::FilesOver(to)),
            26 => push(&mut dice, Step::FilesLeave),
            27 | 28 => push(&mut dice, Step::Delivered(to)),
            _ => {
                let to = dice.roll(2) as usize;
                push(&mut dice, Step::Focus(to));
                if dice.one_in(3) {
                    main = to;
                }
            }
        }
    }
    inputs
}

impl Rig {
    fn inputs(&self, step: Step) -> Vec<PlatformInput> {
        let spot = |spot| match spot {
            Spot::Near => (174., 24.),
            Spot::Way => (190., 140.),
            Spot::Folder => FOLDER,
            Spot::Shelf(row) => shelf(row),
            Spot::Outside => OUTSIDE,
        };
        let middle = MouseButton::Middle;
        match step {
            Step::Down(source) => vec![down(self.at(source))],
            Step::DownOn(at) => vec![down(spot(at))],
            Step::Move(to, held) => {
                let button = match held {
                    Held::Left => Some(MouseButton::Left),
                    Held::Middle => Some(middle),
                    Held::Nothing => None,
                };
                vec![moved(spot(to), button)]
            }
            Step::Up(at) => vec![up(spot(at))],
            Step::Middle(true) => vec![press(middle, FOLDER)],
            Step::Middle(false) => vec![release(middle, FOLDER)],
            Step::Menu => vec![press(MouseButton::Right, FOLDER), release(MouseButton::Right, FOLDER)],
            Step::Tap(on, at) => tap(on.map_or(spot(at), |source| self.at(source))).into(),
            Step::Escape => vec![escape()],
            Step::Files => files_pass().into(),
            Step::FilesOver(at) => files_at(spot(at)).into(),
            Step::FilesLeave => vec![PlatformInput::FileDrop(FileDropEvent::Exited)],
            Step::Delivered(at) => vec![delivered(spot(at))],
            Step::PlatformDone => vec![platform_done()],
            Step::Focus(_) => Vec::new(),
        }
    }

    /// Plays the inputs from the first to the last that is `joined` to it, and checks what dropped.
    fn play(&mut self, model: &mut Model, inputs: &[Input]) -> Result<(), String> {
        let (mut must, mut may) = (Vec::new(), Vec::new());
        let mut note = |drop| match drop {
            Drop::Nothing => {}
            Drop::May(drop) => may.push(drop),
            Drop::Must(drop) => {
                must.push(drop.clone());
                may.push(drop);
            }
        };
        if let [Input { step: Step::Focus(to), .. }] = inputs[..] {
            note(model.step(inputs[0], [false; 2]));
            self.activate(to);
        } else {
            let events: Vec<_> = inputs.iter().map(|input| (*input, self.inputs(input.step))).collect();
            let (backend, handles, windows) = (self.host.backend().clone(), self.handles, self.windows);
            let queue = self.host.read(|app| app.events().clone());
            let mut wrong = None;
            // One that closes takes presses until the next draw.
            let painted = windows.map(|w| backend.menu_open(w));
            self.cx.update(|cx| {
                cx.new(|_| ()).update(cx, |_, cx| {
                    for (input, events) in events {
                        let (carried, menus) = (cx.has_active_drag(), windows.map(|w| backend.menu_open(w)));
                        // There is one drag at a time: files come in from outside when the app has none.
                        let mut input = input;
                        match input.step {
                            Step::Files if carried || model.owner == Owner::Platform => continue,
                            Step::FilesOver(_)
                                if model.files.is_none() && (carried || model.owner == Owner::Platform) =>
                            {
                                continue;
                            }
                            // Files are over one window, and leave or drop there.
                            Step::FilesOver(_) | Step::FilesLeave | Step::Delivered(_) => {
                                match (model.files, model.owner) {
                                    (Some((over, _)), _) => input.window = over,
                                    (None, Owner::Platform) => input.window = model.window,
                                    (None, _) if matches!(input.step, Step::FilesOver(_)) => {}
                                    // The platform has nothing.
                                    _ => continue,
                                }
                            }
                            _ => {}
                        }
                        note(model.step(input, menus));
                        if painted[input.window] {
                            model.plain = None;
                            model.disturb_files();
                        }
                        for event in events {
                            let before = queue.press_offered();
                            let taken = dispatch(cx, handles[input.window], event, input.takes);
                            if queue.press_offered() && !before && !model.offer(taken) {
                                wrong = Some(format!("{input:?} offers the platform a drag it cannot have"));
                            }
                        }
                    }
                })
            });
            if let Some(wrong) = wrong {
                return Err(wrong);
            }
            self.settle();
            if self.menu_open(model.window) {
                model.end();
            }
        }
        let drops = self.drops();
        let mut left = may.into_iter();
        if !drops.iter().all(|item| left.any(|may| may == *item)) {
            return Err(format!("dropped {drops:?}, which the rule does not allow"));
        }
        let mut left = drops.iter();
        if !must.iter().all(|item| left.any(|drop| drop == item)) {
            return Err(format!("dropped {drops:?}, not {must:?}"));
        }
        if self.dragging() && model.owner == Owner::Over && model.files.is_none() {
            return Err("a drag goes on whose press is over".into());
        }
        Ok(())
    }
}

/// Random input in two windows, in turn or many at once: nothing ever drops but on the release the
/// model of the rule allows, a drag that nothing disturbs drops, and none outlives its press.
fn nothing_drops_outside_the_rule() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    let seeds = match number("ND_DRAG_SEED") {
        Some(seed) => seed..seed + 1,
        None => 1..number("ND_DRAG_SEEDS").unwrap_or(60) + 1,
    };
    let mut r = open();
    let mut dropped = 0;
    for seed in seeds {
        let inputs = sequence(seed);
        let mut model = Model::default();
        let mut at = 0;
        while at < inputs.len() {
            let alone = |i: &Input| matches!(i.step, Step::Focus(_));
            let more = inputs[at + 1..].iter().take_while(|i| i.joined && !alone(i) && !alone(&inputs[at])).count();
            let batch = &inputs[at..=at + more];
            let before = r.host.read(|app| app.is_dragging());
            if let Err(what) = r.play(&mut model, batch) {
                let shown: Vec<String> = inputs[..=at + more].iter().map(|i| format!("  {i:?}")).collect();
                panic!("seed {seed}: {what} (dragging before: {before})\n{}", shown.join("\n"));
            }
            at += more + 1;
        }
        // Whatever it left, the next drag is an ordinary one.
        if let Some((over, _)) = model.files {
            r.each(over, vec![PlatformInput::FileDrop(FileDropEvent::Exited)], false);
        }
        r.each(model.window, vec![up(OUTSIDE), platform_done(), release(MouseButton::Middle, FOLDER)], false);
        for window in [0, 1] {
            for _ in 0..3 {
                if r.menu_open(window) {
                    r.each(window, vec![escape()], false);
                }
            }
        }
        r.activate(1);
        r.activate(0);
        r.drops();
        assert!(!r.dragging(), "seed {seed}: {inputs:#?}");
        r.drags_again(SOURCES[seed as usize % 3], &format!("after seed {seed}: {inputs:#?}"));
        dropped += 1;
    }
    println!("{dropped} sequences");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        ("a_click_in_a_menu_never_drops_the_old_drag", a_click_in_a_menu_never_drops_the_old_drag),
        (
            "a_click_elsewhere_never_drags_what_was_pressed_before",
            a_click_elsewhere_never_drags_what_was_pressed_before,
        ),
        ("a_drag_the_platform_refuses_stays_the_apps", a_drag_the_platform_refuses_stays_the_apps),
        ("a_drag_the_platform_has_ends_only_with_it", a_drag_the_platform_has_ends_only_with_it),
        ("a_press_beside_a_drag_the_platform_has_drags_no_rows", a_press_beside_a_drag_the_platform_has_drags_no_rows),
        ("a_gesture_is_cancelled_with_its_press", a_gesture_is_cancelled_with_its_press),
        ("a_drag_the_platform_has_goes_by_its_keys", a_drag_the_platform_has_goes_by_its_keys),
        (
            "a_window_that_closes_takes_the_platforms_drag_with_it",
            a_window_that_closes_takes_the_platforms_drag_with_it,
        ),
        ("a_release_in_another_window_ends_the_drag", a_release_in_another_window_ends_the_drag),
        (
            "a_release_in_another_window_drops_nothing_of_a_source_that_has_gone",
            a_release_in_another_window_drops_nothing_of_a_source_that_has_gone,
        ),
        ("a_press_that_escape_ended_drags_nothing", a_press_that_escape_ended_drags_nothing),
        ("a_drag_and_the_next_click_at_once_drop_nothing", a_drag_and_the_next_click_at_once_drop_nothing),
        ("drops_at_once_land_each_on_their_own_row", drops_at_once_land_each_on_their_own_row),
        ("a_drop_is_on_the_folder_that_was_marked", a_drop_is_on_the_folder_that_was_marked),
        ("a_click_holds_no_frame_up", a_click_holds_no_frame_up),
        ("a_second_button_leaves_a_held_drag_alone", a_second_button_leaves_a_held_drag_alone),
        ("rows_are_let_go_of_as_their_drag_ends", rows_are_let_go_of_as_their_drag_ends),
        ("files_from_outside_end_a_press_that_was_never_let_go", files_from_outside_end_a_press_that_was_never_let_go),
        (
            "files_from_outside_drop_only_when_the_platform_drops_them",
            files_from_outside_drop_only_when_the_platform_drops_them,
        ),
        ("files_drop_after_a_menu_was_shut", files_drop_after_a_menu_was_shut),
        ("files_from_outside_move_only_with_the_platform", files_from_outside_move_only_with_the_platform),
        (
            "a_drag_the_platform_has_over_another_window_drops_when_it_says_so",
            a_drag_the_platform_has_over_another_window_drops_when_it_says_so,
        ),
        ("files_of_an_old_press_stay_in_the_window", files_of_an_old_press_stay_in_the_window),
        ("nothing_drops_outside_the_rule", nothing_drops_outside_the_rule),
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
