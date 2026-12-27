//! Input that waited while the app was busy, delivered after a new screen was drawn: a click, a
//! Return or a Space acts only on what was on screen when it was made. The late event goes through
//! the GPUI window's own input path with the time it was made, as a platform delivers it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use nd_backend_gpui::{GpuiBackend, GpuiChrome, GpuiHost};
use nd_components::dialogs::Alert;
use nd_components::forms::{TextSubmitted, text_field};
use nd_components::{Chrome, PaletteActivated, command_palette, emoji_picker, menu_button, palette_item};
use nd_gpui::gpui::{
    self, ExternalPaths, FileDropEvent, HeadlessAppContext, KeyDownEvent, KeyUpEvent, Modifiers,
    MouseButton as GpuiButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
};
use nd_theme::{Preset, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SyntheticInput};
use nd_ui::{ButtonVariant, KeyBinding, Point, Role, SemanticNode, WindowId};
use nd_virtual::{ActivateEvent, ListState, column, table};

gpui::actions!(test, [Chosen, React]);

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    /// A button and a field with the focus.
    First,
    /// A button that Return presses from anywhere.
    Default,
    /// The first one's button, and an element with a binding for Return.
    Bound,
    /// Another button where the first one was, and another field.
    Second,
    /// A command palette.
    Palette,
    /// A list where the button was.
    List,
    /// Something to drag.
    Carry,
    /// The same, and a place to drop it on.
    Place,
}

struct Scene {
    screen: Screen,
    rows: ListState<u32>,
    log: Rc<RefCell<Vec<String>>>,
}

impl Scene {
    fn says(&self, what: &'static str) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let log = self.log.clone();
        move |_, _, _| log.borrow_mut().push(what.into())
    }

    fn field(&self, id: &'static str) -> impl IntoElement + use<> {
        let log = self.log.clone();
        text_field(id)
            .w(px(200.))
            .on_submit(move |e: &TextSubmitted, _, _| log.borrow_mut().push(format!("{id} sent {}", e.text)))
    }
}

impl Render for Scene {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (chosen, picked) = (self.log.clone(), self.log.clone());
        let screen = v_flex()
            .size_full()
            .on_action(move |_: &Chosen, _, _| chosen.borrow_mut().push("chosen".into()))
            .on_action(move |_: &React, window, cx| {
                let picked = picked.clone();
                emoji_picker("open").open(window, cx, move |emoji, _| {
                    picked.borrow_mut().push(if emoji.is_some() { "picked" } else { "closed" }.into())
                });
            });
        match self.screen {
            Screen::First => screen
                .child(button("open", "Open").w(px(200.)).h(px(60.)).focusable().on_click(self.says("open")))
                .child(self.field("search"))
                .child(menu_button("more", nd_icons::Icon::Menu, |menu, _, _| menu.item("Choose", Chosen))),
            Screen::Default => screen
                .child(div().h(px(60.)))
                .child(button("send", "Send").variant(ButtonVariant::Primary).on_click(self.says("send"))),
            Screen::Bound => screen
                .child(button("open", "Open").w(px(200.)).h(px(60.)).focusable())
                .child(div().id("bound").h(px(20.)).focusable().key_context("Bound")),
            Screen::Second => screen
                .child(button("remove", "Remove").w(px(200.)).h(px(60.)).focusable().on_click(self.says("remove")))
                .child(self.field("reply")),
            Screen::Palette => {
                let log = self.log.clone();
                screen.child(
                    command_palette("palette")
                        .open(true)
                        .items([palette_item("quit", "Quit")])
                        .on_activate(move |e: &PaletteActivated, _, _| log.borrow_mut().push(format!("ran {}", e.id))),
                )
            }
            Screen::Carry | Screen::Place => {
                let (ended, dropped) = (self.log.clone(), self.log.clone());
                h_flex()
                    .items_start()
                    .size_full()
                    .child(
                        div().id("note").w(px(100.)).h(px(100.)).draggable(DragItem::new("note", "one")).on_drag_end(
                            move |e: &DragEnded, _, _| ended.borrow_mut().push(format!("{:?}", e.outcome)),
                        ),
                    )
                    .when(self.screen == Screen::Place, |row| {
                        row.child(
                            div()
                                .id("trash")
                                .w(px(200.))
                                .h(px(100.))
                                .accepts_drops(["note", DragItem::FILES])
                                .on_drop(move |_: &Dropped, _, _| dropped.borrow_mut().push("in the trash".into())),
                        )
                    })
            }
            Screen::List => {
                let (log, opened) = (self.log.clone(), self.log.clone());
                screen.child(
                    table("rows", &self.rows, vec![column("name", "Name").width(200.)], |row: u32, _, _, _| {
                        div().h(px(24.)).child(format!("row {row}"))
                    })
                    .on_selection_change(move |_, _, _| log.borrow_mut().push("selected".into()))
                    .on_activate(move |e: &ActivateEvent<u32>, _, _| {
                        opened.borrow_mut().push(format!("opened {}", e.key))
                    })
                    .h(px(200.)),
                )
            }
        }
    }
}

struct Opened {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    scene: Entity<Scene>,
    log: Rc<RefCell<Vec<String>>>,
}

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn open() -> Opened {
    let mut cx = headless();
    let mut opened = None;
    let log = Rc::new(RefCell::new(Vec::new()));
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().expect("GPUI backend").clone();
            app.set_global(Chrome(GpuiChrome::new(backend)));
            app.bind_keys([KeyBinding::new("enter", Chosen, Some("Bound"))]);
            let log = log.clone();
            let handle = app.open_window(WindowOptions::main("main").size(size(px(400.), px(300.))), |_, cx| {
                cx.new(|cx| {
                    let mut rows = ListState::new(cx);
                    rows.set_items(0..5, cx);
                    Scene { screen: Screen::First, rows, log }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    // Its buttons take the keyboard focus on every system.
    host.backend().set_theme(ThemeRegistry::new(Preset::Adwaita));
    let (window, scene) = opened.expect("window");
    let mut o = Opened { cx, host, window, scene, log };
    o.settle();
    o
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

    /// Shows `screen` and draws it.
    fn show(&mut self, screen: Screen) {
        let scene = self.scene.clone();
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                scene.update(app, |scene, cx| {
                    scene.screen = screen;
                    cx.notify();
                })
            })
        });
        self.settle();
    }

    fn focus(&mut self, id: &str) {
        assert!(self.cx.update(|cx| self.host.update(cx, |app| app.focus_id(self.window, id))), "{id} takes the focus");
        self.settle();
    }

    /// Puts other rows in the list, the first of them selected.
    fn other_rows(&mut self) {
        let scene = self.scene.clone();
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                scene.update(app, |scene, cx| {
                    scene.rows.set_items(100..105, cx);
                    scene.rows.select(100, cx);
                    cx.notify();
                })
            })
        });
        self.settle();
    }

    /// Delivers `events` now, made at `made`.
    fn deliver(&mut self, made: Instant, events: Vec<PlatformInput>) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                for event in events {
                    window.with_input_made_at(made, |window| window.dispatch_event(event, cx));
                }
            });
        });
        self.settle();
    }

    /// The log since the last call.
    fn said(&self) -> Vec<String> {
        self.log.take()
    }

    /// The center of what `found` finds.
    fn at(&self, found: &dyn Fn(&SemanticNode) -> bool) -> (f32, f32) {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            let bounds = find(&tree.root, found).expect("in the tree").bounds.expect("laid out");
            (bounds.origin.x + bounds.size.width / 2., bounds.origin.y + bounds.size.height / 2.)
        })
    }

    fn open_menu(&mut self) {
        let more = self.at(&|n| n.test_id.as_deref() == Some("more"));
        self.deliver(Instant::now(), click_at(more, 1));
        assert!(self.host.backend().menu_open(self.window));
    }

    fn alert(&mut self) {
        let (window, log) = (self.window, self.log.clone());
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                nd_components::services::alert(app, window, Alert::new("Remove it?").button("OK"), move |r, _| {
                    log.borrow_mut().push(format!("answered {:?}", r.button()))
                })
            })
        });
        self.settle();
    }
}

fn find(node: &SemanticNode, found: &dyn Fn(&SemanticNode) -> bool) -> Option<SemanticNode> {
    if found(node) { Some(node.clone()) } else { node.children.iter().find_map(|child| find(child, found)) }
}

/// Inside the button of either screen.
const AT: (f32, f32) = (50., 30.);

fn click(count: usize) -> Vec<PlatformInput> {
    click_at(AT, count)
}

fn click_at((x, y): (f32, f32), count: usize) -> Vec<PlatformInput> {
    let position = point(gpui::px(x), gpui::px(y));
    let (button, modifiers) = (GpuiButton::Left, Modifiers::default());
    vec![
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: count,
            first_mouse: false,
        }),
        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: count }),
    ]
}

fn stroke(name: &'static str) -> gpui::Keystroke {
    gpui::Keystroke::parse(name).expect("a key")
}

fn down(name: &'static str, is_held: bool) -> PlatformInput {
    PlatformInput::KeyDown(KeyDownEvent { keystroke: stroke(name), is_held, prefer_character_input: false })
}

fn up(name: &'static str) -> PlatformInput {
    PlatformInput::KeyUp(KeyUpEvent { keystroke: stroke(name) })
}

fn press(name: &'static str) -> Vec<PlatformInput> {
    vec![down(name, false), up(name)]
}

mod input_age {
    use super::*;

    pub fn a_click_made_before_a_screen_was_drawn_does_nothing_on_it() {
        let mut o = open();
        let made = Instant::now();
        o.show(Screen::Second);
        o.deliver(made, click(1));
        assert_eq!(o.said(), [""; 0], "the button that came under the pointer was not there yet");
        o.deliver(Instant::now(), click(1));
        assert_eq!(o.said(), ["remove"], "a click made on it works");
    }

    pub fn a_press_and_its_release_stand_or_fall_together() {
        let mut o = open();
        let made = Instant::now();
        o.show(Screen::Second);
        let mut events = click(1);
        let release = events.pop().expect("a release");
        o.deliver(made, events);
        o.deliver(Instant::now(), vec![release]);
        assert_eq!(o.said(), [""; 0], "a late press is not finished by a release made in time");
    }

    pub fn posted_input_has_the_time_it_was_posted() {
        let mut o = open();
        let at = Point { x: AT.0, y: AT.1 };
        let post = |o: &mut Opened| {
            o.host.job(|app| {
                for phase in [PointerPhase::Down, PointerPhase::Up] {
                    let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                    app.synthesize(o.window, &input).expect("posted");
                }
            })
        };
        post(&mut o);
        o.settle();
        assert_eq!(o.said(), ["open"], "on what is shown");
        o.show(Screen::Second);
        post(&mut o);
        o.settle();
        assert_eq!(o.said(), ["remove"], "on the first frame of the new screen");
    }

    pub fn a_late_click_selects_no_row() {
        let mut o = open();
        let made = Instant::now();
        o.show(Screen::List);
        o.deliver(made, click(1));
        assert_eq!(o.said(), [""; 0]);
        o.deliver(Instant::now(), click(1));
        assert_eq!(o.said(), ["selected"]);
    }

    pub fn a_late_click_selects_no_row_that_took_the_place_of_another() {
        let mut o = open();
        o.show(Screen::List);
        let made = Instant::now();
        o.other_rows();
        o.said();
        let below = || click_at((AT.0, 80.), 1);
        o.deliver(made, below());
        assert_eq!(o.said(), [""; 0], "the click was made on a row that is gone");
        o.deliver(Instant::now(), below());
        assert_eq!(o.said(), ["selected"]);
    }

    pub fn a_late_click_chooses_nothing_in_a_menu() {
        let mut o = open();
        let made = Instant::now();
        o.open_menu();
        let item = o.at(&|n| n.name == "Choose");
        let mut events = click_at(item, 1);
        let release = events.pop().expect("a release");
        o.deliver(made, events);
        o.deliver(Instant::now(), vec![release]);
        assert_eq!(o.said(), [""; 0], "neither the press nor its release");
        assert!(o.host.backend().menu_open(o.window));
        o.deliver(Instant::now(), click_at(item, 1));
        assert_eq!(o.said(), ["chosen"]);
    }

    pub fn a_late_click_beside_a_menu_leaves_it_open() {
        let mut o = open();
        let made = Instant::now();
        o.open_menu();
        o.deliver(made, click_at((390., 290.), 1));
        assert!(o.host.backend().menu_open(o.window), "the click was made before the menu was shown");
        o.deliver(Instant::now(), click_at((390., 290.), 1));
        assert!(!o.host.backend().menu_open(o.window));
    }

    pub fn a_late_return_chooses_nothing_in_a_menu() {
        let mut o = open();
        let made = Instant::now();
        o.open_menu();
        o.deliver(Instant::now(), press("down"));
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0], "the menu was not shown when Return went down");
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["chosen"]);
    }

    pub fn a_late_or_held_return_presses_no_default_button() {
        let mut o = open();
        let made = Instant::now();
        o.show(Screen::Default);
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0], "made before the button was shown");
        o.show(Screen::First);
        o.deliver(Instant::now(), vec![down("enter", false)]);
        o.show(Screen::Default);
        o.deliver(Instant::now(), vec![down("enter", true), up("enter")]);
        assert_eq!(o.said(), [""; 0], "held since before the button was shown");
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["send"]);
    }

    pub fn files_let_go_before_a_place_was_drawn_do_not_land_there() {
        for late in [true, false] {
            let mut o = open();
            o.show(Screen::Carry);
            let position = point(gpui::px(200.), gpui::px(50.));
            let paths = ExternalPaths(vec!["/tmp/a.txt".into()].into());
            let over = vec![
                PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }),
                PlatformInput::FileDrop(FileDropEvent::Pending { position }),
            ];
            o.deliver(Instant::now(), over);
            let before = Instant::now();
            o.show(Screen::Place);
            let made = if late { before } else { Instant::now() };
            o.deliver(made, vec![PlatformInput::FileDrop(FileDropEvent::Submit { position })]);
            let said = o.said();
            assert_eq!(said.contains(&"in the trash".into()), !late, "{said:?}");
            assert!(!o.host.read(|app| app.is_dragging()), "the drag ended");
        }
    }

    pub fn a_late_return_opens_no_row_that_took_the_place_of_another() {
        let mut o = open();
        o.show(Screen::List);
        o.deliver(Instant::now(), click(1));
        o.said();
        let made = Instant::now();
        o.other_rows();
        o.said();
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0], "Return was made for a row that is gone");
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["opened 100"]);
    }

    pub fn a_drag_let_go_before_a_place_was_drawn_does_not_land_there() {
        for late in [true, false] {
            let mut o = open();
            o.show(Screen::Carry);
            let [down, _] = click(1).try_into().expect("a press and a release");
            o.deliver(Instant::now(), vec![down]);
            let (modifiers, button) = (Modifiers::default(), GpuiButton::Left);
            for x in [70., 120., 200.] {
                let position = point(gpui::px(x), gpui::px(50.));
                let moved = MouseMoveEvent { position, pressed_button: Some(button), modifiers };
                o.deliver(Instant::now(), vec![PlatformInput::MouseMove(moved)]);
            }
            assert!(o.host.read(|app| app.is_dragging()));
            let before = Instant::now();
            o.show(Screen::Place);
            let position = point(gpui::px(200.), gpui::px(50.));
            let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
            o.deliver(if late { before } else { Instant::now() }, vec![PlatformInput::MouseUp(up)]);
            let said = o.said();
            assert_eq!(said.contains(&"in the trash".into()), !late, "{said:?}");
            assert!(!o.host.read(|app| app.is_dragging()), "the drag ended");
        }
    }

    pub fn a_late_click_answers_no_alert() {
        let mut o = open();
        let made = Instant::now();
        o.alert();
        let ok = o.at(&|n| n.role != Role::Dialog && n.name == "OK");
        let at_ok = || click_at(ok, 1);
        o.deliver(made, at_ok());
        assert_eq!(o.said(), [""; 0]);
        o.deliver(Instant::now(), at_ok());
        assert_eq!(o.said(), ["answered Some(0)"]);
    }

    pub fn a_late_return_submits_no_field_of_the_new_screen() {
        let mut o = open();
        let made = Instant::now();
        o.show(Screen::Second);
        o.focus("reply");
        for key in ["enter", "space"] {
            o.deliver(made, press(key));
        }
        o.deliver(made, vec![down("enter", false), down("enter", true), up("enter")]);
        assert!(o.said().is_empty());
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said().len(), 1, "a Return made in the field submits it");
    }

    pub fn a_late_return_answers_no_alert() {
        let mut o = open();
        let made = Instant::now();
        o.alert();
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0], "the alert was not shown when Return went down");
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["answered Some(0)"]);
    }

    pub fn a_return_typed_twice_answers_one_of_two_alerts() {
        let mut o = open();
        o.alert();
        o.alert();
        let made = Instant::now();
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), ["answered Some(0)"]);
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0], "the second alert was not shown yet");
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["answered Some(0)"]);
    }

    pub fn a_late_return_runs_nothing_in_a_palette() {
        let mut o = open();
        let made = Instant::now();
        o.show(Screen::Palette);
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0]);
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["ran quit"]);
    }

    pub fn a_late_return_picks_no_emoji() {
        let mut o = open();
        let made = Instant::now();
        let window = o.window;
        o.cx.update(|cx| o.host.update(cx, |app| app.dispatch_action(window, &React)));
        o.settle();
        assert!(o.host.backend().picker_open(window));
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), [""; 0]);
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["picked"]);
    }

    pub fn a_late_key_presses_no_focused_button() {
        for key in ["enter", "space"] {
            let mut o = open();
            let made = Instant::now();
            o.show(Screen::Second);
            o.focus("remove");
            o.deliver(made, press(key));
            assert_eq!(o.said(), [""; 0], "{key} was made for another screen");
            o.deliver(Instant::now(), press(key));
            assert_eq!(o.said(), ["remove"], "{key} on a shown button");
        }
    }

    pub fn a_held_key_clicks_nothing_that_takes_the_focus() {
        for key in ["enter", "space"] {
            let mut o = open();
            o.focus("open");
            o.deliver(Instant::now(), vec![down(key, false)]);
            o.show(Screen::Second);
            o.focus("remove");
            o.deliver(Instant::now(), vec![down(key, true), down(key, true), up(key)]);
            assert_eq!(o.said(), [""; 0], "{key} went down on another button");
            o.deliver(Instant::now(), press(key));
            assert_eq!(o.said(), ["remove"], "{key} pressed again");
        }
    }

    pub fn a_held_key_runs_no_binding_of_what_takes_the_focus() {
        let mut o = open();
        o.show(Screen::Bound);
        o.focus("open");
        o.deliver(Instant::now(), vec![down("enter", false)]);
        o.focus("bound");
        o.deliver(Instant::now(), vec![down("enter", true), up("enter")]);
        assert_eq!(o.said(), [""; 0], "both were shown, and Return went down on the other");
        o.deliver(Instant::now(), press("enter"));
        assert_eq!(o.said(), ["chosen"]);
    }

    pub fn a_key_held_in_another_window_clicks_nothing() {
        for key in ["enter", "space"] {
            let mut o = open();
            o.focus("open");
            o.deliver(Instant::now(), vec![down(key, true), up(key)]);
            assert_eq!(o.said(), [""; 0], "{key} did not go down here");
        }
    }

    pub fn typing_ahead_into_a_focused_field_survives_a_slow_frame() {
        let mut o = open();
        o.focus("search");
        let made = Instant::now();
        // A frame that took long, with the same field on it.
        o.show(Screen::First);
        for key in ["a", "b", "space", "c"] {
            let mut typed = stroke(key);
            typed.key_char = Some(if key == "space" { " " } else { key }.into());
            let down = KeyDownEvent { keystroke: typed, is_held: false, prefer_character_input: false };
            let handle = o.host.window_handle(o.window).expect("gpui window");
            o.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.with_input_made_at(made, |window| window.dispatch_keystroke(down.keystroke, cx))
                });
            });
        }
        o.settle();
        o.deliver(made, press("enter"));
        assert_eq!(o.said(), ["search sent ab c"], "Return too: the field was there when it was made");
    }

    pub fn a_double_click_on_a_shown_button_is_two_clicks() {
        let mut o = open();
        let made = Instant::now();
        let mut events = click(1);
        events.extend(click(2));
        // Both waited for a frame that kept the button.
        o.show(Screen::First);
        o.deliver(made, events);
        assert_eq!(o.said(), ["open", "open"]);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: &[(&str, fn())] = &[
        (
            "input_age::a_click_made_before_a_screen_was_drawn_does_nothing_on_it",
            input_age::a_click_made_before_a_screen_was_drawn_does_nothing_on_it,
        ),
        (
            "input_age::a_press_and_its_release_stand_or_fall_together",
            input_age::a_press_and_its_release_stand_or_fall_together,
        ),
        ("input_age::posted_input_has_the_time_it_was_posted", input_age::posted_input_has_the_time_it_was_posted),
        ("input_age::a_late_click_selects_no_row", input_age::a_late_click_selects_no_row),
        (
            "input_age::a_late_click_selects_no_row_that_took_the_place_of_another",
            input_age::a_late_click_selects_no_row_that_took_the_place_of_another,
        ),
        ("input_age::a_late_click_chooses_nothing_in_a_menu", input_age::a_late_click_chooses_nothing_in_a_menu),
        ("input_age::a_late_click_beside_a_menu_leaves_it_open", input_age::a_late_click_beside_a_menu_leaves_it_open),
        ("input_age::a_late_return_chooses_nothing_in_a_menu", input_age::a_late_return_chooses_nothing_in_a_menu),
        (
            "input_age::a_late_or_held_return_presses_no_default_button",
            input_age::a_late_or_held_return_presses_no_default_button,
        ),
        (
            "input_age::files_let_go_before_a_place_was_drawn_do_not_land_there",
            input_age::files_let_go_before_a_place_was_drawn_do_not_land_there,
        ),
        (
            "input_age::a_late_return_opens_no_row_that_took_the_place_of_another",
            input_age::a_late_return_opens_no_row_that_took_the_place_of_another,
        ),
        (
            "input_age::a_drag_let_go_before_a_place_was_drawn_does_not_land_there",
            input_age::a_drag_let_go_before_a_place_was_drawn_does_not_land_there,
        ),
        ("input_age::a_late_click_answers_no_alert", input_age::a_late_click_answers_no_alert),
        (
            "input_age::a_late_return_submits_no_field_of_the_new_screen",
            input_age::a_late_return_submits_no_field_of_the_new_screen,
        ),
        ("input_age::a_late_return_answers_no_alert", input_age::a_late_return_answers_no_alert),
        (
            "input_age::a_return_typed_twice_answers_one_of_two_alerts",
            input_age::a_return_typed_twice_answers_one_of_two_alerts,
        ),
        ("input_age::a_late_return_runs_nothing_in_a_palette", input_age::a_late_return_runs_nothing_in_a_palette),
        ("input_age::a_late_return_picks_no_emoji", input_age::a_late_return_picks_no_emoji),
        ("input_age::a_late_key_presses_no_focused_button", input_age::a_late_key_presses_no_focused_button),
        (
            "input_age::a_held_key_clicks_nothing_that_takes_the_focus",
            input_age::a_held_key_clicks_nothing_that_takes_the_focus,
        ),
        (
            "input_age::a_held_key_runs_no_binding_of_what_takes_the_focus",
            input_age::a_held_key_runs_no_binding_of_what_takes_the_focus,
        ),
        (
            "input_age::a_key_held_in_another_window_clicks_nothing",
            input_age::a_key_held_in_another_window_clicks_nothing,
        ),
        (
            "input_age::typing_ahead_into_a_focused_field_survives_a_slow_frame",
            input_age::typing_ahead_into_a_focused_field_survives_a_slow_frame,
        ),
        (
            "input_age::a_double_click_on_a_shown_button_is_two_clicks",
            input_age::a_double_click_on_a_shown_button_is_two_clicks,
        ),
    ];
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
