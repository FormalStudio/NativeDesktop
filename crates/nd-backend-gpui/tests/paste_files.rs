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
use nd_components::media::{ComposerEvent, Draft, composer};
use nd_gpui::gpui::{AsyncApp, ClipboardEntry};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SemanticAction, SyntheticInput};
use nd_ui::{Entity, Keystroke, Point, WindowId};

const URIS: &str = "text/uri-list";
const GNOME: &str = "x-special/gnome-copied-files";
const TEXT: &str = "text/plain;charset=utf-8";
const PNG: &str = "image/png";
const NOW: Duration = Duration::ZERO;
const SLOW: Duration = Duration::from_millis(800);

const FILE: &[u8] = b"file:///tmp/a";
const HEARD: &str = r#"Ok(["/tmp/a"])"#;
const UNREAD: &str = "Err(FilesUnread)";

// The keys as evdev numbers them.
const V: u32 = 47;
const RETURN: u32 = 28;
const X: u32 = 45;
const A: u32 = 30;

type Log = Rc<RefCell<Vec<String>>>;

struct Chat {
    log: Log,
    id: SharedString,
    text: SharedString,
    disabled: bool,
    takes_files: bool,
    /// Writes with the composer in place of a bare field.
    draft: Option<Draft>,
}

impl Chat {
    fn composer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let draft = self.draft.as_ref().expect("a draft");
        let composer = composer("chat", draft).disabled(self.disabled);
        let composer = composer.on_event(cx.listener(|this, e: &ComposerEvent, _, cx| {
            match this.draft.as_mut().and_then(|draft| draft.apply(e)) {
                Some(Ok(sent)) => {
                    let text = sent.text.unwrap_or_default();
                    this.log.borrow_mut().push(format!("sent {text} with {}", sent.attachments.len()));
                }
                Some(Err(why)) => this.log.borrow_mut().push(format!("{why:?}")),
                None => {}
            }
            cx.notify();
        }));
        v_flex().size_full().child(composer).into_any_element()
    }
}

impl Render for Chat {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.draft.is_some() {
            return self.composer(cx);
        }
        let field = text_area(self.id.clone())
            .text(self.text.clone())
            .disabled(self.disabled)
            .submit_on_return()
            .accepts_media()
            .w(px(400.))
            .on_change(cx.listener(|this, e: &TextChanged, _, cx| {
                this.text = e.text.clone();
                cx.notify();
            }))
            .on_images(cx.listener(|this, _: &ImagesPasted, _, _| this.log.borrow_mut().push("picture".into())))
            .when(self.takes_files, |field| {
                field.on_paste_files(cx.listener(|this, e: &FilesPasted, _, _| {
                    this.log.borrow_mut().push(format!("{:?}", e.files));
                }))
            })
            .on_not_submitted(
                cx.listener(|this, e: &NotSubmitted, _, _| this.log.borrow_mut().push(format!("{:?}", e.why))),
            )
            .on_submit(cx.listener(|this, e: &TextSubmitted, _, cx| {
                this.log.borrow_mut().push(format!("sent {}", e.text));
                this.text = "".into();
                cx.notify();
            }));
        v_flex().size_full().child(field).into_any_element()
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
        Self::open_with(None, compositor, cx).await
    }

    async fn open_with(draft: Option<Draft>, compositor: Compositor, cx: &AsyncApp) -> Self {
        let log = Log::default();
        let opened = Rc::new(RefCell::new(None));
        let (heard, open) = (log.clone(), opened.clone());
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let mut chat = None;
                let options = WindowOptions::main("chat").size(size(px(500.), px(300.)));
                let window = app.open_window(options, |_, cx| {
                    let view = cx.new(|_| Chat {
                        log: heard,
                        id: "first".into(),
                        text: "".into(),
                        disabled: false,
                        takes_files: true,
                        draft,
                    });
                    chat = Some(view.clone());
                    view
                });
                *open.borrow_mut() = chat.map(|chat| (window.id(), chat));
            })
        });
        let (window, chat) = opened.take().expect("the window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        let bench = Self { compositor, cx: cx.clone(), host, window, chat, log };
        bench.compositor.add_keyboard();
        until(cx, "the keyboard and the input method", || bench.compositor.takes_text()).await;
        bench.compositor.us_layout();
        bench.compositor.focus();
        bench.settle().await;
        bench.click();
        bench.settle().await;
        bench
    }

    /// Gives the field the focus.
    fn click(&self) {
        let place = self.host.read(|app| {
            let chat = self.chat.read(app);
            let field = if chat.draft.is_some() { "chat.field" } else { &*chat.id };
            let tree = app.semantic_tree();
            tree.nodes().find(|(_, node)| node.test_id.as_deref() == Some(field)).and_then(|(_, node)| node.bounds)
        });
        let place = place.expect("the field has a place");
        let at = Point { x: place.origin.x + 30., y: place.origin.y + 10. };
        self.input([PointerPhase::Down, PointerPhase::Up].map(|phase| SyntheticInput::Pointer {
            phase,
            at,
            button: MouseButton::Left,
            click_count: 1,
        }));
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

    async fn type_in(&self, text: &'static str) {
        let letters: Vec<_> = text.char_indices().map(|(at, c)| &text[at..at + c.len_utf8()]).collect();
        self.keys(&letters);
        until(&self.cx, "the letters", || self.text() == text).await;
    }

    /// Presses and lets go of a key on the compositor's keyboard, where the input method sees it.
    fn tap(&self, key: u32, control: bool) {
        self.compositor.hold_key(key, true, control);
        self.compositor.hold_key(key, false, false);
    }

    /// The input method shows `text` as composed, or commits it.
    fn compose(&self, text: &'static str, commit: bool) {
        self.compositor.compose(move |input| match commit {
            true => input.commit_string(Some(text.into())),
            false => input.preedit_string(Some(text.into()), 0, 0),
        });
    }

    /// Holds a key down for so long.
    async fn hold(&self, key: u32, control: bool, time: Duration) {
        self.compositor.hold_key(key, true, control);
        sleep(&self.cx, time).await;
        self.compositor.hold_key(key, false, false);
    }

    /// The app's send button.
    fn submit(&self) {
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                if self.chat.read(app).draft.is_some() {
                    let (button, _) = app.node_with_id(self.window, "chat.send").expect("a send button");
                    app.perform(button, &SemanticAction::Click).expect("a click");
                } else {
                    app.submit_id(self.window, "first");
                }
            });
        });
    }

    /// Begins again with an empty field that hears of files.
    async fn clear(&self) {
        self.change(|chat| {
            (chat.text, chat.disabled, chat.takes_files) = ("".into(), false, true);
            chat.draft = chat.draft.as_ref().map(|_| Draft::default());
        });
        self.settle().await;
        self.click();
        self.settle().await;
        self.log.take();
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
        self.host.read(|app| {
            let chat = self.chat.read(app);
            chat.draft.as_ref().map_or(&*chat.text, |draft| &*draft.text).to_string()
        })
    }

    /// Types "hi", pastes a file that takes its time, and sends.
    async fn send_behind_a_file(&self) {
        self.type_in("hi").await;
        self.keys(&["ctrl-v", "enter"]);
        self.settle().await;
        assert!(self.log.borrow().is_empty(), "it waits for the file");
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
        bench.submit();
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
        assert_eq!(bench.heard(2).await, ["FilesUnread", UNREAD]);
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
        assert_eq!((bench.log.take(), bench.text()), (vec!["Gone".to_owned()], "".into()));

        // The window can be closed as well.
        bench.click();
        bench.keys(&["ctrl-v", "enter"]);
        bench.settle().await;
        bench.cx.update(|cx| bench.host.request_window_close(cx, bench.window));
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!(bench.log.take(), ["Gone"]);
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
            let entries = item.expect("read").expect("the copy").into_entries();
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

/// The app took another text, or cannot take the files any more.
#[test]
fn a_message_whose_draft_is_gone_is_not_sent() {
    app("a_message_whose_draft_is_gone_is_not_sent", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.copy(&[(URIS, FILE, SLOW), (TEXT, b"/tmp/a", NOW)]).await;
        bench.send_behind_a_file().await;
        bench.change(|chat| chat.text = "new".into());
        assert_eq!((bench.heard(2).await, bench.text()), (vec!["Changed".to_owned(), HEARD.to_owned()], "new".into()));

        for own in ["new", "a longer one"] {
            bench.clear().await;
            bench.type_in("hi").await;
            bench.keys(&["ctrl-v", "x", "enter"]);
            bench.settle().await;
            bench.change(|chat| chat.text = own.into());
            bench.settle().await;
            bench.keys(&["y"]);
            assert_eq!(bench.heard(2).await, ["Changed", HEARD]);
            assert_eq!(bench.text(), format!("{own}y"), "typed behind it");
        }

        bench.clear().await;
        bench.send_behind_a_file().await;
        bench.change(|chat| chat.disabled = true);
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!(bench.log.take(), ["Disabled", HEARD], "the files were pasted before that");
        bench.change(|chat| chat.disabled = false);
        bench.settle().await;
        assert_eq!((bench.log.take(), bench.text()), (vec![], "hi".into()), "nor once it is enabled again");

        bench.clear().await;
        bench.send_behind_a_file().await;
        bench.change(|chat| chat.takes_files = false);
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!(
            (bench.log.take(), bench.text()),
            (vec!["Changed".to_owned()], "hi".into()),
            "no one hears of the file"
        );

        // A Return behind the new text is for that.
        bench.clear().await;
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v"]);
        bench.settle().await;
        bench.change(|chat| chat.text = "new".into());
        bench.settle().await;
        bench.keys(&["enter", "y"]);
        assert_eq!((bench.heard(2).await, bench.text()), (vec![HEARD.to_owned(), "sent new".into()], "y".into()));
    });
}

#[test]
fn a_message_stays_when_one_of_its_files_cannot_be_read() {
    app("a_message_stays_when_one_of_its_files_cannot_be_read", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        let lists = [(URIS, &b"file:///tmp/a\r\nfile:///tmp/b#part\r\n"[..]), (GNOME, b"copy\nsmb://server/a.pdf")];
        for (kind, list) in lists {
            bench.copy(&[(kind, list, NOW), (TEXT, b"a.pdf", NOW)]).await;
            bench.type_in("hi").await;
            bench.keys(&["ctrl-v", "enter"]);
            let heard = vec!["FilesUnread".to_owned(), UNREAD.to_owned()];
            assert_eq!((bench.heard(2).await, bench.text()), (heard, "hi".into()), "{kind}");
            bench.clear().await;
        }
    });
}

/// The owner answers one request at a time, and never the one for the files.
#[test]
fn a_field_that_takes_no_files_asks_only_for_the_text() {
    app("a_field_that_takes_no_files_asks_only_for_the_text", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        bench.change(|chat| chat.takes_files = false);
        bench.copy(&[(URIS, FILE, Duration::from_secs(30)), (TEXT, b"plain", NOW)]).await;
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v", "x", "enter"]);
        assert_eq!(bench.heard(1).await, ["sent hiplainx"]);
    });
}

#[test]
fn a_key_that_is_held_down_pastes_files_once() {
    app("a_key_that_is_held_down_pastes_files_once", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        let held = Duration::from_millis(600);
        for after in [NOW, Duration::from_millis(400), SLOW * 2] {
            bench.copy(&[(URIS, FILE, after)]).await;
            bench.type_in("hi").await;
            bench.hold(V, true, held).await;
            bench.hold(RETURN, false, held).await;
            assert_eq!(bench.heard(2).await, [HEARD, "sent hi"], "{after:?}");
        }
        // Pressed again, it is another paste. Text goes in with every repeat.
        bench.copy(&[(URIS, FILE, NOW)]).await;
        for _ in 0..2 {
            bench.tap(V, true);
            bench.settle().await;
        }
        assert_eq!(bench.heard(2).await, [HEARD, HEARD]);
        bench.copy(&[(TEXT, b"x", NOW)]).await;
        bench.hold(V, true, held).await;
        bench.settle().await;
        assert!(bench.text().len() > 2, "{}", bench.text());
        bench.clear().await;

        bench.copy(&[(URIS, FILE, SLOW)]).await;
        bench.tap(V, true);
        bench.hold(A, false, held).await;
        bench.tap(RETURN, false);
        let heard = bench.heard(2).await;
        let sent = heard[1].strip_prefix("sent ").expect("a message");
        assert!(heard[0] == HEARD && sent.len() > 1 && sent.chars().all(|c| c == 'a'), "{heard:?}");
    });
}

#[test]
fn composed_text_keeps_its_place_around_a_paste() {
    app("composed_text_keeps_its_place_around_a_paste", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        let compose = |text, commit| bench.compose(text, commit);
        bench.copy(&[(URIS, FILE, SLOW)]).await;
        bench.type_in("hi").await;
        bench.tap(V, true);
        bench.tap(X, false);
        compose("k", false);
        compose("\u{304b}", true);
        bench.tap(RETURN, false);
        compose("\u{b4}", false);
        compose("\u{e9}", true);
        bench.tap(A, false);
        assert_eq!(bench.heard(2).await, [HEARD, "sent hix\u{304b}"]);
        assert_eq!(bench.text(), "\u{e9}a");
    });
}

/// The send button does not end a composition. The message waits for its last character.
#[test]
fn a_submit_during_a_composition_waits_for_its_end() {
    app("a_submit_during_a_composition_waits_for_its_end", async |compositor, cx| {
        let bench = Bench::open(compositor, cx).await;
        let compose = |text, commit| bench.compose(text, commit);
        for pastes in [true, false] {
            bench.copy(&[(URIS, FILE, SLOW)]).await;
            bench.type_in("hi").await;
            if pastes {
                bench.keys(&["ctrl-v"]);
            }
            compose("kana", false);
            bench.settle().await;
            bench.submit();
            sleep(&bench.cx, SLOW * 2).await;
            let heard = bench.log.take();
            assert_eq!(heard, if pastes { vec![HEARD] } else { vec![] }, "a paste in front: {pastes}");
            compose("\u{304b}\u{306a}", true);
            assert_eq!(bench.heard(1).await, ["sent hi\u{304b}\u{306a}"]);
            assert_eq!(bench.text(), "");
        }
        // Committed while the file is on its way.
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v"]);
        compose("kana", false);
        bench.settle().await;
        bench.submit();
        bench.settle().await;
        compose("\u{304b}\u{306a}", true);
        assert_eq!(bench.heard(2).await, [HEARD, "sent hi\u{304b}\u{306a}"]);
        assert_eq!(bench.text(), "");
    });
}

#[test]
fn a_composer_sends_a_draft_whole_or_not_at_all() {
    app("a_composer_sends_a_draft_whole_or_not_at_all", async |compositor, cx| {
        let bench = Bench::open_with(Some(Draft::default()), compositor, cx).await;
        let staged = || bench.host.read(|app| bench.chat.read(app).draft.as_ref().map(|draft| draft.attachments.len()));
        bench.copy(&[(URIS, FILE, SLOW)]).await;
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v", "x", "enter", "z"]);
        assert_eq!((bench.heard(1).await, bench.text()), (vec!["sent hix with 1".to_owned()], "z".into()));

        bench.clear().await;
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v"]);
        bench.submit();
        bench.settle().await;
        bench.keys(&["z"]);
        assert_eq!((bench.heard(1).await, bench.text()), (vec!["sent hi with 1".to_owned()], "z".into()), "the button");

        bench.clear().await;
        bench.send_behind_a_file().await;
        bench.change(|chat| chat.draft.as_mut().expect("a draft").text = "new".into());
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!((bench.log.take(), bench.text(), staged()), (vec!["Changed".to_owned()], "new".into(), Some(1)));

        bench.clear().await;
        bench.send_behind_a_file().await;
        bench.change(|chat| chat.draft.as_mut().expect("a draft").attach("/tmp/after"));
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!((bench.log.take(), bench.text(), staged()), (vec!["Changed".to_owned()], "hi".into(), Some(2)));

        bench.clear().await;
        bench.send_behind_a_file().await;
        bench.change(|chat| chat.disabled = true);
        sleep(&bench.cx, SLOW * 2).await;
        assert_eq!((bench.log.take(), bench.text()), (vec!["Disabled".to_owned()], "hi".into()));

        bench.clear().await;
        bench.type_in("hi").await;
        bench.keys(&["ctrl-v"]);
        bench.compose("kana", false);
        bench.settle().await;
        bench.submit();
        bench.settle().await;
        bench.compose("\u{304b}\u{306a}", true);
        assert_eq!(bench.heard(1).await, ["sent hi\u{304b}\u{306a} with 1"]);
        assert_eq!(bench.text(), "");
    });
}
