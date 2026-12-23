//! An action dispatched from inside an event handler (a button's click) reaches listeners that
//! need the window, which that handler holds, and they can move focus.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nd_gpui::gpui::{self, actions};
use nd_ui::semantics::SemanticAction;
use nd_ui::test_app::TestApp;
use nd_ui::*;

actions!(dispatch_test, [Go]);

struct View {
    ran: Rc<Cell<u32>>,
}

impl Render for View {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ran = self.ran.clone();
        v_flex()
            .on_action(cx.listener(move |_, _: &Go, window, cx| {
                ran.set(ran.get() + 1);
                window.focus_id(cx, "field");
            }))
            .child(button("go", "Go").on_click(|_: &ClickEvent, window, cx| {
                cx.dispatch_action(window.id(), &Go);
            }))
            .child(div().id("field").focusable())
    }
}

fn node(cx: &TestApp, test_id: &str) -> NodeId {
    cx.semantic_tree().nodes().find(|(_, n)| n.test_id.as_deref() == Some(test_id)).map(|(_, n)| n.id).expect(test_id)
}

#[test]
fn a_click_can_dispatch_an_action_that_needs_the_window_and_focus() {
    let ran = Rc::new(Cell::new(0));
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| View { ran: ran.clone() }));
    let go = node(&cx, "go");
    cx.perform(go, &SemanticAction::Click).expect("click");
    cx.run_until_idle();
    assert_eq!(ran.get(), 1, "the listener ran once the click handler returned");
    assert_eq!(cx.focused(window.id()), Some(node(&cx, "field")), "and its focus request landed");
}

actions!(dispatch_test, [Pick, First, Second, Nested, Save]);

/// A menu's focused row, whose Return dispatches the row's own actions to listeners around it.
struct Menu {
    ran: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for Menu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let log = |name: &'static str| {
            let ran = self.ran.clone();
            move || ran.borrow_mut().push(name)
        };
        let (picked, first, second, nested) = (log("pick"), log("first"), log("second"), log("nested"));
        let save = log("save");
        v_flex()
            .on_action(cx.listener(move |_, _: &First, window, cx| {
                cx.dispatch_action(window.id(), &Nested);
                first();
            }))
            .on_action(cx.listener(move |_, _: &Second, _, _| second()))
            .on_action(cx.listener(move |_, _: &Nested, _, _| nested()))
            .on_action(cx.listener(move |_, _: &Save, _, _| save()))
            .child(button("both", "Both").on_click(|_: &ClickEvent, window, cx| {
                cx.dispatch_action(window.id(), &First);
                cx.dispatch_action(window.id(), &Second);
            }))
            .child(button("save", "Save").on_click(|_: &ClickEvent, window, cx| {
                cx.dispatch_action(window.id(), &Save);
                cx.close_window(window.id());
            }))
            .child(div().id("row").focusable().key_context("Row").on_action(move |_: &Pick, window, cx| {
                assert!(cx.dispatch_action(window.id(), &First));
                assert!(cx.dispatch_action(window.id(), &Second));
                picked();
            }))
    }
}

/// Dispatched from a key press, with no native event behind it to drain the queue.
#[test]
fn actions_dispatched_by_an_actions_handler_run_after_it_in_order() {
    let ran = Rc::new(RefCell::new(Vec::new()));
    let mut cx = TestApp::new();
    cx.bind_keys([KeyBinding::new("enter", Pick, Some("Row"))]);
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Menu { ran: ran.clone() })).id();
    assert!(cx.focus_id(window, "row"));
    cx.dispatch_keystroke(window, &Keystroke::parse("enter").expect("key"));
    assert_eq!(*ran.borrow(), ["pick", "first", "second", "nested"]);
}

fn open_menu() -> (TestApp, WindowHandle<Menu>, Rc<RefCell<Vec<&'static str>>>) {
    let ran = Rc::new(RefCell::new(Vec::new()));
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Menu { ran: ran.clone() }));
    cx.run_until_idle();
    (cx, window, ran)
}

#[test]
fn actions_dispatched_by_a_click_run_in_the_order_a_key_press_runs_them() {
    let (mut cx, _, ran) = open_menu();
    let both = node(&cx, "both");
    cx.perform(both, &SemanticAction::Click).expect("click");
    cx.run_until_idle();
    assert_eq!(*ran.borrow(), ["first", "second", "nested"]);
}

#[test]
fn an_action_runs_before_the_close_asked_for_after_it() {
    let (mut cx, window, ran) = open_menu();
    let id = window.id();
    let (saved, late) = window.root().update(&mut cx, |_, cx| {
        let saved = cx.dispatch_action(id, &Save);
        cx.close_window(id);
        (saved, cx.dispatch_action(id, &Second))
    });
    cx.run_until_idle();
    assert_eq!((saved, late), (true, true));
    assert_eq!(*ran.borrow(), ["save"], "the action after the close finds no window");
    assert_eq!(cx.window_ids().count(), 0);

    let (mut cx, _, ran) = open_menu();
    let save = node(&cx, "save");
    cx.perform(save, &SemanticAction::Click).expect("click");
    cx.run_until_idle();
    assert_eq!(*ran.borrow(), ["save"], "from a click, whose handler holds the window");
    assert_eq!(cx.window_ids().count(), 0);
}

/// Hands its own action on with `dispatch_action`, which comes straight back to it.
struct Forwards;

impl Render for Forwards {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().on_action(|_: &Pick, window, cx| {
            cx.dispatch_action(window.id(), &Pick);
        })
    }
}

#[test]
#[should_panic(expected = "dispatch_test::Pick is dispatched from inside 100000 nested actions")]
fn a_listener_that_keeps_dispatching_its_own_action_panics() {
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Forwards)).id();
    cx.run_until_idle();
    cx.dispatch_action(window, &Pick);
}

actions!(dispatch_test, [Next, Twice]);

/// Works through a queue one action at a time, each step dispatching the next.
struct Queue {
    left: u32,
}

impl Render for Queue {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .on_action(cx.listener(|this, _: &Next, window, cx| {
                this.left -= 1;
                if this.left > 0 {
                    cx.dispatch_action(window.id(), &Next);
                }
            }))
            .on_action(|_: &Pick, window, cx| {
                cx.dispatch_action(window.id(), &Pick);
            })
            .on_action(cx.listener(|this, _: &Twice, window, cx| {
                this.left = 2;
                cx.dispatch_action(window.id(), &Next);
            }))
    }
}

#[test]
fn a_chain_of_thousands_of_actions_is_no_loop() {
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Queue { left: 5000 }));
    cx.dispatch_action(window.id(), &Next);
    cx.run_until_idle();
    assert_eq!(window.root().read(&cx).left, 0);
}

#[test]
fn an_app_that_catches_the_loop_panic_still_runs_nested_actions() {
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Queue { left: 0 }));
    let id = window.id();
    let looped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cx.dispatch_action(id, &Pick)));
    assert!(looped.is_err());
    cx.dispatch_action(id, &Twice);
    assert_eq!(window.root().read(&cx).left, 0, "both steps ran, with the depth counted from the start");
}

actions!(dispatch_test, [All, One]);

/// Rows an action on the selection reaches one by one.
struct Rows {
    ran: u32,
}

impl Render for Rows {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .on_action(cx.listener(|_, _: &All, window, cx| {
                for _ in 0..500 {
                    cx.dispatch_action(window.id(), &One);
                }
            }))
            .on_action(cx.listener(|this, _: &One, _, _| this.ran += 1))
            .child(button("all", "All").on_click(|_: &ClickEvent, window, cx| {
                cx.dispatch_action(window.id(), &All);
            }))
    }
}

fn open_rows() -> (TestApp, WindowHandle<Rows>) {
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Rows { ran: 0 }));
    (cx, window)
}

/// Far more actions than may nest, none of them a loop.
#[test]
fn an_action_can_dispatch_any_number_of_actions() {
    let (mut cx, window) = open_rows();
    let all = node(&cx, "all");
    cx.perform(all, &SemanticAction::Click).expect("click");
    cx.run_until_idle();
    assert_eq!(window.root().read(&cx).ran, 500, "from a click");

    let (mut cx, window) = open_rows();
    window.root().update(&mut cx, |_, cx| {
        cx.dispatch_action(window.id(), &All);
        cx.dispatch_action(window.id(), &All);
    });
    cx.run_until_idle();
    assert_eq!(window.root().read(&cx).ran, 1000, "from an entity's update");

    let (mut cx, window) = open_rows();
    let (model, id) = (cx.new(|_| ()), window.id());
    let watch = window.root().update(&mut cx, |_, cx| {
        cx.observe(&model, move |_, _, cx| {
            cx.dispatch_action(id, &All);
        })
    });
    model.update(&mut cx, |_, cx| cx.notify());
    cx.run_until_idle();
    assert_eq!(window.root().read(&cx).ran, 500, "from an observer");
    drop(watch);
}

/// Dispatches `One` whenever its model changes, which `One` changes.
struct Echo {
    model: Entity<()>,
}

impl Render for Echo {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.clone();
        div().on_action(move |_: &One, _, cx| model.update(cx, |_, cx| cx.notify()))
    }
}

#[test]
#[should_panic(expected = "dispatch_test::One is dispatched from inside 100000 nested actions")]
fn an_action_that_loops_through_an_observer_panics() {
    let mut cx = TestApp::new();
    let model = cx.new(|_| ());
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Echo { model: model.clone() }));
    let id = window.id();
    let _watch = window.root().update(&mut cx, |_, cx| {
        cx.observe(&model, move |_, _, cx| {
            cx.dispatch_action(id, &One);
        })
    });
    cx.dispatch_action(id, &One);
    cx.run_until_idle();
}

/// Two fields, and a listener that moves focus between the actions it dispatches.
struct Fields {
    ran: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for Fields {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let field = |id: &'static str| {
            let ran = self.ran.clone();
            div().id(id).focusable().on_action(move |_: &First, _, _| ran.borrow_mut().push(id))
        };
        v_flex()
            .on_action(|_: &Pick, window, cx| {
                cx.dispatch_action(window.id(), &First);
                window.focus_id(cx, "b");
                cx.dispatch_action(window.id(), &First);
            })
            .child(field("a"))
            .child(field("b"))
    }
}

#[test]
fn focus_moves_between_the_actions_a_handler_dispatches() {
    let ran = Rc::new(RefCell::new(Vec::new()));
    let mut cx = TestApp::new();
    let window =
        cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Fields { ran: ran.clone() })).id();
    assert!(cx.focus_id(window, "a"));
    assert!(cx.dispatch_action(window, &Pick));
    assert_eq!(*ran.borrow(), ["a", "b"]);
    assert_eq!(cx.focused(window), Some(node(&cx, "b")));
}

struct Plain;

impl Render for Plain {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[test]
fn an_unhandled_sidebar_toggle_reaches_the_backend_as_a_window_command() {
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Plain));
    let handled = cx.dispatch_action(window.id(), &actions::ToggleSidebar);
    assert!(handled, "nd handles it when the app does not");
    assert_eq!(cx.backend().window_commands(), [(window.id(), backend::WindowCommand::ToggleSidebar)]);
}

#[test]
fn a_fullscreen_request_reaches_the_backend_as_a_window_command() {
    let mut cx = TestApp::new();
    let window = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Plain));
    cx.set_window_fullscreen(window.id(), true);
    cx.set_window_fullscreen(window.id(), false);
    assert_eq!(
        cx.backend().window_commands(),
        [
            (window.id(), backend::WindowCommand::Fullscreen(true)),
            (window.id(), backend::WindowCommand::Fullscreen(false))
        ]
    );
}

#[test]
fn a_window_that_becomes_key_runs_its_activate_handler() {
    let mut cx = TestApp::new();
    let ran = Rc::new(Cell::new(0));
    let seen = ran.clone();
    let first = cx.open_window(Size { width: 300., height: 200. }, move |window, cx| {
        let seen = seen.clone();
        window.on_activate(move |_, _| seen.set(seen.get() + 1));
        cx.new(|_| Plain)
    });
    let second = cx.open_window(Size { width: 300., height: 200. }, |_, cx| cx.new(|_| Plain));
    cx.window_activated(first.id());
    cx.window_activated(second.id());
    assert_eq!(ran.get(), 1);
    assert_eq!(cx.active_window(), Some(second.id()));
}

#[test]
fn a_window_that_moves_runs_its_frame_handler_with_the_new_origin() {
    let mut cx = TestApp::new();
    let seen = Rc::new(Cell::new(None));
    let kept = seen.clone();
    let window = cx.open_window(Size { width: 300., height: 200. }, move |window, cx| {
        let kept = kept.clone();
        window.on_frame_changed(move |window, _| kept.set(window.origin()));
        cx.new(|_| Plain)
    });
    cx.window_frame_changed(window.id(), Some(nd_core::Point { x: 40., y: 60. }));
    assert_eq!(seen.get(), Some(nd_core::Point { x: 40., y: 60. }));
}

#[test]
fn a_window_keeps_its_place_only_while_its_title_bar_is_on_a_display() {
    let main = Rect::new(0., 0., 1512., 945.);
    let gone = Rect::new(1512., -400., 2560., 1415.);
    assert!(title_bar_on_a_display(Rect::new(100., 100., 1280., 800.), &[main]));
    assert!(title_bar_on_a_display(Rect::new(1800., 0., 1280., 800.), &[main, gone]));
    assert!(!title_bar_on_a_display(Rect::new(1800., 0., 1280., 800.), &[main]), "its display is gone");
    assert!(!title_bar_on_a_display(Rect::new(100., 930., 1280., 800.), &[main]), "the title bar is below the screen");
    assert!(!title_bar_on_a_display(Rect::new(100., -60., 1280., 800.), &[main]), "the title bar is above the screen");
    assert!(title_bar_on_a_display(Rect::new(-1200., 100., 1280., 800.), &[main]), "80 points still show");
    assert!(!title_bar_on_a_display(Rect::new(-1260., 100., 1280., 800.), &[main]), "20 points cannot be grabbed");
}

#[test]
fn quit_handlers_run_once_in_order() {
    let mut cx = TestApp::new();
    let ran = Rc::new(std::cell::RefCell::new(Vec::new()));
    for n in 1..=2 {
        let ran = ran.clone();
        cx.on_quit(move |_| ran.borrow_mut().push(n));
    }
    cx.app_will_quit();
    cx.app_will_quit();
    assert_eq!(*ran.borrow(), [1, 2]);
}

#[test]
fn a_windowless_action_and_a_reopen_reach_the_app() {
    let mut cx = TestApp::new();
    assert!(!cx.dispatch_windowless_action(&Go), "an app with no handler takes none");
    let got = Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = got.clone();
    cx.on_windowless_action(move |a, _| seen.borrow_mut().push(a.name().to_owned()));
    let seen = got.clone();
    cx.on_reopen(move |_| seen.borrow_mut().push("reopen".into()));
    assert!(cx.dispatch_windowless_action(&Go));
    cx.reopen();
    assert_eq!(*got.borrow(), [Go.name(), "reopen"]);
}
