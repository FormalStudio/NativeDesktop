//! Tier 1: `quick_look` on a desktop without a viewer, where the app shows the files itself.

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use nd::core::WindowId;
use nd::prelude::gpui::Keystroke;
use nd::prelude::*;
use nd::system::{
    PreviewItem, QuickLookEvent, close_quick_look, on_quick_look, quick_look, quick_look_open, run_pending,
};
use nd::test::{TestApp, text};

struct Main;

impl Render for Main {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

struct Files {
    dir: tempfile::TempDir,
    app: WindowId,
    heard: Rc<RefCell<Vec<QuickLookEvent>>>,
    _heard: Subscription,
}

impl Files {
    fn new(cx: &mut TestApp) -> Self {
        static NO_BUS: Once = Once::new();
        // SAFETY: every test of the binary comes through here before it reads the environment.
        NO_BUS.call_once(|| unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") });
        cx.set_reduce_motion(true);
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        let app = cx.open_window(nd::core::Size { width: 1200., height: 800. }, |_, cx| cx.new(|_| Main)).id();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let sink = heard.clone();
        let _heard = on_quick_look(cx, move |event, _| sink.borrow_mut().push(event));
        Self { dir, app, heard, _heard }
    }

    fn show(&self, names: &[&str], index: usize, cx: &mut TestApp) {
        let item = |name: &&str| PreviewItem { path: self.path(name), source: None };
        assert!(quick_look(self.app, names.iter().map(item).collect(), index, cx));
        assert!(quick_look_open(), "it is on its way");
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn heard(&self) -> Vec<QuickLookEvent> {
        self.heard.take()
    }
}

fn preview(cx: &mut TestApp, app: WindowId) -> Option<WindowId> {
    run_pending(cx);
    cx.run_until_idle();
    cx.window_ids().find(|id| *id != app)
}

fn opened(cx: &mut TestApp, app: WindowId) -> WindowId {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(id) = preview(cx, app) {
            return id;
        }
        assert!(Instant::now() < deadline, "no preview opened");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn opened_beside(cx: &mut TestApp, previews: &impl Fn(&mut TestApp) -> Vec<WindowId>) -> Vec<WindowId> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let shown = previews(cx);
        if !shown.is_empty() {
            return shown;
        }
        assert!(Instant::now() < deadline, "no preview opened");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn press(cx: &mut TestApp, window: WindowId, key: &'static str) {
    let _ = cx.dispatch_keystroke(window, &Keystroke::parse(key).expect("a key"));
    cx.run_until_idle();
}

#[test]
fn the_app_shows_the_files_and_hears_what_the_user_does() {
    let mut cx = TestApp::new();
    let files = Files::new(&mut cx);
    assert!(!quick_look_open());
    files.show(&["a.txt", "b.txt"], 1, &mut cx);
    let window = opened(&mut cx, files.app);
    assert!(text(&mut cx, window).contains("b.txt"));
    assert_eq!(files.heard(), [], "it opened where the app said");

    press(&mut cx, window, "left");
    assert_eq!(files.heard(), [QuickLookEvent::Moved { index: 0 }]);

    // The next files come into the same window.
    files.show(&["a.txt", "b.txt", "c.txt"], 2, &mut cx);
    assert_eq!(opened(&mut cx, files.app), window);
    assert!(text(&mut cx, window).contains("c.txt"));
    assert_eq!(files.heard(), []);
    press(&mut cx, window, "left");
    assert_eq!(files.heard(), [QuickLookEvent::Moved { index: 1 }]);

    press(&mut cx, window, "space");
    assert_eq!(files.heard(), [QuickLookEvent::Closed]);
    assert!(!quick_look_open() && preview(&mut cx, files.app).is_none());
}

#[test]
fn the_app_closes_it_and_can_show_the_next_at_once() {
    let mut cx = TestApp::new();
    let files = Files::new(&mut cx);
    files.show(&["a.txt"], 0, &mut cx);
    close_quick_look();
    assert!(!quick_look_open());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(preview(&mut cx, files.app), None, "closed before it was there");
    assert_eq!(files.heard(), [QuickLookEvent::Closed]);

    files.show(&["a.txt"], 0, &mut cx);
    let window = opened(&mut cx, files.app);
    close_quick_look();
    files.show(&["b.txt"], 0, &mut cx);
    assert_eq!(opened(&mut cx, files.app), window);
    assert!(text(&mut cx, window).contains("b.txt"));
    assert_eq!(files.heard(), []);

    close_quick_look();
    assert_eq!(preview(&mut cx, files.app), None);
    assert_eq!(files.heard(), [QuickLookEvent::Closed]);
}

#[test]
fn it_closes_with_the_window_it_is_over() {
    let mut cx = TestApp::new();
    let files = Files::new(&mut cx);
    files.show(&["a.txt"], 0, &mut cx);
    opened(&mut cx, files.app);
    cx.close_window(files.app);
    cx.run_until_idle();
    run_pending(&mut cx);
    cx.run_until_idle();
    assert!(!quick_look_open());
    assert_eq!(cx.window_ids().count(), 0);
    assert_eq!(files.heard(), [QuickLookEvent::Closed]);
}

#[test]
fn over_another_window_it_opens_anew() {
    let mut cx = TestApp::new();
    let mut files = Files::new(&mut cx);
    let a = files.app;
    let b = cx.open_window(nd::core::Size { width: 1200., height: 800. }, |_, cx| cx.new(|_| Main)).id();
    let previews = |cx: &mut TestApp| {
        run_pending(cx);
        cx.run_until_idle();
        cx.window_ids().filter(|id| *id != a && *id != b).collect::<Vec<_>>()
    };
    files.show(&["a.txt"], 0, &mut cx);
    let first = opened_beside(&mut cx, &previews);
    files.app = b;
    files.show(&["b.txt"], 0, &mut cx);
    let second = previews(&mut cx);
    assert_eq!(second.len(), 1);
    assert_ne!(second, first);
    assert_eq!(files.heard(), [], "the app has it open all the while");

    // The first window has no part in it any more.
    cx.close_window(a);
    assert_eq!(previews(&mut cx), second);
    assert!(quick_look_open());
    assert_eq!(files.heard(), []);

    // The app closes the preview's own window: the next files open another.
    cx.close_window(second[0]);
    assert_eq!(previews(&mut cx), []);
    assert!(!quick_look_open());
    assert_eq!(files.heard(), [QuickLookEvent::Closed]);
    files.show(&["c.txt"], 0, &mut cx);
    let third = opened_beside(&mut cx, &previews);
    assert!(text(&mut cx, third[0]).contains("c.txt"));

    cx.close_window(b);
    assert_eq!(previews(&mut cx), []);
    assert!(!quick_look_open());
    assert_eq!(files.heard(), [QuickLookEvent::Closed]);
}

#[test]
fn over_a_window_that_has_closed_it_does_not_open() {
    let mut cx = TestApp::new();
    let files = Files::new(&mut cx);
    let window = cx.open_window(nd::core::Size { width: 1200., height: 800. }, |_, cx| cx.new(|_| Main)).id();
    cx.close_window(window);
    let item = PreviewItem { path: files.path("a.txt"), source: None };
    assert!(!quick_look(window, vec![item], 0, &mut cx));
    assert!(!quick_look_open());
}
