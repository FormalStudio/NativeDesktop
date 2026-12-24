//! What a chat needs around a message on GPUI: a row of reaction buttons in its context menu, the
//! emoji picker opened by the app at an element or in place of that menu, and a list row that acts
//! when it is swiped far enough. Input goes through the GPUI window's own input path.

#[path = "common/mod.rs"]
mod common;
#[path = "common/golden.rs"]
mod golden;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::{GpuiBackend, GpuiChrome, GpuiHost};
use nd_components::{
    Alert, AlertResponse, Chrome, ContextMenu, Icon, ImageSource, Menu, MenuButton, MenuItem, PaletteCancelled,
    SubtreeOverrides, command_palette, emoji_picker, emoji_picker_at_menu, text_field,
};
use nd_gpui::gpui::{
    self, ExternalPaths, FileDropEvent, HeadlessAppContext, KeyDownEvent, Modifiers, ModifiersChangedEvent,
    MouseButton as GpuiButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent,
    ScrollSource, TouchPhase, point,
};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{Semantics, SyntheticInput};
use nd_ui::{Keystroke, Role, Scope, SemanticNode, WindowId};
use nd_virtual::{ListState, RowActions, list, row_action};

gpui::actions!(reactions, [Copy, MoreReactions, Heart, ThumbsUp, Laugh, Party, PickAtMessage, PickAtNothing]);
gpui::actions!(over, [OverAlert, OverPalette, OverPanel, DeleteForGood, EmptyTrash, PickAgain, PickOwn, RemoveMessage]);
gpui::actions!(ties, [PickAfterDismiss, EraseAll, ScrollToEnd, RemoveRows, NestList, RemoveInner, SaveOrNot]);

/// What opens over the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Over {
    Alert,
    Palette,
    Panel,
}

const WIDTH: f32 = 480.;
const HEIGHT: f32 = 560.;
const NESTED: u32 = 1000;

type Items = fn(ContextMenu) -> ContextMenu;
type Log = Rc<RefCell<Vec<String>>>;

struct Scene {
    list: ListState<u32>,
    log: Log,
    /// Adds the app's own controls, made of plain elements.
    plain: bool,
    /// The message's menu, in place of the reactions.
    items: Option<Items>,
    over: Option<Over>,
    removed: bool,
    /// The rows of the list that is in row [`NESTED`].
    inner: ListState<u32>,
}

fn ended(answer: AlertResponse) -> String {
    match answer {
        AlertResponse::Button(i) => format!("answer {i}"),
        AlertResponse::Dismissed => "dismissed".into(),
    }
}

/// A reaction bar an app draws itself: a pressed button, one that is off, and two tabs.
fn plain_controls(log: &Log) -> Div {
    let log = log.clone();
    let says = |sem: Semantics| div().size(px(24.)).scope(Scope::new(sem));
    h_flex()
        .role(Role::Toolbar, "Reactions")
        .child(
            says(Semantics::new(Role::Button, "Mine").checked(true))
                .id("mine")
                .focusable()
                .on_tap(move |_, _, _| log.borrow_mut().push("mine".into())),
        )
        .child(says(Semantics::new(Role::Button, "Off").checked(false).enabled(false)).on_tap(|_, _, _| {}))
        .child(says(Semantics::new(Role::Tab, "All").selected(true)))
        .child(says(Semantics::new(Role::Tab, "Hearts").selected(false)))
}

fn quick() -> Vec<MenuButton> {
    vec![
        MenuButton::emoji("Heart", "\u{2764}\u{fe0f}", Heart).selected(true),
        MenuButton::emoji("Thumbs Up", "\u{1f44d}", ThumbsUp).selected(false),
        MenuButton::emoji("Laugh", "\u{1f602}", Laugh).enabled(false),
        MenuButton::emoji("Party", "\u{1f389}", Party),
        MenuButton::icon("More Reactions", Icon::Ellipsis, MoreReactions),
    ]
}

fn every_kind(menu: ContextMenu) -> ContextMenu {
    let art = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/browser/extension/icon.png");
    menu.heading("Default App")
        .entry(MenuItem::action("Pictures", Copy).image(ImageSource::path(art)))
        .separator()
        .item("Delete", DeleteForGood)
        .entry(MenuItem::action("Paste", Copy).enabled(false))
        .entry(MenuItem::action("Pinned", Copy).checked(true))
        .submenu(Menu::new("Sort By").items([
            MenuItem::action("Name", Copy).radio(true),
            MenuItem::action("Size", Copy).radio(false),
            MenuItem::separator(),
            MenuItem::action("Folders First", Copy).checked(true),
        ]))
}

fn opens_things(menu: ContextMenu) -> ContextMenu {
    menu.item("Empty Trash", EmptyTrash)
        .item("Pick", MoreReactions)
        .entry(MenuItem::action("Pick and Stay", MoreReactions).checked(false))
        .buttons("Add Reaction", [MenuButton::icon("More Reactions", Icon::Ellipsis, MoreReactions)])
        .item("Replace", PickAfterDismiss)
}

/// Taller than the window, and so is its last row's submenu.
fn tall(menu: ContextMenu) -> ContextMenu {
    let rows = |name: &'static str| (1..=40).map(move |i| MenuItem::action(format!("{name} {i}"), Copy));
    rows("Row").fold(menu.heading("Rows"), ContextMenu::entry).submenu(Menu::new("More").items(rows("Deep")))
}

/// A closed submenu with a thousand rows, the widest of them in its middle.
fn long_submenu(menu: ContextMenu) -> ContextMenu {
    let rows = (0..1000).map(|i| match i {
        500 => MenuItem::action("WAVE after WAVE, the widest row there is", Copy),
        _ => MenuItem::action(format!("Folder {i}"), Copy),
    });
    menu.item("Copy", Copy).submenu(Menu::new("Go To").items(rows))
}

/// An app whose icon file is no picture, one whose icon is missing, and one with none.
fn broken_icons(menu: ContextMenu) -> ContextMenu {
    let not_a_picture = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    menu.entry(MenuItem::action("Broken", Copy).app_icon(not_a_picture))
        .entry(MenuItem::action("Missing", Copy).app_icon("org.example.Gone"))
        .item("None", Copy)
}

impl Render for Scene {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reply = self.log.clone();
        let say = |line: &'static str| {
            let log = self.log.clone();
            move || log.borrow_mut().push(line.into())
        };
        let picked = || {
            let log = self.log.clone();
            move |e: Option<SharedString>, _: &mut App| log.borrow_mut().push(format!("picked {e:?}"))
        };
        let (heart, up, laugh, party, copy) = (say("heart"), say("up"), say("laugh"), say("party"), say("copy"));
        let (delete, plain) = (say("delete for good"), self.plain);
        let items = self.items;
        let (more, at_message, at_nothing, again, own) = (picked(), picked(), picked(), picked(), picked());
        let sent = say("sent");
        let (replaced, erased) = (picked(), self.log.clone());
        let (answers, saved) = (self.log.clone(), self.log.clone());
        let inner = self.inner.clone();
        v_flex()
            .id("scene")
            .size_full()
            .on_action(move |_: &Heart, _, _| heart())
            .on_action(move |_: &ThumbsUp, _, _| up())
            .on_action(move |_: &Laugh, _, _| laugh())
            .on_action(move |_: &Party, _, _| party())
            .on_action(move |_: &Copy, _, _| copy())
            .on_action(move |_: &DeleteForGood, _, _| delete())
            .on_action(move |_: &MoreReactions, window, cx| emoji_picker_at_menu().open(window, cx, more.clone()))
            .on_action(move |_: &PickAtMessage, window, cx| {
                emoji_picker("message").open(window, cx, at_message.clone());
            })
            .on_action(move |_: &PickAgain, window, cx| {
                emoji_picker("message").selected(SharedString::from("\u{2764}")).open(window, cx, again.clone());
            })
            .on_action(move |_: &PickAfterDismiss, window, cx| {
                nd_components::services::dismiss_menus(cx, window.id());
                emoji_picker_at_menu().open(window, cx, replaced.clone());
            })
            .on_action(move |_: &EraseAll, window, cx| {
                let log = erased.clone();
                let alert = Alert::new("Erase?").destructive("Erase").destructive("Erase All");
                nd_components::services::alert(cx, window.id(), alert, move |answer, _| {
                    log.borrow_mut().push(ended(answer));
                });
            })
            .on_action(move |_: &SaveOrNot, window, cx| {
                let log = saved.clone();
                let alert = Alert::new("Save changes?").button("Save").button("Don't Save");
                nd_components::services::alert(cx, window.id(), alert, move |answer, _| {
                    log.borrow_mut().push(ended(answer));
                });
            })
            .on_action(cx.listener(|this, _: &ScrollToEnd, _, cx| this.list.scroll_to_end(cx)))
            .on_action(cx.listener(|this, _: &RemoveRows, _, cx| {
                this.list.set_items((20..40).collect::<Vec<u32>>(), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NestList, _, cx| {
                this.list.set_items(std::iter::once(NESTED).chain(0..40).collect::<Vec<u32>>(), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &RemoveInner, _, cx| {
                this.inner.set_items(vec![101, 102], cx);
                this.list.invalidate(&NESTED, cx);
                cx.notify();
            }))
            .on_action(move |_: &PickOwn, window, cx| {
                emoji_picker("message").recents(["\u{1f389}", "\u{1f408}"]).open(window, cx, own.clone());
            })
            .on_action(cx.listener(|this, _: &RemoveMessage, _, cx| {
                this.removed = true;
                cx.notify();
            }))
            .on_action(move |_: &EmptyTrash, window, cx| {
                let log = answers.clone();
                let alert = Alert::new("Empty Trash?").button("Empty").cancel("Cancel");
                nd_components::services::alert(cx, window.id(), alert, move |answer, _| {
                    log.borrow_mut().push(ended(answer));
                });
            })
            .on_action(move |_: &PickAtNothing, window, cx| {
                emoji_picker("nothing").open(window, cx, at_nothing.clone());
            })
            .children((!self.removed).then(|| {
                div()
                    .id("message")
                    .m(px(16.))
                    .w(px(200.))
                    .h(px(40.))
                    .when(plain, |d| {
                        d.animate(nd_ui::Animation::linear(Duration::from_secs(60))).exit_to(|pose| pose.opacity(0.))
                    })
                    .context_menu(move |menu, _, _| {
                        if let Some(items) = items {
                            return items(menu);
                        }
                        let menu = if plain {
                            menu.entry(MenuItem::action("Pinned", Copy).checked(true))
                                .entry(MenuItem::action("Muted", Copy).checked(false))
                        } else {
                            menu
                        };
                        menu.buttons("Add Reaction", quick())
                            .separator()
                            .item("Copy", Copy)
                            .submenu(Menu::new("More").item(MenuItem::buttons("Add Reaction", quick())))
                    })
                    .child(text("See you at eight?"))
            }))
            .on_action(|_: &OverAlert, window, cx| {
                nd_components::services::alert(cx, window.id(), Alert::new("Delete?"), |_, _| {})
            })
            .on_action(cx.listener(|this, _: &OverPalette, _, cx| {
                this.over = Some(Over::Palette);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OverPanel, _, cx| {
                this.over = Some(Over::Panel);
                cx.notify();
            }))
            .when(self.over == Some(Over::Palette), |d| {
                d.child(command_palette("palette").open(true).on_cancel(cx.listener(
                    |this, _: &PaletteCancelled, _, cx| {
                        this.over = None;
                        cx.notify();
                    },
                )))
            })
            .when(self.over == Some(Over::Panel), |d| {
                d.child(panel("panel").child(text("Over it")).on_dismiss(cx.listener(|this, _, _, cx| {
                    this.over = None;
                    cx.notify();
                })))
            })
            .children(self.plain.then(|| plain_controls(&self.log)))
            .children(self.plain.then(|| text_field("composer").w(px(200.)).on_submit(move |_, _, _| sent())))
            .child(
                list("rows", &self.list, move |row: u32, _, _| {
                    if row == NESTED {
                        let inner = list("inner", &inner, |row: u32, _, _| {
                            let element = div().w_full().h(px(48.)).child(text(format!("Reply {row}")));
                            element.context_menu(|menu, _, _| menu.item("Pick", MoreReactions))
                        });
                        return div().w_full().h(px(144.)).child(inner.size_full());
                    }
                    let element = div().w_full().h(px(48.)).px(px(16.)).child(text(format!("Message {row}")));
                    element.when(plain, |d| d.context_menu(|menu, _, _| menu.item("Pick", MoreReactions)))
                })
                .row_actions(move |row: u32, _| {
                    let log = reply.clone();
                    RowActions::new().swipe_to_act(px(64.)).leading(
                        row_action("Reply")
                            .icon("reply")
                            .on_invoke(move |_, _| log.borrow_mut().push(format!("reply {row}"))),
                    )
                })
                .w_full()
                .flex_1(),
            )
    }
}

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    log: Log,
}

fn open(preset: Preset, scheme: Scheme) -> Rig {
    open_with(preset, scheme, false, None)
}

fn open_with(preset: Preset, scheme: Scheme, plain: bool, items: Option<Items>) -> Rig {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    let mut cx =
        HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer);
    let log = Log::default();
    let (scene_log, mut window) = (log.clone(), None);
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().expect("GPUI backend").clone();
            app.set_global(Chrome(GpuiChrome::new(backend)));
            app.bind_keys([nd_ui::KeyBinding::new("shift-delete", DeleteForGood, None)]);
            let options = WindowOptions::main("main").size(size(px(WIDTH), px(HEIGHT)));
            let handle = app.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let mut list = ListState::new(cx);
                    list.set_items((0..40).collect::<Vec<u32>>(), cx);
                    let mut inner = ListState::new(cx);
                    inner.set_items(vec![100, 101, 102], cx);
                    Scene { list, log: scene_log, plain, items, over: None, removed: false, inner }
                })
            });
            window = Some(handle.id());
        })
    });
    let mut registry = ThemeRegistry::new(preset);
    registry.set_os(OsTheme { scheme: Some(scheme), ..registry.os().clone() });
    host.backend().set_theme(registry);
    let mut rig = Rig { cx, host, window: window.expect("window"), log };
    rig.settle();
    rig
}

impl Rig {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
            self.cx.update(|cx| {
                self.host.pump(cx);
                self.host.draw(cx);
            });
        }
        self.cx.run_until_parked();
    }

    /// Real time passes: springs run on the wall clock.
    fn wait(&mut self, ms: u64) {
        for _ in 0..ms / 16 {
            std::thread::sleep(Duration::from_millis(16));
            self.settle();
        }
    }

    fn send(&mut self, input: PlatformInput) {
        let handle = self.host.window_handle(self.window).expect("handle");
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_event(input, cx);
            });
        });
        self.settle();
    }

    fn point(&mut self, x: f32, y: f32) {
        let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
        self.send(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }));
    }

    fn click(&mut self, x: f32, y: f32, button: GpuiButton) {
        let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
        self.send(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }));
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }));
    }

    fn swipe(&mut self, dx: f32, dy: f32, phase: TouchPhase) {
        self.swipe_on(ScrollSource::Pointer, dx, dy, phase);
    }

    fn swipe_on(&mut self, source: ScrollSource, dx: f32, dy: f32, phase: TouchPhase) {
        self.send(PlatformInput::Scroll(ScrollEvent {
            position: point(px(200.), px(150.)),
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase: phase,
            source,
        }));
    }

    fn key(&mut self, name: &'static str) {
        let mut key = Keystroke::parse(name).expect("keystroke");
        if name.chars().count() == 1 {
            key.key_char = Some(name.to_owned());
        }
        let window = self.window;
        self.cx
            .update(|cx| self.host.update(cx, |app| app.synthesize(window, &SyntheticInput::Key(key))))
            .expect("posted");
        self.settle();
    }

    /// The key repeats: it went down before this and has not been let go.
    fn hold(&mut self, name: &'static str) {
        let keystroke = Keystroke::parse(name).expect("keystroke");
        for _ in 0..3 {
            self.send(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: true,
                prefer_character_input: false,
            }));
        }
    }

    /// A modifier goes down and up on its own, which GPUI reports as a key.
    fn tap_modifier(&mut self) {
        for modifiers in [Modifiers::shift(), Modifiers::default()] {
            let event = ModifiersChangedEvent { modifiers, capslock: Default::default() };
            self.send(PlatformInput::ModifiersChanged(event));
        }
    }

    /// The keyboard goes down the open menu to the item called `name`.
    fn go_to(&mut self, name: &str) {
        for _ in 0..12 {
            if self.on().as_deref() == Some(name) {
                return;
            }
            self.key("tab");
        }
        panic!("no {name}");
    }

    fn keys(&mut self, names: &[&'static str]) {
        for name in names {
            self.key(name);
        }
    }

    fn open_menu(&mut self) {
        self.click(60., 30., GpuiButton::Right);
        assert!(self.host.backend().menu_open(self.window));
    }

    fn overlay(&self, kind: &str) -> Option<SemanticNode> {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            tree.root.children.iter().find(|n| n.kind == kind).cloned()
        })
    }

    /// The menu item the keyboard is on.
    fn on(&self) -> Option<String> {
        self.overlay("Menu")?.children.iter().find(|n| n.focused).map(|n| n.name.clone())
    }

    fn pick(&mut self, at: &dyn nd_ui::Action) {
        let window = self.window;
        self.cx.update(|cx| self.host.update(cx, |app| app.dispatch_action(window, at)));
        self.settle();
    }

    /// What the window hands AccessKit, as if a screen reader were attached.
    fn a11y(&mut self) -> serde_json::Value {
        let handle = self.host.window_handle(self.window).expect("handle");
        self.cx.update(|cx| handle.update(cx, |_, window, _| window.activate_a11y())).expect("window");
        self.settle();
        let json = self.cx.update(|cx| handle.update(cx, |_, window, _| window.debug_a11y_tree_json()));
        serde_json::from_str(&json.expect("window").expect("a tree")).expect("JSON")
    }

    fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn image(&mut self) -> image::RgbaImage {
        let window = self.window;
        let capture = self.host.job(move |app| app.capture(window)).expect("capture");
        image::load_from_memory(&capture.png).expect("png").to_rgba8()
    }
}

fn adwaita() -> Rig {
    open(Preset::Adwaita, Scheme::Light)
}

fn menu_buttons_are_named_items() {
    let mut r = adwaita();
    r.open_menu();
    let menu = r.overlay("Menu").expect("the menu is in the semantic tree");
    let rows: Vec<(&str, bool, Option<bool>)> =
        menu.children.iter().map(|n| (n.name.as_str(), n.enabled, n.checked)).collect();
    assert_eq!(
        rows,
        [
            ("Heart", true, Some(true)),
            ("Thumbs Up", true, Some(false)),
            ("Laugh", false, None),
            ("Party", true, None),
            ("More Reactions", true, None),
            ("Copy", true, None),
            ("More", true, None),
        ]
    );
    let mut ids: Vec<_> = menu.children.iter().map(|n| n.id).collect();
    ids.dedup();
    assert_eq!(ids.len(), rows.len(), "each has an id of its own");
}

fn the_keyboard_moves_along_the_buttons() {
    let mut r = adwaita();
    r.open_menu();
    r.key("right");
    assert_eq!(r.on().as_deref(), Some("Heart"), "right enters the row a menu starts with");
    r.key("right");
    r.key("right");
    assert_eq!(r.on().as_deref(), Some("Party"), "a disabled button is passed over");
    r.key("down");
    assert_eq!(r.on().as_deref(), Some("Copy"), "down goes on to Copy");
    r.key("up");
    assert_eq!(r.on().as_deref(), Some("Party"), "and back up to the same button");
    r.keys(&["right", "right"]);
    assert_eq!(r.on().as_deref(), Some("Heart"), "it wraps");
    r.key("left");
    assert_eq!(r.on().as_deref(), Some("More Reactions"));
    r.key("left");
    r.key("enter");
    assert_eq!(r.take_log(), ["party"], "Enter runs the button's action");
    assert!(!r.host.backend().menu_open(r.window));
}

fn buttons_work_in_a_submenu() {
    let mut r = adwaita();
    r.open_menu();
    r.keys(&["up", "right"]);
    assert_eq!(r.on().as_deref(), Some("More"), "the submenu's page opens on its back row");
    r.key("down");
    assert_eq!(r.on().as_deref(), Some("Heart"));
    r.key("right");
    r.key("left");
    assert_eq!(r.on().as_deref(), Some("Heart"), "left moves along the row first");
    r.key("left");
    assert_eq!(r.on().as_deref(), Some("More Reactions"), "and wraps in it");
    r.key("down");
    assert_eq!(r.on().as_deref(), Some("More"), "past the last row is the back row");
    r.key("left");
    let names: Vec<String> = r.overlay("Menu").unwrap().children.iter().map(|n| n.name.clone()).collect();
    assert_eq!(names.last().map(String::as_str), Some("More"), "left on the back row goes back");
    assert_eq!(names.len(), 7);
}

/// An app's test finds a row or a button by name and presses it where it is.
fn menu_items_say_where_they_are() {
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let mut r = open(preset, Scheme::Light);
        let press = |r: &mut Rig, name: &str| {
            let menu = r.overlay("Menu").expect("open");
            let item = menu.children.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}"));
            let b = item.bounds.unwrap_or_else(|| panic!("{preset:?}: {name} has no bounds"));
            r.click(b.origin.x + b.size.width / 2., b.origin.y + b.size.height / 2., GpuiButton::Left);
        };
        for (name, says) in [("Copy", "copy"), ("Thumbs Up", "up"), ("Party", "party")] {
            r.open_menu();
            press(&mut r, name);
            assert_eq!(r.take_log(), [says], "{preset:?}");
        }
        r.open_menu();
        press(&mut r, "More");
        r.wait(400);
        press(&mut r, "Heart");
        assert_eq!(r.take_log(), ["heart"], "{preset:?}: in a submenu");
    }
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(tall));
    r.open_menu();
    let rows = r.overlay("Menu").expect("open").children;
    assert!(rows[0].bounds.is_some() && rows[39].bounds.is_none(), "a row scrolled out of view has none");
}

/// Where the centre of button `at` of the open menu's first row is.
fn button_at(r: &Rig, at: usize) -> (f32, f32) {
    let menu = r.overlay("Menu").and_then(|n| n.bounds).expect("laid out");
    // The page's padding and the row's, then 32 px buttons side by side.
    (menu.origin.x + 6. + 12. + 16. + 32. * at as f32, menu.origin.y + 6. + 16.)
}

fn a_click_runs_a_button_and_a_disabled_one_keeps_the_menu() {
    let mut r = adwaita();
    r.open_menu();
    let (x, y) = button_at(&r, 2);
    r.click(x, y, GpuiButton::Left);
    assert!(r.host.backend().menu_open(r.window), "a disabled button does nothing");
    assert!(r.take_log().is_empty());
    let (x, y) = button_at(&r, 1);
    r.click(x, y, GpuiButton::Left);
    assert_eq!(r.take_log(), ["up"]);
    assert!(!r.host.backend().menu_open(r.window));
}

fn the_picker_opens_where_the_menu_was() {
    let mut r = adwaita();
    r.open_menu();
    let (x, y) = button_at(&r, 4);
    r.click(x, y, GpuiButton::Left);
    assert!(r.host.backend().picker_open(r.window), "the menu's button opened the picker");
    let node = r.overlay("EmojiPicker").expect("in the semantic tree");
    assert_eq!((node.name.as_str(), node.children[0].name.as_str()), ("Emoji", "Search Emoji"));
    r.keys(&["t", "a", "d", "a"]);
    let node = r.overlay("EmojiPicker").unwrap();
    assert_eq!(node.children[0].value.as_deref(), Some("tada"), "typing searches");
    assert_eq!(node.children[1].name, "party popper");
    r.key("enter");
    assert_eq!(r.take_log(), ["picked Some(\"\u{1f389}\")"]);
    assert!(!r.host.backend().picker_open(r.window));

    // The same by keyboard alone.
    r.open_menu();
    r.keys(&["right", "left", "enter"]);
    assert!(r.host.backend().picker_open(r.window));
    r.key("escape");
    assert_eq!(r.take_log(), ["picked None"]);
}

/// GPUI hands a key to the root's own listeners only while something in the window has the focus.
fn the_picker_opens_from_the_keyboard_with_a_field_focused() {
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let mut r = open_with(preset, Scheme::Light, true, Some(opens_things));
        r.keys(&["tab", "tab"]);
        let focused = r.host.read(|app| (app.focused(r.window), app.node_with_id(r.window, "composer").map(|n| n.0)));
        assert!(focused.0.is_some() && focused.0 == focused.1, "{preset:?}: the field has the focus");
        for item in ["Pick", "Pick and Stay", "More Reactions"] {
            for key in ["enter", "space"] {
                r.open_menu();
                r.go_to(item);
                r.key(key);
                assert!(r.host.backend().picker_open(r.window), "{preset:?}: {item} by {key}");
                assert!(!r.host.backend().menu_open(r.window), "{preset:?}: {item} by {key}");
                r.hold(key);
                assert!(r.host.backend().picker_open(r.window), "{preset:?}: {item}: the held {key} picks nothing");
                r.key("escape");
                if r.host.backend().picker_open(r.window) {
                    r.key("escape");
                }
                assert_eq!(r.take_log(), ["picked None"], "{preset:?}: {item} by {key}");
            }
        }
    }
}

/// Emptying the Trash for good: Enter on the menu's item, held into the alert it opens.
fn a_held_key_answers_neither_a_menu_nor_the_alert_it_opened() {
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let mut r = open_with(preset, Scheme::Light, false, Some(opens_things));
        let showing = |r: &Rig| r.host.backend().showing_dialog(r.window).is_some();
        r.open_menu();
        r.hold("down");
        r.hold("up");
        r.go_to("Empty Trash");
        for key in ["enter", "space"] {
            r.hold(key);
            assert!(r.host.backend().menu_open(r.window) && !showing(&r), "{preset:?}: held {key} runs no item");
        }
        r.key("enter");
        assert!(showing(&r), "{preset:?}: a new press does");
        for key in ["enter", "space", "escape"] {
            r.hold(key);
            assert!(showing(&r) && r.take_log().is_empty(), "{preset:?}: held {key} answers nothing");
        }
        r.key("enter");
        assert_eq!(r.take_log(), ["answer 0"], "{preset:?}: a press that starts after it opened does");
        r.hold("enter");
        assert!(r.take_log().is_empty() && !showing(&r));

        r.pick(&EmptyTrash);
        r.hold("tab");
        r.key("escape");
        assert_eq!(r.take_log(), ["answer 1"], "{preset:?}");
    }
}

/// Return closes a menu or a picker over the field a chat sends its draft from.
fn a_key_that_closed_something_stays_out_of_the_field_under_it() {
    let panel_up = |r: &Rig| {
        r.host.read(|app| {
            app.semantic_window(r.window).expect("window").root.iter().any(|n| n.name == "Over it" && n.visible)
        })
    };
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let mut r = open_with(preset, Scheme::Light, true, None);
        r.keys(&["tab", "tab", "enter"]);
        assert_eq!(r.take_log(), ["sent"], "{preset:?}: Return in the field sends");
        r.hold("enter");
        assert!(r.take_log().is_empty(), "{preset:?}: once, however long it is held");

        r.open_menu();
        r.go_to("Copy");
        r.key("enter");
        r.tap_modifier();
        r.hold("enter");
        assert_eq!(r.take_log(), ["copy"], "{preset:?}: held after it closed the menu");
        r.key("enter");
        assert_eq!(r.take_log(), ["sent"], "{preset:?}: pressed again");

        r.pick(&PickAtMessage);
        r.keys(&["down", "enter"]);
        r.hold("enter");
        let log = r.take_log();
        assert!(log.len() == 1 && log[0].starts_with("picked Some"), "{preset:?}: held after a pick: {log:?}");

        r.pick(&EmptyTrash);
        r.key("enter");
        r.hold("enter");
        assert_eq!(r.take_log(), ["answer 0"], "{preset:?}: held after the alert");

        r.pick(&OverPanel);
        r.pick(&PickAtMessage);
        r.key("escape");
        r.hold("escape");
        assert_eq!(r.take_log(), ["picked None"], "{preset:?}");
        assert!(panel_up(&r), "{preset:?}: Escape held after a picker leaves the panel");
        r.key("escape");
        assert!(!panel_up(&r), "{preset:?}: pressed again it closes it");
    }
}

fn a_menu_and_its_picker_close_with_their_element() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(opens_things));
    r.open_menu();
    r.pick(&RemoveMessage);
    assert!(!r.host.backend().menu_open(r.window));
    assert!(r.take_log().is_empty(), "no item ran");

    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(opens_things));
    r.open_menu();
    r.go_to("Pick");
    r.key("enter");
    assert!(r.host.backend().picker_open(r.window));
    r.pick(&RemoveMessage);
    assert!(!r.host.backend().picker_open(r.window));
    assert_eq!(r.take_log(), ["picked None"]);

    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, None);
    r.pick(&PickAtMessage);
    r.pick(&RemoveMessage);
    assert!(r.host.backend().picker_open(r.window), "one the app put at an element stays");
}

fn a_menu_closes_as_its_element_starts_to_leave() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, true, None);
    r.open_menu();
    r.pick(&RemoveMessage);
    let paints = nd_ui::backend::Backend::paints(r.host.backend(), r.window).expect("paints");
    let fading = paints.iter().any(|p| p.label == "See you at eight?");
    assert!(fading, "still drawn on its way out");
    assert!(!r.host.backend().menu_open(r.window));
}

/// A chat scrolls to a message that comes in while the picker is up for another one.
fn a_picker_stays_while_its_row_is_only_out_of_view() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, true, None);
    r.click(100., 220., GpuiButton::Right);
    assert_eq!(r.overlay("Menu").expect("the row's menu").children[0].name, "Pick");
    r.go_to("Pick");
    r.key("enter");
    assert!(r.host.backend().picker_open(r.window));
    r.pick(&ScrollToEnd);
    r.wait(400);
    assert!(r.host.backend().picker_open(r.window) && r.take_log().is_empty(), "the row still exists");
    r.pick(&RemoveRows);
    assert_eq!(r.take_log(), ["picked None"], "now it does not");
}

/// The inner list goes with the outer row that scrolled away, and its rows with it.
fn a_menu_in_a_nested_list_stays_while_the_outer_row_is_out_of_view() {
    let open = || {
        let mut r = open_with(Preset::Adwaita, Scheme::Light, false, None);
        r.pick(&NestList);
        r.click(100., 100., GpuiButton::Right);
        assert_eq!(r.overlay("Menu").expect("the inner row's menu").children[0].name, "Pick");
        r
    };
    let inner_drawn = |r: &Rig| {
        let paints = nd_ui::backend::Backend::paints(r.host.backend(), r.window).expect("paints");
        paints.iter().any(|p| p.label.starts_with("Reply"))
    };
    let mut r = open();
    assert!(inner_drawn(&r));
    r.pick(&ScrollToEnd);
    r.wait(400);
    assert!(!inner_drawn(&r));
    assert!(r.host.backend().menu_open(r.window), "the outer row still exists");
    r.pick(&RemoveRows);
    assert!(!r.host.backend().menu_open(r.window), "now it does not");

    let mut r = open();
    r.pick(&RemoveInner);
    assert!(!r.host.backend().menu_open(r.window), "the inner row is gone, the outer one is not");
}

fn a_picker_takes_only_the_place_of_its_own_menu() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(opens_things));
    // An app that asks after some work, when the user has moved on to another menu.
    r.open_menu();
    r.key("escape");
    r.open_menu();
    r.pick(&MoreReactions);
    assert_eq!(r.take_log(), ["picked None"]);
    assert!(r.host.backend().menu_open(r.window), "the new menu is not the one it belonged to");
    r.key("escape");

    r.open_menu();
    r.go_to("Replace");
    r.key("enter");
    assert!(r.host.backend().picker_open(r.window), "dismissed first, then opened, in one action");
    assert!(r.take_log().is_empty());
}

fn no_key_answers_an_alert_of_destructive_buttons_unasked() {
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        let mut r = open(preset, Scheme::Light);
        r.pick(&EraseAll);
        r.keys(&["enter", "space", "escape"]);
        assert!(r.take_log().is_empty(), "{preset:?}");
        assert!(r.host.backend().showing_dialog(r.window).is_some(), "{preset:?}: Escape does nothing");
        r.keys(&["tab", "enter"]);
        assert_eq!(r.take_log(), ["answer 0"], "{preset:?}: the user moved to it");

        r.pick(&SaveOrNot);
        r.key("escape");
        assert!(r.take_log().is_empty(), "{preset:?}: Escape chooses between no two plain buttons");
        r.key("enter");
        assert_eq!(r.take_log(), ["answer 0"], "{preset:?}");
    }
}

fn an_alert_whose_window_closes_is_dismissed() {
    for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
        for alert in [&EraseAll as &dyn nd_ui::Action, &EmptyTrash] {
            let mut r = open(preset, Scheme::Light);
            r.pick(alert);
            let window = r.window;
            r.cx.update(|cx| r.host.update(cx, |app| app.close_window(window)));
            r.settle();
            assert_eq!(r.take_log(), ["dismissed"], "{preset:?}: {}", alert.name());
        }
    }
}

fn an_app_shows_its_own_recents() {
    let mut r = adwaita();
    r.pick(&PickOwn);
    let on = |r: &Rig| r.overlay("EmojiPicker").expect("open").children.get(1).map(|n| n.name.clone());
    r.key("down");
    assert_eq!(on(&r).as_deref(), Some("party popper"), "it opens on them, in the app's order");
    r.key("right");
    assert_eq!(on(&r).as_deref(), Some("cat"));
    r.key("enter");
    assert_eq!(r.take_log(), ["picked Some(\"\u{1f408}\")"]);
}

fn an_app_closes_its_menu_and_picker() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(opens_things));
    let dismiss = |r: &mut Rig| {
        let window = r.window;
        r.cx.update(|cx| r.host.update(cx, |app| nd_components::services::dismiss_menus(app, window)));
        r.settle();
    };
    dismiss(&mut r);
    r.open_menu();
    dismiss(&mut r);
    assert!(!r.host.backend().menu_open(r.window));
    assert!(r.take_log().is_empty(), "no item ran");

    r.pick(&PickAtMessage);
    dismiss(&mut r);
    assert!(!r.host.backend().picker_open(r.window));
    assert_eq!(r.take_log(), ["picked None"]);

    let window = r.window;
    r.cx.update(|cx| {
        r.host.update(cx, |app| {
            app.dispatch_action(window, &PickAtMessage);
            nd_components::services::dismiss_menus(app, window);
        })
    });
    r.settle();
    assert!(!r.host.backend().picker_open(r.window), "one opened in the same update closes too");
    assert_eq!(r.take_log(), ["picked None"]);
}

fn the_picker_shows_the_selected_emoji_and_reports_it_again() {
    let mut r = adwaita();
    r.pick(&PickAgain);
    let options = r.overlay("EmojiPicker").expect("open").children;
    let heart = options.iter().find(|n| n.checked == Some(true)).expect("the selected emoji shows");
    assert_eq!((heart.name.as_str(), heart.selected), ("red heart", None), "marked, with the keyboard still in search");
    let tree = r.a11y();
    assert_eq!(named(&tree, "red heart")["toggled"], "True");
    r.keys(&["down", "enter"]);
    assert_eq!(r.take_log(), ["picked Some(\"\u{2764}\")"], "the arrows start from it, and the app hears its own text");
}

fn the_picker_opens_at_an_element_and_always_answers_once() {
    let mut r = adwaita();
    r.pick(&PickAtMessage);
    assert!(r.host.backend().picker_open(r.window));
    r.pick(&PickAtMessage);
    assert_eq!(r.take_log(), ["picked None"], "a second picker answers the first");
    r.click(WIDTH - 4., HEIGHT - 4., GpuiButton::Left);
    assert_eq!(r.take_log(), ["picked None"], "a press outside closes it");
    assert!(!r.host.backend().picker_open(r.window));

    r.pick(&PickAtNothing);
    assert_eq!(r.take_log(), ["picked None"], "nothing to anchor to");
    assert!(!r.host.backend().picker_open(r.window));
}

fn the_picker_applies_a_skin_tone_chosen_by_keyboard() {
    let mut r = adwaita();
    r.pick(&PickAtMessage);
    // Down lands on the grid, up from its top row is the tones, right is the lightest.
    r.keys(&["down", "up", "home", "up", "right", "enter", "t", "h", "u", "m", "b", "s", "enter"]);
    assert_eq!(r.take_log(), ["picked Some(\"\u{1f44d}\u{1f3fb}\")"]);
    // The tone is remembered; the next test starts from the default again.
    r.pick(&PickAtMessage);
    r.keys(&["down", "up", "left", "enter", "escape"]);
}

fn a_row_swiped_past_the_distance_acts_on_release() {
    let mut r = adwaita();
    r.swipe(0., 0., TouchPhase::Started);
    for _ in 0..8 {
        r.swipe(10., 0., TouchPhase::Moved);
    }
    assert!(r.take_log().is_empty(), "nothing runs while the fingers are down");
    r.swipe(0., 0., TouchPhase::Ended);
    assert_eq!(r.take_log(), ["reply 1"]);
    r.wait(600);

    r.swipe(0., 0., TouchPhase::Started);
    for _ in 0..5 {
        r.swipe(10., 0., TouchPhase::Moved);
    }
    r.swipe(0., 0., TouchPhase::Ended);
    r.wait(600);
    assert!(r.take_log().is_empty(), "short of the distance it springs back");

    r.swipe(0., 0., TouchPhase::Started);
    for _ in 0..8 {
        r.swipe(12., -20., TouchPhase::Moved);
    }
    r.swipe(0., 0., TouchPhase::Ended);
    assert!(r.take_log().is_empty(), "a scroll that leans to the side never acts");
}

/// The element called `name` in an accessibility tree, without its actions.
fn named(tree: &serde_json::Value, name: &str) -> serde_json::Value {
    let nodes = tree["nodes"].as_object().expect("nodes");
    let mut found = nodes.values().map(|n| &n["aria"]).filter(|aria| aria["label"] == name);
    let mut aria = found.next().unwrap_or_else(|| panic!("no {name:?} in {tree:#}")).clone();
    assert!(found.next().is_none(), "two called {name:?}");
    aria.as_object_mut().expect("aria").remove("on_action");
    aria
}

fn acts(tree: &serde_json::Value, name: &str) -> Vec<String> {
    let nodes = tree["nodes"].as_object().expect("nodes");
    let node = nodes.values().find(|n| n["aria"]["label"] == name).expect("named");
    let actions = node["aria"]["on_action"].as_array().cloned().unwrap_or_default();
    actions.iter().map(|a| a.as_str().expect("action").to_owned()).collect()
}

/// The name of the element a screen reader hears as focused.
fn focus(tree: &serde_json::Value) -> Option<&str> {
    let id = tree["active_descendant_focus"].as_str().or(tree["gpui_focus"].as_str())?;
    tree["nodes"][id]["aria"]["label"].as_str()
}

fn plain_elements_reach_the_accessibility_tree() {
    use serde_json::json;
    let mut r = open_with(Preset::Adwaita, Scheme::Light, true, None);
    let tree = r.a11y();
    assert_eq!(named(&tree, "Reactions"), json!({ "role": "Toolbar", "label": "Reactions" }));
    assert_eq!(named(&tree, "Mine"), json!({ "role": "Button", "label": "Mine", "toggled": "True" }));
    assert_eq!(named(&tree, "Off"), json!({ "role": "Button", "label": "Off", "toggled": "False" }));
    assert_eq!(named(&tree, "All"), json!({ "role": "Tab", "label": "All", "selected": true }));
    assert_eq!(named(&tree, "Hearts"), json!({ "role": "Tab", "label": "Hearts", "selected": false }));
    assert_eq!(acts(&tree, "Mine"), ["Click", "Focus"]);
    assert!(acts(&tree, "Off").is_empty(), "disabled");
    assert_eq!(focus(&tree), None);

    r.key("tab");
    assert_eq!(focus(&r.a11y()), Some("Mine"), "nd's own focus is the one announced");
}

fn an_open_menu_and_picker_are_announced() {
    use serde_json::json;
    let mut r = adwaita();
    r.open_menu();
    let tree = r.a11y();
    assert_eq!(named(&tree, "Add Reaction"), json!({ "role": "Group", "label": "Add Reaction" }));
    let toggle = |name: &str, on: &str| json!({ "role": "MenuItemCheckBox", "label": name, "toggled": on });
    assert_eq!(named(&tree, "Heart"), toggle("Heart", "True"));
    assert_eq!(named(&tree, "Thumbs Up"), toggle("Thumbs Up", "False"), "a toggle in both states");
    assert_eq!(named(&tree, "Copy"), json!({ "role": "MenuItem", "label": "Copy" }));
    assert_eq!(named(&tree, "More"), json!({ "role": "MenuItem", "label": "More", "expanded": false }));
    assert!(acts(&tree, "Laugh").is_empty(), "disabled");
    assert_eq!(acts(&tree, "Copy"), ["Click"]);
    r.key("right");
    assert_eq!(focus(&r.a11y()), Some("Heart"));
    r.key("down");
    assert_eq!(focus(&r.a11y()), Some("Copy"));
    r.key("escape");

    r.pick(&PickAtMessage);
    assert_eq!(focus(&r.a11y()), Some("Search Emoji"));
    r.keys(&["t", "a", "d", "a"]);
    let tree = r.a11y();
    assert_eq!(focus(&tree), Some("party popper"));
    let cell = json!({ "role": "ListBoxOption", "label": "party popper", "selected": true });
    assert_eq!(named(&tree, "party popper"), cell);
    assert_eq!(named(&tree, "Search Results"), json!({ "role": "ListBox", "label": "Search Results" }));

    r.key("escape");
    r.keys(&["c", "a", "t"]);
    let before = focus(&r.a11y()).map(str::to_owned);
    for x in (60..320).step_by(20) {
        r.point(x as f32, 200.);
        assert_eq!(focus(&r.a11y()).map(str::to_owned), before, "the pointer does not move the focus");
    }
}

fn a_swipe_acts_on_a_driver_that_reports_no_lift() {
    let mut r = adwaita();
    // One move: the router reads the wall clock, and a slow machine puts pauses between several.
    let pull = |r: &mut Rig, source| r.swipe_on(source, 80., 0., TouchPhase::Moved);
    pull(&mut r, ScrollSource::Pointer);
    r.wait(200);
    assert!(r.take_log().is_empty(), "a pause is no release while the driver is unknown");
    r.wait(600);

    pull(&mut r, ScrollSource::TrackpadWithoutLift);
    r.wait(200);
    assert_eq!(r.take_log(), ["reply 1"]);
    pull(&mut r, ScrollSource::TrackpadWithoutLift);
    r.wait(200);
    assert!(r.take_log().is_empty(), "the same touch may have moved on");
}

/// A dialog, a palette or an overlay that opens over the picker has the keyboard.
fn a_surface_over_the_picker_closes_it() {
    for over in [Over::Alert, Over::Palette, Over::Panel] {
        let mut r = adwaita();
        r.pick(&PickAtMessage);
        assert!(r.host.backend().picker_open(r.window));
        match over {
            Over::Alert => r.pick(&OverAlert),
            Over::Palette => r.pick(&OverPalette),
            Over::Panel => r.pick(&OverPanel),
        }
        assert!(!r.host.backend().picker_open(r.window), "{over:?}");
        assert_eq!(r.take_log(), ["picked None"], "{over:?}");
        r.key("enter");
        let log = r.take_log();
        assert!(log.iter().all(|line| !line.starts_with("picked")), "{over:?}: {log:?}");
        r.key("escape");
        r.wait(400);
        r.pick(&PickAtMessage);
        assert!(r.host.backend().picker_open(r.window), "{over:?}: opens again afterwards");
        r.key("t");
        assert_eq!(r.overlay("EmojiPicker").expect("open").children[0].value.as_deref(), Some("t"), "{over:?}");
    }
}

fn home_end_and_tab_stay_in_the_menu() {
    let mut r = adwaita();
    r.open_menu();
    let on = |r: &Rig| r.overlay("Menu").expect("open").children.iter().find(|n| n.focused).map(|n| n.name.clone());
    r.key("end");
    assert_eq!(focus(&r.a11y()), Some("More"));
    r.key("home");
    assert_eq!(on(&r).as_deref(), Some("Heart"));
    for next in ["Thumbs Up", "Party", "More Reactions"] {
        r.key("tab");
        assert_eq!(on(&r).as_deref(), Some(next), "Tab goes through the row, past what is disabled");
    }
    r.key("tab");
    assert_eq!(focus(&r.a11y()), Some("Copy"));
    r.key("shift-tab");
    assert_eq!(on(&r).as_deref(), Some("More Reactions"), "back into the row at its end");

    r.take_log();
    for under in ["pagedown", "delete", "shift-delete", "shift-insert", "shift-backspace", "shift-enter"] {
        r.key(under);
        assert!(r.overlay("Menu").is_some(), "{under}");
    }
    assert!(r.take_log().is_empty(), "nothing under the menu hears them");

    r.key("home");
    r.keys(&["right", "home"]);
    assert_eq!(on(&r).as_deref(), Some("Heart"), "home on the row itself goes to its first button");
    r.keys(&["end", "right", "end"]);
    assert_eq!(on(&r).as_deref(), Some("More Reactions"), "end in a submenu that ends in a row");
    r.key("escape");
    r.key("shift-delete");
    assert_eq!(r.take_log(), ["delete for good"], "with the menu closed the shortcut runs");
}

fn a_plain_toggle_tells_its_state() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, true, None);
    r.open_menu();
    let checked = |r: &Rig, name: &str| {
        let menu = r.overlay("Menu").expect("open");
        menu.children.iter().find(|n| n.name == name).expect("an item").checked
    };
    assert_eq!((checked(&r, "Pinned"), checked(&r, "Muted")), (Some(true), Some(false)));
    assert_eq!(checked(&r, "Copy"), None);
}

fn checked(r: &Rig, name: &str) -> Option<bool> {
    let menu = r.overlay("Menu").expect("open");
    menu.children.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}")).checked
}

fn space_changes_a_toggle_and_keeps_the_menu() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(every_kind));
    r.open_menu();
    r.keys(&["down", "down", "down"]);
    assert_eq!(r.on().as_deref(), Some("Pinned"));
    r.key("space");
    assert_eq!(checked(&r, "Pinned"), Some(false));
    r.key("space");
    assert_eq!(checked(&r, "Pinned"), Some(true));
    assert_eq!(r.take_log(), ["copy", "copy"], "each ran the action");

    r.keys(&["down", "right", "down", "down"]);
    assert_eq!(r.on().as_deref(), Some("Size"));
    r.key("space");
    let marks = ["Name", "Size", "Folders First"].map(|name| checked(&r, name));
    assert_eq!(marks, [Some(false), Some(true), Some(true)], "one of its group, and none past the separator");
    r.key("space");
    assert_eq!(checked(&r, "Size"), Some(true), "a choice does not switch off");
    r.keys(&["down", "space"]);
    let marks = ["Name", "Size", "Folders First"].map(|name| checked(&r, name));
    assert_eq!(marks, [Some(false), Some(true), Some(false)]);
    r.take_log();

    r.key("escape");
    r.open_menu();
    r.keys(&["down", "down", "space"]);
    assert_eq!(r.take_log(), ["delete for good"]);
    assert!(!r.host.backend().menu_open(r.window), "space on a command closes the menu");
}

fn menus_tell_their_headings_and_radio_items() {
    for preset in [Preset::Adwaita, Preset::Fluent] {
        let mut r = open_with(preset, Scheme::Light, false, Some(every_kind));
        r.open_menu();
        let heading = named(&r.a11y(), "Default App");
        assert_eq!(heading["role"], "Label", "{preset:?}");
    }
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(every_kind));
    r.open_menu();
    r.keys(&["end", "right"]);
    r.wait(300);
    let tree = r.a11y();
    for (name, role, toggled) in [
        ("Name", "MenuItemRadio", "True"),
        ("Size", "MenuItemRadio", "False"),
        ("Folders First", "MenuItemCheckBox", "True"),
    ] {
        let node = named(&tree, name);
        assert_eq!((node["role"].as_str(), node["toggled"].as_str()), (Some(role), Some(toggled)), "{node}");
    }
}

/// A press that opened the menu and is let go over a row chooses it; one that began in the menu has
/// to end on the row it began on.
fn a_release_over_a_row_chooses_it() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(every_kind));
    let release = |r: &mut Rig, y: f32| {
        let (position, modifiers) = (point(px(100.), px(y)), Modifiers::default());
        r.send(PlatformInput::MouseUp(MouseUpEvent { button: GpuiButton::Left, position, modifiers, click_count: 1 }));
    };
    r.open_menu();
    let menu = r.overlay("Menu").and_then(|n| n.bounds).expect("laid out");
    // From the bottom: Sort By, then Pinned, Paste and Delete, 32 px each over 6 px of padding.
    let row = |up: f32| menu.origin.y + menu.size.height - 6. - 32. * up + 16.;
    let (pinned, delete) = (row(2.), row(4.));
    r.point(100., delete);
    release(&mut r, delete);
    assert_eq!(r.take_log(), ["delete for good"]);
    assert!(!r.host.backend().menu_open(r.window));

    r.open_menu();
    let (position, paths) = (point(px(100.), px(delete)), ExternalPaths(vec!["/tmp/a".into()].into()));
    r.send(PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }));
    r.send(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
    assert!(r.take_log().is_empty(), "files let go on a row choose nothing");
    assert!(r.host.backend().menu_open(r.window));
    r.point(100., pinned);
    let (position, modifiers) = (point(px(100.), px(pinned)), Modifiers::default());
    r.send(PlatformInput::MouseDown(MouseDownEvent {
        button: GpuiButton::Left,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    }));
    r.point(100., delete);
    release(&mut r, delete);
    assert!(r.take_log().is_empty(), "dragged from one row to another");
    assert!(r.host.backend().menu_open(r.window));
}

fn the_keyboard_scrolls_a_tall_menu_clear_of_its_fades() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(tall));
    r.open_menu();
    let menu = r.overlay("Menu").and_then(|n| n.bounds).expect("laid out");
    let (top, bottom) = (menu.origin.y, menu.origin.y + menu.size.height);
    assert!(menu.size.height <= HEIGHT - 16., "it keeps inside the window");
    let at = |r: &mut Rig, y: f32| {
        r.point(100., y);
        r.on()
    };
    r.key("end");
    assert_eq!(r.on().as_deref(), Some("More"));
    assert_eq!(at(&mut r, bottom - 7.).as_deref(), Some("More"), "6 px of padding under the last row");
    assert_eq!(at(&mut r, bottom - 5.), None);
    r.key("end");
    for _ in 0..20 {
        r.key("up");
    }
    assert_eq!(r.on().as_deref(), Some("Row 21"));
    assert_eq!(at(&mut r, top + 17.).as_deref(), Some("Row 21"), "a row at the edge starts under the fade");
    assert_eq!(at(&mut r, top + 15.).as_deref(), Some("Row 20"));
    r.key("home");
    assert_eq!(r.on().as_deref(), Some("Row 1"));
    let first = (0..80).find_map(|y| at(&mut r, top + y as f32).map(|name| (name, y)));
    let (name, y) = first.expect("a row");
    assert!(name == "Row 1" && y > 20, "the heading over the first row shows: {name} at {y}");
    r.key("home");
    for _ in 0..20 {
        r.key("down");
    }
    assert_eq!(at(&mut r, bottom - 17.).as_deref(), Some("Row 21"));
    assert_eq!(at(&mut r, bottom - 15.).as_deref(), Some("Row 22"));

    r.keys(&["end", "right"]);
    r.wait(300);
    assert_eq!(at(&mut r, top + 7.).as_deref(), Some("More"), "the back row starts the page");
    r.keys(&["home", "left"]);
    r.wait(300);
    assert_eq!(r.on().as_deref(), Some("More"));
    assert_eq!(at(&mut r, bottom - 7.).as_deref(), Some("More"), "back at the row that had opened it");
}

fn a_long_submenu_sets_the_width_before_it_opens() {
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(long_submenu));
    r.open_menu();
    let width = |r: &Rig| r.overlay("Menu").and_then(|n| n.bounds).expect("laid out").size.width;
    let before = width(&r);
    assert!(before > 250., "as wide as the submenu's widest row: {before}");
    r.keys(&["end", "right"]);
    r.wait(16);
    assert_eq!(width(&r), before, "the page slides in without the menu growing");
}

fn an_icon_that_does_not_decode_gives_way_to_the_generic_one() {
    #[cfg(target_os = "linux")]
    let generic = nd_icons::themed("application-x-executable", 16, 1).is_some();
    #[cfg(not(target_os = "linux"))]
    let generic = false;
    if common::no_captures() || !generic {
        return;
    }
    let mut r = open_with(Preset::Adwaita, Scheme::Light, false, Some(broken_icons));
    r.open_menu();
    r.wait(400);
    let menu = r.overlay("Menu").and_then(|n| n.bounds).expect("laid out");
    let image = r.image();
    let scale = image.width() as f32 / WIDTH;
    let icon = |row: u32| {
        let at = |v: f32| (v * scale).round() as u32;
        let (x, y) = (menu.origin.x + 18., menu.origin.y + 6. + 32. * row as f32 + 8.);
        image::imageops::crop_imm(&image, at(x), at(y), at(16.), at(16.)).to_image()
    };
    assert_ne!(icon(1), icon(2), "a missing icon shows the generic one");
    assert_eq!(icon(0), icon(1), "and so does a file that is no picture");
}

const LOOKS: [(Preset, &str); 3] = [(Preset::Adwaita, "adwaita"), (Preset::Fluent, "fluent"), (Preset::MacOs, "macos")];
const SCHEMES: [(Scheme, &str); 2] = [(Scheme::Light, "light"), (Scheme::Dark, "dark")];

fn goldens() {
    if common::no_captures() {
        return;
    }
    let mut failed = Vec::new();
    for (preset, look) in LOOKS {
        for (scheme, tone) in SCHEMES {
            let mut r = open(preset, scheme);
            r.open_menu();
            r.keys(&["right", "right"]);
            r.wait(400);
            failed.extend(golden::golden(&r.image(), &format!("menu-buttons-{look}-{tone}")).err());
            r.key("escape");
            r.wait(400);

            r.swipe(0., 0., TouchPhase::Started);
            for _ in 0..8 {
                r.swipe(10., 0., TouchPhase::Moved);
            }
            failed.extend(golden::golden(&r.image(), &format!("swipe-to-act-{look}-{tone}")).err());
            r.swipe(0., 0., TouchPhase::Ended);
            r.wait(600);

            r.pick(&PickAtMessage);
            r.key("tab");
            r.keys(&["down", "right"]);
            r.wait(400);
            failed.extend(golden::golden(&r.image(), &format!("emoji-picker-{look}-{tone}")).err());
        }
    }
    for (scheme, tone) in SCHEMES {
        let mut r = open_with(Preset::Adwaita, scheme, false, Some(every_kind));
        r.open_menu();
        r.keys(&["down", "down"]);
        r.wait(200);
        failed.extend(golden::golden(&r.image(), &format!("menu-adwaita-{tone}")).err());
        r.keys(&["end", "right"]);
        r.wait(400);
        failed.extend(golden::golden(&r.image(), &format!("menu-page-adwaita-{tone}")).err());
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

fn main() {
    // The picker keeps what was used last in the user's state directory; every run starts bare.
    let state = std::env::temp_dir().join(format!("nd-reactions-{}", std::process::id()));
    unsafe { std::env::set_var("XDG_STATE_HOME", &state) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: &[(&str, fn())] = &[
        // First: it needs a picker with nothing used yet.
        ("reactions::goldens", goldens),
        ("reactions::menu_buttons_are_named_items", menu_buttons_are_named_items),
        ("reactions::the_keyboard_moves_along_the_buttons", the_keyboard_moves_along_the_buttons),
        ("reactions::buttons_work_in_a_submenu", buttons_work_in_a_submenu),
        (
            "reactions::a_click_runs_a_button_and_a_disabled_one_keeps_the_menu",
            a_click_runs_a_button_and_a_disabled_one_keeps_the_menu,
        ),
        ("reactions::the_picker_opens_where_the_menu_was", the_picker_opens_where_the_menu_was),
        (
            "reactions::the_picker_opens_from_the_keyboard_with_a_field_focused",
            the_picker_opens_from_the_keyboard_with_a_field_focused,
        ),
        (
            "reactions::a_held_key_answers_neither_a_menu_nor_the_alert_it_opened",
            a_held_key_answers_neither_a_menu_nor_the_alert_it_opened,
        ),
        ("reactions::an_app_closes_its_menu_and_picker", an_app_closes_its_menu_and_picker),
        (
            "reactions::a_key_that_closed_something_stays_out_of_the_field_under_it",
            a_key_that_closed_something_stays_out_of_the_field_under_it,
        ),
        ("reactions::a_menu_and_its_picker_close_with_their_element", a_menu_and_its_picker_close_with_their_element),
        ("reactions::menu_items_say_where_they_are", menu_items_say_where_they_are),
        ("reactions::a_menu_closes_as_its_element_starts_to_leave", a_menu_closes_as_its_element_starts_to_leave),
        (
            "reactions::a_picker_stays_while_its_row_is_only_out_of_view",
            a_picker_stays_while_its_row_is_only_out_of_view,
        ),
        ("reactions::a_picker_takes_only_the_place_of_its_own_menu", a_picker_takes_only_the_place_of_its_own_menu),
        (
            "reactions::no_key_answers_an_alert_of_destructive_buttons_unasked",
            no_key_answers_an_alert_of_destructive_buttons_unasked,
        ),
        ("reactions::an_alert_whose_window_closes_is_dismissed", an_alert_whose_window_closes_is_dismissed),
        (
            "reactions::a_menu_in_a_nested_list_stays_while_the_outer_row_is_out_of_view",
            a_menu_in_a_nested_list_stays_while_the_outer_row_is_out_of_view,
        ),
        ("reactions::an_app_shows_its_own_recents", an_app_shows_its_own_recents),
        (
            "reactions::the_picker_shows_the_selected_emoji_and_reports_it_again",
            the_picker_shows_the_selected_emoji_and_reports_it_again,
        ),
        (
            "reactions::the_picker_opens_at_an_element_and_always_answers_once",
            the_picker_opens_at_an_element_and_always_answers_once,
        ),
        (
            "reactions::the_picker_applies_a_skin_tone_chosen_by_keyboard",
            the_picker_applies_a_skin_tone_chosen_by_keyboard,
        ),
        ("reactions::a_row_swiped_past_the_distance_acts_on_release", a_row_swiped_past_the_distance_acts_on_release),
        ("reactions::a_swipe_acts_on_a_driver_that_reports_no_lift", a_swipe_acts_on_a_driver_that_reports_no_lift),
        ("reactions::a_surface_over_the_picker_closes_it", a_surface_over_the_picker_closes_it),
        ("reactions::home_end_and_tab_stay_in_the_menu", home_end_and_tab_stay_in_the_menu),
        ("reactions::a_plain_toggle_tells_its_state", a_plain_toggle_tells_its_state),
        ("reactions::space_changes_a_toggle_and_keeps_the_menu", space_changes_a_toggle_and_keeps_the_menu),
        ("reactions::menus_tell_their_headings_and_radio_items", menus_tell_their_headings_and_radio_items),
        ("reactions::a_release_over_a_row_chooses_it", a_release_over_a_row_chooses_it),
        (
            "reactions::the_keyboard_scrolls_a_tall_menu_clear_of_its_fades",
            the_keyboard_scrolls_a_tall_menu_clear_of_its_fades,
        ),
        ("reactions::a_long_submenu_sets_the_width_before_it_opens", a_long_submenu_sets_the_width_before_it_opens),
        (
            "reactions::an_icon_that_does_not_decode_gives_way_to_the_generic_one",
            an_icon_that_does_not_decode_gives_way_to_the_generic_one,
        ),
        ("reactions::plain_elements_reach_the_accessibility_tree", plain_elements_reach_the_accessibility_tree),
        ("reactions::an_open_menu_and_picker_are_announced", an_open_menu_and_picker_are_announced),
    ];
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--list") {
        if !has("--ignored") {
            tests.iter().for_each(|(name, _)| println!("{name}: test"));
        }
        return;
    }
    if has("--ignored") {
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let mut failed = false;
    for (name, test) in tests {
        if !filters.is_empty() && !filters.iter().any(|f| if has("--exact") { *f == name } else { name.contains(*f) }) {
            continue;
        }
        let ok = std::panic::catch_unwind(*test).is_ok();
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        failed |= !ok;
    }
    let _ = std::fs::remove_dir_all(&state);
    if failed {
        std::process::exit(101);
    }
}
