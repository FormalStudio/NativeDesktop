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
use nd_virtual::{ListState, Selection, list};

gpui::actions!(drops, [OpenFolder]);

type Log = Rc<RefCell<Vec<String>>>;
type At = (f32, f32);

/// A source list beside a card, two rows and a folder that takes all of them. The card and the rows
/// have files to carry out of the window.
struct Page {
    list: ListState<u32>,
    drops: Log,
    ends: Rc<RefCell<Vec<DragOutcome>>>,
    /// What the card hears of the gesture.
    phases: Rc<RefCell<Vec<GesturePhase>>>,
    /// The keys the folder hears of.
    keys: Rc<RefCell<Vec<KeyModifiers>>>,
    /// Only the folder is left.
    opened: Rc<Cell<bool>>,
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (drops, ends, phases) = (self.drops.clone(), self.ends.clone(), self.phases.clone());
        let keys = self.keys.clone();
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
        if self.opened.get() {
            return h_flex().size_full().child(div().w(px(120.))).child(v_flex().flex_1().pt(px(100.)).child(folder));
        }
        let side = v_flex().flex_1().h_full().child(card).child(div().w_full().h(px(60.)).child(rows)).child(folder);
        h_flex().size_full().child(div().w(px(120.)).h_full().child(places)).child(side)
    }
}

const FOLDER: At = (200., 150.);
const OUTSIDE: At = (-20., 150.);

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
}

fn open() -> Rig {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    let mut cx =
        HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer);
    let (drops, ends) = (Log::default(), Rc::new(RefCell::new(Vec::new())));
    let (opened, phases) = (Rc::new(Cell::new(false)), Rc::new(RefCell::new(Vec::new())));
    let keys = Rc::new(RefCell::new(Vec::new()));
    let mut windows = Vec::new();
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            for name in ["first", "second"] {
                let options = WindowOptions::main(name).size(size(px(300.), px(200.)));
                let (drops, ends) = (drops.clone(), ends.clone());
                let (opened, phases, keys) = (opened.clone(), phases.clone(), keys.clone());
                let window = app.open_window(options, |_, cx| {
                    cx.new(|cx| {
                        let mut list = ListState::new(cx);
                        list.set_items(0..2, cx);
                        Page { list, drops, ends, opened, phases, keys }
                    })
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
            leaves && takes && cx.stop_active_drag(window)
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
            play(&mut r, vec![held((190., 140.)), held(FOLDER), up(FOLDER), platform_done()]);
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
    }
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
        let paths = || ExternalPaths([PathBuf::from("/tmp/other")].into_iter().collect());
        let over = |at: At| PlatformInput::FileDrop(FileDropEvent::Pending { position: position(at) });
        let entered = FileDropEvent::Entered { position: position((190., 140.)), paths: paths() };
        let submit = FileDropEvent::Submit { position: position(FOLDER) };
        let entered = PlatformInput::FileDrop(entered);
        r.each(0, vec![entered.clone(), over(FOLDER), PlatformInput::FileDrop(submit)], false);
        assert_eq!(r.drops(), ["/tmp/other"], "{source:?}");
        assert!(!r.dragging(), "{source:?}");

        // GPUI lets go of the files when a finger taps beside them, and so does the app.
        r.each(0, vec![entered, over(FOLDER)], false);
        r.each(0, tap(r.at(source)).into(), false);
        assert!(!r.dragging(), "a tap beside the files: {source:?}");
        r.drags_again(source, "files from outside");
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Down(Source),
    /// On the folder, which drags nothing.
    DownFolder,
    Move(Spot, Held),
    Up(Spot),
    Middle(bool),
    /// A right click on the folder, which opens its menu.
    Menu,
    Tap(Option<Source>),
    Escape,
    Files,
    PlatformDone,
    /// The first window becomes active, or the second.
    Focus(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Near,
    Way,
    Folder,
    Outside,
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
}

/// What a step may drop.
enum Drop {
    Nothing,
    May(Source),
    Must(Source),
}

impl Model {
    fn end(&mut self) {
        if self.owner != Owner::Platform {
            self.owner = Owner::Over;
        }
        self.plain = None;
    }

    fn down(&mut self, window: usize, source: Option<Source>) {
        if self.owner == Owner::Platform {
            self.stranger = true;
            self.plain = None;
            return;
        }
        let owner = Owner::App;
        *self = Self { owner, window, source, plain: Some(0), stranger: false, offered: false, ..*self };
    }

    fn up(&mut self, window: usize, spot: Spot) -> Drop {
        if std::mem::take(&mut self.stranger) {
            return Drop::Nothing;
        }
        let live = self.owner != Owner::Over && self.window == window;
        let plain = self.plain.take().is_some_and(|moves| moves >= 3);
        if self.owner == Owner::App || live {
            self.owner = Owner::Over;
        }
        match self.source.filter(|_| live && spot == Spot::Folder) {
            Some(source) if plain => Drop::Must(source),
            Some(source) => Drop::May(source),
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
        match step {
            Step::Down(source) => self.down(window, (!menu).then_some(source)),
            Step::DownFolder => self.down(window, None),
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
            Step::Tap(source) => {
                self.down(window, source.filter(|_| !menu));
                self.plain = None;
                self.up(window, Spot::Near);
            }
            Step::Escape => self.end(),
            Step::Files => self.end(),
            Step::PlatformDone => {
                if self.owner == Owner::Platform {
                    self.owner = Owner::Over;
                    self.stranger = false;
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
        match dice.roll(24) {
            // Most of what the others end or complete has to be a drag.
            0..=5 => {
                push(&mut dice, Step::Down(source));
                for spot in [Spot::Near, Spot::Way, Spot::Folder] {
                    push(&mut dice, Step::Move(spot, Held::Left));
                }
            }
            6 => push(&mut dice, Step::Down(source)),
            7 => push(&mut dice, Step::DownFolder),
            8..=11 => push(&mut dice, Step::Up(Spot::Folder)),
            12 => push(&mut dice, Step::Up(Spot::Outside)),
            13 => push(&mut dice, Step::Move(Spot::Folder, Held::Left)),
            14 | 15 => push(&mut dice, Step::Move(Spot::Outside, Held::Left)),
            16 => {
                let held = [Held::Nothing, Held::Middle][dice.roll(2) as usize];
                push(&mut dice, Step::Move(Spot::Folder, held));
            }
            17 => {
                let down = dice.one_in(2);
                push(&mut dice, Step::Middle(down));
            }
            18 => push(&mut dice, Step::Menu),
            19 => {
                let on = dice.one_in(2).then_some(source);
                push(&mut dice, Step::Tap(on));
            }
            20 => push(&mut dice, Step::Escape),
            21 => push(&mut dice, Step::Files),
            22 => push(&mut dice, Step::PlatformDone),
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
            Spot::Outside => OUTSIDE,
        };
        let middle = MouseButton::Middle;
        match step {
            Step::Down(source) => vec![down(self.at(source))],
            Step::DownFolder => vec![down(FOLDER)],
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
            Step::Tap(on) => tap(on.map_or(FOLDER, |source| self.at(source))).into(),
            Step::Escape => vec![escape()],
            Step::Files => files_pass().into(),
            Step::PlatformDone => vec![platform_done()],
            Step::Focus(_) => Vec::new(),
        }
    }

    /// Plays the inputs from the first to the last that is `joined` to it, and checks what dropped.
    fn play(&mut self, model: &mut Model, inputs: &[Input]) -> Result<(), String> {
        let (mut must, mut may) = (Vec::new(), Vec::new());
        let mut note = |step, drop| match drop {
            // Of releases the app hears of at once, the last one's place counts for all, and a drop that
            // was elsewhere is refused.
            Drop::Nothing if matches!(step, Step::Up(_) | Step::Tap(_)) => must.clear(),
            Drop::Nothing => {}
            Drop::May(source) => {
                must.clear();
                may.push(Some(source));
            }
            Drop::Must(source) => {
                must.clear();
                must.push(source.item().to_owned());
                may.push(Some(source));
            }
        };
        if let [Input { step: Step::Focus(to), .. }] = inputs[..] {
            note(inputs[0].step, model.step(inputs[0], [false; 2]));
            self.activate(to);
        } else {
            let events: Vec<_> = inputs.iter().map(|input| (*input, self.inputs(input.step))).collect();
            let (backend, handles, windows) = (self.host.backend().clone(), self.handles, self.windows);
            let queue = self.host.read(|app| app.events().clone());
            let (mut wrong, mut files) = (None, false);
            // One that closes takes presses until the next draw.
            let painted = windows.map(|w| backend.menu_open(w));
            self.cx.update(|cx| {
                cx.new(|_| ()).update(cx, |_, cx| {
                    for (input, events) in events {
                        let (carried, menus) = (cx.has_active_drag(), windows.map(|w| backend.menu_open(w)));
                        // There is one drag at a time: files come in from outside when the app has none.
                        if matches!(input.step, Step::Files) && (carried || model.owner == Owner::Platform) {
                            continue;
                        }
                        note(input.step, model.step(input, menus));
                        // Files that pass in the same batch can end a drag that begins after them.
                        files |= matches!(input.step, Step::Files);
                        if painted[input.window] || files {
                            model.plain = None;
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
        let mut left = may.into_iter().flatten().map(Source::item);
        if !drops.iter().all(|item| left.any(|may| may == item)) {
            return Err(format!("dropped {drops:?}, which the rule does not allow"));
        }
        if must.iter().any(|item| !drops.contains(item)) {
            return Err(format!("dropped {drops:?}, not {must:?}"));
        }
        if self.dragging() && model.owner == Owner::Over {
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
        ("a_second_button_leaves_a_held_drag_alone", a_second_button_leaves_a_held_drag_alone),
        ("rows_are_let_go_of_as_their_drag_ends", rows_are_let_go_of_as_their_drag_ends),
        ("files_from_outside_end_a_press_that_was_never_let_go", files_from_outside_end_a_press_that_was_never_let_go),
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
