//! Drag and drop, tier 1: a drag from a `draggable` div finds the innermost target taking its
//! kind in whichever window is under the pointer, reports entry, moves and exit to targets and
//! the outcome to the source; Escape and a release outside end it; widget sources drive the
//! same session; a source that lifts has its picture follow the pointer from where it was
//! grabbed and land in the target or back home; a spring-loaded target opens once the drag
//! has stayed over it for the delay; `.on_resize` reports laid-out sizes.

use std::cell::RefCell;
use std::rc::Rc;

use nd_gpui::gpui::{SharedString, px};
use nd_ui::backend::{DropRelease, DropTarget, PaintedTarget};
use nd_ui::dispatch::KeyDispatch;
use nd_ui::test_app::TestApp;
use nd_ui::*;

type Log = Rc<RefCell<Vec<String>>>;

/// The screen showed this at the release that comes next.
fn show_release(cx: &mut TestApp, shown: DropRelease) {
    cx.backend_mut().set_drop_release(1, shown);
    cx.drop_released(1);
}

struct Side {
    log: Log,
    name: &'static str,
    source: bool,
}

impl Render for Side {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (over, drop, end, inner, size) =
            (self.log.clone(), self.log.clone(), self.log.clone(), self.log.clone(), self.log.clone());
        let name = self.name;
        v_flex()
            .size_full()
            .child(div().id("spacer").h(px(40.)).w_full().when(self.source, |d| {
                d.child(
                    div()
                        .id("chip")
                        .w(px(40.))
                        .h(px(40.))
                        .draggable(DragItem::new("tab", "t1"))
                        .on_drag_end(move |e: &DragEnded, _, _| end.borrow_mut().push(format!("end {:?}", e.outcome))),
                )
            }))
            .child(
                div()
                    .id(SharedString::from(format!("{name}-list")))
                    .w_full()
                    .h(px(200.))
                    .accepts_drops(["tab", DragItem::FILES])
                    .on_drag_over(move |e: &DragOver, _, _| {
                        over.borrow_mut().push(format!("{name} {:?} {},{}", e.phase, e.local.x, e.local.y))
                    })
                    .on_drop(move |e: &Dropped, _, _| {
                        let line = if e.item.kind == DragItem::FILES {
                            format!("{name} files {:?} alt {}", e.item.ids, e.modifiers.alt)
                        } else {
                            format!("{name} drop {} {},{}", e.item.id, e.local.x, e.local.y)
                        };
                        drop.borrow_mut().push(line)
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("{name}-tiles")))
                            .w(px(100.))
                            .h(px(50.))
                            .accepts_drops(["tile"])
                            .on_drop(move |_: &Dropped, _, _| inner.borrow_mut().push(format!("{name} tiles drop"))),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{name}-meter")))
                    .w_full()
                    .h(px(10.))
                    .on_resize(move |e: &Resized, _, _| size.borrow_mut().push(format!("{name} size {}", e.width))),
            )
    }
}

fn node(cx: &TestApp, test_id: &str) -> NodeId {
    let tree = cx.semantic_tree();
    tree.nodes().find(|(_, n)| n.test_id.as_deref() == Some(test_id)).map(|(_, n)| n.id).expect(test_id)
}

const SIZE: Size = Size { width: 400., height: 300. };

fn painted(window: WindowId, node: NodeId, kind: &'static str, name: Option<&'static str>) -> PaintedTarget {
    let target = DropTarget { kinds: vec![kind.into()], name: name.map(Into::into) };
    PaintedTarget { window, node, target: Rc::new(target) }
}

/// Two windows side by side, 100 points apart: `a` holds the chip.
fn open() -> (TestApp, Log, WindowId, WindowId) {
    let log: Log = Rc::default();
    let mut cx = TestApp::new();
    let (la, lb) = (log.clone(), log.clone());
    let a = cx.open_window(SIZE, move |_, cx| cx.new(|_| Side { log: la, name: "a", source: true })).id();
    let b = cx.open_window(SIZE, move |_, cx| cx.new(|_| Side { log: lb, name: "b", source: false })).id();
    cx.backend_mut().set_window_frame(a, Rect::new(0., 0., 400., 300.));
    cx.backend_mut().set_window_frame(b, Rect::new(500., 0., 400., 300.));
    log.borrow_mut().clear();
    (cx, log, a, b)
}

fn drag(cx: &mut TestApp, chip: NodeId, phase: GesturePhase, x: f32, y: f32) {
    let p = Point { x, y };
    cx.emit(
        chip,
        DragEvent {
            phase,
            start: Point { x: 20., y: 20. },
            position: p,
            translation: p,
            velocity: p,
            modifiers: Default::default(),
        },
    );
}

fn take(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.borrow_mut())
}

#[test]
fn a_drag_crosses_windows_to_the_target_under_the_pointer() {
    let (mut cx, log, _, b) = open();
    let chip = node(&cx, "chip");
    drag(&mut cx, chip, GesturePhase::Began, 20., 20.);
    assert!(take(&log).is_empty(), "nothing under the chip takes tabs");
    drag(&mut cx, chip, GesturePhase::Changed, 200., 140.);
    assert_eq!(take(&log), ["a Entered 200,100"]);
    drag(&mut cx, chip, GesturePhase::Changed, 210., 150.);
    assert_eq!(take(&log), ["a Moved 210,110"]);
    // Over the inner target, which takes tiles only: the list keeps the drag.
    drag(&mut cx, chip, GesturePhase::Changed, 30., 60.);
    assert_eq!(take(&log), ["a Moved 30,20"]);
    // 550 in a's coordinates is 50 into b.
    drag(&mut cx, chip, GesturePhase::Changed, 550., 60.);
    assert_eq!(take(&log), ["a Exited 0,0", "b Entered 50,20"]);
    drag(&mut cx, chip, GesturePhase::Ended, 560., 60.);
    assert_eq!(take(&log), ["b Moved 60,20", "b drop t1 60,20", format!("end Dropped {{ window: {b:?} }}").as_str()]);
    assert!(!cx.is_dragging());
}

#[test]
fn escape_cancels_and_a_release_off_every_target_reports_where() {
    let (mut cx, log, a, _) = open();
    let chip = node(&cx, "chip");
    drag(&mut cx, chip, GesturePhase::Began, 20., 20.);
    drag(&mut cx, chip, GesturePhase::Changed, 200., 140.);
    take(&log);
    let escape = Keystroke::parse("escape").unwrap();
    assert_eq!(cx.dispatch_keystroke(a, &escape), nd_ui::dispatch::KeyDispatch::Handled);
    cx.run_until_idle();
    assert_eq!(take(&log), ["a Exited 0,0", "end Cancelled"]);
    // The rest of the gesture belongs to no drag.
    drag(&mut cx, chip, GesturePhase::Ended, 200., 140.);
    assert!(take(&log).is_empty());

    drag(&mut cx, chip, GesturePhase::Began, 20., 20.);
    drag(&mut cx, chip, GesturePhase::Ended, 300., 290.);
    assert_eq!(take(&log), ["end Cancelled"], "inside a window, nothing there takes it");

    drag(&mut cx, chip, GesturePhase::Began, 20., 20.);
    drag(&mut cx, chip, GesturePhase::Ended, 450., 500.);
    assert_eq!(take(&log), ["end Outside { screen: Point { x: 450.0, y: 500.0 } }"]);
}

#[test]
fn a_drag_outside_its_window_is_previewed_until_it_comes_back() {
    let (mut cx, _log, _, _) = open();
    let chip = node(&cx, "chip");
    drag(&mut cx, chip, GesturePhase::Began, 20., 20.);
    drag(&mut cx, chip, GesturePhase::Changed, 200., 140.);
    assert!(cx.backend().previews().is_empty(), "inside its window the source draws itself");
    drag(&mut cx, chip, GesturePhase::Changed, 450., 140.);
    drag(&mut cx, chip, GesturePhase::Changed, 600., 140.);
    drag(&mut cx, chip, GesturePhase::Changed, 100., 140.);
    let shown: Vec<_> = cx
        .backend()
        .previews()
        .iter()
        .map(|(_, p)| match p {
            DragPreview::At { frame, lifted: false } => Some(frame.origin.x + frame.size.width / 2.),
            _ => None,
        })
        .collect();
    assert_eq!(shown, [Some(450.), Some(600.), None], "centred under the pointer, then gone");
}

#[test]
fn a_widget_source_drives_the_same_session() {
    let (mut cx, log, _, b) = open();
    let list = node(&cx, "a-list");
    let item = DragItem::new("tab", "row-7");
    let source = |phase, at| DragSource { item: item.clone(), phase, at, native: false, modifiers: Default::default() };
    cx.emit(list, source(GesturePhase::Began, DragPoint::Window(Point { x: 10., y: 60. })));
    cx.emit(list, source(GesturePhase::Changed, DragPoint::Window(Point { x: 10., y: 61. })));
    assert_eq!(take(&log), ["a Entered 10,21"], "a source list is a target of its own rows");
    cx.emit(list, source(GesturePhase::Ended, DragPoint::Screen(Point { x: 520., y: 100. })));
    assert_eq!(take(&log), ["a Exited 0,0", "b Entered 20,60", "b drop row-7 20,60"]);
    let _ = b;
}

#[test]
fn a_backend_owned_drag_hit_tests_the_window_it_reports() {
    let (mut cx, log, a, b) = open();
    let chip = node(&cx, "chip");
    cx.begin_drag(a, chip, DragItem::new("tab", "t1"), true);
    cx.drag_moved(b, Point { x: 30., y: 70. });
    cx.drain_events();
    assert_eq!(take(&log), ["b Entered 30,30"]);
    cx.drag_exited();
    cx.drain_events();
    assert_eq!(take(&log), ["b Exited 0,0"]);
    cx.drag_finished(Point { x: 450., y: 20. });
    cx.drain_events();
    assert_eq!(take(&log), ["end Outside { screen: Point { x: 450.0, y: 20.0 } }"]);
    assert!(cx.backend().previews().is_empty(), "the backend draws its own drags");
}

#[test]
fn files_from_outside_reach_a_target_with_the_keys_held() {
    let (mut cx, log, _, b) = open();
    cx.begin_external_drag(b, DragItem::many(DragItem::FILES, ["/tmp/a.txt", "/tmp/b.txt"]));
    cx.drag_moved(b, Point { x: 30., y: 70. });
    cx.drain_events();
    assert_eq!(take(&log), ["b Entered 30,30"]);
    cx.set_drag_modifiers(KeyModifiers { alt: true, ..Default::default() });
    assert!(cx.drag_released(b, Point { x: 30., y: 70. }));
    cx.drain_events();
    assert_eq!(take(&log), ["b Moved 30,30", r#"b files ["/tmp/a.txt", "/tmp/b.txt"] alt true"#]);

    cx.begin_external_drag(b, DragItem::many(DragItem::FILES, ["/tmp/c.txt"]));
    assert!(!cx.drag_released(b, Point { x: 30., y: 5. }), "nothing above the list takes files");
    assert!(!cx.is_dragging());
}

#[test]
fn resizes_are_reported_once_per_size() {
    let log: Log = Rc::default();
    let l = log.clone();
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, move |_, cx| cx.new(|_| Side { log: l, name: "c", source: false })).id();
    let sizes = |log: &Log| take(log).into_iter().filter(|l| l.contains("size")).collect::<Vec<_>>();
    assert_eq!(sizes(&log), ["c size 400"], "the first layout reports");
    cx.refresh_window(w);
    cx.run_until_idle();
    assert!(sizes(&log).is_empty(), "the same size is not reported again");
    cx.resize_window(w, Size { width: 500., height: 300. });
    cx.run_until_idle();
    assert_eq!(sizes(&log), ["c size 500"]);
}

struct Folders {
    log: Log,
    /// Whether the card is there: a spring-loaded folder can replace the page it was on.
    card: Rc<std::cell::Cell<bool>>,
}

impl Render for Folders {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let folder = |id: &'static str, x: f32| {
            let (over, dropped, sprung) = (self.log.clone(), self.log.clone(), self.log.clone());
            div()
                .id(id)
                .absolute()
                .left(px(x))
                .top(px(100.))
                .w(px(80.))
                .h(px(60.))
                .draggable(DragItem::new("note", id))
                .lift_on_drag()
                .accepts_drops(["note"])
                .on_drag_over(move |e: &DragOver, _, _| {
                    if e.phase != DragOverPhase::Moved {
                        over.borrow_mut().push(format!("{id} {:?}", e.phase))
                    }
                })
                .on_drop(move |e: &Dropped, _, _| dropped.borrow_mut().push(format!("{} into {id}", e.item.id)))
                .on_spring_load(move |e: &SpringLoaded, _, _| {
                    sprung.borrow_mut().push(format!("{} opens {id}", e.item.id))
                })
        };
        let end = self.log.clone();
        div()
            .size_full()
            .relative()
            .when(self.card.get(), |d| {
                d.child(
                    div()
                        .id("card")
                        .absolute()
                        .left(px(10.))
                        .top(px(10.))
                        .w(px(80.))
                        .h(px(60.))
                        .draggable(DragItem::new("note", "card"))
                        .lift_on_drag()
                        .on_drag_end(move |e: &DragEnded, _, _| end.borrow_mut().push(format!("end {:?}", e.outcome))),
                )
            })
            .child(folder("recipes", 200.))
            .child(folder("journal", 300.))
    }
}

fn open_folders() -> (TestApp, Log, WindowId) {
    let (cx, log, w, _) = open_folders_with_card();
    (cx, log, w)
}

fn open_folders_with_card() -> (TestApp, Log, WindowId, Rc<std::cell::Cell<bool>>) {
    let log: Log = Rc::default();
    let l = log.clone();
    let card = Rc::new(std::cell::Cell::new(true));
    let c = card.clone();
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, move |_, cx| cx.new(|_| Folders { log: l, card: c })).id();
    cx.backend_mut().set_window_frame(w, Rect::new(100., 50., 400., 300.));
    (cx, log, w, card)
}

/// A drag of `source` pressed at `start`, now at `to`, in window coordinates.
fn drag_from(cx: &mut TestApp, source: NodeId, phase: GesturePhase, start: Point, to: Point) {
    let translation = Point { x: to.x - start.x, y: to.y - start.y };
    cx.emit(
        source,
        DragEvent { phase, start, position: to, translation, velocity: translation, modifiers: Default::default() },
    );
}

fn frames(cx: &mut TestApp, seconds: f64) {
    for _ in 0..(seconds / 0.1).round() as usize {
        cx.advance_clock(0.1);
        cx.frame();
    }
}

#[test]
fn a_lifted_picture_keeps_its_grab_and_shrinks_into_the_target() {
    let (mut cx, log, w) = open_folders();
    let card = node(&cx, "card");
    // Grabbed 15 by 20 into the card.
    let start = Point { x: 25., y: 30. };
    drag_from(&mut cx, card, GesturePhase::Began, start, Point { x: 30., y: 30. });
    drag_from(&mut cx, card, GesturePhase::Changed, start, Point { x: 240., y: 130. });
    let at = |p: &DragPreview| match p {
        DragPreview::At { frame, lifted: true } => Some((frame.origin.x, frame.origin.y)),
        _ => None,
    };
    let followed: Vec<_> = cx.backend().previews().iter().filter_map(|(_, p)| at(p)).collect();
    // The window sits at 100, 50 on screen.
    assert_eq!(followed, [(115., 60.), (325., 160.)], "the grab point stays under the pointer");
    drag_from(&mut cx, card, GesturePhase::Ended, start, Point { x: 240., y: 130. });
    cx.drain_events();
    let landed = cx.backend().previews().last().map(|(_, p)| *p);
    assert_eq!(
        landed,
        Some(DragPreview::Land { frame: Rect::new(300., 150., 80., 60.), into: true }),
        "into the folder's frame on screen"
    );
    assert_eq!(
        take(&log),
        ["recipes Entered", "card into recipes", format!("end Dropped {{ window: {w:?} }}").as_str()]
    );
}

#[test]
fn a_cancelled_lift_settles_back_on_its_source() {
    let (mut cx, log, w) = open_folders();
    let card = node(&cx, "card");
    let start = Point { x: 25., y: 30. };
    drag_from(&mut cx, card, GesturePhase::Began, start, Point { x: 30., y: 30. });
    drag_from(&mut cx, card, GesturePhase::Changed, start, Point { x: 150., y: 250. });
    cx.dispatch_keystroke(w, &Keystroke::parse("escape").unwrap());
    cx.run_until_idle();
    let landed = cx.backend().previews().last().map(|(_, p)| *p);
    assert_eq!(landed, Some(DragPreview::Land { frame: Rect::new(110., 60., 80., 60.), into: false }), "home");
    assert_eq!(take(&log), ["end Cancelled"]);
}

#[test]
fn a_spring_loaded_target_opens_after_the_delay_and_not_before() {
    let (mut cx, log, _) = open_folders();
    let card = node(&cx, "card");
    let start = Point { x: 25., y: 30. };
    drag_from(&mut cx, card, GesturePhase::Began, start, Point { x: 30., y: 30. });
    drag_from(&mut cx, card, GesturePhase::Changed, start, Point { x: 240., y: 130. });
    cx.drain_events();
    assert_eq!(take(&log), ["recipes Entered"]);
    frames(&mut cx, SPRING_LOAD_DELAY - 0.2);
    drag_from(&mut cx, card, GesturePhase::Changed, start, Point { x: 247., y: 135. });
    cx.drain_events();
    assert!(take(&log).is_empty(), "a hand that shakes keeps its time; not open yet");
    assert!(cx.needs_frame(), "the clock runs while it waits");
    frames(&mut cx, 0.3);
    assert_eq!(take(&log), ["card opens recipes"]);
    frames(&mut cx, 2.);
    assert!(take(&log).is_empty(), "once per stay");
    assert!(!cx.needs_frame());
    // Leaving for another folder starts over there.
    drag_from(&mut cx, card, GesturePhase::Changed, start, Point { x: 340., y: 130. });
    cx.drain_events();
    frames(&mut cx, SPRING_LOAD_DELAY - 0.1);
    assert_eq!(take(&log), ["recipes Exited", "journal Entered"]);
    frames(&mut cx, 0.2);
    assert_eq!(take(&log), ["card opens journal"]);
}

#[test]
fn a_slow_drag_across_a_folder_opens_it_only_where_it_rests() {
    let (mut cx, log, w) = open_nested();
    for step in 1..=40 {
        cx.drag_moved(w, Point { x: 50. + step as f32 * 3., y: 50. });
        cx.drain_events();
        frames(&mut cx, 0.1);
    }
    assert!(take(&log).is_empty(), "four seconds over the folder, and never at rest");
    // The last start of the time is at most two steps back.
    frames(&mut cx, SPRING_LOAD_DELAY - 0.4);
    assert!(take(&log).is_empty());
    frames(&mut cx, 0.5);
    assert_eq!(take(&log), ["opens 0"]);
}

#[test]
fn nothing_takes_a_drag_onto_itself() {
    let (mut cx, log, _) = open_folders();
    let recipes = node(&cx, "recipes");
    let start = Point { x: 240., y: 130. };
    drag_from(&mut cx, recipes, GesturePhase::Began, start, Point { x: 245., y: 130. });
    drag_from(&mut cx, recipes, GesturePhase::Changed, start, Point { x: 250., y: 140. });
    frames(&mut cx, 1.);
    assert!(take(&log).is_empty(), "the folder under its own drag neither lights up nor opens");
    drag_from(&mut cx, recipes, GesturePhase::Changed, start, Point { x: 340., y: 130. });
    cx.drain_events();
    assert_eq!(take(&log), ["journal Entered"]);
}

#[test]
fn the_window_carries_a_drag_on_once_its_source_is_gone() {
    let (mut cx, log, w, card) = open_folders_with_card();
    let source = node(&cx, "card");
    let start = Point { x: 25., y: 30. };
    drag_from(&mut cx, source, GesturePhase::Began, start, Point { x: 30., y: 30. });
    drag_from(&mut cx, source, GesturePhase::Changed, start, Point { x: 60., y: 40. });
    cx.drag_pointer(w, Point { x: 240., y: 130. }, KeyModifiers::default(), false);
    cx.drain_events();
    assert!(take(&log).is_empty(), "the source's gesture reports while it is there");
    card.set(false);
    cx.refresh_window(w);
    cx.run_until_idle();
    assert!(!cx.backend().is_live(source), "a spring-loaded page took it away");
    cx.drag_pointer(w, Point { x: 340., y: 130. }, KeyModifiers::default(), false);
    cx.drag_pointer(w, Point { x: 340., y: 130. }, KeyModifiers::default(), true);
    cx.drain_events();
    assert_eq!(take(&log), ["journal Entered", "card into journal"]);
    let landed = cx.backend().previews().last().map(|(_, p)| *p);
    assert!(matches!(landed, Some(DragPreview::Land { into: true, .. })), "{landed:?}");
}

#[test]
fn a_release_queued_after_the_source_left_still_ends_its_drag() {
    let (mut cx, log, w, card) = open_folders_with_card();
    let source = node(&cx, "card");
    let start = Point { x: 25., y: 30. };
    drag_from(&mut cx, source, GesturePhase::Began, start, Point { x: 30., y: 30. });
    drag_from(&mut cx, source, GesturePhase::Changed, start, Point { x: 340., y: 130. });
    card.set(false);
    cx.refresh_window(w);
    cx.run_until_idle();
    assert!(!cx.backend().is_live(source));
    drag_from(&mut cx, source, GesturePhase::Ended, start, Point { x: 340., y: 130. });
    cx.drain_events();
    assert!(!cx.is_dragging());
    assert_eq!(take(&log), ["journal Entered", "card into journal"]);
}

#[test]
fn a_window_idle_for_a_while_does_not_spring_a_target_at_once() {
    let (mut cx, log, _) = open_folders();
    let card = node(&cx, "card");
    let start = Point { x: 25., y: 30. };
    drag_from(&mut cx, card, GesturePhase::Began, start, Point { x: 30., y: 30. });
    // Nothing animates, so no frame runs while the clock goes on.
    cx.advance_clock(5.);
    drag_from(&mut cx, card, GesturePhase::Changed, start, Point { x: 240., y: 130. });
    cx.drain_events();
    frames(&mut cx, 0.1);
    assert_eq!(take(&log), ["recipes Entered"], "the stay starts at the drag's first frame over it");
    frames(&mut cx, SPRING_LOAD_DELAY);
    assert_eq!(take(&log), ["card opens recipes"]);
}

/// A page that shows one folder at a time, with a trash that can go away.
struct Browser {
    log: Log,
    folder: Rc<std::cell::Cell<&'static str>>,
    trash: Rc<std::cell::Cell<bool>>,
    /// What the folder "later" has yet to answer.
    answer: Rc<RefCell<Option<DropAnswer>>>,
}

impl Render for Browser {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (page, trash, folder) = (self.log.clone(), self.log.clone(), self.folder.clone());
        let kept = self.answer.clone();
        v_flex()
            .size_full()
            .child(div().id("page").w_full().h(px(100.)).accepts_drops([DragItem::FILES]).on_drop_files(
                move |e, files, window, cx| {
                    let (page, folder) = (page.clone(), folder.get());
                    let (at, control) = (e.local.y, e.modifiers.control);
                    let (lost, kept) = (page.clone(), kept.clone());
                    files.if_lost(move |_, _| lost.borrow_mut().push(format!("{folder} got nothing")));
                    files.then(window, cx, move |item, answer, _, _| {
                        page.borrow_mut().push(format!("{:?} into {folder} at {at} copy {control}", item.ids));
                        match folder {
                            "full" => {}
                            "later" => *kept.borrow_mut() = Some(answer),
                            _ => answer.taken(),
                        }
                    });
                },
            ))
            .when(self.trash.get(), |d| {
                d.child(
                    div()
                        .id("trash")
                        .w_full()
                        .h(px(100.))
                        .accepts_drops([DragItem::FILES])
                        .on_drop(move |e: &Dropped, _, _| trash.borrow_mut().push(format!("trash {:?}", e.item.ids))),
                )
            })
    }
}

/// Files let go before the app they come from has named them belong to what was under the pointer
/// at the release, whatever the window has turned to by the time they are known.
#[test]
fn a_drop_that_waits_for_its_files_stays_where_it_was_let_go() {
    let log: Log = Rc::default();
    let (folder, trash) = (Rc::new(std::cell::Cell::new("alpha")), Rc::new(std::cell::Cell::new(true)));
    let (l, f, t) = (log.clone(), folder.clone(), trash.clone());
    let mut cx = TestApp::new();
    let w = cx
        .open_window(SIZE, move |_, cx| cx.new(|_| Browser { log: l, folder: f, trash: t, answer: Rc::default() }))
        .id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    let nowhere = |log: &Log| {
        let log = log.clone();
        move |_: &mut App| log.borrow_mut().push("the window".into())
    };
    let files = || Some(DragItem::many(DragItem::FILES, ["/a", "/b"]));
    let copy = KeyModifiers { control: true, ..KeyModifiers::default() };

    cx.hold_drop(w, Point { x: 5., y: 60. }, copy);
    cx.drain_events();
    folder.set("beta");
    cx.refresh_window(w);
    cx.run_until_idle();
    assert!(take(&log).is_empty(), "nothing lands before the files are known");
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert_eq!(take(&log), [r#"["/a", "/b"] into alpha at 60 copy true"#], "the folder shown at the release");
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert!(take(&log).is_empty(), "once");

    // The files of a drop known already go the same way.
    cx.begin_external_drag(w, DragItem::many(DragItem::FILES, ["/c"]));
    cx.drag_released(w, Point { x: 5., y: 10. });
    cx.drain_events();
    assert_eq!(take(&log), [r#"["/c"] into beta at 10 copy false"#]);

    // Both in one go, before the app has heard of the release.
    cx.hold_drop(w, Point { x: 5., y: 60. }, copy);
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert_eq!(take(&log), [r#"["/a", "/b"] into beta at 60 copy true"#]);

    let onto_trash = Point { x: 5., y: 150. };
    cx.hold_drop(w, onto_trash, KeyModifiers::default());
    cx.drain_events();
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert_eq!(take(&log), [r#"trash ["/a", "/b"]"#], "a target that hears only drops gets one");

    cx.hold_drop(w, onto_trash, KeyModifiers::default());
    cx.drain_events();
    trash.set(false);
    cx.refresh_window(w);
    cx.run_until_idle();
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert!(take(&log).is_empty(), "the target has gone, and nothing else takes its files");

    cx.hold_drop(w, onto_trash, KeyModifiers::default());
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert_eq!(take(&log), ["the window"], "nothing took files there");

    cx.hold_drop(w, Point { x: 5., y: 60. }, copy);
    cx.held_files(None, nowhere(&log));
    cx.drain_events();
    cx.held_files(files(), nowhere(&log));
    cx.drain_events();
    assert_eq!(take(&log), ["beta got nothing"], "files that never came end the drop");
}

/// The app files come from can delete the ones it hears were moved, so it hears so only of files
/// something took.
#[test]
fn the_source_of_a_drop_hears_whether_its_files_were_taken() {
    let log: Log = Rc::default();
    let (folder, trash) = (Rc::new(std::cell::Cell::new("alpha")), Rc::new(std::cell::Cell::new(true)));
    let answer: Rc<RefCell<Option<DropAnswer>>> = Rc::default();
    let (l, f, t, a) = (log.clone(), folder.clone(), trash.clone(), answer.clone());
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, move |_, cx| cx.new(|_| Browser { log: l, folder: f, trash: t, answer: a })).id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    let files = || Some(DragItem::new(DragItem::FILES, "/a"));
    let (page, onto_trash, below) = (Point { x: 5., y: 60. }, Point { x: 5., y: 150. }, Point { x: 5., y: 250. });

    for (into, at, taken) in [("alpha", page, true), ("full", page, false), ("alpha", onto_trash, true)] {
        folder.set(into);
        cx.refresh_window(w);
        cx.run_until_idle();
        cx.begin_external_drag(w, DragItem::many(DragItem::FILES, ["/a"]));
        assert!(cx.drag_released(w, at));
        assert!(cx.backend_mut().take_settled().is_empty(), "not before the target has heard of them");
        cx.drain_events();
        assert_eq!(cx.backend_mut().take_settled(), [taken], "known, into {into} at {at:?}");

        cx.hold_drop(w, at, KeyModifiers::default());
        cx.drain_events();
        assert!(cx.backend_mut().take_settled().is_empty());
        cx.held_files(files(), |_| ());
        cx.drain_events();
        assert_eq!(cx.backend_mut().take_settled(), [taken], "awaited, into {into} at {at:?}");
    }
    folder.set("later");
    cx.refresh_window(w);
    cx.run_until_idle();
    for taken in [true, false] {
        cx.begin_external_drag(w, DragItem::many(DragItem::FILES, ["/a"]));
        assert!(cx.drag_released(w, page));
        cx.drain_events();
        assert!(cx.backend_mut().take_settled().is_empty(), "the folder has yet to say");
        let answer = answer.take().unwrap();
        if taken {
            answer.taken();
        }
        drop(answer);
        cx.drain_events();
        assert_eq!(cx.backend_mut().take_settled(), [taken]);
    }
    cx.begin_external_drag(w, DragItem::many(DragItem::FILES, ["/a"]));
    assert!(cx.drag_released(w, page));
    cx.drain_events();
    let first = answer.take().unwrap();
    cx.hold_drop(w, page, KeyModifiers::default());
    cx.held_files(files(), |_| ());
    cx.drain_events();
    let second = answer.take().unwrap();
    first.taken();
    cx.drain_events();
    assert!(cx.backend_mut().take_settled().is_empty(), "an answer to the drop before");
    second.taken();
    cx.drain_events();
    assert_eq!(cx.backend_mut().take_settled(), [true]);

    let heard = Rc::new(std::cell::Cell::new(false));
    let h = heard.clone();
    cx.hold_drop(w, below, KeyModifiers::default());
    cx.held_files(files(), move |_| h.set(true));
    cx.drain_events();
    assert!(heard.get());
    assert_eq!(cx.backend_mut().take_settled(), [false], "no target there to take them");

    cx.hold_drop(w, onto_trash, KeyModifiers::default());
    cx.drain_events();
    trash.set(false);
    cx.refresh_window(w);
    cx.run_until_idle();
    cx.held_files(files(), |_| ());
    cx.drain_events();
    assert_eq!(cx.backend_mut().take_settled(), [false], "the target went before the files came");
}

/// Targets that fill one another, as a list fills the view around it.
struct Shells(Log);

impl Render for Shells {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        (0..8).rev().fold(div().size_full(), |inside, n| {
            let log = self.0.clone();
            div()
                .id(format!("shell-{n}"))
                .size_full()
                .accepts_drops([DragItem::FILES])
                .on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(format!("shell {n}")))
                .child(inside)
        })
    }
}

#[test]
fn the_innermost_of_targets_of_one_size_takes_the_drop() {
    let log: Log = Rc::default();
    let l = log.clone();
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, move |_, cx| cx.new(|_| Shells(l))).id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    cx.begin_external_drag(w, DragItem::many(DragItem::FILES, ["/a"]));
    assert!(cx.drag_released(w, Point { x: 5., y: 60. }));
    cx.drain_events();
    assert_eq!(take(&log), ["shell 7"]);
}

/// Folders in folders, each shown where the last one was.
struct Nested {
    depth: usize,
    log: Log,
}

impl Render for Nested {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (depth, log) = (self.depth, self.log.clone());
        div().size_full().child(
            div()
                .id(format!("folder-{depth}"))
                .size_full()
                .accepts_drops([DragItem::FILES])
                .on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(format!("into {depth}")))
                .on_spring_load(cx.listener(|this, _: &SpringLoaded, _, cx| {
                    this.log.borrow_mut().push(format!("opens {}", this.depth));
                    this.depth += 1;
                    cx.notify();
                })),
        )
    }
}

fn open_nested() -> (TestApp, Log, WindowId) {
    let (cx, log, w, _) = open_nested_with_view();
    (cx, log, w)
}

fn open_nested_with_view() -> (TestApp, Log, WindowId, Entity<Nested>) {
    let log: Log = Rc::default();
    let l = log.clone();
    let mut cx = TestApp::new();
    let handle = cx.open_window(SIZE, move |_, cx| cx.new(|_| Nested { depth: 0, log: l }));
    let (w, view) = (handle.id(), handle.root().clone());
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/a"));
    cx.drag_moved(w, Point { x: 50., y: 50. });
    cx.drain_events();
    (cx, log, w, view)
}

#[test]
fn a_folder_that_opened_under_a_still_pointer_opens_no_other() {
    let (mut cx, log, w) = open_nested();
    frames(&mut cx, 4.);
    assert_eq!(take(&log), ["opens 0"]);
    assert!(!cx.needs_frame(), "no clock runs for the folder that came under the pointer");
    // A window reports the pointer again after each layout.
    for _ in 0..3 {
        cx.drag_moved(w, Point { x: 50., y: 50. });
        cx.drain_events();
        frames(&mut cx, 1.);
    }
    assert!(take(&log).is_empty());
    assert!(cx.drag_released(w, Point { x: 50., y: 50. }));
    cx.drain_events();
    assert_eq!(take(&log), ["into 1"], "the drop is on what is under the pointer, as in Files");
}

#[test]
fn the_next_folder_opens_once_the_pointer_has_really_moved() {
    let (mut cx, log, w) = open_nested();
    frames(&mut cx, 1.);
    assert_eq!(take(&log), ["opens 0"]);
    for (x, y) in [(53., 50.), (58., 58.)] {
        cx.drag_moved(w, Point { x, y });
        cx.drain_events();
        frames(&mut cx, 2.);
        assert!(take(&log).is_empty(), "a hand that shakes is no move");
    }
    cx.drag_moved(w, Point { x: 59., y: 50. });
    cx.drain_events();
    frames(&mut cx, SPRING_LOAD_DELAY - 0.2);
    assert!(take(&log).is_empty(), "the time starts over");
    frames(&mut cx, 0.4);
    assert_eq!(take(&log), ["opens 1"]);
    frames(&mut cx, 3.);
    assert!(take(&log).is_empty());
}

/// The hand moves on while the folder opens, and is counted from where it was as it did.
#[test]
fn the_pointer_moves_on_from_where_the_folder_opened() {
    let (mut cx, log, w) = open_nested();
    while log.borrow().is_empty() {
        frames(&mut cx, 0.1);
    }
    assert_eq!(take(&log), ["opens 0"]);
    cx.drag_moved(w, Point { x: 56., y: 50. });
    frames(&mut cx, 0.3);
    cx.drag_moved(w, Point { x: 60., y: 50. });
    frames(&mut cx, SPRING_LOAD_DELAY + 0.3);
    assert_eq!(take(&log), ["opens 1"]);
}

/// Another program can put a folder under a pointer that rests on something else.
#[test]
fn a_folder_that_came_under_a_still_pointer_does_not_open() {
    let (mut cx, log, w, view) = open_nested_with_view();
    frames(&mut cx, 0.3);
    view.update(&mut cx, |this, cx| {
        this.depth = 7;
        cx.notify();
    });
    frames(&mut cx, 4.);
    assert!(take(&log).is_empty());
    cx.drag_moved(w, Point { x: 80., y: 50. });
    frames(&mut cx, SPRING_LOAD_DELAY + 0.3);
    assert_eq!(take(&log), ["opens 7"]);
}

/// A target with rows, where the test says which is under the pointer.
struct Rows(Log);

impl Render for Rows {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (over, dropped) = (self.0.clone(), self.0.clone());
        let on = |slot: &Option<DropSlot>| slot.as_ref().and_then(|s| s.on.clone()).unwrap_or_default();
        div()
            .id("rows")
            .size_full()
            .accepts_drops([DragItem::FILES])
            .on_drag_over(move |e: &DragOver, _, _| over.borrow_mut().push(format!("{:?} {}", e.phase, on(&e.slot))))
            .on_drop(move |e: &Dropped, _, _| dropped.borrow_mut().push(format!("into {}", on(&e.slot))))
    }
}

fn row(id: &'static str, index: usize) -> DropSlot {
    DropSlot { parent: None, index, on: Some(id.into()) }
}

fn over_rows() -> (TestApp, Log, WindowId, NodeId) {
    let log: Log = Rc::default();
    let l = log.clone();
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, move |_, cx| cx.new(|_| Rows(l))).id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    let rows = node(&cx, "rows");
    cx.backend_mut().set_drop_slot(rows, row("a1", 0));
    cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/a"));
    cx.drag_moved(w, STILL);
    frames(&mut cx, 0.5);
    assert_eq!(take(&log), ["Entered a1"]);
    (cx, log, w, rows)
}

const STILL: Point = Point { x: 50., y: 50. };

#[test]
fn rows_that_change_under_a_still_drag_move_its_mark() {
    let (mut cx, log, w, rows) = over_rows();
    cx.backend_mut().set_drop_slot(rows, row("a0", 0));
    cx.refresh_window(w);
    frames(&mut cx, 0.5);
    assert_eq!(take(&log), ["Moved a0"], "once, though the frames go on");
    assert!(!cx.needs_frame());
    assert!(cx.drag_released(w, STILL));
    cx.drain_events();
    assert_eq!(take(&log), ["Moved a0", "into a0"], "it was marked, so it takes the drop");
}

#[test]
fn a_release_on_a_row_not_marked_yet_drops_nothing() {
    let (mut cx, log, w, rows) = over_rows();
    cx.backend_mut().set_drop_slot(rows, row("a0", 0));
    assert!(!cx.drag_released(w, STILL), "a1 is what the user saw marked");
    cx.drain_events();
    assert!(!take(&log).iter().any(|l| l.starts_with("into")));
    assert_eq!(cx.backend_mut().take_settled(), [false], "the files stay with the other app");

    let (mut cx, log, w, rows) = over_rows();
    cx.backend_mut().set_drop_slot(rows, row("a1", 3));
    assert!(cx.drag_released(w, STILL), "the same row, with others above it now");
    cx.drain_events();
    assert_eq!(take(&log).last().unwrap(), "into a1");

    let (mut cx, log, w, rows) = over_rows();
    cx.backend_mut().set_drop_slot(rows, row("a0", 0));
    assert!(cx.drag_released(w, Point { x: 50., y: 20. }), "the pointer went to it");
    cx.drain_events();
    assert_eq!(take(&log).last().unwrap(), "into a0");
}

/// A row that came under the pointer takes no drop from a hand that shakes before it was marked on
/// screen, however many frames have gone by.
#[test]
fn a_hand_that_shakes_takes_no_row_not_marked_yet() {
    let shaken = Point { x: STILL.x + 1., y: STILL.y };
    let mut taken = Vec::new();
    for waited in 0..6 {
        let (mut cx, log, w, rows) = over_rows();
        cx.backend_mut().set_drop_slot(rows, row("a0", 0));
        cx.refresh_window(w);
        (0..waited).for_each(|_| cx.frame());
        let refused = cx.drag_refused();
        cx.drag_moved(w, shaken);
        assert!(!refused || cx.drag_refused(), "after {waited} frames the move made it count as marked");
        taken.push(cx.drag_released(w, shaken));
        cx.drain_events();
        assert_eq!(take(&log).last().is_some_and(|l| l == "into a0"), taken[waited]);
    }
    assert_eq!(taken, [false, false, false, false, true, true]);

    let (mut cx, _, w, rows) = over_rows();
    cx.backend_mut().set_drop_slot(rows, row("a0", 0));
    cx.drag_moved(w, shaken);
    assert!(!cx.drag_released(w, Point { x: 90., y: 50. }), "a move along the row marks it no sooner");

    // One pixel at a time goes somewhere in the end, and so does one big move.
    for step in [1., 20.] {
        let (mut cx, _, w, rows) = over_rows();
        cx.refresh_window(w);
        cx.frame();
        let mut at = STILL;
        while at.x < STILL.x + 9. {
            at.x += step;
            cx.drag_moved(w, at);
        }
        cx.backend_mut().set_drop_slot(rows, row("a0", 0));
        let to = Point { x: at.x + 20., y: at.y };
        assert!(cx.drag_released(w, to), "the pointer went to it");
    }
}

/// A release lands on what was marked on screen as the button went up, whatever came under the
/// pointer since, and nowhere when nothing was.
#[test]
fn a_release_lands_on_what_was_marked() {
    for to in [STILL, Point { x: STILL.x + 30., y: STILL.y }] {
        for (marked, scrolls) in
            [(Some("a1"), true), (Some("a2"), true), (Some("a1"), false), (None, true), (None, false)]
        {
            let (mut cx, log, w, rows) = over_rows();
            cx.backend_mut().set_drag_scrolls(scrolls);
            cx.drag_moved(w, STILL);
            cx.backend_mut().set_drop_slot(rows, row("a2", 1));
            cx.frame();
            let release = DropRelease { marked: marked.map(|on| (rows, Some(row(on, 1)))), ..Default::default() };
            show_release(&mut cx, release);
            assert_eq!(cx.drag_released(w, to), marked.is_some(), "{marked:?} marked, a2 under {to:?}");
            assert_eq!(cx.drag_refused(), marked.is_none(), "a refused drop is no drop on the window");
            cx.drain_events();
            let heard: Vec<_> = take(&log).into_iter().filter(|l| l.starts_with("into")).collect();
            assert_eq!(heard, marked.map(|on| format!("into {on}")).into_iter().collect::<Vec<_>>());
        }
    }
}

/// What is at rest under the pointer takes the drop though something else is marked still, or nothing
/// is. Only the target the drag is over does.
#[test]
fn a_release_lands_on_what_was_at_rest_under_the_pointer() {
    for marked in [Some("a1"), None] {
        for (over, seen) in [(true, "into a2"), (false, "into a1")] {
            let (mut cx, log, w, rows) = over_rows();
            cx.drag_moved(w, STILL);
            cx.backend_mut().set_drop_slot(rows, row("a2", 1));
            let node = if over { rows } else { NodeId(9999) };
            let release = DropRelease {
                seen: vec![(node, Some(row("a2", 1)))],
                marked: marked.map(|on| (rows, Some(row(on, 1)))),
                ..Default::default()
            };
            show_release(&mut cx, release);
            let lands = over || marked.is_some();
            assert_eq!(cx.drag_released(w, STILL), lands);
            assert_eq!(cx.drag_refused(), !lands);
            cx.drain_events();
            let heard: Vec<_> = take(&log).into_iter().filter(|l| l.starts_with("into")).collect();
            assert_eq!(heard, lands.then_some(seen).into_iter().collect::<Vec<_>>());
        }
    }
}

/// Files let go before their names are known land by the same rule.
#[test]
fn held_files_land_on_what_was_marked() {
    for marked in [Some("a1"), None] {
        let (mut cx, log, w, rows) = over_rows();
        cx.cancel_drag();
        cx.drain_events();
        take(&log);
        cx.await_external_drag(w, STILL, KeyModifiers::default());
        cx.backend_mut().set_drop_slot(rows, row("a2", 1));
        let release = DropRelease { marked: marked.map(|on| (rows, Some(row(on, 1)))), ..Default::default() };
        show_release(&mut cx, release);
        cx.hold_drop(w, STILL, KeyModifiers::default());
        cx.held_files(Some(DragItem::new(DragItem::FILES, "/a")), |_| panic!("not a drop on the window"));
        cx.drain_events();
        let heard: Vec<_> = take(&log).into_iter().filter(|l| l.starts_with("into")).collect();
        assert_eq!(heard, marked.map(|on| format!("into {on}")).into_iter().collect::<Vec<_>>());
    }
}

/// A hand that moves while the rows scroll did not choose the row that came under it.
#[test]
fn a_move_while_rows_scroll_waits_for_the_mark() {
    for (scrolls, taken) in [(true, false), (false, true)] {
        let (mut cx, _, w, rows) = over_rows();
        cx.backend_mut().set_drag_scrolls(scrolls);
        cx.drag_moved(w, STILL);
        cx.backend_mut().set_drop_slot(rows, row("a2", 1));
        assert_eq!(cx.drag_released(w, Point { x: 90., y: 50. }), taken, "scrolls: {scrolls}");
    }
}

/// Where files land shows before the other app has named them, and nothing opens for them.
#[test]
fn files_without_a_name_yet_show_where_they_land() {
    let (mut cx, log, w) = open_nested();
    cx.cancel_drag();
    cx.await_external_drag(w, STILL, KeyModifiers::default());
    assert!(cx.drag_has_target());
    frames(&mut cx, 3.);
    assert!(take(&log).is_empty(), "they can be the folder itself");
    cx.forget_awaited_drag();
    assert!(!cx.is_dragging());

    let (mut cx, log, w, rows) = over_rows();
    cx.forget_awaited_drag();
    assert!(cx.is_dragging(), "a drag with names goes on");
    cx.cancel_drag();
    for (now, into) in [("a1", vec!["into a1"]), ("a0", vec![])] {
        cx.backend_mut().set_drop_slot(rows, row("a1", 0));
        cx.await_external_drag(w, STILL, KeyModifiers::default());
        frames(&mut cx, 0.5);
        cx.backend_mut().set_drop_slot(rows, row(now, 0));
        cx.hold_drop(w, STILL, KeyModifiers::default());
        cx.held_files(Some(DragItem::new(DragItem::FILES, "/a")), |_| panic!("a target took them"));
        cx.drain_events();
        let heard: Vec<_> = take(&log).into_iter().filter(|l| l.starts_with("into")).collect();
        assert_eq!(heard, into, "marked on a1, released on {now}");
    }
}

/// A folder, where the keys decide, a trash that always moves, and an archive that only copies images.
struct Places;

impl Render for Places {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let place = |id: &'static str| {
            div().id(id).w_full().h(px(100.)).accepts_drops([DragItem::FILES]).on_drop(|_: &Dropped, _, _| ())
        };
        let trash = place("trash").refuses_drops(|item| item.id == "/fixed");
        v_flex()
            .size_full()
            .child(place("folder"))
            .child(trash.drop_action(|_| Some(DropAction::Move)))
            .child(place("archive").drop_action(|item| item.id.ends_with(".iso").then_some(DropAction::Copy)))
    }
}

#[test]
fn a_target_says_what_a_drop_does_while_the_drag_is_over_it() {
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, |_, cx| cx.new(|_| Places)).id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    let at = |y: f32| Point { x: 5., y };
    let (folder, trash, archive) = (at(50.), at(150.), at(250.));
    let action = |cx: &TestApp| cx.backend().drop_action();

    cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/a.iso"));
    for (place, does) in [
        (trash, Some(DropAction::Move)),
        (folder, None),
        (archive, Some(DropAction::Copy)),
        (trash, Some(DropAction::Move)),
    ] {
        cx.drag_moved(w, place);
        assert_eq!(action(&cx), does, "at {place:?}");
    }
    assert!(cx.drag_released(w, trash));
    assert_eq!(action(&cx), None, "the drag is over");

    cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/fixed"));
    cx.drag_moved(w, trash);
    assert_eq!(action(&cx), None, "refused");
    cx.drag_moved(w, archive);
    assert_eq!(action(&cx), None, "the keys decide for this one");
    cx.cancel_drag();

    cx.await_external_drag(w, trash, KeyModifiers::default());
    assert_eq!(action(&cx), Some(DropAction::Move), "before the files have a name");
    cx.forget_awaited_drag();
    assert_eq!(action(&cx), None, "they left");
}

/// One folder outlined as a whole, and one that takes nothing it is part of.
struct Whole;

impl Render for Whole {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let folder = |id: &'static str| {
            div().id(id).w_full().h(px(100.)).accepts_drops([DragItem::FILES]).on_drop(|_: &Dropped, _, _| ())
        };
        v_flex()
            .size_full()
            .child(folder("open").outline_drops())
            .child(folder("self").outline_drops().refuses_drops(|item| item.ids.iter().any(|id| id == "/self")))
    }
}

#[test]
fn a_target_is_outlined_only_while_it_takes_the_drop() {
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, |_, cx| cx.new(|_| Whole)).id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    let (open, own) = (Point { x: 5., y: 50. }, Point { x: 5., y: 150. });
    for (file, at, outlined) in [("/a", open, Some("open")), ("/a", own, Some("self")), ("/self", own, None)] {
        let outlined = outlined.map(|id| node(&cx, id));
        cx.begin_external_drag(w, DragItem::new(DragItem::FILES, file));
        cx.drag_moved(w, at);
        assert_eq!(cx.backend().outlined(), outlined, "{file} at {at:?}");
        assert_eq!(cx.drag_released(w, at), outlined.is_some());
        assert_eq!(cx.backend().outlined(), None, "the drag is over");
        cx.drain_events();
    }
    cx.backend_mut().take_settled();
    for (file, taken) in [("/a", true), ("/self", false)] {
        cx.hold_drop(w, own, KeyModifiers::default());
        cx.held_files(Some(DragItem::new(DragItem::FILES, file)), |_| panic!("no other target gets them"));
        cx.drain_events();
        assert_eq!(cx.backend_mut().take_settled(), [taken], "{file}, known after the release");
    }
}

/// A folder that is outlined, named or not.
struct Named {
    name: Option<&'static str>,
    accepts: bool,
    log: Log,
}

impl Named {
    fn open(name: Option<&'static str>, accepts: bool) -> (TestApp, Log, WindowId) {
        let mut cx = TestApp::new();
        let log = Log::default();
        let l = log.clone();
        let w = cx.open_window(SIZE, |_, cx| cx.new(|_| Named { name, accepts, log: l })).id();
        cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
        (cx, log, w)
    }
}

impl Render for Named {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        let mut folder = div()
            .id("folder")
            .size_full()
            .outline_drops()
            .drop_action(|_| Some(DropAction::Move))
            .on_drop(move |e: &Dropped, _, _| log.borrow_mut().push(format!("{:?} {:?}", e.destination, e.action)));
        if self.accepts {
            folder = folder.accepts_drops([DragItem::FILES]);
        }
        match self.name {
            Some(name) => folder.drop_destination(name),
            None => folder,
        }
    }
}

/// The element outlined takes the drop if it still takes files, under the name it was drawn with.
#[test]
fn a_release_misses_a_target_that_leads_elsewhere_now() {
    for (drawn, name, accepts, lands) in [
        (Some("/a"), Some("/a"), true, true),
        (Some("/a"), Some("/b"), true, false),
        (Some("/a"), None, true, false),
        (Some("/a"), Some(""), true, false),
        (None, Some("/a"), true, false),
        (None, Some(""), true, true),
        (Some("/a"), Some("/a"), false, false),
    ] {
        for seen in [false, true] {
            let (mut cx, log, w) = Named::open(name, accepts);
            let at = Point { x: 5., y: 50. };
            let folder = node(&cx, "folder");
            cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/f"));
            cx.drag_moved(w, at);
            let what = format!("drawn as {drawn:?}, now {name:?}, accepts: {accepts}, seen: {seen}");
            let place = (folder, None);
            show_release(
                &mut cx,
                DropRelease {
                    seen: if seen { vec![place.clone()] } else { vec![] },
                    marked: (!seen).then_some(place),
                    painted: vec![painted(w, folder, DragItem::FILES, drawn)],
                },
            );
            // A target that takes no files is not under the pointer for the drag, only marked.
            let lands = lands && (accepts || !seen);
            assert_eq!(cx.drag_released(w, at), lands, "{what}");
            if accepts || !seen {
                assert_eq!(cx.drag_refused(), !lands, "{what}: no drop on the window either");
            }
            cx.drain_events();
            assert_eq!(take(&log).len(), usize::from(lands), "{what}");
        }
    }
}

/// A target nothing marked is held to its name as well. Without one it is one place.
#[test]
fn a_release_on_a_plain_target_goes_by_its_name() {
    for (drawn, name, lands) in [
        (Some("/a"), Some("/a"), true),
        (Some("/a"), Some("/b"), false),
        (Some("/a"), None, false),
        (None, Some("/a"), false),
        (None, Some(""), true),
        (None, None, true),
    ] {
        for held in [false, true] {
            let mut cx = TestApp::new();
            let log = Log::default();
            let l = log.clone();
            let w = cx.open_window(SIZE, |_, cx| cx.new(|_| Plain(name, l))).id();
            cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
            let folder = node(&cx, "folder");
            let at = Point { x: 5., y: 50. };
            let painted = vec![painted(w, folder, DragItem::FILES, drawn)];
            if held {
                show_release(&mut cx, DropRelease { painted, ..Default::default() });
                cx.hold_drop(w, at, KeyModifiers::default());
                cx.held_files(Some(DragItem::new(DragItem::FILES, "/f")), |_| panic!("no drop on the window either"));
            } else {
                cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/f"));
                cx.drag_moved(w, at);
                show_release(&mut cx, DropRelease { painted, ..Default::default() });
                assert_eq!(cx.drag_released(w, at), lands);
                assert_eq!(cx.drag_refused(), !lands);
            }
            cx.drain_events();
            assert_eq!(take(&log).len(), usize::from(lands), "drawn as {drawn:?}, now {name:?}, held: {held}");
        }
    }
}

/// A folder in a zone, each under its name.
struct Zoned {
    zone: Option<&'static str>,
    folder: Option<&'static str>,
    log: Log,
}

impl Render for Zoned {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let target = |id: &'static str, name: Option<&'static str>| {
            let log = self.log.clone();
            let d = div().id(id).w_full().accepts_drops([DragItem::FILES]);
            let d = d.on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(id.into()));
            match name {
                Some(name) => d.drop_destination(name),
                None => d,
            }
        };
        target("zone", self.zone).h_full().child(target("folder", self.folder).h(px(100.)))
    }
}

/// A target with a name takes no drop that was on another one on screen, nor does any target one that
/// was on a name.
#[test]
fn a_name_takes_only_the_drops_on_its_own_target() {
    // What was painted at the pointer, topmost first.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum At {
        Zone,
        Folder(Option<&'static str>),
        Gone(Option<&'static str>),
        OtherKind,
        OtherWindow,
    }
    use At::*;
    type Name = Option<&'static str>;
    const F: Name = Some("/f");
    const Z: Name = Some("/z");
    let cases: [(Name, Name, f32, &[At], bool); 13] = [
        (Z, F, 200., &[Zone], true),
        (Z, F, 200., &[Folder(F), Zone], false),
        (Z, None, 200., &[Folder(None), Zone], false),
        (Z, F, 200., &[Gone(Some("/g")), Zone], false),
        (Z, F, 200., &[Gone(None), Zone], false),
        (Z, F, 200., &[OtherKind, Zone], true),
        (Z, F, 200., &[OtherWindow, Zone], true),
        (Z, F, 200., &[], false),
        (None, F, 200., &[Folder(F), Zone], false),
        (None, F, 200., &[Gone(None), Zone], true),
        (Z, F, 50., &[Folder(F), Zone], true),
        (Z, F, 50., &[Zone], false),
        (Z, None, 50., &[Folder(None), Zone], true),
    ];
    for ((zone, folder, y, shown, lands), rests) in cases.into_iter().flat_map(|c| [(c, false), (c, true)]) {
        let mut cx = TestApp::new();
        let log = Log::default();
        let l = log.clone();
        let w = cx.open_window(SIZE, |_, cx| cx.new(|_| Zoned { zone, folder, log: l })).id();
        cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
        let nodes = (node(&cx, "zone"), node(&cx, "folder"));
        let shows = |at: &At| match *at {
            Zone => painted(w, nodes.0, DragItem::FILES, zone),
            Folder(name) => painted(w, nodes.1, DragItem::FILES, name),
            Gone(name) => painted(w, NodeId(9999), DragItem::FILES, name),
            OtherKind => painted(w, NodeId(9999), "tab", Some("/g")),
            OtherWindow => painted(WindowId(9999), NodeId(9999), DragItem::FILES, Some("/g")),
        };
        let at = Point { x: 5., y };
        cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/x"));
        cx.drag_moved(w, at);
        let seen = if rests { vec![(nodes.1, None), (nodes.0, None)] } else { Vec::new() };
        let painted = shown.iter().map(shows).collect();
        show_release(&mut cx, DropRelease { seen, painted, ..Default::default() });
        let what = format!("zone {zone:?}, folder {folder:?}, {shown:?} shown, at {y}, at rest: {rests}");
        assert_eq!(cx.drag_released(w, at), lands, "{what}");
        assert_eq!(cx.drag_refused(), !lands, "{what}");
        cx.drain_events();
        let target = if y < 100. { "folder" } else { "zone" };
        assert_eq!(take(&log), if lands { vec![target] } else { vec![] }, "{what}");
    }
}

struct Plain(Option<&'static str>, Log);

impl Render for Plain {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.1.clone();
        let folder = div().id("folder").size_full().accepts_drops([DragItem::FILES]);
        let folder = folder.on_drop(move |e: &Dropped, _, _| log.borrow_mut().push(format!("{:?}", e.destination)));
        match self.0 {
            Some(name) => folder.drop_destination(name),
            None => folder,
        }
    }
}

/// A trash hears that the other app let its files only be copied, and a folder where it was drawn as
/// leading.
#[test]
fn a_drop_names_its_destination_and_what_was_agreed() {
    for (name, agreed, says) in [
        (Some("/a"), Some(DropAction::Copy), r#"Some("/a") Some(Copy)"#),
        (Some("/a"), Some(DropAction::Move), r#"Some("/a") Some(Move)"#),
        (Some(""), None, "None None"),
        (None, None, "None None"),
    ] {
        let (mut cx, log, w) = Named::open(name, true);
        cx.backend_mut().set_agreed_action(agreed);
        let at = Point { x: 5., y: 50. };
        cx.begin_external_drag(w, DragItem::new(DragItem::FILES, "/f"));
        cx.drag_moved(w, at);
        assert!(cx.drag_released(w, at));
        cx.drain_events();
        assert_eq!(take(&log), [says]);

        cx.hold_drop(w, at, KeyModifiers::default());
        cx.held_files(Some(DragItem::new(DragItem::FILES, "/f")), |_| panic!("no other target gets them"));
        cx.drain_events();
        assert_eq!(take(&log), [says], "files that came after the release");
    }
}

/// A named folder in a named zone. Rows can be dragged onto either, and the folder is one.
struct Shelf {
    /// Whether the folder shows, and whether what it lies in does.
    shows: (bool, bool),
    log: Log,
}

impl Shelf {
    fn open(shows: (bool, bool)) -> (TestApp, Log, WindowId) {
        let mut cx = TestApp::new();
        let log = Log::default();
        let l = log.clone();
        let handle = cx.open_window(SIZE, |_, cx| cx.new(|_| Shelf { shows, log: l }));
        cx.backend_mut().set_window_frame(handle.id(), Rect::new(0., 0., 400., 300.));
        (cx, log, handle.id())
    }
}

impl Render for Shelf {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let target = |id: &'static str| {
            let log = self.log.clone();
            let d = div().id(id).w_full().accepts_drops(["row"]).drop_destination(id);
            d.on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(id.into()))
        };
        let mut folder = target("folder").h(px(100.)).draggable(DragItem::new("row", "folder"));
        let mut around = div().w_full();
        if !self.shows.0 {
            folder = folder.invisible();
        }
        if !self.shows.1 {
            around = around.invisible();
        }
        target("zone").h_full().child(around.child(folder))
    }
}

/// A folder dragged within its own bounds is no target of that drag: what it lies in takes the drop,
/// though the screen showed the folder on top.
#[test]
fn a_folder_let_go_on_itself_lands_in_what_it_lies_in() {
    let (mut cx, log, w) = Shelf::open((true, true));
    let (zone, folder) = (node(&cx, "zone"), node(&cx, "folder"));
    drag(&mut cx, folder, GesturePhase::Began, 24., 20.);
    drag(&mut cx, folder, GesturePhase::Changed, 40., 50.);
    let painted = vec![painted(w, folder, "row", Some("folder")), painted(w, zone, "row", Some("zone"))];
    show_release(&mut cx, DropRelease { painted, ..Default::default() });
    drag(&mut cx, folder, GesturePhase::Ended, 40., 50.);
    cx.drain_events();
    assert_eq!(take(&log), ["zone"]);
}

/// A target that is invisible, or lies in something that is, takes no drop, and the one under it does.
#[test]
fn an_invisible_target_takes_no_drop() {
    let at = Point { x: 5., y: 50. };
    for (shows, lands) in [((true, true), "folder"), ((false, true), "zone"), ((true, false), "zone")] {
        let (mut cx, log, w) = Shelf::open(shows);
        cx.begin_external_drag(w, DragItem::new("row", "x"));
        cx.drag_moved(w, at);
        assert!(cx.drag_released(w, at));
        cx.drain_events();
        assert_eq!(take(&log), [lands], "{shows:?}");
    }
}

/// One that was marked on screen and is invisible by the time nd hears of the release takes no drop, nor
/// does another in its place.
#[test]
fn a_marked_target_that_turned_invisible_takes_no_drop() {
    let (mut cx, log, w) = Shelf::open((false, true));
    let (zone, folder) = (node(&cx, "zone"), node(&cx, "folder"));
    let at = Point { x: 5., y: 50. };
    cx.begin_external_drag(w, DragItem::new("row", "x"));
    cx.drag_moved(w, at);
    let painted = vec![painted(w, folder, "row", Some("folder")), painted(w, zone, "row", Some("zone"))];
    show_release(&mut cx, DropRelease { marked: Some((folder, None)), painted, ..Default::default() });
    assert!(!cx.drag_released(w, at));
    assert!(cx.drag_refused());
    cx.drain_events();
    assert!(take(&log).is_empty());
}

/// A card and a folder, which takes the card away as it springs open.
struct Opens {
    opened: bool,
    does: Option<DropAction>,
    log: Log,
    /// What the folder hears while the drag is over it.
    over: Log,
}

impl Render for Opens {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (log, does, me, over) = (self.log.clone(), self.does, cx.weak_entity(), self.over.clone());
        let card = div().id("card").w(px(80.)).h(px(60.)).draggable(DragItem::new("note", "card"));
        let folder = div()
            .id("folder")
            .absolute()
            .left(px(200.))
            .top(px(100.))
            .w(px(80.))
            .h(px(60.))
            .accepts_drops(["note"])
            .drop_action(move |_| does)
            .on_spring_load(move |_: &SpringLoaded, _, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.opened = true;
                    cx.notify();
                });
            })
            .on_drag_over(move |e: &DragOver, _, _| {
                over.borrow_mut().push(format!("{:?}, copy key {}", e.phase, e.modifiers == copy_key(true)));
            })
            .on_drop(move |e: &Dropped, _, _| {
                log.borrow_mut().push(format!("copy key {}, {:?}", e.modifiers == copy_key(true), e.action));
            });
        div().size_full().relative().when(!self.opened, |d| d.child(card)).child(folder)
    }
}

/// The keys held, with or without the one that asks for a copy.
fn copy_key(held: bool) -> KeyModifiers {
    let mac = cfg!(target_os = "macos");
    KeyModifiers { control: held && !mac, alt: held && mac, ..Default::default() }
}

/// The keys at the release count for the app's own drag, whether its source is there to report them
/// or went as a folder opened, and nothing has to move after they changed.
#[test]
fn an_own_drag_drops_with_the_keys_of_its_release() {
    let does = [None, Some(DropAction::Move), Some(DropAction::Copy)];
    for (springs, before, after, does) in [false, true]
        .into_iter()
        .flat_map(|s| [(true, true), (false, true), (true, false), (false, false)].map(|(b, a)| (s, b, a)))
        .flat_map(|(s, b, a)| does.map(|does| (s, b, a, does)))
    {
        let log = Log::default();
        let l = log.clone();
        let mut cx = TestApp::new();
        let w = cx
            .open_window(SIZE, move |_, cx| cx.new(|_| Opens { opened: false, does, log: l, over: Log::default() }))
            .id();
        cx.backend_mut().set_window_frame(w, Rect::new(100., 50., 400., 300.));
        let (card, start, to) = (node(&cx, "card"), Point { x: 20., y: 20. }, Point { x: 240., y: 130. });
        let event = |phase, position, held| DragEvent {
            phase,
            start,
            position,
            translation: Point::default(),
            velocity: Point::default(),
            modifiers: copy_key(held),
        };
        cx.emit(card, event(GesturePhase::Began, start, before));
        cx.emit(card, event(GesturePhase::Changed, to, before));
        cx.drain_events();
        if springs {
            frames(&mut cx, 1.);
            assert!(!cx.backend().is_live(card), "the folder opened");
            cx.drag_pointer(w, to, copy_key(after), true);
        } else {
            cx.emit(card, event(GesturePhase::Ended, to, after));
        }
        cx.drain_events();
        let by_keys = if after { DropAction::Copy } else { DropAction::Move };
        let action = if cfg!(target_os = "macos") && after { by_keys } else { does.unwrap_or(by_keys) };
        let says = format!("copy key {after}, {:?}", Some(action));
        assert_eq!(take(&log), [says], "sprang open: {springs}, held before: {before}, target: {does:?}");
    }
}

/// What is under a drag of the app's own hears of a key at once, with the pointer still, whether its
/// source is there or went as a folder opened.
#[test]
fn a_target_hears_the_keys_change_under_a_still_pointer() {
    for springs in [false, true] {
        let (log, over) = (Log::default(), Log::default());
        let (l, o) = (log.clone(), over.clone());
        let mut cx = TestApp::new();
        let w =
            cx.open_window(SIZE, move |_, cx| cx.new(|_| Opens { opened: false, does: None, log: l, over: o })).id();
        cx.backend_mut().set_window_frame(w, Rect::new(100., 50., 400., 300.));
        let card = node(&cx, "card");
        assert_eq!(cx.drag_pointer_window(), None);
        cx.drag_keys_changed(copy_key(true));
        drag_from(&mut cx, card, GesturePhase::Began, ON_CARD, ON_CARD);
        cx.drain_events();
        cx.drag_keys_changed(copy_key(true));
        cx.drain_events();
        assert!(take(&over).is_empty(), "nothing is under the pointer");
        drag_from(&mut cx, card, GesturePhase::Changed, ON_CARD, ON_FOLDER);
        cx.drain_events();
        assert_eq!(cx.drag_pointer_window(), Some(w));
        if springs {
            // A key does not start the folder's delay again.
            frames(&mut cx, 0.4);
            cx.drag_keys_changed(copy_key(true));
            cx.drag_keys_changed(copy_key(false));
            frames(&mut cx, 0.4);
            assert!(!cx.backend().is_live(card), "the folder opened");
        }
        take(&over);
        for held in [true, false, true] {
            cx.drag_keys_changed(copy_key(held));
            cx.drag_keys_changed(copy_key(held));
            cx.drain_events();
            assert_eq!(take(&over), [format!("Moved, copy key {held}")], "sprang open: {springs}");
        }
        cx.cancel_drag();
        cx.drain_events();
        take(&over);

        cx.begin_external_drag(w, DragItem::new("note", "/a"));
        cx.drag_moved(w, ON_FOLDER);
        cx.drain_events();
        take(&over);
        cx.drag_keys_changed(copy_key(true));
        cx.drain_events();
        assert!(take(&over).is_empty(), "another app's drag brings its keys itself");
        assert_eq!(cx.drag_pointer_window(), None);
        assert!(take(&log).is_empty());
    }
}

/// The platform still tells a list that went during its rows' drag that the drag is over.
#[test]
fn a_native_drag_ends_though_its_source_has_gone() {
    let (mut cx, log, w, _, card) = over_folder(false);
    let at = |phase, x, y| DragSource {
        item: DragItem::new("note", "card"),
        phase,
        at: DragPoint::Screen(Point { x, y }),
        native: true,
        modifiers: KeyModifiers::default(),
    };
    cx.cancel_drag();
    cx.emit(card, at(GesturePhase::Began, 120., 70.));
    cx.drain_events();
    cx.drag_moved(w, ON_FOLDER);
    cx.drain_events();
    frames(&mut cx, 1.);
    assert!(!cx.backend().is_live(card), "the folder opened");
    cx.drag_exited();
    assert!(cx.is_dragging());
    cx.emit(card, at(GesturePhase::Ended, 20., 900.));
    cx.drain_events();
    assert!(!cx.is_dragging());
    assert!(take(&log).is_empty());
}

/// A drag of a card over a folder, which has sprung open and taken the card away or has not. The second
/// window has a folder at the same place.
fn over_folder(springs: bool) -> (TestApp, Log, WindowId, WindowId, NodeId) {
    let log = Log::default();
    let mut cx = TestApp::new();
    let mut open = |x: f32| {
        let l = log.clone();
        let w = cx
            .open_window(SIZE, move |_, cx| {
                cx.new(|_| Opens { opened: false, does: None, log: l, over: Log::default() })
            })
            .id();
        cx.backend_mut().set_window_frame(w, Rect::new(x, 50., 400., 300.));
        w
    };
    let (other, w) = (open(600.), open(100.));
    let card = node_in(&cx, w, "card");
    drag_from(&mut cx, card, GesturePhase::Began, ON_CARD, ON_CARD);
    drag_from(&mut cx, card, GesturePhase::Changed, ON_CARD, ON_FOLDER);
    cx.drain_events();
    if springs {
        frames(&mut cx, 1.);
    }
    assert_eq!(cx.backend().is_live(card), !springs);
    assert!(cx.is_dragging());
    (cx, log, w, other, card)
}

const ON_CARD: Point = Point { x: 20., y: 20. };
const ON_FOLDER: Point = Point { x: 240., y: 130. };

fn node_in(cx: &TestApp, window: WindowId, test_id: &str) -> NodeId {
    let tree = cx.semantic_window(window).expect("window");
    tree.root.iter().find(|n| n.test_id.as_deref() == Some(test_id)).map(|n| n.id).expect(test_id)
}

/// Whatever ends a drag, it drops nothing there and nothing later: not on the click that follows, nor
/// with what its source still reports.
#[test]
fn an_own_drag_ends_wherever_its_button_goes_up() {
    let escape = Keystroke::parse("escape").expect("a key");
    for (springs, end) in
        [false, true].into_iter().flat_map(|s| ["outside", "unseen", "focus", "closed", "escape"].map(|end| (s, end)))
    {
        let (mut cx, log, w, other, card) = over_folder(springs);
        let outside = Point { x: -40., y: -40. };
        match end {
            "outside" if springs => cx.drag_pointer(w, outside, KeyModifiers::default(), true),
            "outside" => drag_from(&mut cx, card, GesturePhase::Ended, ON_CARD, outside),
            "unseen" => {
                cx.events().press_lost();
                // Before the app has heard of the loss.
                cx.drag_pointer(w, ON_FOLDER, KeyModifiers::default(), true);
            }
            "focus" => {
                cx.window_deactivated(other);
                cx.drain_events();
                assert!(cx.is_dragging(), "another window's focus is not the drag's");
                cx.window_deactivated(w);
            }
            "closed" => {
                cx.close_window(other);
                assert!(cx.is_dragging(), "nor is its closing");
                cx.close_window(w);
            }
            _ => assert_eq!(cx.dispatch_keystroke(w, &escape), KeyDispatch::Handled),
        }
        cx.drain_events();
        assert!(!cx.is_dragging(), "{end}, sprang open: {springs}");
        let clicked = if end == "closed" { other } else { w };
        cx.drag_pointer(clicked, ON_FOLDER, KeyModifiers::default(), false);
        cx.drag_pointer(clicked, ON_FOLDER, KeyModifiers::default(), true);
        drag_from(&mut cx, card, GesturePhase::Ended, ON_CARD, ON_FOLDER);
        cx.drain_events();
        assert!(take(&log).is_empty(), "{end}, sprang open: {springs}");
    }
}

/// A press ends the drag it finds, and no other: a release already on its way still lands, and a drag
/// that begins after the press goes on.
#[test]
fn a_press_ends_only_the_drag_it_finds() {
    let (mut cx, log, w, _, card) = over_folder(false);
    let queued = |cx: &TestApp, phase, position| {
        cx.events().emitter(card).emit(DragEvent {
            phase,
            start: ON_CARD,
            position,
            translation: Point::default(),
            velocity: Point::default(),
            modifiers: KeyModifiers::default(),
        });
    };
    queued(&cx, GesturePhase::Ended, ON_FOLDER);
    cx.events().press_lost();
    cx.drain_events();
    assert_eq!(take(&log).len(), 1, "it was let go on the folder before the press");

    drag_from(&mut cx, card, GesturePhase::Began, ON_CARD, ON_CARD);
    cx.drain_events();
    cx.events().press_lost();
    queued(&cx, GesturePhase::Began, ON_CARD);
    cx.drain_events();
    assert!(cx.is_dragging());
    drag_from(&mut cx, card, GesturePhase::Ended, ON_CARD, ON_FOLDER);
    cx.drain_events();
    assert_eq!(take(&log).len(), 1);

    cx.begin_external_drag(w, DragItem::new("note", "/a"));
    cx.window_deactivated(w);
    cx.events().press_lost();
    cx.drain_events();
    assert!(cx.is_dragging(), "another app's drag ends as that app says");

    let (mut cx, _, w, _, card) = over_folder(false);
    let source = |phase, native| DragSource {
        item: DragItem::new("note", "card"),
        phase,
        at: DragPoint::Window(ON_CARD),
        native,
        modifiers: KeyModifiers::default(),
    };
    cx.emit(card, source(GesturePhase::Began, true));
    cx.drain_events();
    cx.window_deactivated(w);
    cx.drain_events();
    assert!(cx.is_dragging(), "the platform's own drag can take the keyboard with it");
}

/// With a backend that follows the button, what a source reports counts for the press it was made in, be
/// it a gesture or a widget that drags rows.
#[test]
fn a_source_drags_only_from_a_press_that_is_held() {
    let report = |cx: &TestApp, card, gesture: bool, phase, at| {
        let (emit, modifiers) = (cx.events().emitter(card), KeyModifiers::default());
        if gesture {
            let (translation, velocity) = (Point::default(), Point::default());
            emit.emit(DragEvent { phase, start: ON_CARD, position: at, translation, velocity, modifiers });
        } else {
            let item = DragItem::new("note", "card");
            emit.emit(DragSource { item, phase, at: DragPoint::Window(at), native: false, modifiers });
        }
    };
    for gesture in [true, false] {
        let (mut cx, log, _, _, card) = over_folder(false);
        cx.cancel_drag();
        let queue = cx.events().clone();
        queue.press_down(1, false);
        queue.press_up(1, 1);
        queue.settle_press();
        report(&cx, card, gesture, GesturePhase::Began, ON_CARD);
        cx.drain_events();
        assert!(!cx.is_dragging(), "the button is up, gesture: {gesture}");

        queue.press_down(1, false);
        report(&cx, card, gesture, GesturePhase::Began, ON_CARD);
        report(&cx, card, gesture, GesturePhase::Changed, ON_FOLDER);
        queue.press_down(1, false);
        queue.press_up(1, 1);
        report(&cx, card, gesture, GesturePhase::Ended, ON_FOLDER);
        cx.drain_events();
        assert!(!cx.is_dragging(), "gesture: {gesture}");
        assert!(take(&log).is_empty(), "the release is another press's, gesture: {gesture}");

        queue.settle_press();
        queue.press_down(1, false);
        report(&cx, card, gesture, GesturePhase::Began, ON_CARD);
        report(&cx, card, gesture, GesturePhase::Changed, ON_FOLDER);
        queue.press_up(1, 1);
        report(&cx, card, gesture, GesturePhase::Ended, ON_FOLDER);
        cx.drain_events();
        assert_eq!(take(&log).len(), 1, "gesture: {gesture}");
    }
}

/// What the screen showed at a release counts for the drag of that press alone, however many releases
/// the app hears of at once.
#[test]
fn a_release_counts_for_its_own_press() {
    let (mut cx, log, w, _, card) = over_folder(false);
    let folder = node_in(&cx, w, "folder");
    let on_folder = || DropRelease { marked: Some((folder, None)), ..Default::default() };
    cx.cancel_drag();
    let queue = cx.events().clone();
    queue.press_down(1, false);
    let report = |phase, at| {
        let (item, modifiers) = (DragItem::new("note", "card"), KeyModifiers::default());
        queue.emitter(card).emit(DragSource { item, phase, at: DragPoint::Window(at), native: false, modifiers });
    };
    report(GesturePhase::Began, ON_CARD);
    report(GesturePhase::Changed, ON_FOLDER);
    queue.press_up(1, 1);
    report(GesturePhase::Ended, ON_CARD);
    queue.press_down(1, false);
    queue.press_up(1, 2);
    cx.backend_mut().set_drop_release(1, on_folder());
    cx.backend_mut().set_drop_release(2, DropRelease::default());
    cx.drain_events();
    assert_eq!(take(&log).len(), 1, "the click's release is another one");

    cx.backend_mut().set_drop_release(2, on_folder());
    cx.begin_external_drag(w, DragItem::new("note", "/a"));
    cx.drag_moved(w, ON_CARD);
    assert!(!cx.drag_released(w, ON_CARD), "nothing told of the release of this drag");
    cx.drain_events();
    assert!(take(&log).is_empty());
}

/// A cover on a page, which is invisible until it is `shown`.
struct Paged {
    shown: Rc<std::cell::Cell<bool>>,
    log: Log,
}

impl Render for Paged {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let target = |id: &'static str| {
            let log = self.log.clone();
            let d = div().id(id).accepts_drops(["row"]);
            d.on_drop(move |_: &Dropped, _, _| log.borrow_mut().push(id.into()))
        };
        let page = div()
            .id("page")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(cover("c").child(target("cover").w(px(300.)).h(px(200.))));
        div().relative().size_full().child(target("under").size_full()).child(if self.shown.get() {
            page
        } else {
            page.invisible()
        })
    }
}

/// No backend shows an overlay that lies in something invisible, so a drop goes to what is under it.
#[test]
fn a_cover_on_an_invisible_page_takes_no_drop() {
    let (shown, log) = (Rc::new(std::cell::Cell::new(false)), Log::default());
    let (s, l) = (shown.clone(), log.clone());
    let mut cx = TestApp::new();
    let w = cx.open_window(SIZE, |_, cx| cx.new(|_| Paged { shown: s, log: l })).id();
    cx.backend_mut().set_window_frame(w, Rect::new(0., 0., 400., 300.));
    let at = Point { x: 50., y: 50. };
    for (shows, lands) in [(false, "under"), (true, "cover"), (false, "under")] {
        shown.set(shows);
        cx.refresh_window(w);
        cx.run_until_idle();
        cx.begin_external_drag(w, DragItem::new("row", "x"));
        cx.drag_moved(w, at);
        assert!(cx.drag_released(w, at));
        cx.drain_events();
        assert_eq!(take(&log), [lands], "page shown: {shows}");
    }
}
