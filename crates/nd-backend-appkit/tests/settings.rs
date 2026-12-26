//! Tier 2: a settings page on AppKit, in `NDSwift`'s SwiftUI form. A row that is a button is
//! pressed with real mouse events along its whole width and through accessibility, the control
//! beside its label on its own; an expander opens from its label with one event; and the column of
//! rows keeps the width the page asks for. Prints `ND_APPKIT_SETTINGS_OK`.

mod harness;

fn main() {
    #[cfg(target_os = "macos")]
    harness::main("gate_m6::appkit_settings", || settings::run());
    #[cfg(not(target_os = "macos"))]
    harness::main("gate_m6::appkit_settings", || {});
}

#[cfg(target_os = "macos")]
mod settings {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use nd_backend_appkit::objc2::rc::Retained;
    use nd_backend_appkit::objc2::runtime::{AnyObject, NSObjectProtocol};
    use nd_backend_appkit::objc2::{msg_send, sel};
    use nd_backend_appkit::objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSSwitch, NSView};
    use nd_backend_appkit::objc2_foundation::{NSArray, NSPoint, NSProcessInfo, NSRect, NSString};
    use nd_backend_appkit::{AppHost, NdWindow};
    use nd_components::*;
    use nd_ui::WindowId;
    use nd_ui::prelude::*;
    use nd_ui::semantics::SemanticAction;

    struct Checks(u32);

    impl Checks {
        fn check(&mut self, ok: bool, what: &str) {
            println!("{} {what}", if ok { "ok  " } else { "FAIL" });
            if !ok {
                self.0 += 1;
            }
        }
    }

    type Log = Rc<RefCell<Vec<String>>>;

    struct Page {
        log: Log,
        expanded: bool,
        width: Option<f32>,
        on: bool,
    }

    impl Render for Page {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let did = |what: &'static str| {
                let log = self.log.clone();
                move || log.borrow_mut().push(what.to_string())
            };
            let (wallpaper, source, locked, first) = (did("wallpaper"), did("source"), did("locked"), did("first"));
            let form = form().size_full().title("Appearance").fade_edges();
            let form = match self.width {
                Some(width) => form.clamp(px(width)),
                None => form,
            };
            form.child(
                form_section()
                    .title("Background")
                    .child(
                        form_row("Wallpaper")
                            .id("wallpaper")
                            .help("Shown behind every window")
                            .leading(div().id("thumbnail").w(px(78.)).h(px(44.)).bg(rgb(0x3584e4)))
                            .accessory(button("source", "Source").on_click(move |_, _, _| source()))
                            .value("Dunes")
                            .on_activate(move |_, _, _| wallpaper()),
                    )
                    .child(switch_row("dim", "Dim in dark mode").checked(self.on).on_toggle(cx.listener(
                        |page, e: &Toggled, _, cx| {
                            page.on = e.checked;
                            page.log.borrow_mut().push(format!("dim:{}", e.checked));
                            cx.notify();
                        },
                    )))
                    .child(navigation_row("locked", "Managed", move |_, _, _| locked()).disabled(true)),
            )
            .child(
                form_section().child(
                    expander_row("advanced", "Advanced")
                        .help("Keys most people leave alone")
                        .expanded(self.expanded)
                        .on_expand(cx.listener(|page, e: &RowExpanded, _, cx| {
                            page.expanded = e.expanded;
                            page.log.borrow_mut().push(format!("advanced:{}", e.expanded));
                            cx.notify();
                        }))
                        .child(navigation_row("first", "Fill mode", move |_, _, _| first()).value("Cover")),
                ),
            )
        }
    }

    fn pump(host: &AppHost, for_: Duration) {
        let end = Instant::now() + for_;
        while Instant::now() < end {
            host.platform().pump(Duration::from_millis(10), Duration::from_millis(40));
            host.update(|app| {
                if app.needs_frame() {
                    app.frame();
                }
            });
        }
    }

    fn make_key(host: &AppHost, window: &NdWindow) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !(window.isKeyWindow() && host.platform().app().isActive()) && Instant::now() < deadline {
            host.platform().show(window);
            pump(host, Duration::from_millis(150));
        }
    }

    /// One element of the window's accessibility tree, its frame in the window's own coordinates.
    #[derive(Debug, Clone)]
    struct Heard {
        role: String,
        label: String,
        value: String,
        help: String,
        enabled: bool,
        frame: NSRect,
        element: Retained<AnyObject>,
    }

    fn text(element: &AnyObject, which: fn(&AnyObject) -> Option<Retained<AnyObject>>) -> String {
        let Some(value) = which(element) else { return String::new() };
        let text: Retained<NSString> = unsafe { msg_send![&*value, description] };
        text.to_string()
    }

    fn hear(window: &NdWindow, element: &AnyObject, out: &mut Vec<Heard>) {
        let object = unsafe { &*std::ptr::from_ref(element).cast::<nd_backend_appkit::objc2::runtime::NSObject>() };
        if object.respondsToSelector(sel!(accessibilityRole)) {
            let screen: NSRect = unsafe { msg_send![element, accessibilityFrame] };
            out.push(Heard {
                role: text(element, |e| unsafe { msg_send![e, accessibilityRole] }),
                label: text(element, |e| unsafe { msg_send![e, accessibilityLabel] }),
                value: text(element, |e| unsafe { msg_send![e, accessibilityValue] }),
                help: text(element, |e| unsafe { msg_send![e, accessibilityHelp] }),
                enabled: unsafe { msg_send![element, isAccessibilityEnabled] },
                frame: window.convertRectFromScreen(screen),
                element: unsafe { Retained::retain(std::ptr::from_ref(element).cast_mut()) }.expect("an element"),
            });
        }
        if object.respondsToSelector(sel!(accessibilityChildren)) {
            let children: Option<Retained<NSArray<AnyObject>>> = unsafe { msg_send![element, accessibilityChildren] };
            for child in children.iter().flatten() {
                hear(window, &child, out);
            }
        }
    }

    struct Rig {
        host: AppHost,
        window: WindowId,
        native: Retained<NdWindow>,
        log: Log,
    }

    impl Rig {
        fn settle(&self) {
            pump(&self.host, Duration::from_millis(400));
        }

        fn did(&self) -> Vec<String> {
            std::mem::take(&mut *self.log.borrow_mut())
        }

        fn heard(&self) -> Vec<Heard> {
            let mut out = Vec::new();
            let content = self.native.contentView().expect("content view");
            hear(&self.native, &content, &mut out);
            out
        }

        fn named(&self, role: &str, label: &str) -> Vec<Heard> {
            self.heard().into_iter().filter(|h| h.role == role && h.label == label).collect()
        }

        fn frame(&self, id: &str) -> NSRect {
            let node = self.host.update(|app| {
                let tree = app.semantic_window(self.window).expect("window");
                tree.root.iter().find(|n| n.test_id.as_deref() == Some(id)).map(|n| n.id)
            });
            let view: Retained<NSView> = self.host.backend().view(node.expect("a node")).expect("a view");
            view.convertRect_toView(view.bounds(), None)
        }

        /// A click with the events a mouse sends, through the application.
        fn click(&self, x: f64, y: f64) {
            for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
                let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    kind,
                    NSPoint::new(x, y),
                    NSEventModifierFlags::empty(),
                    NSProcessInfo::processInfo().systemUptime(),
                    self.native.windowNumber(),
                    None,
                    0,
                    1,
                    1.,
                )
                .expect("mouse event");
                self.host.platform().app().postEvent_atStart(&event, false);
            }
            self.settle();
        }
    }

    /// Writes what the window shows to `$ND_SETTINGS_SHOT/<name>.png`.
    fn shot(rig: &Rig, name: &str) {
        let Some(dir) = std::env::var_os("ND_SETTINGS_SHOT") else { return };
        match rig.host.update(|app| app.capture(rig.window)) {
            Ok(shot) => {
                std::fs::write(std::path::Path::new(&dir).join(format!("{name}.png")), shot.png).expect("write")
            }
            Err(e) => println!("no picture of the window: {e:?}"),
        }
    }

    pub fn run() -> ! {
        let mut c = Checks(0);
        let loaded = crate::harness::ndswift::load();
        c.check(loaded.is_ok(), &format!("NDSwift builds and loads ({loaded:?})"));
        let log = Log::default();
        let page = Page { log: log.clone(), expanded: false, width: Some(600.), on: false };
        let mut opened = None;
        let host = AppHost::new(|cx| {
            let options = WindowOptions::main("settings").title("Settings").size(size(px(1040.), px(560.)));
            opened = Some(cx.open_window(options, move |_, cx| cx.new(|_| page)));
        });
        let handle = opened.expect("window");
        pump(&host, Duration::from_millis(800));
        let native = host.ns_window(handle.id()).expect("a native window");
        make_key(&host, &native);
        let rig = Rig { host, window: handle.id(), native, log };
        let set = |f: &dyn Fn(&mut Page)| {
            rig.host.update(|app| {
                handle.root().update(app, |page, cx| {
                    f(page);
                    cx.notify();
                })
            });
            rig.settle();
        };
        shot(&rig, "closed");

        // SwiftUI builds its accessibility tree once something like VoiceOver asks for one.
        unsafe {
            let app = rig.host.platform().app();
            let yes: Retained<AnyObject> = msg_send![nd_backend_appkit::objc2::class!(NSNumber), numberWithBool: true];
            let name = NSString::from_str("AXEnhancedUserInterface");
            let _: () = msg_send![&*app, accessibilitySetValue: &*yes, forAttribute: &*name];
        }
        rig.settle();

        // One button per row, which says what the row does.
        let rows = rig.named("AXButton", "Wallpaper");
        c.check(rows.len() == 1, &format!("the row is one button ({rows:?})"));
        let row = rows.first().expect("the row").clone();
        c.check(
            (row.value.as_str(), row.help.as_str()) == ("Dunes", "Shown behind every window"),
            &format!("with its value and help ({row:?})"),
        );
        let (left, width) = (row.frame.origin.x, row.frame.size.width);
        c.check((width - 600.).abs() < 2., &format!("the column is 600 pt wide ({width})"));
        c.check((left - (1040. - width) / 2.).abs() < 2., &format!("and centred ({left})"));

        let y = row.frame.origin.y + row.frame.size.height / 2.;
        let thumbnail = rig.frame("thumbnail");
        for (what, x, y) in [
            ("its edge", left + 4., y),
            ("the thumbnail", thumbnail.origin.x + thumbnail.size.width / 2., y),
            ("its label", thumbnail.origin.x + thumbnail.size.width + 24., y + 8.),
            ("its middle", left + width * 0.6, y),
            ("its value", left + width - 50., y),
            ("the chevron", left + width - 14., y),
            ("its last points", left + width - 100., row.frame.origin.y + 3.),
        ] {
            rig.click(x, y);
            let did = rig.did();
            c.check(did == ["wallpaper"], &format!("a click on {what} activates the row once ({did:?})"));
        }
        let source = rig.frame("source");
        rig.click(source.origin.x + source.size.width / 2., source.origin.y + source.size.height / 2.);
        let did = rig.did();
        c.check(did == ["source"], &format!("the button beside the label is its own ({did:?})"));
        let _: bool = unsafe { msg_send![&*row.element, accessibilityPerformPress] };
        rig.settle();
        let did = rig.did();
        c.check(did == ["wallpaper"], &format!("VoiceOver presses it ({did:?})"));

        let locked = rig.named("AXButton", "Managed").pop().expect("the disabled row");
        c.check(!locked.enabled, "a disabled row says so");
        rig.click(left + width / 2., locked.frame.origin.y + locked.frame.size.height / 2.);
        let did = rig.did();
        c.check(did.is_empty(), &format!("and takes no click ({did:?})"));

        // The switch of a switch row, not the row, as in System Settings.
        let switch = rig.frame("dim");
        rig.click(switch.origin.x + switch.size.width / 2., switch.origin.y + switch.size.height / 2.);
        let did = rig.did();
        c.check(did == ["dim:true"], &format!("the switch turns once ({did:?})"));
        rig.click(left + 60., switch.origin.y + switch.size.height / 2.);
        let did = rig.did();
        c.check(did.is_empty(), &format!("its row does not turn it ({did:?})"));

        // The expander.
        let expander = |what: &str, open: bool| {
            let found: Vec<Heard> = rig.heard().into_iter().filter(|h| h.role == "AXDisclosureTriangle").collect();
            let ok = found.len() == 1 && found[0].value == if open { "1" } else { "0" };
            (ok, format!("{what} ({found:?})"))
        };
        let (ok, what) = expander("closed, it says so", false);
        c.check(ok, &what);
        c.check(rig.named("AXButton", "Fill mode").is_empty(), "and its rows are not there");
        let label = rig.heard().into_iter().find(|h| h.value == "Advanced" || h.label == "Advanced");
        let label = label.expect("the expander's label").frame;
        let y = {
            let whole = rig.heard().into_iter().find(|h| h.role == "AXDisclosureTriangle").expect("the header").frame;
            whole.origin.y + whole.size.height / 2.
        };
        // The triangle, the label, what is after it and the header's end.
        for (x, open) in [
            (left + 13., true),
            (label.origin.x + 30., false),
            (left + width * 0.6, true),
            (left + width - 6., false),
            (left + width * 0.6, true),
        ] {
            rig.click(x, y);
            let did = rig.did();
            c.check(
                did == [format!("advanced:{open}")],
                &format!("a click on the header at {x} is one event ({did:?})"),
            );
        }
        let (ok, what) = expander("open, it says so", true);
        c.check(ok, &what);
        shot(&rig, "open");
        let first = rig.named("AXButton", "Fill mode");
        c.check(first.len() == 1, &format!("its row is there ({first:?})"));
        if let Some(first) = first.first() {
            rig.click(left + width * 0.6, first.frame.origin.y + first.frame.size.height / 2.);
        }
        let did = rig.did();
        c.check(did == ["first"], &format!("and is a button ({did:?})"));
        let clicked = rig.host.update(|app| {
            let tree = app.semantic_window(rig.window).expect("window");
            let node = tree.root.iter().find(|n| n.test_id.as_deref() == Some("advanced")).expect("a node").id;
            app.perform(node, &SemanticAction::Click)
        });
        rig.settle();
        let did = rig.did();
        c.check(clicked.is_ok() && did == ["advanced:false"], &format!("automation closes it ({clicked:?}, {did:?})"));

        set(&|page| page.width = None);
        let wide = rig.named("AXButton", "Wallpaper").pop().expect("the row").frame.size.width;
        c.check(wide > 650., &format!("without a width the rows are as wide as SwiftUI lets them ({wide})"));
        let hosted = rig.host.backend().view(rig.host.update(|app| {
            let tree = app.semantic_window(rig.window).expect("window");
            tree.root.iter().find(|n| n.test_id.as_deref() == Some("dim")).expect("a node").id
        }));
        c.check(hosted.is_some_and(|v| v.downcast_ref::<NSSwitch>().is_some()), "the switch is the system's");

        if c.0 == 0 {
            println!("ND_APPKIT_SETTINGS_OK");
            std::process::exit(0);
        }
        println!("ND_APPKIT_SETTINGS_FAILED {} check(s)", c.0);
        std::process::exit(1);
    }
}
