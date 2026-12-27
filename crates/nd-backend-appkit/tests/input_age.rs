//! Tier 2: input that waited while the app was busy, on real AppKit windows and controls. The late
//! events are posted to the application with the time they were made, so they take AppKit's own path:
//! the event monitor, the window, its first responder. Needs no cursor. Prints
//! `ND_INPUT_AGE_OK`.

mod harness;

fn main() {
    #[cfg(target_os = "macos")]
    harness::main("appkit::input_age", || app::run());
    #[cfg(not(target_os = "macos"))]
    harness::main("appkit::input_age", || {});
}

#[cfg(target_os = "macos")]
mod app {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use nd_backend_appkit::objc2::rc::Retained;
    use nd_backend_appkit::objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
    use nd_backend_appkit::objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSTableView, NSView, NSWindow,
        NSWindowStyleMask,
    };
    use nd_backend_appkit::objc2_foundation::{MainThreadMarker, NSPoint, NSProcessInfo, NSRect, NSSize, NSString};
    use nd_backend_appkit::{AppHost, NdWindow};
    use nd_components::forms::{TextFieldState, TextSubmitted, text_field};
    use nd_components::{PaletteActivated, command_palette, palette_item};
    use nd_gpui::gpui;
    use nd_ui::prelude::*;
    use nd_ui::{KeyBinding, WindowId};

    gpui::actions!(input_age, [Chosen]);

    #[derive(Clone, Copy, PartialEq)]
    enum Screen {
        Empty,
        /// One button for whoever is open, which it names.
        SendTo(&'static str),
        /// The same one inside what it sends to.
        Conversation(&'static str),
        /// A button for each.
        Removes(&'static [&'static str]),
        /// A button, under another one or not.
        Covered(bool),
        Pair,
        Field,
        /// The field, and another one.
        Fields,
        /// The field inside something with bindings.
        BoundField,
        Palette(&'static [&'static str]),
    }

    struct Scene {
        screen: Screen,
        text: Entity<TextFieldState>,
        other: Entity<TextFieldState>,
        log: Rc<RefCell<Vec<String>>>,
    }

    impl Scene {
        fn wide(&self, id: &'static str, says: &'static str) -> nd_ui::Button {
            let log = self.log.clone();
            button(id, id)
                .w(px(200.))
                .h(px(40.))
                .focusable()
                .on_click(move |_: &ClickEvent, _, _| log.borrow_mut().push(says.into()))
        }

        fn palette(&self, ids: &[&'static str]) -> impl IntoElement + use<> {
            let log = self.log.clone();
            command_palette("palette")
                .open(true)
                .items(ids.iter().map(|id| palette_item(*id, *id)))
                .on_activate(move |e: &PaletteActivated, _, _| log.borrow_mut().push(format!("ran {}", e.id)))
        }

        fn field(&self) -> impl IntoElement + use<> {
            let log = self.log.clone();
            text_field("field")
                .bind(&self.text)
                .w(px(200.))
                .on_submit(move |e: &TextSubmitted, _, _| log.borrow_mut().push(format!("sent {}", e.text)))
        }
    }

    impl Render for Scene {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let chosen = self.log.clone();
            let screen =
                v_flex().size_full().on_action(move |_: &Chosen, _, _| chosen.borrow_mut().push("chosen".into()));
            match self.screen {
                Screen::Empty => screen,
                Screen::SendTo(to) => screen.child(self.wide("send", to).acts_on(to)),
                Screen::Conversation(to) => screen.child(div().id(to).child(self.wide("send", to))),
                Screen::Removes(names) => screen.children(names.iter().map(|name| self.wide(name, name))),
                Screen::Covered(covered) => screen
                    .child(self.wide("under", "under"))
                    .when(covered, |screen| screen.child(self.wide("above", "above").absolute().left_0().top_0())),
                Screen::Pair => screen.child(self.wide("alice", "alice")).child(self.wide("bob", "bob")),
                Screen::Field => screen.child(self.field()),
                Screen::Fields => screen.child(self.field()).child(text_field("other").bind(&self.other).w(px(200.))),
                Screen::BoundField => screen.child(div().key_context("Bound").child(self.field())),
                Screen::Palette(ids) => screen.child(self.palette(ids)),
            }
        }
    }

    define_class!(
        /// What AppKit gives a view in a window of its own, as an alert's is.
        // SAFETY: NSView has no subclassing requirements; NdTold implements no Drop.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "NdInputAgeTold"]
        #[ivars = Rc<RefCell<Vec<String>>>]
        struct NdTold;

        impl NdTold {
            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
                true
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, _event: &NSEvent) {
                self.ivars().borrow_mut().push("down".into());
            }

            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, _event: &NSEvent) {
                self.ivars().borrow_mut().push("up".into());
            }
        }
    );

    fn now() -> f64 {
        NSProcessInfo::processInfo().systemUptime()
    }

    struct Env {
        mtm: MainThreadMarker,
        host: AppHost,
        window: WindowId,
        scene: Entity<Scene>,
        log: Rc<RefCell<Vec<String>>>,
        failures: usize,
    }

    /// The middle of the button that is first on a screen, from the top left.
    const AT: (f64, f64) = (60., 20.);

    fn table_in(view: &NSView) -> Option<Retained<NSTableView>> {
        let own = view.retain().downcast::<NSTableView>().ok();
        own.or_else(|| view.subviews().iter().find_map(|inner| table_in(&inner)))
    }

    impl Env {
        fn settle(&self) {
            for _ in 0..4 {
                self.host.platform().pump(Duration::from_millis(2), Duration::from_millis(40));
                self.host.update(|app| {
                    app.drain_events();
                    app.frame();
                });
            }
            self.host.platform().pump(Duration::from_millis(2), Duration::from_millis(40));
        }

        fn ns_window(&self) -> Retained<NdWindow> {
            self.host.ns_window(self.window).expect("the window")
        }

        /// Draws `screen` before the input that waits is delivered.
        fn draw(&self, screen: Screen) {
            self.host.update(|app| {
                self.scene.update(app, |scene, cx| {
                    scene.screen = screen;
                    cx.notify();
                });
                app.frame();
            });
        }

        fn show(&self, screen: Screen) {
            self.draw(screen);
            self.settle();
            if matches!(screen, Screen::Palette(_)) {
                // It fades in, and waits for its window.
                self.host.platform().pump(Duration::from_millis(150), Duration::from_millis(400));
                self.settle();
            }
        }

        fn focus(&mut self, id: &str) {
            let focused = self.host.update(|app| app.focus_id(self.window, id));
            self.check(focused, &format!("{id} takes the focus"));
            self.settle();
        }

        fn post(&self, event: Option<Retained<NSEvent>>) {
            let event = event.expect("AppKit makes the event");
            NSApplication::sharedApplication(self.mtm).postEvent_atStart(&event, false);
        }

        fn click_in(&self, window: &NSWindow, at: NSPoint, made: f64) {
            for (kind, pressure) in [(NSEventType::LeftMouseDown, 1.), (NSEventType::LeftMouseUp, 0.)] {
                let flags = NSEventModifierFlags::empty();
                self.post(NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    kind, at, flags, made, window.windowNumber(), None, 0, 1, pressure,
                ));
            }
            self.settle();
        }

        fn click(&self, made: f64) {
            let window = self.ns_window();
            let layout = window.contentLayoutRect();
            let at = NSPoint::new(AT.0, layout.origin.y + layout.size.height - AT.1);
            self.click_in(&window, at, made);
        }

        fn stroke(&self, window: &NSWindow, kind: NSEventType, (code, typed): (u16, &str), held: bool, made: f64) {
            let typed = NSString::from_str(typed);
            self.post(NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, NSEventModifierFlags::empty(), made, window.windowNumber(), None, &typed, &typed, held, code,
            ));
        }

        fn press_in(&self, window: &NSWindow, key: (u16, &str), made: f64) {
            self.stroke(window, NSEventType::KeyDown, key, false, made);
            self.stroke(window, NSEventType::KeyUp, key, false, made);
        }

        fn press(&self, key: (u16, &str), made: f64) {
            self.press_in(&self.ns_window(), key, made);
            self.settle();
        }

        /// The window the open palette draws in.
        fn panel(&self) -> Option<Retained<NSWindow>> {
            self.ns_window().childWindows()?.iter().find(|child| child.isVisible())
        }

        fn click_first_row(&self, made: f64) {
            let panel = self.panel().expect("the palette's panel");
            let table = panel.contentView().and_then(|v| table_in(&v)).expect("its results");
            let row = table.convertRect_toView(table.rectOfRow(0), None);
            let at = NSPoint::new(row.origin.x + row.size.width / 2., row.origin.y + row.size.height / 2.);
            self.click_in(&panel, at, made);
        }

        fn check(&mut self, ok: bool, what: &str) {
            println!("{} {what}", if ok { "ok  " } else { "FAIL" });
            self.failures += usize::from(!ok);
        }

        fn said(&mut self, expected: &[&str], what: &str) {
            let said = self.log.take();
            self.check(said == expected, &format!("{what} ({said:?})"));
        }

        /// `act` made on `before` and delivered on `after` does nothing, and made there does.
        fn late(&mut self, before: Screen, after: Screen, act: impl Fn(&Self, f64), expected: &str, what: &str) {
            self.show(before);
            let made = now();
            self.settle();
            self.show(after);
            self.log.take();
            act(self, made);
            self.said(&[], &format!("late: {what}"));
            act(self, now());
            self.said(&[expected], &format!("fresh: {what}"));
        }
    }

    const RETURN: (u16, &str) = (36, "\r");
    const SPACE: (u16, &str) = (49, " ");
    const TAB: (u16, &str) = (48, "\t");
    const DELETE: (u16, &str) = (51, "\u{7f}");
    const RIGHT: (u16, &str) = (124, "\u{f703}");
    const DOWN: (u16, &str) = (125, "\u{f701}");

    pub fn run() -> ! {
        let mtm = MainThreadMarker::new().unwrap();
        let log: Rc<RefCell<Vec<String>>> = Rc::default();
        let mut opened = None;
        let host = AppHost::new(|cx| {
            cx.bind_keys(["space", "backspace"].map(|key| KeyBinding::new(key, Chosen, Some("Bound"))));
            let log = log.clone();
            let options = WindowOptions::main("Input").title("Input").size(size(px(400.), px(300.)));
            let handle = cx.open_window(options, |_, cx| {
                let text = cx.new(|_| TextFieldState::default().with_text("draft"));
                let other = cx.new(|_| TextFieldState::default().with_text("other"));
                cx.new(|_| Scene { screen: Screen::Empty, text, other, log })
            });
            opened = Some((handle.id(), handle.root().clone()));
        });
        let (window, scene) = opened.expect("a window");
        let mut env = Env { mtm, host, window, scene, log, failures: 0 };
        env.settle();

        let click = |env: &Env, made| env.click(made);
        env.late(Screen::Empty, Screen::SendTo("alice"), click, "alice", "a click on a button drawn since");
        env.late(Screen::SendTo("alice"), Screen::SendTo("bob"), click, "bob", "a click on one with another meaning");
        let (alice, bob) = (Screen::Conversation("alice"), Screen::Conversation("bob"));
        env.late(alice, bob, click, "bob", "a click on one in another place");
        let (two, one) = (Screen::Removes(&["alice", "bob"]), Screen::Removes(&["bob"]));
        env.late(two, one, click, "bob", "a click on a row that moved up");
        env.late(Screen::Covered(true), Screen::Covered(false), click, "under", "a click on what was covered");

        // A click that waited for a frame which changed nothing there.
        env.show(Screen::SendTo("alice"));
        let made = now();
        env.show(Screen::SendTo("alice"));
        env.log.take();
        env.click(made);
        env.click(made);
        env.said(&["alice", "alice"], "clicks on a button that stayed");

        let made = now();
        env.settle();
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(100., 100.));
        // SAFETY: the window is not released when it closes, and `told` is a plain view.
        let told = unsafe {
            let told = NdTold::alloc(env.mtm).set_ivars(env.log.clone());
            let told: Retained<NdTold> = msg_send![super(told), initWithFrame: frame];
            let alert = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(env.mtm),
                frame,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            alert.setReleasedWhenClosed(false);
            alert.setContentView(Some(&told));
            alert
        };
        told.orderFront(None);
        env.settle();
        env.click_in(&told, NSPoint::new(50., 50.), made);
        env.said(&[], "late: a click in a window that opened since");
        env.click_in(&told, NSPoint::new(50., 50.), now());
        env.said(&["down", "up"], "fresh: a click in it");
        env.click_in(&told, NSPoint::new(50., 50.), made);
        env.said(&[], "late: the release of a press that did not count, after one that did");
        told.close();
        env.ns_window().makeKeyAndOrderFront(None);
        env.settle();

        env.show(Screen::Pair);
        env.focus("alice");
        let made = now();
        env.settle();
        env.focus("bob");
        env.press(SPACE, made);
        env.said(&[], "late: a Space on a button that the app gave the focus since");
        env.press(SPACE, now());
        env.said(&["bob"], "fresh: a Space there");
        env.focus("alice");
        let made = now();
        env.press_in(&env.ns_window(), TAB, made);
        env.press_in(&env.ns_window(), SPACE, made);
        env.settle();
        env.said(&["bob"], "Tab and then Space typed at once");

        env.focus("alice");
        let window = env.ns_window();
        env.stroke(&window, NSEventType::KeyDown, SPACE, true, now());
        env.stroke(&window, NSEventType::KeyUp, SPACE, false, now());
        env.settle();
        env.said(&[], "a Space that repeats without having gone down here");

        env.show(Screen::SendTo("alice"));
        env.focus("send");
        env.stroke(&window, NSEventType::KeyDown, SPACE, false, now());
        env.settle();
        env.show(Screen::SendTo("bob"));
        env.log.take();
        env.stroke(&window, NSEventType::KeyDown, SPACE, true, now());
        env.settle();
        env.stroke(&window, NSEventType::KeyUp, SPACE, false, now());
        env.settle();
        env.said(&[], "a Space held on a button that means something else since");

        // The button and the focus on it are both of the frame that the keys came before.
        env.show(Screen::Removes(&["alice"]));
        env.focus("alice");
        let made = now();
        env.settle();
        env.press_in(&window, TAB, made);
        env.press_in(&window, SPACE, made);
        env.draw(Screen::Removes(&["alice", "bob"]));
        env.settle();
        env.said(&[], "late: Tab and Space for a button drawn since");

        env.show(Screen::Fields);
        env.focus("other");
        env.stroke(&window, NSEventType::KeyDown, DELETE, false, now());
        env.settle();
        env.stroke(&window, NSEventType::KeyDown, DELETE, true, now());
        env.settle();
        env.focus("field");
        env.stroke(&window, NSEventType::KeyDown, DELETE, true, now());
        env.settle();
        env.stroke(&window, NSEventType::KeyUp, DELETE, false, now());
        env.settle();
        let text = env.host.update(|app| env.scene.read(app).text.read(app).text().to_string());
        env.check(text == "draft", &format!("a Delete held in a field edits no other ({text})"));

        env.show(Screen::Field);
        env.focus("field");
        let made = now();
        env.show(Screen::Field);
        for key in [RIGHT, DELETE, DELETE, RETURN] {
            env.press_in(&env.ns_window(), key, made);
        }
        env.settle();
        env.said(&["sent dra"], "edits and a Return typed ahead into a field that had the focus");

        env.show(Screen::Empty);
        let made = now();
        env.settle();
        env.show(Screen::BoundField);
        env.focus("field");
        for key in [SPACE, DELETE] {
            env.press(key, made);
        }
        env.settle();
        env.said(&[], "late: a Space and a Delete with bindings around a field");
        env.press(RETURN, now());
        env.said(&["sent "], "the Space replaced its text, which was selected, and the Delete took that");
        env.press(SPACE, now());
        env.said(&["chosen"], "fresh: a Space there");

        let palette = Screen::Palette(&["quit", "erase"]);
        env.late(Screen::Empty, palette, Env::click_first_row, "ran quit", "a click on a palette's first result");
        env.show(Screen::Empty);
        let made = now();
        env.settle();
        env.show(palette);
        env.log.take();
        let panel = env.panel().expect("the palette's panel");
        env.press_in(&panel, RETURN, made);
        env.settle();
        env.said(&[], "late: a Return in a palette's field");
        let made = now();
        env.press_in(&panel, DOWN, made);
        env.press_in(&panel, RETURN, made);
        env.settle();
        env.said(&["ran erase"], "Down and then Return typed at once in a palette");

        env.show(Screen::Empty);
        env.show(Screen::Palette(&["quit"]));
        let made = now();
        env.settle();
        env.show(Screen::Palette(&["erase"]));
        env.log.take();
        let panel = env.panel().expect("the palette's panel");
        env.press_in(&panel, RETURN, made);
        env.settle();
        env.said(&[], "late: a Return for a result that another replaced");
        env.click_first_row(made);
        env.said(&[], "late: a click on it");
        env.press_in(&panel, RETURN, now());
        env.settle();
        env.said(&["ran erase"], "fresh: a Return there");

        env.show(Screen::Palette(&["quit", "leave"]));
        let made = now();
        env.settle();
        env.press_in(&panel, DOWN, made);
        env.press_in(&panel, RETURN, made);
        env.draw(Screen::Palette(&["erase", "remove"]));
        env.settle();
        env.said(&[], "late: Down and Return for results that others replaced");

        let failures = env.failures;
        drop(env);
        if failures == 0 {
            println!("ND_INPUT_AGE_OK");
            std::process::exit(0);
        }
        std::process::exit(1);
    }
}
