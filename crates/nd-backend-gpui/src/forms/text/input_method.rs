//! What an input method does to nd's own fields: the editor in a GPUI window, on the compositor of nd-gpui's tests.

#[allow(dead_code)]
#[path = "../../../../nd-gpui/tests/wayland/compositor.rs"]
mod compositor;
#[allow(dead_code)]
#[path = "../../../../nd-gpui/tests/wayland/harness.rs"]
mod harness;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use nd_gpui::gpui::{
    AppContext as _, AsyncApp, ClipboardItem, Context, FocusHandle, InputHandler as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Window, WindowOptions, canvas, div,
};

use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3;

use super::{Commit, Editor, Input, Later, Replayed, on_key};
use compositor::Compositor;
use harness::{sleep, until};

const ESCAPE: u32 = 1;
const Q: u32 = 16;
const E: u32 = 18;
const Y: u32 = 21;
const ACUTE: u32 = 40;
const Z: u32 = 44;
const RIGHT: u32 = 106;
const CONTROL: u32 = 4;
const ALT: u32 = 8;

/// The keys above, eight up as xkb counts them, with a dead key where the US international layout has one.
const KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes { <RGHT> = 114; <ESC> = 9; <Q> = 24; <E> = 26; <Y> = 29; <CTRL> = 37; <ACUT> = 48; <Z> = 52; <ALT> = 64; };
    xkb_types { type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; }; };
    xkb_compatibility { interpret Any + AnyOf(all) { action = NoAction(); }; };
    xkb_symbols {
        key <ESC> { [ Escape ] };
        key <RGHT> { [ Right ] };
        key <Q> { type = "ONE_LEVEL", [ q ] };
        key <E> { type = "ONE_LEVEL", [ e ] };
        key <Y> { type = "ONE_LEVEL", [ y ] };
        key <Z> { type = "ONE_LEVEL", [ z ] };
        key <ACUT> { [ dead_acute ] };
        key <CTRL> { [ Control_L ] };
        key <ALT> { [ Alt_L ] };
        modifier_map Control { <CTRL> };
        modifier_map Mod1 { <ALT> };
    };
};"#;

type Shared = Rc<RefCell<Editor>>;

struct View {
    fields: Vec<(Shared, FocusHandle)>,
    /// How often Alt went down.
    alts: Rc<Cell<usize>>,
    /// How often one was drawn with the focus.
    drawn: Rc<Cell<usize>>,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let alts = self.alts.clone();
        let fields = self.fields.iter().map(|(editor, focus)| {
            let (input, handle, drawn) = (editor.clone(), focus.clone(), self.drawn.clone());
            div().size_full().track_focus(focus).on_key_down(on_key(editor)).child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        drawn.set(drawn.get() + usize::from(handle.is_focused(window)));
                        window.handle_input(&handle, Input(input), cx);
                    },
                )
                .size_full(),
            )
        });
        div()
            .size_full()
            .on_modifiers_changed(move |event, _, _| alts.set(alts.get() + usize::from(event.modifiers.alt)))
            .children(fields)
    }
}

struct Bench {
    compositor: Compositor,
    cx: AsyncApp,
    alts: Rc<Cell<usize>>,
    drawn: Rc<Cell<usize>>,
    /// In the order their windows opened.
    editors: Vec<Shared>,
    focuses: Vec<FocusHandle>,
}

impl Bench {
    /// Opens a window with so many fields, and the first has the focus.
    async fn open(&mut self, fields: usize) {
        let pictures = self.compositor.pictures();
        let editors: Vec<_> = (0..fields).map(|_| Rc::new(RefCell::new(Editor::new(false, Commit::Text)))).collect();
        let focuses: Vec<_> = self.cx.update(|cx| editors.iter().map(|_| cx.focus_handle()).collect());
        let fields = editors.iter().cloned().zip(focuses.iter().cloned()).collect();
        let (first, alts, drawn) = (focuses[0].clone(), self.alts.clone(), self.drawn.clone());
        self.cx
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |window, cx| {
                    window.focus(&first, cx);
                    cx.new(|_| View { fields, alts, drawn })
                })
            })
            .expect("a window");
        until(&self.cx, "a picture", || self.compositor.pictures() > pictures).await;
        self.editors.extend(editors);
        self.focuses.extend(focuses);
    }

    /// Moves the focus within the first window, and waits until the field is drawn.
    async fn focus(&self, field: usize) {
        let drawn = self.drawn.get();
        let focus = &self.focuses[field];
        self.cx.update(|cx| cx.windows()[0].update(cx, |_, window, cx| window.focus(focus, cx))).expect("the window");
        until(&self.cx, "the field drawn", || self.drawn.get() > drawn).await;
    }

    /// The input method is on in the window that got the keyboard last.
    async fn enabled(&self) {
        until(&self.cx, "the input method", || self.compositor.enabled() > 0).await;
    }

    /// Starts anew in the first field with `text`, where `[` and `]` hold the selection and `|` is the caret.
    async fn set(&self, text: &str) {
        self.compositor.compose(|input| input.preedit_string(None, 0, 0));
        self.compositor.key(Some(ESCAPE), 0);
        self.settle().await;
        let start = text.find(['[', '|']).expect("a caret");
        let end = text.find(']').map_or(start, |end| end - 1);
        let mut e = self.editors[0].borrow_mut();
        *e = Editor::new(text.contains('\n'), Commit::Text);
        e.adopt(&text.replace(['[', ']', '|'], "").into());
        e.selected = start..end;
    }

    /// Alt is no part of any sequence of dead keys, and what came before it has been heard once it is.
    async fn settle(&self) {
        let before = self.alts.get();
        self.compositor.key(None, ALT);
        until(&self.cx, "Alt", || self.alts.get() > before).await;
    }

    fn shown(&self, editor: usize) -> String {
        let e = self.editors[editor].borrow();
        let (before, rest) = e.text.split_at(e.selected.start);
        let (selected, after) = rest.split_at(e.selected.len());
        let composed = e.marked.as_ref().map(|m| format!(" composing {}", &e.text[m.clone()])).unwrap_or_default();
        if selected.is_empty() {
            format!("{before}|{after}{composed}")
        } else {
            format!("{before}[{selected}]{after}{composed}")
        }
    }

    async fn expect(&self, case: &str, text: &str) {
        self.settle().await;
        assert_eq!(self.shown(0), text, "{case}");
    }

    async fn undo(&self) {
        self.compositor.key(Some(Z), CONTROL);
        self.settle().await;
    }
}

fn bench(name: &str, test: impl AsyncFnOnce(Bench) + 'static) {
    bench_of(1, name, test);
}

/// With so many fields in the first window.
fn bench_of(fields: usize, name: &str, test: impl AsyncFnOnce(Bench) + 'static) {
    let module = module_path!().split_once("::").expect("a module of the crate").1;
    harness::app(&format!("{module}::{name}"), async move |compositor, cx| {
        compositor.add_keyboard();
        let mut bench = Bench {
            compositor,
            cx: cx.clone(),
            alts: Rc::default(),
            drawn: Rc::default(),
            editors: Vec::new(),
            focuses: Vec::new(),
        };
        bench.open(fields).await;
        until(cx, "a text input", || bench.compositor.takes_text()).await;
        bench.compositor.keymap(KEYMAP);
        bench.compositor.focus();
        bench.enabled().await;
        test(bench).await;
    });
}

#[test]
fn text_around_the_caret_goes_by_its_bytes() {
    bench("text_around_the_caret_goes_by_its_bytes", async |b| {
        for (from, before, after, to) in [
            ("aé|", 2, 0, "a|"),
            ("x👨‍👩‍👧|y", 18, 0, "x|y"),
            ("aéb|🔥cd", 3, 5, "a|d"),
            // Half a character stays.
            ("aé|", 1, 0, "aé|"),
            ("|🔥a", 0, 3, "|🔥a"),
            ("éé|", 3, 0, "é|"),
            ("ab🔥c|d🔥e", u32::MAX, u32::MAX, "|"),
            ("one\ntwo|\nthree", 4, 1, "one|three"),
        ] {
            b.set(from).await;
            b.compositor.compose(move |input| input.delete_surrounding_text(before, after));
            b.expect(from, to).await;
        }
        b.set("abc|").await;
        b.editors[0].borrow_mut().editable = false;
        b.compositor.compose(|input| input.delete_surrounding_text(1, 0));
        b.expect("a field that only shows", "abc|").await;
    });
}

/// The lengths leave the selection out, and what is written takes its place.
#[test]
fn a_selection_stays_until_something_is_written() {
    bench("a_selection_stays_until_something_is_written", async |b| {
        b.set("a[bc]d").await;
        b.compositor.compose(|input| input.delete_surrounding_text(1, 1));
        b.expect("deleted", "[bc]").await;
        b.undo().await;
        b.expect("undone", "a[bc]d").await;

        b.compositor.compose(|input| input.delete_surrounding_text(0, 0));
        b.expect("nothing to delete", "a[bc]d").await;

        b.compositor.compose(|input| {
            input.delete_surrounding_text(1, 1);
            input.commit_string(Some("XY".into()));
        });
        b.expect("deleted and written", "XY|").await;
        b.undo().await;
        b.expect("undone", "a[bc]d").await;

        b.compositor.compose(|input| {
            input.delete_surrounding_text(1, 0);
            input.preedit_string(Some("pq".into()), 2, 2);
        });
        b.expect("deleted and composed", "pq|d composing pq").await;
    });
}

#[test]
fn one_done_is_one_undo_step() {
    bench("one_done_is_one_undo_step", async |b| {
        b.set("teh|").await;
        b.compositor.compose(|input| {
            input.delete_surrounding_text(3, 0);
            input.commit_string(Some("the ".into()));
        });
        b.expect("a word replaced", "the |").await;
        b.undo().await;
        b.expect("undone", "teh|").await;
        b.compositor.key(Some(Y), CONTROL);
        b.expect("done again", "the |").await;

        b.set("ab|cd").await;
        b.compositor.compose(|input| input.delete_surrounding_text(1, 1));
        b.expect("both sides", "a|d").await;
        b.undo().await;
        b.expect("undone", "ab|cd").await;

        // The composed text was never the user's, and leaves no caret behind its end.
        b.set("a[bc]|".replace('|', "").as_str()).await;
        b.compositor.compose(|input| input.preedit_string(Some("pqrs".into()), 4, 4));
        b.compositor.compose(|input| {
            input.delete_surrounding_text(1, 0);
            input.commit_string(Some("zz".into()));
        });
        b.expect("deleted around what was composed", "zz|").await;
        b.undo().await;
        b.expect("undone", "a[bc]").await;
        b.compositor.compose(|input| input.preedit_string(Some("pqrs".into()), 4, 4));
        b.compositor.compose(|input| input.commit_string(Some("zz".into())));
        b.expect("composed and written", "azz|").await;
        b.undo().await;
        b.expect("undone", "a[bc]").await;
    });
}

#[test]
fn a_password_gives_its_text_to_nobody_and_still_loses_it() {
    bench("a_password_gives_its_text_to_nobody_and_still_loses_it", async |b| {
        b.set("pw|").await;
        b.editors[0].borrow_mut().secure = true;
        b.compositor.compose(|input| input.commit_string(Some("🔥".into())));
        b.expect("written", "pw🔥|").await;
        b.compositor.compose(|input| input.delete_surrounding_text(4, 0));
        b.expect("taken back", "pw|").await;

        let editor = b.editors[0].clone();
        let cx = b.cx.clone();
        let text = cx.update(|cx| {
            let window = cx.windows()[0];
            window.update(cx, |_, window, cx| Input(editor).text_for_range(0..2, &mut None, window, cx))
        });
        assert_eq!(text.expect("the window"), None);
    });
}

/// The ending is a guess at what follows, so it goes with the text it followed, as it does with a letter that is typed.
#[test]
fn the_ending_a_combo_box_suggests_goes_too() {
    bench("the_ending_a_combo_box_suggests_goes_too", async |b| {
        let options = |text| {
            let mut e = b.editors[0].borrow_mut();
            e.options = vec![text];
            e.completes = true;
        };
        b.set("|").await;
        options("né🔥hot".into());
        b.compositor.compose(|input| input.commit_string(Some("né🔥".into())));
        b.expect("completed", "né🔥[hot]").await;
        b.compositor.compose(|input| input.delete_surrounding_text(4, 0));
        b.expect("taken back", "né|").await;

        b.set("abc[de]").await;
        options("abcdef".into());
        b.compositor.compose(|input| input.delete_surrounding_text(1, 0));
        b.expect("selected by the user", "ab[de]").await;

        // Taken with Right, it is the user's text, also when they select it again.
        b.set("ab|").await;
        options("abcde".into());
        b.compositor.compose(|input| input.commit_string(Some("cc".into())));
        b.expect("no suggestion", "abcc|").await;
        b.compositor.compose(|input| {
            input.delete_surrounding_text(2, 0);
            input.commit_string(Some("bc".into()));
        });
        b.expect("no suggestion", "abbc|").await;
        b.set("a|").await;
        options("abcde".into());
        b.compositor.compose(|input| input.commit_string(Some("bc".into())));
        b.expect("completed", "abc[de]").await;
        b.compositor.key(Some(RIGHT), 0);
        b.expect("taken", "abcde|").await;
        b.editors[0].borrow_mut().select_to(3);
        b.compositor.compose(|input| input.delete_surrounding_text(1, 0));
        b.expect("selected again", "ab[de]").await;
    });
}

/// The history has the text as it was completed, whose letters are the suggestion's.
#[test]
fn undo_takes_the_ending_too() {
    bench("undo_takes_the_ending_too", async |b| {
        for option in ["kitchen", "\u{212a}itchen", "Kitchen"] {
            b.set("x|").await;
            {
                let mut e = b.editors[0].borrow_mut();
                e.options = vec![option.to_owned().into()];
                e.completes = true;
            }
            b.compositor.compose(|input| {
                input.delete_surrounding_text(1, 0);
                input.commit_string(Some("ki".into()));
            });
            let completed = option.replace("itchen", "i[tchen]");
            b.expect(option, &completed).await;
            b.undo().await;
            b.expect(option, "x|").await;
            b.compositor.key(Some(Y), CONTROL);
            b.expect(option, &completed).await;
            // It is a suggestion again, and goes with what it followed.
            b.compositor.compose(|input| input.delete_surrounding_text(1, 0));
            b.expect(option, &option.replace("itchen", "|")).await;
            b.undo().await;
            b.expect(option, &completed).await;
        }
    });
}

#[test]
fn undo_and_redo_select_what_was_selected() {
    bench("undo_and_redo_select_what_was_selected", async |b| {
        b.set("a[bc]d").await;
        b.editors[0].borrow_mut().reversed = true;
        b.compositor.compose(|input| input.delete_surrounding_text(1, 1));
        b.expect("deleted", "[bc]").await;
        b.undo().await;
        b.expect("undone", "a[bc]d").await;
        assert!(b.editors[0].borrow().reversed, "undone");
        b.compositor.key(Some(Y), CONTROL);
        b.expect("done again", "[bc]").await;
        assert!(b.editors[0].borrow().reversed, "done again");
        b.compositor.compose(|input| input.commit_string(Some("XY".into())));
        b.expect("written over", "XY|").await;

        b.set("a[bc]d").await;
        b.editors[0].borrow_mut().reversed = true;
        b.compositor.compose(|input| input.preedit_string(Some("pq".into()), 2, 2));
        b.compositor.compose(|input| input.commit_string(Some("zz".into())));
        b.expect("composed", "azz|d").await;
        b.undo().await;
        b.expect("undone", "a[bc]d").await;
        assert!(b.editors[0].borrow().reversed, "composed");
    });
}

/// Taking an emoji back while the paste in front of it still waits.
#[test]
fn text_behind_a_paste_is_taken_back_behind_it() {
    bench("text_behind_a_paste_is_taken_back_behind_it", async |b| {
        b.set("ab|").await;
        let editor = &b.editors[0];
        let read = editor.borrow_mut().held.expect(Later::Paste { at: None, item: None });
        b.compositor.compose(|input| input.commit_string(Some("🔥".into())));
        b.compositor.compose(|input| input.delete_surrounding_text(4, 0));
        b.expect("the paste waits", "ab|").await;
        let cx = b.cx.clone();
        cx.update(|cx| {
            let mut e = editor.borrow_mut();
            e.arrived(read, Some(ClipboardItem::new_string("PP".into())));
            while !matches!(e.replay(cx), Replayed::Nothing) {}
        });
        b.expect("the paste is in", "abPP|").await;
    });
}

/// `enable` resets what waits for a `done`.
#[test]
fn what_got_no_done_before_a_leave_reaches_no_field() {
    bench("what_got_no_done_before_a_leave_reaches_no_field", async |mut b| {
        b.open(1).await;
        b.set("ab|").await;
        b.editors[1].borrow_mut().adopt(&"cd".into());
        for (to, case) in [(0, "the same field"), (1, "the other window's field")] {
            b.compositor.refocus(0, to, |input| {
                input.commit_string(Some("STALE".into()));
                input.delete_surrounding_text(1, 0);
                input.preedit_string(Some("stale".into()), 5, 5);
            });
            b.enabled().await;
            b.compositor.compose(|_| {});
            b.settle().await;
            assert_eq!([b.shown(0), b.shown(1)], ["ab|", "|cd"], "{case}");
        }
        b.compositor.compose(|input| input.commit_string(Some("new".into())));
        b.settle().await;
        assert_eq!([b.shown(0), b.shown(1)], ["ab|", "new|cd"]);
    });
}

/// The two are in one window, and both take text.
#[test]
fn what_was_meant_for_one_field_reaches_no_other() {
    bench_of(2, "what_was_meant_for_one_field_reaches_no_other", async |b| {
        b.set("ab|").await;
        {
            let mut e = b.editors[1].borrow_mut();
            e.secure = true;
            e.adopt(&"pw".into());
            e.move_to(2);
        }
        let stale = |input: &ZwpTextInputV3| {
            input.delete_surrounding_text(1, 0);
            input.commit_string(Some("STALE".into()));
            input.preedit_string(Some("stale".into()), 5, 5);
        };

        b.compositor.pend(stale);
        b.settle().await;
        b.focus(1).await;
        b.compositor.compose(|_| {});
        b.settle().await;
        assert_eq!([b.shown(0), b.shown(1)], ["ab|", "pw|"], "the done came later");

        b.focus(0).await;
        b.settle().await;
        let late = b.compositor.compose_late(stale);
        b.focus(1).await;
        // The frame's end has told the compositor of it by then.
        sleep(&b.cx, Duration::from_millis(50)).await;
        drop(late);
        b.settle().await;
        assert_eq!([b.shown(0), b.shown(1)], ["ab|", "pw|"], "the compositor knew of no other field");

        b.compositor.compose(|input| input.commit_string(Some("new".into())));
        b.settle().await;
        assert_eq!([b.shown(0), b.shown(1)], ["ab|", "pwnew|"], "its own");
    });
}

#[test]
fn a_window_that_loses_the_keyboard_keeps_what_was_composed() {
    bench("a_window_that_loses_the_keyboard_keeps_what_was_composed", async |mut b| {
        b.open(1).await;
        b.set("a|").await;
        b.compositor.compose(|input| input.preedit_string(Some("pq".into()), 2, 2));
        b.expect("composing", "apq| composing pq").await;
        b.compositor.refocus(0, 1, |_| {});
        b.enabled().await;
        b.settle().await;
        assert_eq!([b.shown(0), b.shown(1)], ["apq|", "|"]);
    });
}

/// Only what the input method composed is its own to end.
#[test]
fn a_dead_key_waits_through_what_the_input_method_says() {
    bench("a_dead_key_waits_through_what_the_input_method_says", async |b| {
        type Answer = fn(&ZwpTextInputV3);
        let answers: [(&str, Answer); 3] = [
            ("nothing", |_| {}),
            ("an empty preedit", |input| input.preedit_string(Some(String::new()), 0, 0)),
            ("no preedit", |input| input.preedit_string(None, 0, 0)),
        ];
        for (name, answer) in answers {
            for (key, text) in [(E, "aé|"), (Q, "a´q|"), (ACUTE, "a´|"), (ESCAPE, "a´|")] {
                b.set("a|").await;
                b.compositor.compose(answer);
                b.compositor.key(Some(ACUTE), 0);
                b.compositor.compose(answer);
                b.expect(name, "a´| composing ´").await;
                b.compositor.key(Some(key), 0);
                b.compositor.compose(answer);
                b.expect(name, text).await;
            }
        }
        b.set("a|").await;
        b.compositor.compose(|input| input.preedit_string(Some("pq".into()), 2, 2));
        b.expect("its own", "apq| composing pq").await;
        b.compositor.compose(|input| input.preedit_string(Some(String::new()), 0, 0));
        b.expect("its own, ended", "a|").await;
    });
}
