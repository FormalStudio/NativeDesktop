//! Text another app drags onto the windows of an nd app, on the compositor of nd-gpui's tests.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
#[path = "../../nd-gpui/tests/wayland/compositor.rs"]
mod compositor;
#[allow(dead_code)]
#[path = "../../nd-gpui/tests/wayland/harness.rs"]
mod harness;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use compositor::{Compositor, Contents, Data, Picture};
use harness::{app, sleep, until};
use nd_backend_gpui::GpuiHost;
use nd_components::{FilesDropped, TextChanged, combo_box, secure_field, text_area, text_field};
use nd_gpui::gpui::{
    AsyncApp, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, SharedString, point,
};
use nd_ui::prelude::*;
use nd_ui::{DragItem, Dropped, WindowId};
use wayland_server::protocol::wl_data_device_manager::DndAction;

const UTF8: &str = "text/plain;charset=utf-8";
const FILES: &str = "text/uri-list";

struct Form {
    /// What the app heard, in order.
    log: Rc<RefCell<Vec<String>>>,
    field: SharedString,
    area: SharedString,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (heard, media) = (self.log.clone(), self.log.clone());
        let hears = |kinds: Vec<&'static str>, id: &'static str| {
            let log = heard.clone();
            div().id(id).w_full().h(px(40.)).accepts_drops(kinds).on_drop(move |e: &Dropped, _, _| {
                log.borrow_mut().push(format!("{id} {} {:?} {:?}", e.item.kind, e.item.ids, e.action));
            })
        };
        v_flex()
            .size_full()
            .child(text_field("field").text(self.field.clone()).on_change(cx.listener(
                |this, e: &TextChanged, _, cx| {
                    this.field = e.text.clone();
                    cx.notify();
                },
            )))
            .child(text_area("area").text(self.area.clone()).on_change(cx.listener(|this, e: &TextChanged, _, cx| {
                this.area = e.text.clone();
                cx.notify();
            })))
            .child(text_area("media").accepts_media().on_files(move |e: &FilesDropped, _, _| {
                media.borrow_mut().push(format!("media {:?}", e.paths));
            }))
            .child(combo_box("read-only", ["one"]).text("kept").read_only(true))
            // What a field in it refuses goes no further.
            .child(hears(vec![DragItem::TEXT], "around").child(secure_field("secret").text("hidden")))
            .child(hears(vec![DragItem::TEXT], "text"))
            .child(hears(vec![DragItem::FILES], "files"))
            .child(hears(vec![DragItem::TEXT, DragItem::FILES], "both"))
            .child(div().id("nothing").w_full().h(px(40.)))
    }
}

struct Rig {
    compositor: Compositor,
    cx: AsyncApp,
    host: Rc<GpuiHost>,
    window: WindowId,
    form: Entity<Form>,
    log: Rc<RefCell<Vec<String>>>,
    /// Files that nothing in the window took.
    left: Rc<Cell<usize>>,
}

async fn open(compositor: Compositor, cx: &AsyncApp) -> Rig {
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    let l = log.clone();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(WindowOptions::main("text").size(size(px(400.), px(600.))), |_, cx| {
                cx.new(|_| Form { log: l, field: "aaaaaaaaaa".into(), area: "one\ntwo".into() })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, form) = opened.expect("a window");
    let left = Rc::new(Cell::new(0));
    let l = left.clone();
    host.backend().on_file_drop(move |_, paths, _| l.set(l.get() + paths.len()));
    until(cx, "the first picture", || (1..300).any(|id| compositor.surface(id).pictures > 0)).await;
    sleep(cx, Duration::from_millis(500)).await;
    Rig { compositor, cx: cx.clone(), host: Rc::new(host), window, form, log, left }
}

fn text(text: &str) -> Contents {
    vec![("text/html", Data::Text("<b>no</b>".into())), (UTF8, Data::Text(text.into()))]
}

/// What a file manager drags: the file, and its path as text.
fn file_and_text() -> Contents {
    vec![(FILES, Data::Text("file:///tmp/a%20file\r\n".into())), (UTF8, Data::Text("/tmp/a file".into()))]
}

impl Rig {
    /// The place `along` points into `id`, at the height of its first line.
    fn at(&self, id: &str, along: f32) -> (f64, f64) {
        let bounds = self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("the window");
            let node = tree.root.iter().find(|n| n.test_id.as_deref() == Some(id)).unwrap_or_else(|| panic!("no {id}"));
            node.bounds.expect("laid out")
        });
        let along = if along < 0. { bounds.size.width + along } else { along };
        ((bounds.origin.x + along).into(), (bounds.origin.y + bounds.size.height.min(30.) / 2.).into())
    }

    fn field(&self) -> String {
        self.host.read(|app| self.form.read(app).field.to_string())
    }

    fn area(&self) -> String {
        self.host.read(|app| self.form.read(app).area.to_string())
    }

    fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.log.borrow_mut())
    }

    async fn until(&self, what: &str, condition: impl FnMut() -> bool) {
        until(&self.cx, what, condition).await;
    }

    /// Drags `contents` in to `at`, once the source knows whether it may drop them there.
    async fn hover(&self, contents: Contents, at: (f64, f64), agreed: bool) {
        self.compositor.drag(DndAction::Copy | DndAction::Move, contents.clone(), (at.0 - 3., at.1));
        self.compositor.drag_to(Some(at));
        let can = || self.compositor.drag_action().is_some_and(|action| !action.is_empty());
        if agreed {
            let types: Vec<_> = contents.iter().map(|(mime_type, _)| *mime_type).collect();
            self.until(&format!("{types:?} is taken at {at:?}"), can).await;
        }
        // The keys and the target have had their say by then.
        sleep(&self.cx, Duration::from_millis(300)).await;
        assert_eq!(can(), agreed, "agreed on {:?}", self.compositor.drag_action());
    }

    async fn drop(&self, contents: Contents, at: (f64, f64)) {
        self.hover(contents, at, true).await;
        self.compositor.take_finished();
        self.compositor.drop_file();
    }

    /// Waits until the source hears that its text was copied.
    async fn copied(&self) {
        let mut finished = None;
        self.until("the source hears of the drop", || {
            finished = finished.or(self.compositor.take_finished());
            finished.is_some()
        })
        .await;
        assert_eq!(finished, Some(DndAction::Copy));
        self.until("the offer is let go", || self.compositor.let_go()).await;
    }

    /// Text that cannot go in at `at`: its source hears so, and is asked for nothing.
    async fn refused(&self, contents: Contents, at: (f64, f64)) {
        self.hover(contents, at, false).await;
        assert_eq!(self.compositor.accepted(), None);
        self.compositor.drop_file();
        self.until("the offer is let go", || self.compositor.let_go()).await;
        sleep(&self.cx, Duration::from_millis(200)).await;
        assert_eq!((self.compositor.asked(), self.heard()), (vec![], vec![]));
    }

    async fn keys(&self, keys: &[&'static str]) {
        for key in keys {
            let window = self.host.window_handle(self.window).expect("the window");
            let key = Keystroke::parse(key).expect("a key");
            self.cx.clone().update(|cx| window.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx))).unwrap();
            sleep(&self.cx, Duration::from_millis(50)).await;
        }
    }

    async fn click(&self, at: (f64, f64)) {
        let position = point(px(at.0 as f32), px(at.1 as f32));
        let button = MouseButton::Left;
        let events = [
            PlatformInput::MouseDown(MouseDownEvent { button, position, click_count: 1, ..Default::default() }),
            PlatformInput::MouseUp(MouseUpEvent { button, position, click_count: 1, ..Default::default() }),
        ];
        let window = self.host.window_handle(self.window).expect("the window");
        for event in events {
            self.cx.clone().update(|cx| window.update(cx, |_, window, cx| window.dispatch_event(event, cx))).unwrap();
        }
        sleep(&self.cx, Duration::from_millis(100)).await;
    }

    fn picture(&self) -> Picture {
        let largest = (1..300).filter_map(|id| self.compositor.surface(id).last).max_by_key(|p| p.width * p.height);
        largest.expect("a picture")
    }
}

/// Where two pictures differ in the row at `y`.
fn differs(a: &Picture, b: &Picture, y: f64) -> Vec<u32> {
    (0..a.width.min(b.width)).filter(|x| a.at(*x, y as u32) != b.at(*x, y as u32)).collect()
}

#[test]
fn text_goes_into_a_field_where_it_is_dropped() {
    app("text_goes_into_a_field_where_it_is_dropped", async |compositor, cx| {
        let rig = open(compositor, cx).await;
        let (left, middle, right) = (rig.at("field", 2.), rig.at("field", 40.), rig.at("field", -4.));
        let ten = "aaaaaaaaaa";

        // The caret follows the drag, in a field without the focus.
        let bare = rig.picture();
        rig.hover(text("X"), middle, true).await;
        assert_eq!(rig.compositor.accepted().as_deref(), Some(UTF8));
        assert!(rig.compositor.asked().is_empty(), "text is read once it is dropped");
        let first = differs(&bare, &rig.picture(), middle.1);
        rig.compositor.drag_to(Some(right));
        sleep(cx, Duration::from_millis(300)).await;
        let second = differs(&bare, &rig.picture(), right.1);
        assert!((1..=3).contains(&first.len()) && (1..=3).contains(&second.len()), "carets at {first:?}, {second:?}");
        assert!(first[0] + 10 < second[0], "carets at {first:?}, {second:?}");
        rig.compositor.drag_to(None);
        sleep(cx, Duration::from_millis(300)).await;
        assert!(differs(&bare, &rig.picture(), middle.1).is_empty(), "the caret went with the drag");
        assert_eq!(rig.field(), ten);

        rig.drop(text("X"), middle).await;
        rig.copied().await;
        rig.until("the text", || rig.field() != ten).await;
        let dropped = rig.field();
        let at = dropped.find('X').expect("the text");
        assert!(0 < at && at < 10 && dropped.replace('X', "") == ten, "{dropped}");
        assert_eq!(rig.compositor.asked(), [UTF8]);

        // Each drop is a step of its own, and typing goes on behind it.
        rig.drop(text("LEFT"), left).await;
        rig.copied().await;
        rig.keys(&["b", "c"]).await;
        assert_eq!(rig.field(), format!("LEFTbc{dropped}"));
        rig.keys(&["ctrl-z"]).await;
        assert_eq!(rig.field(), format!("LEFT{dropped}"));
        rig.keys(&["ctrl-z"]).await;
        assert_eq!(rig.field(), dropped);
        rig.keys(&["ctrl-z"]).await;
        assert_eq!(rig.field(), ten);

        // A selection the drop is not in stays.
        rig.keys(&["end", "shift-left", "shift-left", "shift-left"]).await;
        rig.drop(text("Y"), left).await;
        rig.copied().await;
        assert_eq!(rig.field(), format!("Y{ten}"));
        rig.keys(&["ctrl-a"]).await;
        rig.drop(text("Z"), middle).await;
        rig.copied().await;
        assert_eq!(rig.field(), "Z", "one that it is in goes");
        rig.keys(&["ctrl-z"]).await;
        assert_eq!(rig.field(), format!("Y{ten}"));

        rig.drop(text("two\r\nlines"), rig.at("area", 2.)).await;
        rig.copied().await;
        assert_eq!(rig.area(), "two\nlinesone\ntwo");
        assert!(rig.heard().is_empty());
    });
}

#[test]
fn an_element_hears_text_and_what_takes_none_refuses_it() {
    app("an_element_hears_text_and_what_takes_none_refuses_it", async |compositor, cx| {
        let rig = open(compositor, cx).await;
        for id in ["read-only", "secret", "files", "nothing"] {
            rig.refused(text("X"), rig.at(id, 20.)).await;
        }
        for id in ["text", "both"] {
            rig.drop(text("some text"), rig.at(id, 20.)).await;
            rig.copied().await;
            assert_eq!(rig.heard(), [format!(r#"{id} nd.text ["some text"] Some(Copy)"#)]);
        }
        // An X11 app behind Xwayland.
        rig.drop(vec![("UTF8_STRING", Data::Text("plain".into()))], rig.at("text", 20.)).await;
        rig.copied().await;
        assert_eq!(rig.heard(), [r#"text nd.text ["plain"] Some(Copy)"#]);
        assert_eq!(rig.left.get(), 0);
    });
}

#[test]
fn files_beside_text_go_where_files_are_taken() {
    app("files_beside_text_go_where_files_are_taken", async |compositor, cx| {
        let rig = open(compositor, cx).await;
        for id in ["files", "both"] {
            rig.drop(file_and_text(), rig.at(id, 20.)).await;
            rig.until("the files", || !rig.log.borrow().is_empty()).await;
            let heard = rig.heard();
            assert!(heard[0].starts_with(&format!(r#"{id} files ["/tmp/a file"]"#)), "{heard:?}");
            assert_eq!(rig.compositor.asked(), [FILES]);
        }
        rig.drop(file_and_text(), rig.at("media", 20.)).await;
        rig.until("the files", || !rig.log.borrow().is_empty()).await;
        assert_eq!(rig.heard(), [r#"media ["/tmp/a file"]"#]);
        assert_eq!(rig.left.take(), 1, "the window hears of them, too");

        rig.drop(file_and_text(), rig.at("field", 2.)).await;
        rig.until("the text", || rig.field().starts_with("/tmp/a file")).await;
        rig.copied().await;
        rig.drop(file_and_text(), rig.at("text", 20.)).await;
        rig.until("the text", || !rig.log.borrow().is_empty()).await;
        assert_eq!(rig.heard(), [r#"text nd.text ["/tmp/a file"] Some(Copy)"#]);
        assert_eq!(rig.left.get(), 0, "all of it was taken");
        rig.drop(file_and_text(), rig.at("nothing", 20.)).await;
        rig.until("the window's files", || rig.left.get() == 1).await;

        // A link is a list that names no file.
        let link = "https://example.com/";
        let contents: Contents = vec![(FILES, Data::Text(format!("{link}\r\n"))), (UTF8, Data::Text(link.into()))];
        rig.drop(contents, rig.at("both", 20.)).await;
        rig.until("the link", || !rig.log.borrow().is_empty()).await;
        assert_eq!(rig.heard(), [format!(r#"both nd.text ["{link}"] Some(Copy)"#)]);
        assert_eq!(rig.left.get(), 1);
    });
}

#[test]
fn a_large_text_comes_whole_and_one_that_stalls_is_given_up() {
    app("a_large_text_comes_whole_and_one_that_stalls_is_given_up", async |compositor, cx| {
        let rig = open(compositor, cx).await;
        // Far more than a pipe holds.
        let large = "large text ".repeat(400_000);
        rig.drop(text(&large), rig.at("text", 20.)).await;
        rig.copied().await;
        let heard = rig.heard();
        assert!(heard == [format!(r#"text nd.text [{large:?}] Some(Copy)"#)], "{} chars", heard[0].len());

        // The window goes on meanwhile, and what is typed waits for the text.
        rig.click(rig.at("field", -4.)).await;
        let start = Instant::now();
        rig.drop(vec![(UTF8, Data::Stall("some"))], rig.at("field", 2.)).await;
        rig.until("the read", || rig.compositor.asked() == [UTF8]).await;
        let mut still = Duration::ZERO;
        let mut finished = None;
        rig.keys(&["b"]).await;
        while !rig.compositor.let_go() {
            let tick = Instant::now();
            sleep(cx, Duration::from_millis(10)).await;
            still = still.max(tick.elapsed());
            finished = finished.or(rig.compositor.take_finished());
            assert!(start.elapsed() < Duration::from_secs(30), "the drop is never given up");
        }
        assert!(still < Duration::from_millis(1500), "stood still for {still:?}");
        assert_eq!(finished, None, "nothing was taken");
        rig.until("what was typed", || rig.field() == "aaaaaaaaaab").await;

        rig.drop(text("next"), rig.at("text", 20.)).await;
        rig.copied().await;
        assert_eq!(rig.heard(), [r#"text nd.text ["next"] Some(Copy)"#]);
    });
}

/// Each drag brings an offer of its own beside the one of the clipboard.
#[test]
fn drags_leave_the_clipboard() {
    app("drags_leave_the_clipboard", async |compositor, cx| {
        let rig = open(compositor, cx).await;
        rig.compositor.copy("copied", Duration::ZERO);
        for _ in 0..3 {
            rig.drop(text("X"), rig.at("text", 20.)).await;
            rig.copied().await;
        }
        rig.click(rig.at("field", -4.)).await;
        rig.keys(&["ctrl-v"]).await;
        rig.until("the paste", || rig.field() == "aaaaaaaaaacopied").await;
    });
}
