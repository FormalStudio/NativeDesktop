#![cfg(target_os = "linux")]

//! Tier 2: the message on the Dialogs page, in a GPUI window without a display. A right-click opens
//! its menu while nothing has the focus, and a reaction or the emoji picker chosen there reacts.

use std::sync::Arc;

use gallery::{Page, Start};
use nd::components::services::Chrome;
use nd::core::WindowId;
use nd::test::SemanticNode;
use nd_backend_gpui::{GpuiBackend, GpuiChrome, GpuiHost};
use nd_gpui::gpui::{
    HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
};

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
}

fn open() -> Rig {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    let mut cx =
        HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer);
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().expect("GPUI backend").clone();
            app.set_global(Chrome(GpuiChrome::new(backend)));
            window = Some(gallery::open(app, Start { page: Page::Dialogs, ..Start::default() }).id());
        })
    });
    let mut rig = Rig { cx, host, window: window.expect("window") };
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

    fn find(&self, what: impl Fn(&SemanticNode) -> bool) -> Option<SemanticNode> {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            tree.root.iter().find(|n| what(n)).cloned()
        })
    }

    fn send(&mut self, input: PlatformInput) {
        let handle = self.host.window_handle(self.window).expect("handle");
        self.cx.update(|cx| handle.update(cx, |_, window, cx| window.dispatch_event(input, cx))).expect("window");
        self.settle();
    }

    fn click(&mut self, x: f32, y: f32, button: MouseButton) {
        let position = point(px(x), px(y));
        let modifiers = Modifiers::default();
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

    /// Right-clicks the message and clicks the button called `name` in its menu's first row.
    fn choose(&mut self, name: &str) {
        let message = self.find(|n| n.test_id.as_deref() == Some("message")).expect("the message");
        let b = message.bounds.expect("laid out");
        self.click(b.origin.x + b.size.width / 2., b.origin.y + b.size.height / 2., MouseButton::Right);
        assert_eq!(self.host.read(|app| app.focused(self.window)), None, "a right-click moves no focus");
        let menu = self.find(|n| n.kind == "Menu").expect("the menu");
        let buttons = ["Heart", "Thumbs Up", "Laugh", "Party", "More Reactions"];
        assert_eq!(menu.children.iter().map(|n| n.name.as_str()).take(5).collect::<Vec<_>>(), buttons);
        let at = buttons.iter().position(|b| *b == name).expect("a button");
        // The menu's border and row padding, then five 38 px buttons spread over the row.
        let b = menu.bounds.expect("laid out");
        let (first, last) = (b.origin.x + 24., b.origin.x + b.size.width - 24.);
        self.click(first + (last - first) * at as f32 / 4., b.origin.y + 24., MouseButton::Left);
        assert!(self.find(|n| n.kind == "Menu").is_none(), "{name} closes the menu");
    }

    fn reaction(&self) -> Option<String> {
        self.find(|n| n.test_id.as_deref() == Some("reaction")).map(|n| n.name)
    }
}

#[test]
fn a_reaction_chosen_from_the_messages_menu_shows() {
    let mut rig = open();
    rig.choose("Heart");
    assert_eq!(rig.reaction().as_deref(), Some("❤️"));
    rig.choose("Heart");
    assert_eq!(rig.reaction(), None, "the same one again takes it back");
}

#[test]
fn more_reactions_opens_the_emoji_picker_which_reacts() {
    let mut rig = open();
    rig.choose("More Reactions");
    assert!(rig.host.backend().picker_open(rig.window));
    let key = nd_gpui::gpui::Keystroke::parse("enter").expect("keystroke");
    for name in ["down", "enter"] {
        let key = nd_gpui::gpui::Keystroke { key: name.into(), ..key.clone() };
        let handle = rig.host.window_handle(rig.window).expect("handle");
        rig.cx.update(|cx| handle.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx))).expect("window");
        rig.settle();
    }
    assert!(!rig.host.backend().picker_open(rig.window), "a pick closes it");
    assert!(rig.reaction().is_some_and(|r| !r.is_empty()));
}
