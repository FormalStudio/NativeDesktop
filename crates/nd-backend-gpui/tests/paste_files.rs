//! Files copied in another application and pasted into a text area, on the Wayland compositor of nd-gpui's tests: the
//! owner of the clipboard takes its time, and the user goes on typing.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
#[path = "../../nd-gpui/tests/wayland/compositor.rs"]
mod compositor;
#[allow(dead_code)]
#[path = "../../nd-gpui/tests/wayland/harness.rs"]
mod harness;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use compositor::Compositor;
use harness::{app, sleep, until};
use nd_backend_gpui::GpuiHost;
use nd_components::forms::*;
use nd_gpui::gpui::{AsyncApp, ClipboardEntry};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SyntheticInput};
use nd_ui::{Entity, Keystroke, Point, WindowId};

const URIS: &str = "text/uri-list";
const TEXT: &str = "text/plain;charset=utf-8";
const PNG: &str = "image/png";
const NOW: Duration = Duration::ZERO;
const SLOW: Duration = Duration::from_millis(800);

type Log = Rc<RefCell<Vec<String>>>;

struct Chat {
    log: Log,
    id: SharedString,
    text: SharedString,
    submits: u64,
}

impl Render for Chat {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = text_area(self.id.clone())
            .text(self.text.clone())
            .submit_on_return()
            .accepts_media()
            .submit_request(self.submits)
            .w(px(400.))
            .on_change(cx.listener(|this, e: &TextChanged, _, cx| {
                this.text = e.text.clone();
                cx.notify();
            }))
            .on_images(cx.listener(|this, _: &ImagesPasted, _, _| this.log.borrow_mut().push("picture".into())))
            .on_paste_files(cx.listener(|this, e: &FilesPasted, _, _| {
                this.log.borrow_mut().push(format!("{:?}", e.files));
            }))
            .on_submit(cx.listener(|this, e: &TextSubmitted, _, cx| {
                this.log.borrow_mut().push(format!("sent {}", e.text));
                this.text = "".into();
                cx.notify();
            }));
        v_flex().size_full().child(field)
    }
}

struct Bench {
    compositor: Compositor,
    cx: AsyncApp,
    host: GpuiHost,
    window: WindowId,
    chat: Entity<Chat>,
    log: Log,
}

impl Bench {
    async fn open(compositor: Compositor, cx: &AsyncApp) -> Self {
        let log = Log::default();
        let opened = Rc::new(RefCell::new(None));
        let (heard, open) = (log.clone(), opened.clone());
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let mut chat = None;
                let options = WindowOptions::main("chat").size(size(px(500.), px(300.)));
                let window = app.open_window(options, |_, cx| {
                    let view = cx.new(|_| Chat { log: heard, id: "first".into(), text: "".into(), submits: 0 });
                    chat = Some(view.clone());
                    view
                });
                *open.borrow_mut() = chat.map(|chat| (window.id(), chat));
            })
        });
        let (window, chat) = opened.take().expect("the window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        let bench = Self { compositor, cx: cx.clone(), host, window, chat, log };
        let at = Point { x: 40., y: 10. };
        bench.input([PointerPhase::Down, PointerPhase::Up].map(|phase| SyntheticInput::Pointer {
            phase,
            at,
            button: MouseButton::Left,
            click_count: 1,
        }));
        bench.settle().await;
        bench
    }

    fn input(&self, inputs: impl IntoIterator<Item = SyntheticInput>) {
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                for input in inputs {
                    app.synthesize(self.window, &input).expect("posted");
                }
            });
        });
    }

    fn keys(&self, keys: &[&'static str]) {
        self.input(keys.iter().map(|key| SyntheticInput::Key(Keystroke::parse(key).expect("a key"))));
    }

    /// One at a time: the app's answer to a key can come between two that are posted together.
    async fn type_in(&self, text: &'static str) {
        for (at, _) in text.char_indices() {
            self.keys(&[&text[at..=at]]);
            until(&self.cx, "the letter", || self.text() == text[..=at]).await;
        }
    }

    fn change(&self, f: impl FnOnce(&mut Chat)) {
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                self.chat.update(app, |chat, cx| {
                    f(chat);
                    cx.notify();
                });
            });
        });
    }

    async fn settle(&self) {
        sleep(&self.cx, Duration::from_millis(200)).await;
    }

    async fn copy(&self, kinds: &[(&'static str, &'static [u8], Duration)]) {
        self.compositor.copy_kinds(kinds);
        self.settle().await;
    }

    /// Waits until so many things were heard, and that no more follow.
    async fn heard(&self, count: usize) -> Vec<String> {
        until(&self.cx, "what the app hears", || self.log.borrow().len() >= count).await;
        self.settle().await;
        self.log.take()
    }

    fn text(&self) -> String {
        self.host.read(|app| self.chat.read(app).text.to_string())
    }
}

#[test]
fn a_message_goes_after_its_files_and_before_what_is_typed_next() {
    app("a_message_goes_after_its_files_and_before_what_is_typed_next", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.copy(&[(URIS, b"file:///tmp/a%0Ab\r\n", SLOW), (TEXT, b"/tmp/a", NOW), (PNG, b"png", NOW)]).await;
        bench.type_in("hix").await;
        bench.keys(&["ctrl-v", "backspace", "enter", "n", "o"]);
        bench.settle().await;
        assert_eq!((bench.log.borrow().clone(), bench.text()), (vec![], "hix".into()), "it waits for the files");
        assert_eq!(bench.heard(2).await, [r#"Ok(["/tmp/a\nb"])"#, "sent hi"]);
        assert_eq!(bench.text(), "no");

        // The send button, and a second paste behind it.
        bench.copy(&[(URIS, b"file:///tmp/c", SLOW)]).await;
        bench.keys(&["ctrl-v"]);
        bench.settle().await;
        bench.change(|chat| chat.submits += 1);
        bench.settle().await;
        bench.keys(&["ctrl-v", "y"]);
        assert_eq!(bench.heard(3).await, [r#"Ok(["/tmp/c"])"#, "sent no", r#"Ok(["/tmp/c"])"#]);
        assert_eq!(bench.text(), "y");
    });
}

#[test]
fn a_paste_gives_the_files_that_were_copied_when_it_was_made() {
    app("a_paste_gives_the_files_that_were_copied_when_it_was_made", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.copy(&[(URIS, b"file:///tmp/old", SLOW), (TEXT, b"old", NOW)]).await;
        bench.keys(&["ctrl-v"]);
        bench.settle().await;
        bench.copy(&[(URIS, b"file:///tmp/new", NOW), (TEXT, b"new", NOW)]).await;
        bench.keys(&["ctrl-v"]);
        assert_eq!(bench.heard(2).await, [r#"Ok(["/tmp/old"])"#, r#"Ok(["/tmp/new"])"#]);
        assert_eq!(bench.text(), "");
    });
}

#[test]
fn a_message_stays_when_its_files_cannot_be_read() {
    app("a_message_stays_when_its_files_cannot_be_read", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.copy(&[(URIS, b"file:///tmp/a", Duration::from_secs(20)), (TEXT, b"/tmp/a", NOW)]).await;
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v", "enter"]);
        assert_eq!(bench.heard(1).await, ["Err(FilesUnread)"]);
        assert_eq!(bench.text(), "hi");
        bench.keys(&["enter"]);
        assert_eq!(bench.heard(1).await, ["sent hi"]);
    });
}

#[test]
fn files_for_a_field_that_is_gone_go_nowhere() {
    app("files_for_a_field_that_is_gone_go_nowhere", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.copy(&[(URIS, b"file:///tmp/a", SLOW)]).await;
        bench.keys(&["ctrl-v", "x", "enter"]);
        bench.settle().await;
        bench.change(|chat| chat.id = "second".into());
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!((bench.log.take(), bench.text()), (vec![], String::new()));

        // The window can be closed as well.
        bench.keys(&["ctrl-v"]);
        bench.cx.update(|cx| bench.host.request_window_close(cx, bench.window));
        sleep(&bench.cx, SLOW * 2).await;
        assert!(bench.log.take().is_empty());
    });
}

#[test]
fn an_app_reads_all_kinds_of_one_copy() {
    app("an_app_reads_all_kinds_of_one_copy", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.copy(&[(TEXT, b"cells", SLOW), (PNG, b"png", NOW)]).await;
        let kinds = Rc::new(Cell::new(None));
        let read = kinds.clone();
        bench.host.backend().read_clipboard(move |item, _| {
            let entries = item.expect("the copy").into_entries();
            let kind = |entry| match entry {
                ClipboardEntry::String(text) => text.text().clone(),
                ClipboardEntry::Image(_) => "picture".to_owned(),
                ClipboardEntry::ExternalPaths(_) => "files".to_owned(),
            };
            read.set(Some(entries.into_iter().map(kind).collect::<Vec<_>>()));
        });
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!(kinds.take().expect("an answer"), ["cells", "picture"]);
    });
}
