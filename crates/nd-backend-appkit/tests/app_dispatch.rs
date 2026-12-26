//! Tier 2: an `nd-ui` app on [`AppHost`] with a real window. Key events are NSEvents posted into
//! the app's own queue, so they reach `NSApp.sendEvent` like hardware input and travel
//! `NdWindow` -> `App::dispatch_keystroke` -> the elements' `key_context`/`on_action`. Focus moves
//! by Tab over `focusable` elements and AppKit's first responder follows. A key whose action
//! opens a window gets that window its host before the frame that mounts it, and a sheet opened
//! by the effects a layout pass's frame flushes waits for its host instead of panicking. Prints
//! `ND_APP_DISPATCH_OK`.

mod harness;

fn main() {
    #[cfg(target_os = "macos")]
    harness::main("gate_m1::appkit_key_dispatch", || app::run());
    #[cfg(not(target_os = "macos"))]
    harness::main("gate_m1::appkit_key_dispatch", || {});
}

#[cfg(target_os = "macos")]
mod app {
    use std::cell::Cell;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use block2::RcBlock;

    use nd_backend_appkit::objc2::rc::Retained;
    use nd_backend_appkit::objc2::runtime::AnyObject;
    use nd_backend_appkit::objc2_app_kit::NSWindowWillBeginSheetNotification;
    use nd_backend_appkit::objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSTextField, NSView, NSWindow};
    use nd_backend_appkit::objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSString};
    use nd_backend_appkit::{AppHost, NdAppKitPlatform, defer_with_app};
    use nd_components::forms::{FieldText, TextChanged, TextSubmitted, text_field};
    use nd_gpui::gpui;
    use nd_ui::prelude::*;
    use nd_ui::{KeyBinding, NodeId, Subscription, WindowId, WindowKind};

    gpui::actions!(app_dispatch, [Ping, OpenSecond]);

    struct List {
        log: Vec<&'static str>,
        /// Shows a field. The app answers `q` on the next turn, `r` never, and the rest at once in capitals, and a
        /// Return empties the field.
        typing: bool,
        text: FieldText,
        sent: Vec<String>,
        _sheet: Subscription,
    }

    impl Render for List {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let row = |id: &'static str| div().id(id).focusable().w(px(200.)).h(px(32.)).bg(rgb(0xdddddd));
            v_flex()
                .size_full()
                .gap_2()
                .p(px(12.))
                .key_context("List")
                .on_action(cx.listener(|this, _: &Ping, _, _| this.log.push("list")))
                .on_action(|_: &OpenSecond, _, cx| {
                    cx.open_window(WindowOptions::main("second").title("Second"), |_, cx| cx.new(|_| Second));
                })
                .child(row("first"))
                .child(
                    row("second")
                        .key_context("Row")
                        .on_action(cx.listener(|this, _: &Ping, _, _| this.log.push("row"))),
                )
                .child(text("not focusable"))
                .child(row("third"))
                .when(self.typing, |list| {
                    list.child(
                        text_field("typed")
                            .text(self.text.clone())
                            .on_change(cx.listener(|this, e: &TextChanged, _, cx| match e.text.chars().last() {
                                Some('q') => {
                                    let (typed, edit) = (cx.entity(), e.clone());
                                    defer_with_app(move |app| {
                                        typed.update(app, |this, cx| {
                                            this.text.apply(&edit);
                                            cx.notify();
                                        })
                                    })
                                }
                                Some('r') => {}
                                _ => {
                                    this.text.answer(e, e.text.to_uppercase());
                                    cx.notify();
                                }
                            }))
                            .on_submit(cx.listener(|this, e: &TextSubmitted, _, cx| {
                                this.sent.push(e.text.to_string());
                                this.text.set("");
                                cx.notify();
                            })),
                    )
                })
        }
    }

    struct Second;

    impl Render for Second {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().id("body").size_full().child(text("second"))
        }
    }

    const KEY_K: u16 = 0x28;
    const KEY_COMMA: u16 = 0x2B;
    const KEY_TAB: u16 = 0x30;

    struct Checks(u32);

    impl Checks {
        fn check(&mut self, ok: bool, what: &str) {
            println!("{} {what}", if ok { "ok  " } else { "FAIL" });
            if !ok {
                self.0 += 1;
            }
        }
    }

    fn post_key(platform: &NdAppKitPlatform, window: &NSWindow, chars: &str, code: u16, flags: NSEventModifierFlags) {
        queue_key(platform, window, chars, code, flags);
        platform.pump(Duration::from_millis(30), Duration::from_secs(2));
    }

    fn queue_key(platform: &NdAppKitPlatform, window: &NSWindow, chars: &str, code: u16, flags: NSEventModifierFlags) {
        let chars = NSString::from_str(chars);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0., 0.),
            flags,
            0.,
            window.windowNumber(),
            None,
            &chars,
            &chars,
            false,
            code,
        )
        .expect("key event");
        platform.app().postEvent_atStart(&event, false);
    }

    fn body_view(host: &AppHost, window: WindowId) -> Option<Retained<NSView>> {
        let node = host.update(|app| {
            let tree = app.semantic_window(window)?;
            tree.root.iter().find(|n| n.test_id.as_deref() == Some("body")).map(|n| n.id)
        })?;
        host.backend().view(node)
    }

    fn responder_is(window: &NSWindow, view: Option<&Retained<NSView>>) -> bool {
        let responder = window.firstResponder();
        match (responder, view) {
            (Some(r), Some(v)) => std::ptr::eq(Retained::as_ptr(&r).cast::<NSView>(), Retained::as_ptr(v)),
            _ => false,
        }
    }

    pub fn run() -> ! {
        let mut window_id = WindowId(0);
        let mut root = None;
        let mut sheet_trigger = None;
        let host = Rc::new(AppHost::new(|cx| {
            cx.bind_keys([KeyBinding::new("cmd-k", Ping, None), KeyBinding::new("cmd-,", OpenSecond, None)]);
            let trigger = cx.new(|_| ());
            let handle = cx.open_window(WindowOptions::main("dispatch").title("App dispatch"), |window, cx| {
                let parent = window.id();
                cx.new(|cx| {
                    let sheet = cx.observe(&trigger, move |_, _, cx| {
                        let options = WindowOptions::main("sheet").title("Sheet").kind(WindowKind::Sheet { parent });
                        cx.open_window(options, |_, cx| cx.new(|_| Second));
                    });
                    List { log: Vec::new(), typing: false, text: "".into(), sent: Vec::new(), _sheet: sheet }
                })
            });
            sheet_trigger = Some(trigger);
            window_id = handle.id();
            root = Some(handle.root().clone());
        }));
        let root = root.expect("root view");
        let platform = host.platform();
        let window = host.ns_window(window_id).expect("the host opened the window");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !window.isKeyWindow() && Instant::now() < deadline {
            platform.pump(Duration::from_millis(50), Duration::from_millis(200));
        }
        // The first frame normally runs in AppKit's layout pass; run it now so nodes exist.
        host.update(|app| app.frame());

        let mut c = Checks(0);
        c.check(window.isKeyWindow(), "window is key (posted key events reach it)");
        let order: Vec<NodeId> = host.update(|app| app.focus_order(window_id));
        c.check(order.len() == 3, &format!("three focusable rows are Tab stops, the text is not ({order:?})"));
        let views: Vec<Option<Retained<NSView>>> = order.iter().map(|n| host.backend().view(*n)).collect();
        let log = |host: &AppHost| host.update(|app| root.read(app).log.clone());
        let focused = |host: &AppHost| host.update(|app| app.focused(window_id));

        post_key(platform, &window, "k", KEY_K, NSEventModifierFlags::Command);
        c.check(log(&host) == ["list"], "cmd-k reaches the element's on_action through App::dispatch_keystroke");

        post_key(platform, &window, "\t", KEY_TAB, NSEventModifierFlags::empty());
        c.check(focused(&host) == order.first().copied(), "tab focuses the first focusable element");
        c.check(responder_is(&window, views[0].as_ref()), "its NSView becomes AppKit's first responder");

        post_key(platform, &window, "\t", KEY_TAB, NSEventModifierFlags::empty());
        c.check(focused(&host) == order.get(1).copied(), "tab moves to the second row");
        c.check(responder_is(&window, views[1].as_ref()), "AppKit's first responder follows");

        post_key(platform, &window, "k", KEY_K, NSEventModifierFlags::Command);
        c.check(log(&host) == ["list", "row"], "with the row focused, its own Row-context listener takes cmd-k");

        post_key(platform, &window, "\t", KEY_TAB, NSEventModifierFlags::empty());
        post_key(platform, &window, "\t", KEY_TAB, NSEventModifierFlags::empty());
        c.check(focused(&host) == order.first().copied(), "tab skips the text and wraps to the first row");

        post_key(platform, &window, "\u{19}", KEY_TAB, NSEventModifierFlags::Shift);
        c.check(focused(&host) == order.get(2).copied(), "shift-tab wraps backwards to the last row");
        c.check(responder_is(&window, views[2].as_ref()), "AppKit's first responder follows shift-tab");

        if let Some(view) = &views[1] {
            window.makeFirstResponder(Some(view));
        }
        c.check(focused(&host) == order.get(1).copied(), "an AppKit-side focus change is mirrored into nd");

        post_key(platform, &window, ",", KEY_COMMA, NSEventModifierFlags::Command);
        let second = host.update(|app| app.window_ids().find(|id| *id != window_id));
        let second_window = second.and_then(|id| host.ns_window(id));
        c.check(second_window.is_some(), "a window opened by a key's action gets a host, no panic in its first frame");
        if let Some(id) = second {
            host.update(|app| app.close_window(id));
        }
        platform.pump(Duration::from_millis(50), Duration::from_millis(200));

        // Keys that come in one go, into a field.
        host.update(|app| {
            root.update(app, |list, cx| {
                list.typing = true;
                cx.notify();
            });
            app.frame();
        });
        let node = host.update(|app| {
            let tree = app.semantic_window(window_id).expect("the window");
            tree.root.iter().find(|n| n.test_id.as_deref() == Some("typed")).map(|n| n.id).expect("the field")
        });
        let field = host.backend().view(node).and_then(|v| v.downcast::<NSTextField>().ok()).expect("a text field");
        window.makeKeyAndOrderFront(None);
        window.makeFirstResponder(Some(&field));
        platform.pump(Duration::from_millis(50), Duration::from_millis(200));
        let burst = |keys: &str| {
            for key in keys.chars() {
                let code = if key == '\r' { 0x24 } else { 0 };
                queue_key(platform, &window, &key.to_string(), code, NSEventModifierFlags::empty());
            }
            platform.pump(Duration::from_millis(60), Duration::from_secs(2));
        };
        burst("hi\ryo");
        let (text, sent) = host.update(|app| (root.read(app).text.to_string(), root.read(app).sent.clone()));
        let shown = field.currentEditor().map(|e| e.string().to_string()).unwrap_or_default();
        c.check(
            text == "YO" && shown == "YO" && sent == ["HI"],
            &format!("a burst across a clear: {text:?}, shown {shown:?}, sent {sent:?}"),
        );
        burst("\r");
        burst("q");
        burst("r");
        let shown = field.currentEditor().map(|e| e.string().to_string()).unwrap_or_default();
        c.check(shown == "qr", &format!("answered on the next turn, then not yet: {shown:?}"));

        // The observer runs in the effects the next frame flushes, inside the window's layout
        // pass, so the sheet exists in the app before AppKit has a window for it.
        let trigger = sheet_trigger.expect("sheet trigger");
        // AppKit posts this inside beginSheet, where its display ticks also read the hosts.
        let hosts_read = Rc::new(Cell::new(false));
        let attaching = {
            let (host, read) = (host.clone(), hosts_read.clone());
            RcBlock::new(move |_: NonNull<NSNotification>| read.set(host.ns_window(window_id).is_some()))
        };
        let parent: &AnyObject = &window;
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWindowWillBeginSheetNotification),
                Some(parent),
                None,
                &attaching,
            )
        };
        host.update(|app| trigger.update(app, |_, cx| cx.notify()));
        if let Some(content) = window.contentView() {
            content.setNeedsLayout(true);
            content.layoutSubtreeIfNeeded();
        }
        let sheet = host.update(|app| app.window_ids().find(|id| *id != window_id));
        let deadline = Instant::now() + Duration::from_secs(2);
        while sheet.and_then(|id| host.ns_window(id)).is_none() && Instant::now() < deadline {
            platform.pump(Duration::from_millis(30), Duration::from_millis(100));
        }
        let sheet_window = sheet.and_then(|id| host.ns_window(id));
        c.check(sheet_window.is_some(), "a sheet opened inside a layout pass's frame gets its host on the next turn");
        while sheet.is_some_and(|id| body_view(&host, id).is_none()) && Instant::now() < deadline {
            platform.pump(Duration::from_millis(30), Duration::from_millis(100));
        }
        let mounted = sheet.and_then(|id| body_view(&host, id)).is_some();
        c.check(mounted, "the sheet draws once its host is up");
        c.check(hosts_read.get(), "the hosts can be read while the sheet attaches");
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
        if let Some(sheet) = &sheet_window {
            window.endSheet(sheet);
            sheet.close();
        }

        window.close();
        if c.0 == 0 {
            println!("ND_APP_DISPATCH_OK");
            std::process::exit(0);
        }
        println!("ND_APP_DISPATCH_FAILED {} check(s)", c.0);
        std::process::exit(1);
    }
}
