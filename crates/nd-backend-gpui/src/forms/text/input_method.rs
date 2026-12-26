//! What an input method does to nd's own fields: the editor in a GPUI window, on the compositor of nd-gpui's tests.

#[allow(dead_code)]
#[path = "../../../../nd-gpui/tests/wayland/compositor.rs"]
mod compositor;
#[allow(dead_code)]
#[path = "../../../../nd-gpui/tests/wayland/harness.rs"]
mod harness;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nd_gpui::gpui::{
    AppContext as _, AsyncApp, ClipboardItem, Context, FocusHandle, InputHandler as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Window, WindowOptions, canvas, div,
};

use super::{Commit, Editor, Input, Later, Replayed, on_key};
use compositor::Compositor;
use harness::until;

const ESCAPE: u32 = 1;
const Q: u32 = 16;
const E: u32 = 18;
const Y: u32 = 21;
const ACUTE: u32 = 40;
const Z: u32 = 44;
const CONTROL: u32 = 4;
const ALT: u32 = 8;

/// The keys above, eight up as xkb counts them, with a dead key where the US international layout has one.
const KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes { <ESC> = 9; <Q> = 24; <E> = 26; <Y> = 29; <CTRL> = 37; <ACUT> = 48; <Z> = 52; <ALT> = 64; };
    xkb_types { type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; }; };
    xkb_compatibility { interpret Any + AnyOf(all) { action = NoAction(); }; };
    xkb_symbols {
        key <ESC> { [ Escape ] };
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

struct View {
    editor: Rc<RefCell<Editor>>,
    /// How often Alt went down.
    alts: Rc<Cell<usize>>,
    focus: FocusHandle,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (editor, focus, alts) = (self.editor.clone(), self.focus.clone(), self.alts.clone());
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_modifiers_changed(move |event, _, _| alts.set(alts.get() + usize::from(event.modifiers.alt)))
            .on_key_down(on_key(&self.editor))
            .child(
                canvas(|_, _, _| (), move |_, (), window, cx| window.handle_input(&focus, Input(editor), cx))
                    .size_full(),
            )
    }
}

struct Bench {
    compositor: Compositor,
    cx: AsyncApp,
    alts: Rc<Cell<usize>>,
    /// One in each window, in the order they opened.
    editors: Vec<Rc<RefCell<Editor>>>,
}

impl Bench {
    async fn open(&mut self) {
        let pictures = self.compositor.pictures();
        let editor = Rc::new(RefCell::new(Editor::new(false, Commit::Text)));
        let (shown, alts) = (editor.clone(), self.alts.clone());
        self.cx
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |window, cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    cx.new(|_| View { editor: shown, alts, focus })
                })
            })
            .expect("a window");
        until(&self.cx, "a picture", || self.compositor.pictures() > pictures).await;
        self.editors.push(editor);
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
    let module = module_path!().split_once("::").expect("a module of the crate").1;
    harness::app(&format!("{module}::{name}"), async |compositor, cx| {
        compositor.add_keyboard();
        let mut bench = Bench { compositor, cx: cx.clone(), alts: Rc::default(), editors: Vec::new() };
        bench.open().await;
        until(cx, "a text input", || bench.compositor.takes_text()).await;
        bench.compositor.keymap(KEYMAP);
        bench.compositor.focus();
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
        b.open().await;
        b.set("ab|").await;
        b.editors[1].borrow_mut().adopt(&"cd".into());
        for (to, case) in [(0, "the same field"), (1, "the other window's field")] {
            b.compositor.refocus(0, to, |input| {
                input.commit_string(Some("STALE".into()));
                input.delete_surrounding_text(1, 0);
                input.preedit_string(Some("stale".into()), 5, 5);
            });
            b.compositor.compose(|_| {});
            b.settle().await;
            assert_eq!([b.shown(0), b.shown(1)], ["ab|", "|cd"], "{case}");
        }
        b.compositor.compose(|input| input.commit_string(Some("new".into())));
        b.settle().await;
        assert_eq!([b.shown(0), b.shown(1)], ["ab|", "new|cd"]);
    });
}

/// Only what the input method composed is its own to end.
#[test]
fn a_dead_key_waits_through_what_the_input_method_says() {
    bench("a_dead_key_waits_through_what_the_input_method_says", async |b| {
        type Answer = fn(&wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3);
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
