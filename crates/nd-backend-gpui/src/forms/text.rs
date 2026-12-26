//! Drawn text entry: `text_field` (plain, secure, search), `text_area` and `combo_box`, plus the
//! single-line fields of the date picker, colour well and stepper, which commit a parsed value
//! on Return or when focus leaves instead of reporting every edit.
//!
//! The [`Editor`] holds a copy of the text while the user edits. [`Answers`] tells a prop text that
//! answers an edit from one the app wrote, which replaces the copy and clamps the caret. An app
//! write during IME composition waits until composition ends, and goes in under the composed text.
//!
//! What the app makes of an edit is in the text before the next input is, as long as it answers in
//! the frame it hears of the edit: input that comes sooner is held like input behind a paste.
//!
//! A paste is in the text once the clipboard's owner has answered. What the user does to the field
//! before that (`Later`), and what the app writes, is held and done behind the paste, in order and
//! with the app's answer to each in between, so it ends as it would have with an owner that answers
//! at once.

use std::any::Any;
use std::ops::Range;
use std::rc::Rc;

use nd_adwaita::field;
use nd_components::forms::*;
use nd_core::NodeId;
use nd_core::paste::Held;
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, App, Bounds, ClipboardItem, CursorStyle, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    InteractiveElement, IntoElement, KeyDownEvent, Keystroke, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, Pixels, Point, ScrollEvent, ShapedLine, SharedString, StatefulInteractiveElement, Style, Styled,
    TextRun, UTF16Selection, UnderlineStyle, Window, anchored, deferred, div, fill, point, px, relative, size,
    transparent_black,
};
use unicode_segmentation::UnicodeSegmentation;

use nd_ui::answers::{Answer, Answers, Write};
use nd_ui::{EditKey, TextEdit};

use super::glyph::{Glyph, glyph};
use super::paragraphs::{Doc, Frame, Palette};
use super::{Ctl, FormLook, Sink, with_style};
use crate::render::Build;

/// Reads a parsed field's text as its value's event.
pub(crate) type Parser = Rc<dyn Fn(&str) -> Option<Box<dyn Any>>>;

/// What an edit produces.
pub(crate) enum Commit {
    /// `TextChanged` on every edit, `TextSubmitted` on Return.
    Text,
    /// The parsed value's event on Return or focus loss; text that does not parse reverts.
    Parse(Parser),
}

/// Typing within this long of the last keystroke, next to it, undoes with it.
const UNDO_MERGE: std::time::Duration = std::time::Duration::from_millis(700);

/// One undo step: `inserted` replaced `removed` at `at`; `selection` is what was selected
/// before it.
struct Step {
    at: usize,
    removed: String,
    inserted: String,
    selection: Range<usize>,
    when: nd_core::time::Instant,
    /// More typing may join it.
    open: bool,
}

/// Something the user did to the field. Its places are bytes in the text, and move with the edits
/// made before its turn.
enum Later {
    /// `at` is where a middle click pastes; without it a paste replaces the selection.
    Paste {
        at: Option<usize>,
        /// The field took files when this was made.
        files: bool,
        item: Pasted,
    },
    /// A paste behind a copy that is held too: what it pastes is on the clipboard, or is the primary
    /// selection, once the copy has had its turn.
    Read {
        at: Option<usize>,
        primary: bool,
        files: bool,
    },
    Key(Keystroke),
    /// Text from the input handler, over `range`, the composed text or the selection.
    Insert {
        range: Option<Range<usize>>,
        text: String,
    },
    Mark {
        range: Option<Range<usize>>,
        text: String,
        selected: Option<Range<usize>>,
    },
    Unmark,
    Press {
        at: usize,
        clicks: usize,
        extend: bool,
    },
    Drag(usize),
    Toggle(Range<usize>),
    /// The end of a drag, which gives the primary selection what is selected.
    #[cfg(target_os = "linux")]
    Offer,
    Focus(bool),
    /// The clear button, or a pick from the list with its index.
    Set {
        text: SharedString,
        index: Option<usize>,
    },
    /// The app's own text.
    Write(SharedString),
    /// The app's own submit, for its send button, or one that waited for a composition to end.
    Submit,
}

/// What [`Editor::replay`] came to.
enum Replayed {
    /// Nothing is left, or what is left waits for a read.
    Nothing,
    Input,
    /// A paste whose read, with this number, is to be started now.
    Read {
        place: u64,
        primary: bool,
        files: bool,
    },
}

impl Later {
    /// Whether it puts something on the clipboard, or makes it the primary selection.
    fn copies(&self, primary: bool) -> bool {
        match self {
            Later::Key(ks) => {
                let m = ks.modifiers;
                let shortcut = if cfg!(target_os = "macos") { m.platform } else { m.control };
                !primary && shortcut && matches!(ks.key.as_str(), "c" | "x")
            }
            #[cfg(target_os = "linux")]
            Later::Offer => primary,
            _ => false,
        }
    }

    /// `old` in the text became `new_len` bytes. A place right behind it stays behind it.
    fn shift(&mut self, old: &Range<usize>, new_len: usize) {
        let moved = |at: &mut usize| {
            if *at >= old.end {
                *at = *at - old.len() + new_len;
            } else if *at > old.start {
                *at = old.start + new_len;
            }
        };
        match self {
            Later::Paste { at: Some(at), .. }
            | Later::Read { at: Some(at), .. }
            | Later::Press { at, .. }
            | Later::Drag(at) => moved(at),
            Later::Insert { range: Some(range), .. }
            | Later::Mark { range: Some(range), .. }
            | Later::Toggle(range) => {
                moved(&mut range.start);
                moved(&mut range.end);
            }
            _ => {}
        }
    }
}

pub(crate) struct Editor {
    text: String,
    /// The prop text a parsed field last adopted.
    synced: Option<SharedString>,
    /// A parsed field's value went to the app, which has not given one since.
    committed: bool,
    answers: Answers,
    /// The app's own text, waiting for composition to end.
    write: Option<Write>,
    /// The sink's count of answers when the app was last sent something, until the field is built
    /// with the answer to it.
    asked: Option<u64>,
    this: std::rc::Weak<std::cell::RefCell<Editor>>,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    scroll: Point<Pixels>,
    /// The caret moved or the text changed: scroll it into view on the next layout.
    reveal: bool,
    selecting: bool,
    /// A single-line field's shaped text.
    line: Option<Box<ShapedLine>>,
    /// A text area's paragraphs, styled and shaped one by one.
    doc: Doc,
    /// The theme colours styled runs name, and the column a text area keeps to.
    palette: Option<Palette>,
    max_measure: Option<Pixels>,
    /// The app styles the area, and may take the formatting keys.
    styled: bool,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The text composition replaced, and where: what undoing the composed text puts back.
    composing: Option<(usize, String)>,
    /// Where the text was last painted: the element's bounds and the text origin.
    painted: Option<(Bounds<Pixels>, Point<Pixels>)>,
    line_height: Pixels,
    multiline: bool,
    secure: bool,
    /// What a secure field shows for each character, and whether its peek button is held.
    mask: char,
    peek: bool,
    editable: bool,
    /// Combo box suggestions and whether typed text completes from them.
    options: Vec<SharedString>,
    completes: bool,
    open: bool,
    highlight: Option<usize>,
    commit: Commit,
    /// Edited since the last commit (parsed fields only).
    dirty: bool,
    sink: Option<Sink>,
    /// Return submits; Shift- or Alt-Return breaks the line.
    submit_on_return: bool,
    /// Pasted images go to the app as `ImagesPasted` instead of as text.
    accepts_media: bool,
    /// Pasted files go to the app as `FilesPasted`.
    takes_files: bool,
    /// The paste key that is held down has given the app what it attaches, and does so once.
    attached: bool,
    /// A submit waits for the composed text to be committed or given up.
    submitting: bool,
    /// Files were let go over it that the platform has not named yet.
    files_held: bool,
    /// Height of the laid-out text, for an area that grows with it.
    content: Pixels,
    /// The emoji picker request last seen, and nd's own picker while it is open.
    emoji: Option<u64>,
    picker: Option<super::emoji::Picker>,
    /// The button that asked for the open picker, in window coordinates: nd's picker hangs from
    /// it, and the platform's reads it as the caret until text next goes in.
    picker_from: Option<Bounds<Pixels>>,
    /// A single-line field's edit session: open from taking focus (or the next edit) until
    /// Return, Escape or focus leaving it ends it, so each ends once.
    editing: bool,
    /// The field had focus at the last build.
    had_focus: bool,
    /// Characters selected each time the field takes focus.
    select_on_focus: Option<Range<usize>>,
    /// Pastes whose text is still to come, and what was done behind them.
    held: Held<Later>,
    /// Held input is having its turn, so what the app writes now answers it.
    replaying: bool,
}

impl Editor {
    pub fn new(multiline: bool, commit: Commit) -> Self {
        Self {
            text: String::new(),
            synced: None,
            committed: false,
            answers: Answers::default(),
            write: None,
            asked: None,
            this: std::rc::Weak::new(),
            selected: 0..0,
            reversed: false,
            marked: None,
            scroll: Point::default(),
            reveal: false,
            selecting: false,
            line: None,
            doc: Doc::new(),
            palette: None,
            max_measure: None,
            styled: false,
            undo: Vec::new(),
            redo: Vec::new(),
            composing: None,
            painted: None,
            line_height: px(20.),
            multiline,
            secure: false,
            mask: '\u{2022}',
            peek: false,
            editable: true,
            options: Vec::new(),
            completes: false,
            open: false,
            highlight: None,
            commit,
            dirty: false,
            sink: None,
            submit_on_return: false,
            accepts_media: false,
            takes_files: false,
            attached: false,
            submitting: false,
            files_held: false,
            content: px(0.),
            emoji: None,
            picker: None,
            picker_from: None,
            editing: false,
            had_focus: false,
            select_on_focus: None,
            held: Held::default(),
            replaying: false,
        }
    }

    /// Takes the app's text: `prop` as this build has it.
    pub fn sync(&mut self, prop: &SharedString, cx: &mut App) {
        let heard = self.sink.as_ref().is_none_or(|sink| self.asked != Some(sink.answers()));
        if heard {
            self.asked = None;
        }
        if matches!(self.commit, Commit::Parse(_)) {
            return self.sync_value(prop);
        }
        let waits = self.held.waits() && !self.replaying;
        match self.answers.answer(prop, heard) {
            Answer::Nothing => {}
            Answer::Current => self.write = None,
            Answer::Write(write) => {
                // Another text than the user submitted.
                if waits || self.marked.is_some() {
                    self.drop_submits();
                }
                self.write = Some(write);
            }
        }
        if self.marked.is_some() || waits && self.held_mark().is_some() {
            self.write = self.write.take().map(Write::waits);
        } else if let Some(write) = self.write.take() {
            if waits {
                self.hold_write(write.text);
            } else if self.put(&write) {
                self.report(self.text.clone().into(), None, cx);
            }
        }
    }

    fn sync_value(&mut self, prop: &SharedString) {
        let waits = self.held.waits() && !self.replaying;
        if self.synced.as_ref() == Some(prop) || self.marked.is_some() || waits && self.held_mark().is_some() {
            return;
        }
        self.synced = Some(prop.clone());
        // The answer to the value before the one the user is typing now.
        if std::mem::take(&mut self.committed) && self.dirty {
            return;
        }
        if waits && (self.text != prop.as_ref() || self.held.iter().any(|l| matches!(l, Later::Write(_)))) {
            return self.hold_write(prop.clone());
        }
        self.adopt(prop);
    }

    fn hold_write(&mut self, text: SharedString) {
        match self.held.iter_mut().last() {
            Some(Later::Write(last)) => *last = text,
            _ => self.held.hold(Later::Write(text)),
        }
    }

    /// Puts the app's text in. Whether something the user typed stays in it, which the app has to hear.
    fn put(&mut self, write: &Write) -> bool {
        let text = write.over(&self.text);
        let caret = nd_ui::styled_text::changed_range(&self.text, &text);
        let end = self.selected.end;
        self.adopt(&text);
        let kept = text != write.text;
        if kept && end >= caret.0.end {
            self.move_to(end - caret.0.len() + caret.1);
        }
        kept
    }

    /// Lets go of every submit that waits: the text it was for, or what goes with that, is not there.
    fn drop_submits(&mut self) {
        self.submitting = false;
        let mut held = std::mem::take(&mut self.held);
        held.retain(|later| !matches!(later, Later::Submit) && !matches!(later, Later::Key(ks) if self.submits(ks)));
        self.held = held;
    }

    fn adopt(&mut self, prop: &SharedString) {
        self.dirty = false;
        if self.text != prop.as_ref() {
            let (old, new_len) = nd_ui::styled_text::changed_range(&self.text, prop);
            self.held.iter_mut().for_each(|later| later.shift(&old, new_len));
            self.text = prop.to_string();
            self.doc.edit(&self.text, old, new_len);
            self.undo.clear();
            self.redo.clear();
            let clamp = |o: usize| self.floor(o.min(self.text.len()));
            self.selected = clamp(self.selected.start)..clamp(self.selected.end);
        }
    }

    /// Replaces `range` with `new` in the text and the paragraphs, nothing more.
    fn splice(&mut self, range: Range<usize>, new: &str) {
        self.held.iter_mut().for_each(|later| later.shift(&range, new.len()));
        self.text.replace_range(range.clone(), new);
        if self.multiline {
            self.doc.edit(&self.text, range, new.len());
        }
    }

    /// Remembers an edit for undo, folding it into the last step when it is more typing right
    /// after it.
    fn record(&mut self, at: usize, removed: String, inserted: &str, selection: Range<usize>) {
        self.redo.clear();
        let now = nd_core::time::Instant::now();
        if let Some(last) = self.undo.last_mut()
            && removed.is_empty()
            && last.removed.is_empty()
            && !inserted.contains('\n')
            && last.open
            && last.at + last.inserted.len() == at
            && now.duration_since(last.when) < UNDO_MERGE
        {
            last.inserted.push_str(inserted);
            last.when = now;
            return;
        }
        let open = removed.is_empty() && !inserted.contains('\n');
        self.undo.push(Step { at, removed, inserted: inserted.to_owned(), selection, when: now, open });
    }

    /// Undoes (`back`) or redoes the last step, and reports the text. False with nothing to
    /// undo or redo, so the key goes on to the app.
    fn step(&mut self, back: bool, cx: &mut App) -> bool {
        if !self.editable || self.marked.is_some() {
            return false;
        }
        let Some(step) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return false };
        let (gone, put) = if back { (&step.inserted, &step.removed) } else { (&step.removed, &step.inserted) };
        self.splice(step.at..step.at + gone.len(), put);
        if back {
            self.selected = step.selection.clone();
            self.reversed = false;
            self.reveal = true;
        } else {
            self.move_to(step.at + put.len());
        }
        self.marked = None;
        let when = nd_core::time::Instant::now();
        if back { &mut self.redo } else { &mut self.undo }.push(Step { when, open: false, ..step });
        self.edited(cx);
        true
    }

    /// The styler's edit for `key` in the caret's paragraph, if it makes one.
    fn styled_edit(&mut self, key: EditKey, cx: &mut App) -> bool {
        if !self.editable || !self.multiline || self.marked.is_some() {
            return false;
        }
        let Some((start, paragraph, state)) = self.doc.paragraph_at(&self.text, self.selected.start) else {
            return false;
        };
        if self.selected.end > start + paragraph.len() {
            return false;
        }
        let selection = self.selected.start - start..self.selected.end - start;
        let Some(TextEdit { range, text, selection }) = self.doc.styler().edit(key, paragraph, selection, state) else {
            return false;
        };
        let range = range.start + start..range.end + start;
        if !range.is_empty() || !text.is_empty() {
            let removed = self.text[range.clone()].to_owned();
            let before = self.selected.clone();
            self.splice(range.clone(), &text);
            // Its own undo step, even straight after typing.
            let when = nd_core::time::Instant::now();
            self.undo.push(Step { at: range.start, removed, inserted: text, selection: before, when, open: false });
            self.redo.clear();
            self.edited(cx);
        }
        let end = self.text.len();
        self.selected = (selection.start + start).min(end)..(selection.end + start).min(end);
        self.reversed = false;
        self.reveal = true;
        true
    }

    /// A click on the task box over `run`: the styler ticks or clears it, and the selection
    /// stays where it was.
    fn toggle_task(&mut self, run: Range<usize>, cx: &mut App) -> bool {
        let before = self.selected.clone();
        self.selected = run;
        let toggled = self.styled_edit(EditKey::Toggle, cx);
        let end = self.text.len();
        self.selected = before.start.min(end)..before.end.min(end);
        self.reveal = false;
        toggled
    }

    /// The task box under `at`, in window coordinates: its run in the text.
    fn task_at(&self, at: Point<Pixels>) -> Option<Range<usize>> {
        let (_, origin) = self.painted?;
        self.multiline.then(|| self.doc.task_at(at - origin)).flatten()
    }

    fn floor(&self, mut offset: usize) -> usize {
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    fn move_to(&mut self, offset: usize) {
        self.selected = offset..offset;
        self.reversed = false;
        self.reveal = true;
    }

    fn select_to(&mut self, offset: usize) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        self.reveal = true;
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.text.grapheme_indices(true).rev().find_map(|(i, _)| (i < offset).then_some(i)).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text.grapheme_indices(true).find_map(|(i, _)| (i > offset).then_some(i)).unwrap_or(self.text.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        self.text
            .split_word_bound_indices()
            .rev()
            .find(|(i, w)| *i < offset && !w.trim().is_empty())
            .map_or(0, |(i, _)| i)
    }

    fn next_word(&self, offset: usize) -> usize {
        self.text
            .split_word_bound_indices()
            .find(|(i, w)| i + w.len() > offset && !w.trim().is_empty())
            .map_or(self.text.len(), |(i, w)| (i + w.len()).max(offset))
    }

    fn line_start(&self, offset: usize) -> usize {
        if !self.multiline {
            return 0;
        }
        self.text[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        if !self.multiline {
            return self.text.len();
        }
        self.text[offset..].find('\n').map_or(self.text.len(), |i| offset + i)
    }

    /// Where the caret was last painted, in window coordinates.
    fn caret(&self) -> Option<Point<Pixels>> {
        let (_, origin) = self.painted?;
        Some(origin + self.position(self.cursor()))
    }

    /// Replaces `range` with `new`, leaving the caret after it, and reports the edit.
    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut App) {
        if !self.editable {
            return;
        }
        let new = if self.multiline { new.to_owned() } else { new.replace(['\n', '\r'], " ") };
        let selection = self.selected.clone();
        let mut removed = self.text[range.clone()].to_owned();
        // Composition ends: what it replaced is what undo puts back.
        if let Some((at, original)) = self.composing.take()
            && at == range.start
        {
            removed = original;
        }
        let changed = removed != new;
        self.splice(range.clone(), &new);
        let caret = range.start + new.len();
        self.move_to(caret);
        self.marked = None;
        if self.completes && caret == self.text.len() && !new.is_empty() {
            self.complete();
        }
        if changed {
            self.record(range.start, removed, &new, selection);
            self.edited(cx);
        }
    }

    /// Takes the first suggestion the typed text starts (ignoring case), selecting what it added.
    fn complete(&mut self) {
        let typed = self.text.to_lowercase();
        let Some(option) =
            self.options.iter().find(|o| o.to_lowercase().starts_with(&typed) && o.len() > self.text.len())
        else {
            return;
        };
        let typed_chars = self.text.chars().count();
        let start = option.char_indices().nth(typed_chars).map_or(option.len(), |(i, _)| i);
        self.text = option.to_string();
        self.selected = start..self.text.len();
        self.reversed = false;
    }

    fn edited(&mut self, cx: &mut App) {
        self.editing = true;
        if matches!(self.commit, Commit::Parse(_)) {
            self.dirty = true;
            return;
        }
        if self.marked.is_none()
            && let Some(write) = self.write.take()
            && !self.put(&write)
        {
            return;
        }
        self.report(self.text.clone().into(), None, cx);
    }

    /// The app was sent something it can change the text for.
    fn ask(&mut self) {
        self.asked = self.sink.as_ref().map(Sink::answers);
    }

    fn submit(&mut self, cx: &mut App) {
        match &self.commit {
            Commit::Text => {
                if let Some(sink) = &self.sink {
                    sink.send(TextSubmitted { text: self.text.clone().into() }, cx);
                }
                self.ask();
                self.end_editing(cx);
            }
            Commit::Parse(_) => self.commit(cx),
        }
    }

    fn end_editing(&mut self, cx: &mut App) {
        if !self.multiline
            && std::mem::take(&mut self.editing)
            && let Some(sink) = &self.sink
        {
            sink.send(TextEditingEnded { text: self.text.clone().into() }, cx);
        }
    }

    /// Focus came or went since the last build: taking it opens an edit session and selects
    /// `select_on_focus`, losing it ends the session.
    fn focus_moved(&mut self, focused: bool, cx: &mut App) {
        if focused != std::mem::replace(&mut self.had_focus, focused) {
            self.act(Later::Focus(focused), cx);
        }
    }

    fn focus_changed(&mut self, focused: bool, cx: &mut App) {
        if !focused {
            self.end_editing(cx);
            return;
        }
        self.editing = true;
        if let Some(r) = self.select_on_focus.clone() {
            let at = |n: usize| self.text.char_indices().nth(n).map_or(self.text.len(), |(i, _)| i);
            self.selected = at(r.start)..at(r.end.max(r.start));
            self.reversed = false;
            self.reveal = true;
        }
    }

    /// A parsed field's edit, as its value's event; text that does not parse goes back to the
    /// prop's.
    pub fn commit(&mut self, cx: &mut App) {
        let Commit::Parse(parse) = &self.commit else { return };
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        match (parse(&self.text), &self.sink) {
            (Some(event), Some(sink)) => {
                sink.send_boxed(event, cx);
                self.committed = true;
            }
            _ => {
                if let Some(prop) = self.synced.clone() {
                    self.text = prop.to_string();
                    let end = self.text.len();
                    self.move_to(end);
                }
            }
        }
    }

    /// The mask a secure field draws, unless its peek button shows the text.
    fn masked(&self) -> Option<char> {
        (self.secure && !self.peek).then_some(self.mask)
    }

    fn display(&self) -> String {
        match self.masked() {
            Some(mask) => mask.to_string().repeat(self.text.chars().count()),
            None => self.text.clone(),
        }
    }

    fn text_to_display(&self, offset: usize) -> usize {
        match self.masked() {
            Some(mask) => self.text[..offset].chars().count() * mask.len_utf8(),
            None => offset,
        }
    }

    fn display_to_text(&self, offset: usize) -> usize {
        let Some(mask) = self.masked() else {
            return self.floor(offset.min(self.text.len()));
        };
        let n = offset / mask.len_utf8();
        self.text.char_indices().nth(n).map_or(self.text.len(), |(i, _)| i)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())].encode_utf16().count()
    }

    fn utf16_to_offset(&self, offset: usize) -> usize {
        let mut units = 0;
        for (i, ch) in self.text.char_indices() {
            if units >= offset {
                return i;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    fn utf16_to_range(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_to_offset(r.start)..self.utf16_to_offset(r.end)
    }

    fn range_to_utf16_units(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    /// Where `offset` sits relative to the text origin, top of its line.
    fn position(&self, offset: usize) -> Point<Pixels> {
        self.caret_box(offset).0
    }

    /// Where `offset` sits relative to the text origin (top of its line), and the height of
    /// the caret there.
    fn caret_box(&self, offset: usize) -> (Point<Pixels>, Pixels) {
        if self.multiline {
            return self.doc.caret(offset).map_or((Point::default(), self.line_height), |(p, lh, _)| (p, lh));
        }
        let d = self.text_to_display(offset);
        (point(self.line.as_ref().map_or(px(0.), |l| l.x_for_index(d)), px(0.)), self.line_height)
    }

    /// The text offset nearest `at`, in window coordinates.
    fn offset_at(&self, at: Point<Pixels>) -> usize {
        let Some((_, origin)) = self.painted else { return 0 };
        let local = at - origin;
        if self.multiline {
            return self.floor(self.doc.offset_at(local).min(self.text.len()));
        }
        let d = self.line.as_ref().map_or(0, |l| l.closest_index_for_x(local.x));
        self.display_to_text(d)
    }

    /// One line up (`-1`) or down (`1`) from the caret, keeping its x.
    fn vertical(&self, direction: i32) -> usize {
        match self.doc.vertical(self.cursor(), direction) {
            Some(offset) => self.floor(offset.min(self.text.len())),
            None if direction < 0 => 0,
            None => self.text.len(),
        }
    }

    /// Whether `ks` submits the field instead of breaking the line.
    fn submits(&self, ks: &Keystroke) -> bool {
        let m = ks.modifiers;
        let shortcut = if cfg!(target_os = "macos") { m.platform } else { m.control };
        ks.key == "enter" && (!self.multiline || shortcut || self.submit_on_return && !m.shift && !m.alt)
    }

    /// A key no binding took. Returns whether the field used it.
    fn key(&mut self, ks: &Keystroke, cx: &mut App) -> bool {
        if self.marked.is_some() {
            return false;
        }
        let m = ks.modifiers;
        let shortcut = if cfg!(target_os = "macos") { m.platform } else { m.control };
        let word = if cfg!(target_os = "macos") { m.alt } else { m.control };
        let cursor = self.cursor();
        let go = |this: &mut Self, to: usize| if m.shift { this.select_to(to) } else { this.move_to(to) };
        match ks.key.as_str() {
            "left" => {
                let to = if m.platform {
                    self.line_start(cursor)
                } else if word {
                    self.previous_word(cursor)
                } else if !m.shift && !self.selected.is_empty() {
                    self.selected.start
                } else {
                    self.previous_boundary(cursor)
                };
                go(self, to);
            }
            "right" => {
                let to = if m.platform {
                    self.line_end(cursor)
                } else if word {
                    self.next_word(cursor)
                } else if !m.shift && !self.selected.is_empty() {
                    self.selected.end
                } else {
                    self.next_boundary(cursor)
                };
                go(self, to);
            }
            "home" => go(self, if shortcut { 0 } else { self.line_start(cursor) }),
            "end" => go(self, if shortcut { self.text.len() } else { self.line_end(cursor) }),
            "up" if self.multiline => {
                let to = if m.platform { 0 } else { self.vertical(-1) };
                go(self, to);
            }
            "down" if self.multiline => {
                let to = if m.platform { self.text.len() } else { self.vertical(1) };
                go(self, to);
            }
            "backspace" => {
                let mut range = self.selected.clone();
                if range.is_empty() {
                    range.start = if word { self.previous_word(cursor) } else { self.previous_boundary(cursor) };
                }
                self.replace(range, "", cx);
            }
            "delete" => {
                let mut range = self.selected.clone();
                if range.is_empty() {
                    range.end = if word { self.next_word(cursor) } else { self.next_boundary(cursor) };
                }
                self.replace(range, "", cx);
            }
            "enter" if self.submits(ks) => self.submit(cx),
            "enter" if !m.shift && !m.alt && self.styled_edit(EditKey::Return, cx) => {}
            "enter" => self.replace(self.selected.clone(), "\n", cx),
            // nd lets Tab through only to a styled area, which keeps it as a text view does.
            "tab" if !shortcut && !m.alt => {
                let key = if m.shift { EditKey::Backtab } else { EditKey::Tab };
                if self.styled_edit(key, cx) {
                    return true;
                }
                if m.shift || !self.multiline {
                    return false;
                }
                self.replace(self.selected.clone(), "\t", cx);
            }
            "b" | "i" if shortcut && !m.shift && !m.alt => {
                let key = if ks.key == "b" { EditKey::Bold } else { EditKey::Italic };
                return self.styled_edit(key, cx);
            }
            "z" if shortcut && !m.alt => return self.step(!m.shift, cx),
            "y" if shortcut && !m.alt && !cfg!(target_os = "macos") => return self.step(false, cx),
            // The app abandons its inline edit; Escape still goes on to close a sheet or popover.
            "escape" if !self.multiline && self.editing => {
                self.editing = false;
                if let Some(sink) = &self.sink {
                    sink.send(TextCancelled, cx);
                }
                return false;
            }
            "a" if shortcut => {
                self.selected = 0..self.text.len();
                self.reversed = false;
            }
            "c" | "x" if shortcut => {
                if !self.secure && !self.selected.is_empty() {
                    if !copy(self.text[self.selected.clone()].to_owned(), cx) {
                        // What was typed behind it counts on a clipboard and a field that are not there.
                        self.held.retain(|later| matches!(later, Later::Focus(_) | Later::Write(_) | Later::Unmark));
                    } else if ks.key == "x" {
                        self.replace(self.selected.clone(), "", cx);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Whether `ks` pastes, which `on_key` handles: the clipboard is read asynchronously.
    fn pastes(&self, ks: &Keystroke) -> bool {
        let shortcut = if cfg!(target_os = "macos") { ks.modifiers.platform } else { ks.modifiers.control };
        self.marked.is_none() && self.held_mark().is_none() && shortcut && ks.key == "v"
    }

    /// Whether the field uses `ks`, for a key that is held and cannot be tried.
    fn uses(&self, ks: &Keystroke) -> bool {
        if self.held_mark().is_some() {
            return false;
        }
        let m = ks.modifiers;
        let shortcut = if cfg!(target_os = "macos") { m.platform } else { m.control };
        match ks.key.as_str() {
            "left" | "right" | "home" | "end" | "backspace" | "delete" | "enter" => true,
            "up" | "down" => self.multiline,
            "tab" => self.multiline && !shortcut && !m.alt,
            "b" | "i" => self.multiline && self.styled && shortcut && !m.shift && !m.alt,
            "z" => shortcut && !m.alt,
            "y" => shortcut && !m.alt && !cfg!(target_os = "macos"),
            "a" | "c" | "x" => shortcut,
            _ => false,
        }
    }

    /// The composed text that is held, where the input method takes it to be: at the caret.
    fn held_mark(&self) -> Option<Range<usize>> {
        let text = self.held.iter().rev().find_map(|later| match later {
            Later::Mark { text, .. } => Some(text.as_str()),
            Later::Insert { .. } | Later::Unmark => Some(""),
            _ => None,
        })?;
        let start = self.offset_to_utf16(self.selected.start);
        (!text.is_empty()).then(|| start..start + text.encode_utf16().count())
    }

    /// The bytes an input method names. The composed text goes by `None`, which finds it wherever
    /// it is by the time the input has its turn.
    fn named(&self, range: Option<Range<usize>>) -> Option<Range<usize>> {
        range.filter(|r| self.held_mark().as_ref() != Some(r)).map(|r| self.utf16_to_range(&r))
    }

    /// Does `later` now, or behind what the field waits for.
    fn act(&mut self, later: Later, cx: &mut App) {
        if self.waits(cx) {
            return self.hold(later);
        }
        self.apply(later, cx);
        if self.composed() {
            self.act(Later::Submit, cx);
        }
    }

    /// Whether input has to be held: behind a paste, or until the app's answer to the input before it is
    /// in the text.
    fn waits(&mut self, cx: &mut App) -> bool {
        if self.asked.is_some() && !self.held.waits() && self.this.strong_count() > 0 {
            let place = self.held.expect(Later::Paste { at: None, files: false, item: Ok(None) });
            // The app's text goes in front of what is held.
            self.replaying = true;
            follow(self.this.clone(), place, Box::pin(std::future::ready(Ok(None))), cx);
        }
        self.held.waits()
    }

    fn hold(&mut self, later: Later) {
        // A drag sends one for every move of the pointer, and only where it got to counts.
        if let Later::Drag(to) = later
            && let Some(Later::Drag(last)) = self.held.iter_mut().last()
        {
            *last = to;
            return;
        }
        self.held.hold(later);
    }

    /// The clipboard's owner has answered, or not in time.
    fn arrived(&mut self, read: u64, item: Pasted) {
        self.held.arrived(read, |later| {
            if let Later::Paste { item: slot, .. } = later {
                *slot = item;
            }
        });
    }

    /// Does the next thing that is held and waits for no read.
    fn replay(&mut self, cx: &mut App) -> Replayed {
        let next = self.held.next();
        self.replaying = next.is_some();
        match next {
            None => Replayed::Nothing,
            Some(Later::Read { at, primary, files }) => {
                let place = self.held.expect_next(Later::Paste { at, files, item: Ok(None) });
                self.replaying = false;
                Replayed::Read { place, primary, files }
            }
            Some(later) => {
                self.apply(later, cx);
                if self.composed() {
                    self.held.hold_next(Later::Submit);
                }
                Replayed::Input
            }
        }
    }

    /// Whether the composition a submit waited for has ended.
    fn composed(&mut self) -> bool {
        self.marked.is_none() && std::mem::take(&mut self.submitting)
    }

    fn apply(&mut self, later: Later, cx: &mut App) {
        // The app can have written a shorter text since.
        let within = |this: &Self, at: usize| this.floor(at.min(this.text.len()));
        let span = |this: &Self, r: Range<usize>| within(this, r.start)..within(this, r.end);
        match later {
            Later::Paste { item: Ok(None), .. } | Later::Read { .. } => {}
            Later::Paste { at, files, item } => {
                if let Some(at) = at {
                    self.move_to(within(self, at));
                }
                self.paste(item, files, cx);
            }
            Later::Key(ks) => {
                self.key(&ks, cx);
            }
            Later::Insert { range, text } => {
                let range = range.map(|r| span(self, r)).or(self.marked.clone()).unwrap_or(self.selected.clone());
                self.replace(range, &text, cx);
            }
            Later::Mark { range, text, selected } => {
                let range = range.map(|r| span(self, r)).or(self.marked.clone()).unwrap_or(self.selected.clone());
                self.mark(range, &text, selected);
            }
            Later::Unmark => {
                if self.marked.take().is_some() {
                    self.edited(cx);
                }
            }
            Later::Press { at, clicks, extend } => {
                let at = within(self, at);
                if clicks >= 3 {
                    self.selected = self.line_start(at)..self.line_end(at);
                } else if clicks == 2 {
                    let (start, end) = (self.previous_word(self.next_boundary(at)), self.next_word(at));
                    self.selected = start..end.max(start);
                } else if extend {
                    self.select_to(at);
                } else {
                    self.move_to(at);
                }
            }
            Later::Drag(at) => self.select_to(within(self, at)),
            Later::Toggle(run) => {
                self.toggle_task(span(self, run), cx);
            }
            #[cfg(target_os = "linux")]
            Later::Offer => {
                if !self.secure && !self.selected.is_empty() {
                    let text = self.text[self.selected.clone()].to_owned();
                    cx.write_to_primary(ClipboardItem::new_string(text));
                }
            }
            Later::Focus(focused) => self.focus_changed(focused, cx),
            Later::Set { text, index } => self.set(text, index, cx),
            // Half of a character is no part of a message, and its other half would start the next.
            Later::Submit if self.marked.is_some() => self.submitting = true,
            Later::Submit => self.submit(cx),
            Later::Write(text) => {
                let known = match self.commit {
                    Commit::Text => self.answers.app() == Some(&text),
                    Commit::Parse(_) => self.synced.as_ref() == Some(&text),
                };
                self.adopt(&text);
                self.answers.written(text.clone());
                // The app has since taken what the field reported of the input in front of this.
                if !known {
                    match self.commit {
                        Commit::Text => self.report(text, None, cx),
                        Commit::Parse(_) => {
                            self.dirty = true;
                            self.commit(cx);
                        }
                    }
                }
            }
        }
    }

    fn report(&mut self, text: SharedString, index: Option<usize>, cx: &mut App) {
        self.answers.reported(text.clone());
        let Some(sink) = &self.sink else { return };
        sink.send(TextChanged { text }, cx);
        if let Some(index) = index {
            sink.send(SelectChanged { index }, cx);
        }
        self.ask();
    }

    /// A control beside the text replaces it.
    fn set(&mut self, text: SharedString, index: Option<usize>, cx: &mut App) {
        // Steps from before would not fit the new text.
        self.undo.clear();
        self.redo.clear();
        self.marked = None;
        self.composing = None;
        self.splice(0..self.text.len(), &text);
        self.move_to(text.len());
        self.report(text, index, cx);
    }

    /// Composes `text` over `range`. Composition is provisional: the app hears the text once it is
    /// committed.
    fn mark(&mut self, range: Range<usize>, text: &str, selected: Option<Range<usize>>) {
        if !self.editable {
            return;
        }
        if self.marked.is_none() {
            let original = self.text[range.clone()].to_owned();
            self.composing = Some((range.start, original));
        }
        self.splice(range.clone(), text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        let caret = match selected {
            Some(s) => {
                let s = (s.start + range.start)..(s.end + range.start);
                let start = self.utf16_to_offset(self.offset_to_utf16(range.start) + s.start - range.start);
                let end = self.utf16_to_offset(self.offset_to_utf16(range.start) + s.end - range.start);
                start..end
            }
            None => range.start + text.len()..range.start + text.len(),
        };
        self.selected = caret;
        self.reversed = false;
        self.reveal = true;
    }

    /// Hands pasted files to the app. A submit behind them goes only when they have got there.
    fn paste_files(&mut self, files: Result<Vec<std::path::PathBuf>, FilesUnread>, cx: &mut App) {
        let takes = self.takes_files && self.editable;
        if files.is_err() || !takes {
            self.drop_submits();
        }
        if takes && let Some(sink) = &self.sink {
            self.attached = true;
            sink.send(FilesPasted { files }, cx);
        }
    }

    /// `files` is whether the field took files when the user pasted.
    fn paste(&mut self, item: Pasted, files: bool, cx: &mut App) {
        let item = match item {
            Ok(item) => item,
            Err(unread) => return self.paste_files(Err(unread), cx),
        };
        let paths = item.as_ref().filter(|_| files).and_then(|item| {
            item.entries.iter().find_map(|entry| match entry {
                gpui::ClipboardEntry::ExternalPaths(files) => Some(files.paths().to_vec()),
                _ => None,
            })
        });
        if let Some(paths) = paths {
            return self.paste_files(if paths.is_empty() { Err(FilesUnread) } else { Ok(paths) }, cx);
        }
        let images: Vec<PastedImage> = match &item {
            Some(item) if self.accepts_media => item
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    gpui::ClipboardEntry::Image(image) => {
                        Some(PastedImage { bytes: image.bytes.clone().into(), mime: image.format.mime_type().into() })
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        if !images.is_empty() {
            self.attached = files;
            if let Some(sink) = &self.sink {
                sink.send(ImagesPasted { images }, cx);
            }
        } else if let Some(text) = item.as_ref().and_then(nd_gpui::clipboard_text) {
            self.replace(self.selected.clone(), &text, cx);
        }
    }
}

/// The editor as GPUI's platform input handler: text, IME composition, candidate placement.
struct Input(Rc<std::cell::RefCell<Editor>>);

impl gpui::InputHandler for Input {
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut App) -> Option<UTF16Selection> {
        let e = self.0.borrow();
        Some(UTF16Selection { range: e.range_to_utf16_units(&e.selected), reversed: e.reversed })
    }

    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        let e = self.0.borrow();
        e.held_mark().or_else(|| e.marked.as_ref().map(|r| e.range_to_utf16_units(r)))
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        let e = self.0.borrow();
        if e.secure {
            return None;
        }
        let range = e.utf16_to_range(&range);
        adjusted.replace(e.range_to_utf16_units(&range));
        Some(e.text[range].to_owned())
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut App) {
        let mut e = self.0.borrow_mut();
        e.picker_from = None;
        let range = e.named(range);
        e.act(Later::Insert { range, text: text.to_owned() }, cx);
        drop(e);
        window.refresh();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut e = self.0.borrow_mut();
        let range = e.named(range);
        e.act(Later::Mark { range, text: text.to_owned(), selected }, cx);
        drop(e);
        window.refresh();
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        let mut e = self.0.borrow_mut();
        e.act(Later::Unmark, cx);
        drop(e);
        window.refresh();
    }

    fn bounds_for_range(&mut self, range: Range<usize>, _: &mut Window, _: &mut App) -> Option<Bounds<Pixels>> {
        let e = self.0.borrow();
        if e.picker.is_none()
            && let Some(from) = e.picker_from
        {
            return Some(from);
        }
        let (_, origin) = e.painted?;
        let range = e.utf16_to_range(&range);
        let ((a, height), b) = (e.caret_box(range.start), e.position(range.end));
        Some(Bounds::from_corners(origin + a, origin + point(b.x.max(a.x), a.y + height)))
    }

    fn character_index_for_point(&mut self, at: Point<Pixels>, _: &mut Window, _: &mut App) -> Option<usize> {
        let e = self.0.borrow();
        Some(e.offset_to_utf16(e.offset_at(at)))
    }

    fn accepts_text_input(&mut self, _: &mut Window, _: &mut App) -> bool {
        self.0.borrow().editable
    }
}

/// Lays out and paints the editor's text, selection and caret, and registers the input handler
/// while the field has focus.
pub(crate) struct EditorElement {
    editor: Rc<std::cell::RefCell<Editor>>,
    focus: FocusHandle,
    look: FormLook,
    placeholder: Option<SharedString>,
    enabled: bool,
}

pub(crate) struct Prepainted {
    origin: Point<Pixels>,
    placeholder: Option<ShapedLine>,
    selection: Vec<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
    /// A text area's visible band, relative to the text origin.
    view: Range<Pixels>,
}

impl IntoElement for EditorElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        if self.editor.borrow().multiline {
            style.size.width = relative(1.).into();
            style.flex_grow = 1.;
            style.min_size.height = self.look.line_height.into();
        } else {
            style.flex_grow = 1.;
            style.flex_basis = px(0.).into();
            style.min_size.width = px(0.).into();
            style.size.height = self.look.line_height.into();
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Prepainted {
        let look = self.look;
        let mut e = self.editor.borrow_mut();
        e.line_height = look.line_height;
        let style = window.text_style();
        let font = style.font();
        let color = if self.enabled { look.text } else { look.secondary_text };
        let run = |len: usize, underline: bool| TextRun {
            len,
            font: font.clone(),
            color,
            background_color: None,
            underline: underline.then_some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
            strikethrough: None,
        };
        let text_system = window.text_system().clone();
        let placeholder = match (&self.placeholder, e.text.is_empty()) {
            (Some(p), true) => {
                let run = TextRun { color: look.secondary_text, ..run(p.len(), false) };
                Some(text_system.shape_line(p.clone(), look.text_size, &[run], None))
            }
            _ => None,
        };
        if e.multiline {
            return self.prepaint_area(&mut e, bounds, font.clone(), color, placeholder, window);
        }
        let display = e.display();
        let runs: Vec<TextRun> = match e.marked.clone() {
            Some(m) => {
                let (a, b) = (e.text_to_display(m.start), e.text_to_display(m.end));
                [run(a, false), run(b - a, true), run(display.len() - b, false)]
                    .into_iter()
                    .filter(|r| r.len > 0)
                    .collect()
            }
            None => vec![run(display.len(), false)],
        };
        let runs = match look.selection_text {
            Some(fg) if !e.selected.is_empty() => {
                let (a, b) = (e.text_to_display(e.selected.start), e.text_to_display(e.selected.end));
                recolor(runs, a..b, fg)
            }
            _ => runs,
        };
        let line = text_system.shape_line(display.into(), look.text_size, &runs, None);
        let width = line.width;
        e.line = Some(Box::new(line));
        let caret = e.position(e.cursor());
        let room = (bounds.size.width - px(2.)).max(px(0.));
        if e.reveal {
            if caret.x - e.scroll.x > room {
                e.scroll.x = caret.x - room;
            }
            if caret.x < e.scroll.x {
                e.scroll.x = caret.x;
            }
        }
        e.scroll.x = e.scroll.x.min((width - room).max(px(0.))).max(px(0.));
        e.scroll.y = px(0.);
        e.reveal = false;
        let origin = bounds.origin - e.scroll;
        e.painted = Some((bounds, origin));
        let line_height = look.line_height;
        let mut selection = Vec::new();
        if !e.selected.is_empty() {
            let (a, b) = (e.position(e.selected.start), e.position(e.selected.end));
            selection.push(Bounds::from_corners(origin + a, origin + point(b.x, b.y + line_height)));
        }
        let caret = (self.enabled && e.selected.is_empty() && self.focus.is_focused(window))
            .then(|| Bounds::new(origin + caret, size(px(1.5), line_height)));
        Prepainted { origin, placeholder, selection, caret, view: px(0.)..bounds.size.height }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.enabled {
            window.handle_input(&self.focus, Input(self.editor.clone()), cx);
        }
        let look = self.look;
        let mask = gpui::ContentMask { bounds };
        window.with_content_mask(Some(mask), |window| {
            let e = self.editor.borrow();
            let origin = prepainted.origin;
            if e.multiline {
                e.doc.paint_backgrounds(origin, prepainted.view.clone(), window, cx);
            }
            for s in prepainted.selection.drain(..) {
                window.paint_quad(fill(s, look.selection));
            }
            if let Some(p) = prepainted.placeholder.take() {
                let at = match e.doc.caret(0).filter(|_| e.multiline) {
                    Some((p, _, _)) => origin + p,
                    None => origin,
                };
                let _ = p.paint(at, look.line_height, gpui::TextAlign::Left, None, window, cx);
            }
            if e.multiline {
                e.doc.paint_text(origin, prepainted.view.clone(), window, cx);
            } else if let Some(line) = &e.line {
                let _ = line.paint(origin, look.line_height, gpui::TextAlign::Left, None, window, cx);
            }
            if let Some(caret) = prepainted.caret {
                window.paint_quad(fill(caret, look.text));
            }
        });
    }
}

impl EditorElement {
    /// A text area: its paragraphs laid out in the column, the caret kept in view, and the
    /// selection and caret in the caret paragraph's line height.
    fn prepaint_area(
        &self,
        e: &mut Editor,
        bounds: Bounds<Pixels>,
        font: gpui::Font,
        color: gpui::Hsla,
        placeholder: Option<ShapedLine>,
        window: &mut Window,
    ) -> Prepainted {
        let look = self.look;
        let width = bounds.size.width;
        let column = match e.max_measure {
            Some(measure) if measure < width => ((width - measure) / 2., measure),
            _ => (px(0.), width),
        };
        let palette = e.palette.clone();
        let Some(palette) = palette else {
            return Prepainted {
                origin: bounds.origin,
                placeholder,
                selection: Vec::new(),
                caret: None,
                view: px(0.)..px(0.),
            };
        };
        let recolor = look.selection_text.filter(|_| !e.selected.is_empty()).map(|fg| (e.selected.clone(), fg));
        let frame = Frame {
            column,
            size: look.text_size,
            line_height: look.line_height,
            font,
            color,
            palette: &palette,
            viewport: bounds.size.height,
            caret: e.cursor(),
            marked: e.marked.clone(),
            recolor,
            reveal: self.focus.is_focused(window).then(|| e.selected.clone()),
        };
        let mut scroll = e.scroll.y;
        e.doc.layout(&e.text, &frame, &mut scroll, window);
        let (caret, caret_height) = e.caret_box(e.cursor());
        if e.reveal {
            let before = scroll;
            if caret.y + caret_height > scroll + bounds.size.height {
                scroll = caret.y + caret_height - bounds.size.height;
            }
            if caret.y < scroll {
                scroll = caret.y;
            }
            if scroll != before {
                // The paragraphs the caret brought into view are shaped before they paint.
                e.doc.layout(&e.text, &frame, &mut scroll, window);
            }
        }
        let content = e.doc.content;
        e.scroll.y = scroll.min((content - bounds.size.height).max(px(0.))).max(px(0.));
        e.scroll.x = px(0.);
        if (content - e.content).abs() > px(0.5) {
            // The area sizes itself from this on its next build.
            e.content = content;
            window.request_animation_frame();
        }
        e.reveal = false;
        let origin = bounds.origin - e.scroll;
        e.painted = Some((bounds, origin));
        let view = e.scroll.y..e.scroll.y + bounds.size.height;
        let right = column.0 + column.1;
        let selection = e
            .doc
            .selection(e.selected.clone(), right, view.clone())
            .into_iter()
            .map(|r| Bounds::new(r.origin + origin, r.size))
            .collect();
        let caret = (self.enabled && e.selected.is_empty() && self.focus.is_focused(window)).then(|| {
            let (at, line_height, font_size) =
                e.doc.caret(e.cursor()).unwrap_or((Point::default(), look.line_height, look.text_size));
            // A tall line (a heading, 1.6 leading) keeps the caret near the glyphs' height.
            let height = line_height.min(font_size * 1.3);
            Bounds::new(origin + at + point(px(0.), (line_height - height) / 2.), size(px(1.5), height))
        });
        Prepainted { origin, placeholder, selection, caret, view }
    }
}

/// What the builders below share: which editor, which prop text, how it behaves.
pub(crate) struct Field {
    pub multiline: bool,
    pub secure: bool,
    pub editable: bool,
    pub enabled: bool,
    pub text: SharedString,
    pub placeholder: Option<SharedString>,
    pub options: Vec<SharedString>,
    pub completes: bool,
    /// No fill, outline or focus ring (`TextArea::borderless`).
    pub borderless: bool,
}

fn editor(
    b: &Build,
    id: NodeId,
    f: &Field,
    commit: impl FnOnce() -> Commit,
    window: &mut Window,
    cx: &mut App,
) -> (Ctl, Rc<std::cell::RefCell<Editor>>) {
    let (ctl, editor) = b.ctl(id, f.enabled, window, cx, || Editor::new(f.multiline, commit()));
    prepare(&ctl, &editor, f, cx);
    if !b.ghost && b.backend.submits.borrow_mut().remove(&id) && f.enabled {
        editor.borrow_mut().act(Later::Submit, cx);
    }
    (ctl, editor)
}

/// Brings the editor up to date with this build's props. Leaving the field commits a parsed
/// value and closes suggestions.
pub(crate) fn prepare(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>, f: &Field, cx: &mut App) {
    let mut e = editor.borrow_mut();
    e.this = Rc::downgrade(editor);
    e.sink = Some(ctl.sink.clone());
    e.secure = f.secure;
    e.editable = f.editable && f.enabled;
    e.options = f.options.clone();
    e.completes = f.completes;
    if !f.enabled {
        e.drop_submits();
    }
    if !ctl.focused {
        // What is held can be a Return, or text for the commit.
        if !e.held.waits() {
            e.commit(cx);
        }
        e.open = false;
        e.selecting = false;
    }
    e.sync(&f.text, cx);
}

/// A single-line field: chrome, keys and text.
pub(crate) fn line(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>, f: &Field) -> gpui::Stateful<gpui::Div> {
    let mut field = chrome(ctl, editor, f);
    if f.enabled {
        field = field.on_key_down(on_key(editor));
    }
    field.child(text_element(ctl, editor, f))
}

/// The field chrome: fill, focus ring, pointer and key handling around an [`EditorElement`].
pub(crate) fn chrome(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>, f: &Field) -> gpui::Stateful<gpui::Div> {
    let look = ctl.look;
    let mut chrome = div()
        .id(ElementId::Integer(ctl.id.0))
        .flex()
        .gap(look.gap)
        .px(look.field_padding_x)
        .rounded(look.radius)
        .text_size(look.text_size)
        .natural_line_height(look.line_height)
        .text_color(look.text);
    chrome = match look.field_underline {
        // The border stays, clear, so the text sits where a bordered area's would.
        Some(_) if f.borderless => chrome.border_1().border_color(transparent_black()),
        None if f.borderless => field::ring_room(&look, chrome, false),
        // WinUI's TextBox: a 1 px elevation border whose bottom edge is the strong stroke, and
        // focused, a 2 px accent underline over the input-active fill, with no focus ring.
        Some(underline) => {
            let (fill, hover) =
                if ctl.focused { (look.field_focus_fill, look.field_focus_fill) } else { (look.fill, look.fill_hover) };
            let (edge, width) = if ctl.focused {
                (look.accent, px(2.))
            } else {
                (super::toggle::over_border(underline, look.field_stroke.unwrap_or(look.border)), px(1.))
            };
            // Absolute insets start inside the border: -1 puts the underline on its bottom edge.
            let bottom = div()
                .absolute()
                .top(px(-1.))
                .left(px(-1.))
                .right(px(-1.))
                .bottom(px(-1.))
                .rounded(look.radius)
                .border_b(width)
                .border_color(edge);
            chrome
                .relative()
                .bg(fill)
                .when(f.enabled, |c| c.hover(move |s| s.bg(hover)))
                .border_1()
                .border_color(look.field_stroke.unwrap_or(look.border))
                .child(bottom)
        }
        None => field::entry(&look, chrome, ctl.focused),
    };
    chrome = if f.multiline {
        chrome.flex_col().py(look.padding_y).overflow_hidden()
    } else {
        chrome.flex_row().items_center().h(look.entry_height()).min_w(look.field_min_width)
    };
    if !f.enabled {
        return chrome.opacity(look.disabled_opacity);
    }
    let down = {
        let (editor, sink) = (editor.clone(), ctl.sink.clone());
        move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            let mut e = editor.borrow_mut();
            crate::window_handle::keep(cx);
            // Ticking a box leaves focus where it was, so an unfocused area stays concealed.
            if event.click_count == 1
                && !event.modifiers.shift
                && let Some(run) = e.task_at(event.position)
                && {
                    let waits = e.waits(cx);
                    if waits {
                        e.hold(Later::Toggle(run.clone()));
                    }
                    waits || e.toggle_task(run, cx)
                }
            {
                drop(e);
                window.refresh();
                return;
            }
            drop(e);
            sink.take_focus(window, cx);
            let mut e = editor.borrow_mut();
            let at = e.offset_at(event.position);
            e.act(Later::Press { at, clicks: event.click_count, extend: event.modifiers.shift }, cx);
            e.selecting = true;
            drop(e);
            window.refresh();
        }
    };
    let moved = {
        let editor = editor.clone();
        move |event: &MouseMoveEvent, window: &mut Window, cx: &mut App| {
            let mut e = editor.borrow_mut();
            if e.selecting && event.dragging() {
                let at = e.offset_at(event.position);
                e.act(Later::Drag(at), cx);
                drop(e);
                window.refresh();
            }
        }
    };
    let up = {
        let editor = editor.clone();
        move |_: &gpui::MouseUpEvent, _: &mut Window, _: &mut App| editor.borrow_mut().selecting = false
    };
    // X11 and Wayland's primary selection: what a drag selects, a middle click pastes.
    #[cfg(target_os = "linux")]
    let selected = {
        let editor = editor.clone();
        move |_: &gpui::MouseUpEvent, _: &mut Window, cx: &mut App| editor.borrow_mut().act(Later::Offer, cx)
    };
    #[cfg(target_os = "linux")]
    let middle = {
        let (editor, sink) = (editor.clone(), ctl.sink.clone());
        move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            crate::window_handle::keep(cx);
            if cx.try_global::<crate::os::PrimaryPaste>().is_some_and(|p| !p.0) {
                return;
            }
            // Before the text is there, so what is typed behind the click goes to this field and
            // a late answer takes the focus from no other.
            sink.take_focus(window, cx);
            let at = editor.borrow().offset_at(event.position);
            paste(&editor, Some(at), true, cx);
        }
    };
    let scrolled = {
        let routed = cfg!(target_os = "linux") && ctl.look.preset == nd_theme::Preset::Adwaita;
        let editor = editor.clone();
        move |event: &ScrollEvent, window: &mut Window, _: &mut App| {
            if routed {
                return;
            }
            let delta = event.delta.pixel_delta(px(20.));
            editor.borrow_mut().scroll.y -= delta.y;
            window.refresh();
        }
    };
    chrome = chrome
        .track_focus(ctl.focus())
        .cursor(CursorStyle::IBeam)
        .on_mouse_down(MouseButton::Left, down)
        .on_mouse_down(MouseButton::Right, |_, _, cx| crate::window_handle::keep(cx))
        .on_mouse_move(moved)
        .on_mouse_up(MouseButton::Left, up.clone())
        .on_mouse_up_out(MouseButton::Left, up);
    #[cfg(target_os = "linux")]
    {
        chrome = chrome.on_mouse_up(MouseButton::Left, selected).on_mouse_down(MouseButton::Middle, middle);
    }
    if f.multiline {
        chrome = chrome.on_scroll(scrolled);
    }
    chrome
}

/// Pastes the clipboard, or the primary selection, at `at` or over the selection.
fn paste(editor: &Rc<std::cell::RefCell<Editor>>, at: Option<usize>, primary: bool, cx: &mut App) {
    let mut e = editor.borrow_mut();
    e.waits(cx);
    let files = e.takes_files && !primary;
    // The read in front of the copy goes on to this one.
    if e.held.iter().any(|later| later.copies(primary)) {
        return e.held.hold(Later::Read { at, primary, files });
    }
    drop(e);
    let read = read_selection(primary, files, cx);
    paste_from(editor, at, files, read, cx);
}

/// Whether the clipboard took `text`.
fn copy(text: String, cx: &mut App) -> bool {
    #[cfg(test)]
    if cx.has_global::<tests::NoFocus>() {
        return false;
    }
    cx.try_write_to_clipboard(ClipboardItem::new_string(text))
}

/// What a paste got. It is an error when the clipboard has files, or could have, and did not give all.
type Pasted = Result<Option<ClipboardItem>, FilesUnread>;
type Read = std::pin::Pin<Box<dyn Future<Output = Pasted>>>;

/// Only for a paste that takes `files` the clipboard's owner is asked for them: one that never
/// answers that would keep its text from the others.
fn read_selection(primary: bool, files: bool, cx: &mut App) -> Read {
    #[cfg(test)]
    if let Some(reads) = cx.try_global::<tests::Reads>() {
        return reads.begin();
    }
    #[cfg(target_os = "linux")]
    if primary {
        let read = cx.read_from_primary_async();
        return Box::pin(async move { Ok(read.await) });
    }
    let _ = primary;
    let read = if files { cx.read_files_from_clipboard_async() } else { cx.read_from_clipboard_async() };
    Box::pin(async move {
        match read.await {
            Err(gpui::ClipboardReadError::Incomplete) if files => Err(FilesUnread),
            read => Ok(read.ok().flatten()),
        }
    })
}

/// Pastes what `read` gives. A field that is gone by then takes nothing. The field can outlive the
/// window it is in now, and be in another one when the answer comes.
fn paste_from(editor: &Rc<std::cell::RefCell<Editor>>, at: Option<usize>, files: bool, read: Read, cx: &mut App) {
    let place = editor.borrow_mut().held.expect(Later::Paste { at, files, item: Ok(None) });
    follow(Rc::downgrade(editor), place, read, cx);
}

/// Fills the paste at `place` with what `read` gives, then does what is held behind it.
fn follow(editor: std::rc::Weak<std::cell::RefCell<Editor>>, mut place: u64, read: Read, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut read = read;
        loop {
            let mut answer = Some(read.await);
            // An update each, at whose end the app hears of the input, and a draw before the next, as
            // GPUI draws before a key: Return behind a paste can clear the field for what follows.
            read = loop {
                let replayed = cx.update(|cx| {
                    let editor = editor.upgrade()?;
                    let shown = editor.borrow().sink.as_ref().map(|sink| sink.shown);
                    let window = |cx: &mut App, f: fn(&mut Window, &mut App)| {
                        if let Some(shown) = shown {
                            let _ = shown.update(cx, |_, window, cx| f(window, cx));
                        }
                    };
                    window(cx, |window, cx| window.draw(cx).clear(cx));
                    let mut e = editor.borrow_mut();
                    if let Some(item) = answer.take() {
                        e.arrived(place, item);
                    }
                    let replayed = e.replay(cx);
                    drop(e);
                    window(cx, |window, _| window.refresh());
                    Some(match replayed {
                        Replayed::Nothing => return None,
                        Replayed::Input => None,
                        Replayed::Read { place: next, primary, files } => {
                            place = next;
                            Some(read_selection(primary, files, cx))
                        }
                    })
                });
                match replayed {
                    None => return,
                    Some(None) => {}
                    Some(Some(read)) => break read,
                }
            };
        }
    })
    .detach();
}

pub(crate) fn on_key(
    editor: &Rc<std::cell::RefCell<Editor>>,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    let editor = editor.clone();
    move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
        // On Linux the clipboard's owner can be a browser engine pumped from this thread, which a
        // blocking read would starve.
        if editor.borrow().pastes(&event.keystroke) {
            let mut e = editor.borrow_mut();
            e.attached &= event.is_held;
            // Ctrl+V held down against a slow owner asks it once, and attaches files once.
            let paste_now = !event.is_held || !e.held.waits() && !e.attached;
            drop(e);
            if paste_now {
                paste(&editor, None, false, cx);
            }
            cx.stop_propagation();
            return;
        }
        // A submit can be a send, so a Return held down submits once.
        if event.is_held && editor.borrow().submits(&event.keystroke) {
            cx.stop_propagation();
            return;
        }
        let mut e = editor.borrow_mut();
        if e.waits(cx) {
            let uses = e.uses(&event.keystroke);
            // Escape ends the edit behind the paste, and what the field is in hears it now.
            if uses || event.keystroke.key == "escape" {
                e.held.hold(Later::Key(event.keystroke.clone()));
            }
            if uses {
                cx.stop_propagation();
            }
            return;
        }
        if e.key(&event.keystroke, cx) {
            cx.stop_propagation();
            window.refresh();
        }
    }
}

pub(crate) fn text_element(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>, f: &Field) -> EditorElement {
    EditorElement {
        editor: editor.clone(),
        focus: ctl.focus().clone(),
        look: ctl.look,
        placeholder: f.placeholder.clone(),
        enabled: f.enabled,
    }
}

/// A clickable edge icon.
fn edge_button(
    ctl: &Ctl,
    key: &'static str,
    g: Glyph,
    label: SharedString,
    click: impl Fn(&mut App) + 'static,
    enabled: bool,
) -> impl IntoElement {
    let look = ctl.look;
    let button = div()
        .id(key)
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(look.icon_size + px(4.))
        .rounded(look.radius)
        .child(glyph(g, look.icon_size, look.secondary_text, look.glyph_stroke));
    if !enabled {
        return button;
    }
    // Blocks presses only: a wheel over it still reaches the scroll view it sits in.
    button
        .block_mouse_except_scroll()
        .cursor(look.cursor)
        .hover(move |s| s.bg(look.fill_hover))
        .on_click(move |_, _, cx| click(cx))
}

fn peek_button(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>) -> impl IntoElement {
    let look = ctl.look;
    let held = |editor: &Rc<std::cell::RefCell<Editor>>, on: bool| {
        let editor = editor.clone();
        move |_: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App| {
            crate::window_handle::keep(cx);
            editor.borrow_mut().peek = on;
            window.refresh();
        }
    };
    let release = |editor: &Rc<std::cell::RefCell<Editor>>| {
        let editor = editor.clone();
        move |_: &gpui::MouseUpEvent, window: &mut Window, _: &mut App| {
            editor.borrow_mut().peek = false;
            window.refresh();
        }
    };
    div()
        .id("peek")
        .role(gpui::Role::Button)
        .aria_label("Show password")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(look.icon_size + px(4.))
        .rounded(look.radius)
        .child(glyph(Glyph::Reveal, look.icon_size, look.secondary_text, look.glyph_stroke))
        .block_mouse_except_scroll()
        .cursor(look.cursor)
        .hover(move |s| s.bg(look.fill_hover))
        .on_mouse_down(gpui::MouseButton::Left, held(editor, true))
        .on_mouse_up(gpui::MouseButton::Left, release(editor))
        .on_mouse_up_out(gpui::MouseButton::Left, release(editor))
}

pub(crate) fn text_field(
    b: &Build,
    id: NodeId,
    p: &TextFieldProps,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let f = Field {
        multiline: false,
        secure: p.field == FieldStyle::Secure,
        editable: p.editable,
        enabled: p.enabled,
        text: p.text.clone(),
        placeholder: p.placeholder.clone(),
        options: Vec::new(),
        completes: false,
        borderless: false,
    };
    let (ctl, editor) = editor(b, id, &f, || Commit::Text, window, cx);
    {
        let mut e = editor.borrow_mut();
        e.select_on_focus = p.select_on_focus.clone();
        e.mask = ctl.look.password_mask;
        e.focus_moved(ctl.focused, cx);
    }
    let look = ctl.look;
    let role = match p.field {
        FieldStyle::Plain => gpui::Role::TextInput,
        FieldStyle::Secure => gpui::Role::PasswordInput,
        FieldStyle::Search => gpui::Role::SearchInput,
    };
    let name = p.label.clone().or_else(|| p.tooltip.clone()).or_else(|| p.placeholder.clone()).unwrap_or_default();
    let mut field = chrome(&ctl, &editor, &f).role(role).aria_label(name);
    // Only macOS has a larger field size; libadwaita's entries and WinUI's AutoSuggestBox
    // (a sidebar's search) stay at the control height and radius.
    if p.large && b.theme().preset == nd_theme::Preset::MacOs {
        field = field.h(look.entry_height() * 1.5).rounded_full();
    }
    if p.field != FieldStyle::Secure {
        field = field.aria_value(p.text.clone());
    }
    if let Some(placeholder) = &p.placeholder {
        field = field.aria_placeholder(placeholder.clone());
    }
    if p.enabled {
        field = field.on_key_down(on_key(&editor));
    }
    // WinUI's AutoSuggestBox puts its query button (a 12 px Find glyph) at the trailing end,
    // after the clear button; the other looks lead with the magnifier.
    let query_trails = b.theme().preset == nd_theme::Preset::Fluent;
    if p.field == FieldStyle::Search && !query_trails {
        field = field.child(glyph(Glyph::Search, look.icon_size, look.secondary_text, look.glyph_stroke));
    }
    let clicked = |edge: IconEdge| {
        let sink = ctl.sink.clone();
        move |cx: &mut App| sink.send(FieldIconClicked { edge }, cx)
    };
    if let Some(icon) = &p.leading {
        let event = clicked(IconEdge::Leading);
        field = field.child(edge_button(&ctl, "leading", Glyph::of(icon.icon), icon.label.clone(), event, p.enabled));
    }
    field = field.child(text_element(&ctl, &editor, &f));
    if p.field == FieldStyle::Search && !p.text.is_empty() && p.editable {
        let clear = {
            let editor = editor.clone();
            move |cx: &mut App| editor.borrow_mut().act(Later::Set { text: SharedString::default(), index: None }, cx)
        };
        field = field.child(edge_button(&ctl, "clear", Glyph::Clear, "Clear".into(), clear, p.enabled));
    }
    // PasswordBox's reveal button, while the field has focus and text: held, it shows the text.
    if p.field == FieldStyle::Secure && look.password_peek && ctl.focused && !p.text.is_empty() && p.enabled {
        field = field.child(peek_button(&ctl, &editor));
    }
    if let Some(icon) = &p.trailing {
        let event = clicked(IconEdge::Trailing);
        field = field.child(edge_button(&ctl, "trailing", Glyph::of(icon.icon), icon.label.clone(), event, p.enabled));
    }
    if p.field == FieldStyle::Search && query_trails {
        // The glyph ends 13 px from the field's trailing edge, as in the TitleBar control's docs.
        let query = div()
            .flex_none()
            .w(px(24.))
            .mr(px(13.) - px(6.) - look.field_padding_x)
            .flex()
            .justify_center()
            .child(glyph(Glyph::Search, px(12.), look.secondary_text, look.glyph_stroke));
        field = field.child(query);
    }
    let field = with_style(field, &p.style);
    if b.fill_field.get() == Some(id) { field.w_full().into_any_element() } else { field.into_any_element() }
}

pub(crate) fn text_area(
    b: &Build,
    id: NodeId,
    p: &TextAreaProps,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let f = Field {
        multiline: true,
        secure: false,
        editable: p.editable,
        enabled: p.enabled,
        text: p.text.clone(),
        placeholder: p.placeholder.clone(),
        options: Vec::new(),
        completes: false,
        borderless: p.borderless,
    };
    let (ctl, editor) = editor(b, id, &f, || Commit::Text, window, cx);
    let mut look = ctl.look;
    // The app's text size sets the area's, its line height scaled with it.
    if let Some(text_size) = p.style.text.font_size.map(|s| s.to_pixels(look.text_size)) {
        look.base.line_height *= text_size / look.text_size;
        look.base.text_size = text_size;
    }
    let name = p.label.clone().or_else(|| p.tooltip.clone()).or_else(|| p.placeholder.clone()).unwrap_or_default();
    let (content, request) = {
        let mut e = editor.borrow_mut();
        e.submit_on_return = p.submit_on_return;
        e.accepts_media = p.accepts_media;
        e.takes_files = p.takes_files;
        e.doc.set_styler(p.styles.as_ref());
        e.styled = p.styles.is_some();
        e.max_measure = p.max_measure.map(px);
        let palette = Palette::new(&b.theme());
        if e.palette.as_ref() != Some(&palette) {
            e.palette = Some(palette);
        }
        // Each new request opens the picker; the first one seen is where the app started.
        let request = e.emoji.is_some_and(|seen| seen != p.emoji_picker) && p.enabled;
        e.emoji = Some(p.emoji_picker);
        if !p.enabled {
            e.picker = None;
            e.picker_from = None;
        }
        (e.content, request)
    };
    let min = look.line_height * f32::from(p.min_lines.max(1));
    let text_height = match p.max_lines {
        Some(max) => content.max(min).min(look.line_height * f32::from(max.max(p.min_lines).max(1))),
        None => min,
    };
    // A rounded area (a chat composer) keeps its outline at rest, and one line of it is as tall
    // as the composer's buttons beside and inside it, so they line up with its text.
    let rounded = p.style.corner_radii.top_left.is_some();
    let padding_y = if rounded {
        ((px(nd_components::COMPOSER_ROW) - look.line_height - px(4.)) / 2.).max(px(0.))
    } else {
        look.padding_y
    };
    let mut area = chrome(&ctl, &editor, &f)
        .role(gpui::Role::MultilineTextInput)
        .aria_label(name)
        .aria_value(p.text.clone())
        .min_w(look.field_min_width)
        .py(padding_y)
        .h(text_height + padding_y * 2. + if look.field_underline.is_some() { px(2.) } else { px(4.) });
    if rounded && !ctl.focused && !p.borderless {
        area = area.border_color(look.border);
    }
    if p.enabled {
        area = area.on_key_down(picker_keys(&editor, b.backend, on_key(&editor)));
        if p.accepts_media {
            let sink = ctl.sink.clone();
            area = area.on_drop(move |paths: &gpui::ExternalPaths, _: &mut Window, cx: &mut App| {
                if !paths.paths().is_empty() {
                    sink.send(FilesDropped { paths: paths.paths().to_vec() }, cx);
                }
            });
            area = area.child(held_files(&ctl, &editor));
        }
    }
    let mut text = text_element(&ctl, &editor, &f);
    text.look = look;
    let mut area = with_style(area.child(text), &p.style);
    // WinUI rounds a text box at the control radius, a composer's too.
    if rounded && b.theme().preset == nd_theme::Preset::Fluent {
        area = area.rounded(b.theme().radius.md);
    }
    if p.trailing_room > 0. {
        area = area.pr(px(p.trailing_room));
    }
    if request {
        let from = b.backend.invoker.borrow_mut().remove(&b.window_id).and_then(|n| b.backend.bounds(n));
        let from = from.map(|r| {
            Bounds::new(point(px(r.origin.x), px(r.origin.y)), gpui::size(px(r.size.width), px(r.size.height)))
        });
        open_emoji_picker(&ctl, &editor, from, window, cx);
    }
    #[cfg(target_os = "linux")]
    if look.preset == nd_theme::Preset::Adwaita {
        let gestures = b.backend.gestures.clone();
        let win = b.window_id;
        let editor = editor.clone();
        let corners = crate::overshoot::radii(area.style(), window);
        let dark = b.theme().is_dark();
        let edge = gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let e = editor.borrow();
                let Some((view, _)) = e.painted else { return };
                let target = editor.clone();
                gestures.bind_scroll(
                    win,
                    id,
                    false,
                    e.scroll.y.as_f32(),
                    (e.content - view.size.height).as_f32().max(0.),
                    move |y| target.borrow_mut().scroll.y = px(y),
                );
                crate::overshoot::paint(window, bounds, corners, dark, gestures.overshoot(win, id));
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        area = area.child(edge);
    }
    let Some(picker) = emoji_popover(b, id, &ctl, &editor, window) else {
        return area.into_any_element();
    };
    div().flex().flex_col().child(area).child(picker).into_any_element()
}

/// Takes files let go over the area before the platform knew them, once it does.
fn held_files(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>) -> impl IntoElement {
    let (sink, editor) = (ctl.sink.clone(), editor.clone());
    gpui::canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &gpui::FileDropEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Bubble {
                    return;
                }
                match event {
                    gpui::FileDropEvent::Held { .. } => editor.borrow_mut().files_held = hitbox.is_hovered(window),
                    gpui::FileDropEvent::Arrived(paths) => {
                        let held = std::mem::take(&mut editor.borrow_mut().files_held);
                        if let Some(paths) = paths.as_ref().filter(|p| held && !p.paths().is_empty()) {
                            sink.send(FilesDropped { paths: paths.paths().to_vec() }, cx);
                        }
                    }
                    _ => {}
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// The platform's picker where it has one (the Character Viewer, the Windows emoji panel),
/// opened once the field has focus; nd's own elsewhere. Either opens at `from`, the button that
/// asked for it, or at the caret.
fn open_emoji_picker(
    ctl: &Ctl,
    editor: &Rc<std::cell::RefCell<Editor>>,
    from: Option<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    ctl.sink.take_focus(window, cx);
    editor.borrow_mut().picker_from = from;
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        // A frame later the focused field has painted and registered its input handler, which
        // is where the platform reads the caret.
        window.on_next_frame(|window, _| window.show_character_palette());
    } else {
        editor.borrow_mut().picker = Some(super::emoji::Picker::new(None, None));
    }
}

/// While nd's picker is open, keys drive it first; the rest reach the field.
fn picker_keys(
    editor: &Rc<std::cell::RefCell<Editor>>,
    backend: &crate::GpuiBackend,
    keys: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    use super::emoji::Outcome;
    let (editor, backend) = (editor.clone(), backend.clone());
    move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
        let mut e = editor.borrow_mut();
        let Some(picker) = e.picker.as_mut() else {
            drop(e);
            return keys(event, window, cx);
        };
        if picker.answers(&event.keystroke.key) {
            backend.take_key(&event.keystroke.key);
            if event.is_held {
                return cx.stop_propagation();
            }
        }
        match picker.key(&event.keystroke) {
            Outcome::Pass => {
                drop(e);
                return keys(event, window, cx);
            }
            Outcome::Handled => {}
            Outcome::Close => {
                e.picker = None;
                e.picker_from = None;
            }
            Outcome::Pick(emoji) => {
                e.picker = None;
                e.picker_from = None;
                e.act(Later::Insert { range: None, text: emoji.to_owned() }, cx);
                super::emoji::used(emoji);
            }
        }
        drop(e);
        cx.stop_propagation();
        window.refresh();
    }
}

/// nd's picker over the window at the caret, while it is open.
fn emoji_popover(
    b: &Build,
    id: NodeId,
    ctl: &Ctl,
    editor: &Rc<std::cell::RefCell<Editor>>,
    window: &Window,
) -> Option<gpui::AnyElement> {
    let e = editor.borrow();
    let picker = e.picker.as_ref()?;
    let (at, corner) = match e.picker_from {
        Some(from) => (point(from.right(), from.top() - px(4.)), gpui::Anchor::BottomRight),
        None => {
            let caret = e.caret().or_else(|| e.painted.map(|(bounds, _)| bounds.origin))?;
            (point(caret.x, caret.y - px(4.)), gpui::Anchor::BottomLeft)
        }
    };
    let with = {
        let editor = editor.clone();
        Rc::new(move |f: &mut dyn FnMut(&mut super::emoji::Picker)| {
            let mut e = editor.borrow_mut();
            e.picker.as_mut().map(f).is_some()
        })
    };
    let pick = {
        let (editor, sink) = (editor.clone(), ctl.sink.clone());
        Rc::new(move |emoji: &'static str, window: &mut Window, cx: &mut App| {
            sink.take_focus(window, cx);
            let mut e = editor.borrow_mut();
            e.picker = None;
            e.picker_from = None;
            e.act(Later::Insert { range: None, text: emoji.to_owned() }, cx);
            drop(e);
            super::emoji::used(emoji);
            window.refresh();
        })
    };
    let close = {
        let editor = editor.clone();
        Rc::new(move |window: &mut Window, _: &mut App| {
            let mut e = editor.borrow_mut();
            e.picker = None;
            e.picker_from = None;
            drop(e);
            window.refresh();
        })
    };
    let (backend, window_id) = (b.backend.clone(), b.window_id);
    let host = super::emoji::Host {
        with,
        pick,
        close,
        #[cfg(target_os = "linux")]
        dark: b.theme().is_dark(),
        time: b.selection_time(),
    };
    Some(super::emoji::popover(
        picker,
        host,
        at,
        corner,
        b.popover_look(),
        b.theme().preset == nd_theme::Preset::Fluent,
        crate::overlay::PANEL_PRIORITY + 1 + b.overlay_depth(id),
        move |_| backend.swallow_release(window_id),
        window,
    ))
}

pub(crate) fn combo_box(
    b: &Build,
    id: NodeId,
    p: &ComboBoxProps,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let f = Field {
        multiline: false,
        secure: false,
        editable: p.editable,
        enabled: p.enabled,
        text: p.text.clone(),
        placeholder: p.placeholder.clone(),
        options: p.options.clone(),
        completes: p.completes,
        borderless: false,
    };
    let (ctl, editor) = editor(b, id, &f, || Commit::Text, window, cx);
    let look = ctl.look;
    let open = editor.borrow().open && p.enabled;
    let name = p.label.clone().or_else(|| p.tooltip.clone()).or_else(|| p.placeholder.clone()).unwrap_or_default();
    let pick = {
        let (editor, options) = (editor.clone(), p.options.clone());
        Rc::new(move |index: usize, window: &mut Window, cx: &mut App| {
            let Some(option) = options.get(index) else { return };
            let mut e = editor.borrow_mut();
            e.open = false;
            e.highlight = None;
            e.act(Later::Set { text: option.clone(), index: Some(index) }, cx);
            drop(e);
            window.refresh();
        })
    };
    let mut field = chrome(&ctl, &editor, &f)
        .role(gpui::Role::ComboBox)
        .aria_label(name)
        .aria_value(p.text.clone())
        .aria_expanded(open)
        .pr(px(2.));
    if p.enabled {
        let (keys, editor, pick, count) = (on_key(&editor), editor.clone(), pick.clone(), p.options.len());
        field = field.on_key_down(move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let mut e = editor.borrow_mut();
            let step = match event.keystroke.key.as_str() {
                "down" => Some(1isize),
                "up" => Some(-1),
                "escape" if e.open => {
                    e.open = false;
                    cx.stop_propagation();
                    window.refresh();
                    return;
                }
                "enter" if e.open && e.highlight.is_some() => {
                    let index = e.highlight.unwrap_or(0);
                    drop(e);
                    cx.stop_propagation();
                    pick(index, window, cx);
                    return;
                }
                _ => None,
            };
            if let Some(step) = step
                && count > 0
            {
                let next = match (e.open, e.highlight) {
                    (true, Some(h)) => (h as isize + step).clamp(0, count as isize - 1) as usize,
                    _ => {
                        if step > 0 {
                            0
                        } else {
                            count - 1
                        }
                    }
                };
                e.open = true;
                e.highlight = Some(next);
                cx.stop_propagation();
                window.refresh();
                return;
            }
            drop(e);
            keys(event, window, cx);
        });
    }
    field = field.child(text_element(&ctl, &editor, &f));
    let toggle = {
        let (editor, sink) = (editor.clone(), ctl.sink.clone());
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            sink.take_focus(window, cx);
            let mut e = editor.borrow_mut();
            e.open = !e.open;
            e.highlight = None;
            drop(e);
            window.refresh();
        }
    };
    let mut button = div()
        .id("toggle")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(look.entry_height() - px(8.))
        .rounded(look.radius)
        .child(glyph(Glyph::ChevronDown, look.chevron_size, look.chevron_color, look.glyph_stroke));
    if p.enabled {
        button = button.block_mouse_except_scroll().hover(move |s| s.bg(look.fill_hover)).on_click(toggle);
    }
    field = field.child(button);
    let mut root = div().flex().flex_col().child(with_style(field, &p.style));
    if open && !p.options.is_empty() {
        let look = b.popover_look();
        let highlight = editor.borrow().highlight;
        let close = {
            let editor = editor.clone();
            move |_: &MouseDownEvent, window: &mut Window, _: &mut App| {
                editor.borrow_mut().open = false;
                window.refresh();
            }
        };
        let items = p.options.iter().enumerate().map(|(index, option)| {
            let pick = pick.clone();
            menu_item(look, index, option.clone(), highlight == Some(index), false)
                .on_click(move |_, window, cx| pick(index, window, cx))
        });
        root = root.child(popover(b, id, window, look, close, items, px(0.), None));
    }
    root.into_any_element()
}

/// A menu row: highlighted under the pointer or the keyboard, a check beside the current one.
pub(crate) fn menu_item(
    look: FormLook,
    index: usize,
    title: SharedString,
    highlighted: bool,
    current: bool,
) -> gpui::Stateful<gpui::Div> {
    let (hover, active) = match (look.item_pill, current) {
        (true, true) => (look.subtle_active, look.subtle_hover),
        (true, false) => (look.subtle_hover, look.subtle_active),
        (false, _) => (look.menu_hover, look.menu_highlight),
    };
    let mut item = div()
        .id(ElementId::Integer(index as u64))
        .role(gpui::Role::MenuItem)
        .aria_label(title.clone())
        .aria_selected(current)
        .cursor(look.cursor)
        .hover(move |s| s.bg(hover));
    item = nd_adwaita::menu::choice(&look, item, title, current && !look.item_pill);
    if look.item_pill {
        // WinUI's ComboBoxItem: the selected item is filled and marked by the 3x16 pill.
        item = item.active(move |s| s.bg(active));
        if current {
            item = item.child(selection_pill(look.accent, px(16.)));
        }
        if current || highlighted {
            item = item.bg(look.subtle_hover);
        }
        return item;
    }
    if highlighted { item.bg(look.menu_highlight) } else { item }
}

/// WinUI's selection indicator: a 3 px accent pill `height` tall, centred on its item's leading
/// edge (ListViewItem, NavigationViewItem, ComboBoxItem). The item must be positioned.
pub(crate) fn selection_pill(accent: gpui::Hsla, height: Pixels) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .child(div().w(px(3.)).h(height).rounded(px(1.5)).bg(accent))
}

/// A light-dismiss popover below its control, in the window's overlay layer: above every
/// overlay its control sits in, with a backdrop that consumes an outside press and closes it, as
/// `crate::overlay` does for nd overlays.
#[allow(clippy::too_many_arguments)]
pub(crate) fn popover(
    b: &Build,
    id: NodeId,
    window: &Window,
    look: FormLook,
    close: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    items: impl IntoIterator<Item = impl IntoElement>,
    lift: Pixels,
    width: Option<Pixels>,
) -> impl IntoElement {
    let viewport = window.viewport_size();
    let (backend, window_id) = (b.backend.clone(), b.window_id);
    let backdrop = div()
        .id("nd-form-backdrop")
        .block_mouse_except_scroll()
        .absolute()
        .top_0()
        .left_0()
        .w(viewport.width)
        .h(viewport.height)
        .on_any_mouse_down(move |event, window, cx| {
            cx.stop_propagation();
            backend.swallow_release(window_id);
            close(event, window, cx);
        });
    let card = look
        .flyout_surface(div())
        .id("popover")
        .occlude()
        .role(gpui::Role::MenuListPopup)
        .mt(px(4.) - lift)
        .min_w(width.unwrap_or(px(160.)))
        .px(look.popover_pad.0)
        .py(look.popover_pad.1)
        .flex()
        .flex_col()
        .gap(look.item_gap)
        .rounded(look.popover_radius)
        .border_1()
        .border_color(look.popover_stroke)
        .shadow(look.popover_shadows())
        .text_size(look.text_size)
        .text_color(look.text)
        .child(crate::occlusion::cover())
        .children(items);
    let card = if look.preset == nd_theme::Preset::Fluent {
        crate::overlay::flyout_enter(
            card,
            ElementId::NamedInteger("nd-combo-open".into(), id.0),
            b.backend.platform_reduce_motion() == Some(true),
        )
    } else {
        card.into_any_element()
    };
    let card = anchored().snap_to_window_with_margin(px(8.)).child(card);
    deferred(div().child(anchored().position(point(px(0.), px(0.))).child(backdrop)).child(card))
        .with_priority(crate::overlay::PANEL_PRIORITY + 1 + b.overlay_depth(id))
}

/// A single-line field whose text is a value's rendering, committing through `parse`.
pub(crate) fn value_field(
    b: &Build,
    id: NodeId,
    text: SharedString,
    enabled: bool,
    parse: impl Fn(&str) -> Option<Box<dyn Any>> + 'static,
    window: &mut Window,
    cx: &mut App,
) -> (Ctl, gpui::Stateful<gpui::Div>) {
    let f = Field {
        multiline: false,
        secure: false,
        editable: true,
        enabled,
        text,
        placeholder: None,
        options: Vec::new(),
        completes: false,
        borderless: false,
    };
    let (ctl, editor) = editor(b, id, &f, || Commit::Parse(Rc::new(parse)), window, cx);
    let field = line(&ctl, &editor, &f);
    (ctl, field)
}

/// `runs` with the bytes in `range` drawn in `color`, split at its ends.
fn recolor(runs: Vec<TextRun>, range: Range<usize>, color: gpui::Hsla) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut at = 0;
    for run in runs {
        let end = at + run.len;
        let (a, b) = (range.start.clamp(at, end), range.end.clamp(at, end));
        for (from, to, inside) in [(at, a, false), (a, b, true), (b, end, false)] {
            if to > from {
                let mut part = run.clone();
                part.len = to - from;
                if inside {
                    part.color = color;
                }
                out.push(part);
            }
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(len: usize) -> TextRun {
        TextRun {
            len,
            font: gpui::font("Test"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    #[test]
    fn recolor_splits_runs_at_the_selection() {
        let out = recolor(vec![run(4), run(6)], 2..7, gpui::white());
        let parts: Vec<(usize, bool)> = out.iter().map(|r| (r.len, r.color == gpui::white())).collect();
        assert_eq!(parts, [(2, false), (2, true), (3, true), (3, false)]);
    }

    #[test]
    fn composition_behind_a_paste_goes_behind_its_text() {
        let mut cx = headless();
        cx.update(|cx| {
            let mut e = Editor::new(false, Commit::Text);
            e.act(Later::Insert { range: None, text: "ab".into() }, cx);
            let read = e.held.expect(Later::Paste { at: None, files: false, item: Ok(None) });
            e.act(Later::Mark { range: None, text: "k".into(), selected: None }, cx);
            assert_eq!((e.text.as_str(), e.held_mark()), ("ab", Some(2..3)));
            // The input method takes back what it believes it composed.
            let range = e.named(e.held_mark());
            e.act(Later::Insert { range, text: String::new() }, cx);
            assert_eq!(e.held_mark(), None);
            e.act(Later::Mark { range: None, text: "ka".into(), selected: None }, cx);
            e.act(Later::Insert { range: None, text: "\u{304b}".into() }, cx);
            // A range in the text as the input method sees it, before the paste.
            let range = e.named(Some(0..1));
            e.act(Later::Insert { range, text: "A".into() }, cx);
            e.arrived(read, Ok(Some(ClipboardItem::new_string("PP".into()))));
            while !matches!(e.replay(cx), Replayed::Nothing) {}
            assert_eq!(e.text, "AbPP\u{304b}");
            assert!(e.marked.is_none() && !e.held.waits());
        });
    }

    #[test]
    fn an_accent_composed_behind_return_is_not_in_the_message_before() {
        let mut cx = headless();
        cx.update(|cx| {
            let mut e = Editor::new(true, Commit::Text);
            (e.takes_files, e.submit_on_return) = (true, true);
            e.act(Later::Insert { range: None, text: "ab".into() }, cx);
            let read = e.held.expect(Later::Paste { at: None, files: true, item: Ok(None) });
            e.act(Later::Key(Keystroke::parse("enter").expect("keystroke")), cx);
            e.act(Later::Mark { range: None, text: "\u{b4}".into(), selected: None }, cx);
            e.act(Later::Insert { range: e.named(e.held_mark()), text: "\u{e9}".into() }, cx);
            let files = gpui::ExternalPaths(["/tmp/a".into()].into_iter().collect());
            e.arrived(read, Ok(Some(ClipboardItem { entries: vec![gpui::ClipboardEntry::ExternalPaths(files)] })));
            for (step, text) in
                [("the files", "ab"), ("Return", "ab"), ("the dead key", "ab\u{b4}"), ("the letter", "ab\u{e9}")]
            {
                assert!(matches!(e.replay(cx), Replayed::Input));
                assert_eq!(e.text, text, "{step}");
            }
            assert!(!e.held.waits());
        });
    }

    /// The accent is on the way while the app answers what was typed before it, or empties the field.
    #[test]
    fn composition_outlives_what_the_app_gives_meanwhile() {
        headless().update(|cx| {
            let insert = |text: &str| Later::Insert { range: None, text: text.into() };
            let mark = |text: &str| Later::Mark { range: None, text: text.into(), selected: None };
            let mut e = Editor::new(true, Commit::Text);
            e.sync(&"".into(), cx);
            e.act(insert("h"), cx);
            e.act(insert("i"), cx);
            e.act(mark("\u{b4}"), cx);
            for text in ["h", "hi"] {
                e.sync(&text.into(), cx);
                assert_eq!((e.text.as_str(), e.marked.clone()), ("hi\u{b4}", Some(2..4)), "{text}");
            }
            e.act(insert("\u{e9}"), cx);
            e.sync(&"hi".into(), cx);
            assert_eq!(e.text, "hi\u{e9}");
            e.sync(&"hi\u{e9}".into(), cx);

            e.act(mark("\u{b4}"), cx);
            e.sync(&"".into(), cx);
            assert_eq!(e.text, "hi\u{e9}\u{b4}", "the app's text waits");
            e.act(insert("\u{f3}"), cx);
            assert_eq!((e.text.as_str(), e.selected.clone()), ("\u{f3}", 2..2));
            assert_eq!(&**e.answers.held(), "\u{f3}", "the app hears what stayed");
            e.sync(&"\u{f3}".into(), cx);

            e.act(mark("\u{b4}"), cx);
            e.sync(&"".into(), cx);
            e.act(mark(""), cx);
            e.sync(&"".into(), cx);
            assert_eq!(e.text, "", "nothing came of the accent");
        });
    }

    #[test]
    fn the_answer_to_a_value_leaves_the_next_one_alone() {
        headless().update(|cx| {
            let mut e = Editor::new(false, Commit::Parse(Rc::new(|text| Some(Box::new(text.to_owned())))));
            e.sync(&"1".into(), cx);
            e.committed = true;
            e.act(Later::Insert { range: None, text: "7".into() }, cx);
            let typed = e.text.clone();
            e.sync(&"5".into(), cx);
            assert_eq!(e.text, typed);
            e.sync(&"6".into(), cx);
            assert_eq!(e.text, "6", "a value of the app's own");
        });
    }

    struct Nothing;

    impl gpui::Render for Nothing {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div()
        }
    }

    type Shared = Rc<std::cell::RefCell<Editor>>;

    fn typed(editor: &Shared, text: &str, cx: &mut gpui::HeadlessAppContext) {
        cx.update(|cx| editor.borrow_mut().act(Later::Insert { range: None, text: text.into() }, cx));
    }

    /// A field with "ab" that waits for a paste, and what answers it.
    fn waiting(
        cx: &mut gpui::HeadlessAppContext,
    ) -> (Shared, futures::channel::oneshot::Sender<Option<ClipboardItem>>, gpui::WindowHandle<Nothing>) {
        use gpui::AppContext as _;
        let window = cx.open_window(size(px(100.), px(100.)), |_, cx| cx.new(|_| Nothing)).expect("a window");
        let editor = Rc::new(std::cell::RefCell::new(Editor::new(false, Commit::Text)));
        typed(&editor, "ab", cx);
        let (answer, read) = futures::channel::oneshot::channel();
        window
            .update(cx, |_, _, cx| {
                paste_from(&editor, None, false, Box::pin(async { Ok(read.await.ok().flatten()) }), cx)
            })
            .expect("the window");
        (editor, answer, window)
    }

    /// The Mac's own text system needs the main thread, which these tests do not run on.
    fn headless() -> gpui::HeadlessAppContext {
        gpui::HeadlessAppContext::new(std::sync::Arc::new(gpui::NoopTextSystem::new()))
    }

    /// The window lost the focus, so the clipboard takes nothing from it.
    pub(super) struct NoFocus;

    impl gpui::Global for NoFocus {}

    /// Pastes wait for the test to answer them, oldest first.
    #[derive(Clone, Default)]
    pub(super) struct Reads(Rc<std::cell::RefCell<Vec<futures::channel::oneshot::Sender<Pasted>>>>);

    impl gpui::Global for Reads {}

    impl Reads {
        pub(super) fn begin(&self) -> Read {
            let (answer, read) = futures::channel::oneshot::channel();
            self.0.borrow_mut().push(answer);
            Box::pin(async { read.await.unwrap_or(Ok(None)) })
        }
    }

    fn held_keys(editor: &Shared, keys: &[&str], cx: &mut gpui::HeadlessAppContext) {
        cx.update(|cx| {
            for key in keys {
                if *key == "v" {
                    paste(editor, None, false, cx);
                } else {
                    let key = (*key).into();
                    let ks = Keystroke { modifiers: gpui::Modifiers::secondary_key(cx), key, key_char: None };
                    editor.borrow_mut().act(Later::Key(ks), cx);
                }
            }
        });
    }

    /// The window can have lost the focus by the time a cut has its turn.
    #[test]
    fn a_cut_the_clipboard_does_not_take_leaves_the_text() {
        let pasted = || Some(ClipboardItem::new_string("PP".into()));
        let cut = |keys: &[&str], then: &str, focused: bool| {
            let mut cx = headless();
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("OLD".into())));
            let (editor, answer, _) = waiting(&mut cx);
            held_keys(&editor, keys, &mut cx);
            if !then.is_empty() {
                typed(&editor, then, &mut cx);
            }
            if !focused {
                cx.update(|cx| cx.set_global(NoFocus));
            }
            answer.send(pasted()).expect("the paste waits");
            cx.run_until_parked();
            let e = editor.borrow();
            assert!(!e.held.waits());
            let clipboard = cx.update(|cx| cx.read_from_clipboard()).and_then(|item| item.text()).expect("text");
            (e.text.clone(), e.selected.clone(), clipboard)
        };
        assert_eq!(cut(&["a", "x"], "new", true), ("new".into(), 3..3, "abPP".into()));
        let left = ("abPP".to_owned(), 0..4, "OLD".to_owned());
        for keys in [
            &["a", "x"][..],
            &["a", "c"],
            &["a", "x", "v"],
            &["a", "c", "v"],
            &["a", "x", "x", "v"],
            &["a", "x", "backspace"],
            &["a", "x", "z"],
        ] {
            for then in ["", "cdn"] {
                assert_eq!(cut(keys, then, false), left, "{keys:?} {then:?}");
            }
        }
    }

    /// Neither is the user's input.
    #[test]
    fn a_refused_cut_lets_the_focus_and_the_apps_text_through() {
        let mut cx = headless();
        let (editor, answer, _) = waiting(&mut cx);
        editor.borrow_mut().editing = true;
        held_keys(&editor, &["a", "x"], &mut cx);
        typed(&editor, "cdn", &mut cx);
        cx.update(|cx| {
            editor.borrow_mut().act(Later::Focus(false), cx);
            editor.borrow_mut().act(Later::Write("app".into()), cx);
            cx.set_global(NoFocus);
        });
        answer.send(None).expect("the paste waits");
        cx.run_until_parked();
        let e = editor.borrow();
        assert_eq!((e.text.as_str(), e.editing, e.held.waits()), ("app", false, false));
    }

    #[test]
    fn a_cut_without_the_focus_leaves_the_text() {
        let mut cx = headless();
        let editor = Rc::new(std::cell::RefCell::new(Editor::new(false, Commit::Text)));
        typed(&editor, "ab", &mut cx);
        cx.update(|cx| cx.set_global(NoFocus));
        held_keys(&editor, &["a", "x"], &mut cx);
        assert_eq!((editor.borrow().text.as_str(), editor.borrow().selected.clone()), ("ab", 0..2));

        // A copy of nothing leaves the clipboard for the paste behind it.
        cx.update(|cx| {
            cx.remove_global::<NoFocus>();
            cx.write_to_clipboard(ClipboardItem::new_string("CC".into()));
        });
        editor.borrow_mut().move_to(2);
        let (answer, read) = futures::channel::oneshot::channel();
        cx.update(|cx| paste_from(&editor, None, false, Box::pin(async move { Ok(read.await.ok().flatten()) }), cx));
        held_keys(&editor, &["c", "v"], &mut cx);
        answer.send(None).expect("the paste waits");
        cx.run_until_parked();
        assert_eq!(editor.borrow().text, "abCC");
    }

    #[test]
    fn a_drag_behind_a_paste_is_held_once() {
        let mut e = Editor::new(false, Commit::Text);
        e.held.expect(Later::Paste { at: None, files: false, item: Ok(None) });
        for at in 0..1000 {
            e.hold(Later::Drag(at));
        }
        e.hold(Later::Press { at: 3, clicks: 1, extend: false });
        e.hold(Later::Drag(7));
        let held: Vec<_> = e.held.iter().skip(1).collect();
        assert!(matches!(held[..], [Later::Drag(999), Later::Press { .. }, Later::Drag(7)]));
    }

    #[test]
    fn a_paste_that_is_given_up_lets_the_input_behind_it_go_on() {
        let mut cx = headless();
        let (editor, answer, _) = waiting(&mut cx);
        typed(&editor, "x", &mut cx);
        cx.run_until_parked();
        assert_eq!((editor.borrow().text.as_str(), editor.borrow().held.waits()), ("ab", true));
        answer.send(None).expect("the paste waits");
        cx.run_until_parked();
        assert_eq!((editor.borrow().text.as_str(), editor.borrow().held.waits()), ("abx", false));
        typed(&editor, "y", &mut cx);
        assert_eq!(editor.borrow().text, "abxy");
    }

    /// The field can be in another window by then.
    #[test]
    fn a_paste_outlives_the_window_it_was_made_in() {
        let mut cx = headless();
        let (editor, answer, window) = waiting(&mut cx);
        typed(&editor, "x", &mut cx);
        window.update(&mut cx, |_, window, _| window.remove_window()).expect("the window");
        cx.run_until_parked();
        let _ = answer.send(Some(ClipboardItem::new_string("PP".into())));
        cx.run_until_parked();
        assert_eq!((editor.borrow().text.as_str(), editor.borrow().held.waits()), ("abPPx", false));
    }

    #[test]
    fn a_held_down_paste_waits_for_one_answer() {
        let mut cx = headless();
        let (editor, _answer, window) = waiting(&mut cx);
        let paste = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };
        let press = |is_held| KeyDownEvent {
            keystroke: Keystroke::parse(paste).expect("keystroke"),
            is_held,
            prefer_character_input: false,
        };
        window
            .update(&mut cx, |_, window, cx| {
                let key = on_key(&editor);
                key(&press(true), window, cx);
                key(&press(true), window, cx);
                assert_eq!(editor.borrow().held.iter().count(), 1);
                key(&press(false), window, cx);
                assert_eq!(editor.borrow().held.iter().count(), 2, "pressed again, it is another paste");
            })
            .expect("the window");
    }

    #[test]
    fn return_behind_a_paste_commits_a_parsed_field() {
        let mut cx = headless();
        cx.update(|cx| {
            let parsed = Rc::new(std::cell::RefCell::new(Vec::new()));
            let log = parsed.clone();
            let parse = move |text: &str| {
                log.borrow_mut().push(text.to_owned());
                None
            };
            let mut e = Editor::new(false, Commit::Parse(Rc::new(parse)));
            let read = e.held.expect(Later::Paste { at: None, files: false, item: Ok(None) });
            for key in ["enter", "left"] {
                e.act(Later::Key(Keystroke::parse(key).expect("keystroke")), cx);
            }
            e.arrived(read, Ok(Some(ClipboardItem::new_string("112233".into()))));
            while !matches!(e.replay(cx), Replayed::Nothing) {}
            assert_eq!(*parsed.borrow(), ["112233"]);
        });
    }

    /// A composer in a window, and all that its app sent: each text with its number of files.
    struct Composing {
        cx: gpui::HeadlessAppContext,
        host: crate::GpuiHost,
        window: nd_ui::WindowId,
        chat: nd_ui::Entity<Chat>,
        editor: Shared,
        reads: Reads,
        /// Input goes on before the app has answered.
        hurry: bool,
    }

    struct Chat {
        draft: nd_components::media::Draft,
        disabled: bool,
        /// The app writes every text in capitals.
        capitals: bool,
        sent: Vec<(String, usize)>,
    }

    impl nd_ui::Render for Chat {
        fn render(&mut self, _: &mut nd_ui::Window, cx: &mut nd_ui::Context<Self>) -> impl nd_ui::IntoElement {
            use nd_components::media::{ComposerEvent, composer};
            composer("chat", &self.draft).disabled(self.disabled).on_event(cx.listener(
                |this, event: &ComposerEvent, _, cx| {
                    let sent = this.draft.apply(event);
                    if this.capitals {
                        this.draft.text = this.draft.text.to_uppercase().into();
                    }
                    if let Some(sent) = sent {
                        this.sent.push((sent.text.unwrap_or_default().to_string(), sent.attachments.len()));
                    }
                    cx.notify();
                },
            ))
        }
    }

    impl Composing {
        fn open() -> Self {
            let mut cx = headless();
            let reads = Reads::default();
            let mut opened = None;
            let host = cx.update(|cx| {
                cx.set_global(reads.clone());
                crate::GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                    let mut chat = None;
                    let window = app.open_window(nd_ui::WindowOptions::main("chat"), |_, cx| {
                        let view = cx.new(|_| Chat {
                            draft: Default::default(),
                            disabled: false,
                            capitals: false,
                            sent: Vec::new(),
                        });
                        chat = Some(view.clone());
                        view
                    });
                    opened = Some((window.id(), chat.expect("the view")));
                })
            });
            let (window, chat) = opened.expect("a window");
            cx.run_until_parked();
            cx.update(|cx| host.draw(cx));
            let field = host.read(|app| app.node_with_id(window, "chat.field")).expect("the field").0;
            let editor = host.backend().form_drawn.borrow()[&field].state.clone();
            let Ok(editor) = editor.downcast() else { panic!("no editor") };
            Self { cx, host, window, chat, editor, reads, hurry: false }
        }

        /// The app hears what the field reported, and its answer is drawn.
        fn settle(&mut self) {
            for _ in 0..3 {
                self.cx.run_until_parked();
                self.cx.update(|cx| self.host.draw(cx));
            }
        }

        fn in_window(&mut self, f: impl FnOnce(&Shared, &mut Window, &mut App)) {
            let handle = self.host.window_handle(self.window).expect("the window");
            self.cx.update(|cx| handle.update(cx, |_, window, cx| f(&self.editor, window, cx))).expect("the window");
            if !self.hurry {
                self.settle();
            }
        }

        fn key(&mut self, key: &'static str, is_held: bool) {
            let keystroke = Keystroke::parse(key).expect("keystroke");
            let event = KeyDownEvent { keystroke, is_held, prefer_character_input: false };
            self.in_window(|editor, window, cx| on_key(editor)(&event, window, cx));
        }

        fn insert(&mut self, text: &str) {
            use gpui::InputHandler as _;
            self.in_window(|editor, window, cx| Input(editor.clone()).replace_text_in_range(None, text, window, cx));
        }

        fn compose(&mut self, text: &str) {
            use gpui::InputHandler as _;
            self.in_window(|editor, window, cx| {
                Input(editor.clone()).replace_and_mark_text_in_range(None, text, None, window, cx);
            });
        }

        fn submit(&mut self) {
            self.cx.update(|cx| self.host.update(cx, |app| app.submit_id(self.window, "chat.field")));
            if !self.hurry {
                self.settle();
            }
        }

        fn change(&mut self, f: impl FnOnce(&mut Chat)) {
            self.cx.update(|cx| {
                self.host.update(cx, |app| {
                    self.chat.update(app, |chat, cx| {
                        f(chat);
                        cx.notify();
                    });
                });
            });
            self.settle();
        }

        fn answer(&mut self, read: usize, answer: Pasted) {
            let sent = self.reads.0.borrow_mut().remove(read).send(answer);
            assert!(sent.is_ok(), "the paste waits");
            self.settle();
        }

        fn chat<R>(&self, f: impl FnOnce(&Chat) -> R) -> R {
            self.host.read(|app| f(self.chat.read(app)))
        }
    }

    const PASTE: &str = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };

    fn some_files(count: usize) -> Pasted {
        let paths = (0..count).map(|n| format!("/tmp/{n}").into()).collect();
        Ok(Some(ClipboardItem { entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(paths))] }))
    }

    #[test]
    fn a_submit_ends_with_the_draft_it_was_for() {
        let sent = |change: fn(&mut Composing), composes: bool| {
            let mut c = Composing::open();
            c.insert("hi");
            c.key(PASTE, false);
            if composes {
                c.compose("k");
            }
            c.submit();
            change(&mut c);
            c.answer(0, some_files(1));
            if composes {
                c.insert("ka");
            }
            c.chat(|chat| chat.sent.clone())
        };
        for composes in [false, true] {
            let text = if composes { "hika" } else { "hi" };
            assert_eq!(sent(|_| {}, composes), [(text.to_owned(), 1)]);
            assert!(sent(|c| c.change(|chat| chat.draft.text = "new".into()), composes).is_empty());
            let disable = |c: &mut Composing| {
                c.change(|chat| chat.disabled = true);
                c.change(|chat| chat.disabled = false);
            };
            assert!(sent(disable, composes).is_empty());
        }
    }

    /// Its answer to what was typed in front of the paste is no other draft.
    #[test]
    fn a_submit_outlives_an_app_that_rewrites_the_text() {
        for burst in [false, true] {
            let mut c = Composing::open();
            c.change(|chat| chat.capitals = true);
            if burst {
                c.in_window(|editor, window, cx| {
                    use gpui::InputHandler as _;
                    Input(editor.clone()).replace_text_in_range(None, "a", window, cx);
                    for key in [PASTE, "enter"] {
                        let keystroke = Keystroke::parse(key).expect("keystroke");
                        let event = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
                        on_key(editor)(&event, window, cx);
                    }
                    Input(editor.clone()).replace_text_in_range(None, "b", window, cx);
                });
            } else {
                c.insert("a");
                c.key(PASTE, false);
                c.key("enter", false);
                c.insert("b");
            }
            c.answer(0, some_files(1));
            let left = c.chat(|chat| (chat.sent.clone(), chat.draft.text.to_string()));
            assert_eq!(left, (vec![("A".to_owned(), 1)], "B".to_owned()), "in a burst: {burst}");
        }
    }

    #[test]
    fn a_held_paste_key_attaches_once() {
        for (answer, again) in
            [(some_files(1), 0), (Err(FilesUnread), 0), (Ok(Some(ClipboardItem::new_string("P".into()))), 1)]
        {
            let mut c = Composing::open();
            c.key(PASTE, false);
            c.key(PASTE, true);
            assert_eq!(c.reads.0.borrow().len(), 1);
            c.answer(0, answer);
            c.key(PASTE, true);
            assert_eq!(c.reads.0.borrow().len(), again, "a repeat");
            c.key(PASTE, false);
            assert_eq!(c.reads.0.borrow().len(), again + 1, "pressed again");
        }
    }

    /// What was done to the composer, in the order it takes effect.
    #[derive(Clone, Debug)]
    enum Step {
        Text(String),
        Compose,
        Commit(String),
        Submit,
        Write(String),
        /// The paste with this number, and what it gave.
        Paste(u32, Option<Given>),
    }

    #[derive(Clone, Debug)]
    enum Given {
        Files(usize),
        Text(String),
        Nothing,
        Unread,
    }

    /// The composer as it is to behave: input waits its turn, and a submit takes the draft whole or is
    /// dropped.
    #[derive(Default)]
    struct Model {
        steps: std::collections::VecDeque<Step>,
        text: String,
        caret: usize,
        files: usize,
        composed: bool,
        submitting: bool,
        disabled: bool,
        sent: Vec<(String, usize)>,
    }

    impl Model {
        fn waits(&self) -> bool {
            !self.steps.is_empty()
        }

        fn drop_submits(&mut self) {
            self.submitting = false;
            self.steps.retain(|step| !matches!(step, Step::Submit));
        }

        fn insert(&mut self, text: &str) {
            if !self.disabled {
                self.text.insert_str(self.caret, text);
                self.caret += text.len();
            }
        }

        fn submit(&mut self) {
            if !self.text.is_empty() || self.files > 0 {
                self.sent.push((std::mem::take(&mut self.text), std::mem::take(&mut self.files)));
                self.caret = 0;
            }
        }

        fn replace(&mut self, text: &str) {
            if self.waits() {
                if self.text != text || self.steps.iter().any(|step| matches!(step, Step::Write(_))) {
                    self.drop_submits();
                }
                match self.steps.back_mut() {
                    Some(Step::Write(last)) => *last = text.into(),
                    _ => self.steps.push_back(Step::Write(text.into())),
                }
            } else {
                self.write(text);
            }
        }

        fn write(&mut self, text: &str) {
            self.text = text.into();
            self.caret = self.caret.min(text.len());
        }

        fn act(&mut self, step: Step) {
            self.steps.push_back(step);
            self.run();
        }

        fn run(&mut self) {
            while !matches!(self.steps.front(), None | Some(Step::Paste(_, None))) {
                match self.steps.pop_front().expect("a step") {
                    Step::Text(text) => self.insert(&text),
                    Step::Compose => self.composed = true,
                    Step::Commit(text) => {
                        self.composed = false;
                        self.insert(&text);
                        if std::mem::take(&mut self.submitting) {
                            self.submit();
                        }
                    }
                    Step::Submit if self.composed => self.submitting = true,
                    Step::Submit => self.submit(),
                    Step::Write(text) => self.write(&text),
                    Step::Paste(_, given) => match given.expect("an answer") {
                        Given::Text(text) => self.insert(&text),
                        Given::Files(files) if !self.disabled => self.files += files,
                        Given::Files(_) | Given::Unread => self.drop_submits(),
                        Given::Nothing => {}
                    },
                }
            }
        }
    }

    /// A message goes once, with the text and all the files it had when it was submitted, or not at all.
    #[test]
    fn a_message_is_sent_whole_or_not_at_all_whatever_happens_meanwhile() {
        for seed in 0..RANDOM_RUNS {
            let mut random = seed * 0x9e37_79b9 + 1;
            let mut below = move |n: u64| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                random % n
            };
            let (mut c, mut model) = (Composing::open(), Model::default());
            let (mut pastes, mut waiting, mut composing) = (0, Vec::new(), false);
            let mut log = Vec::new();
            for step in 0..40 {
                let mut act = |step: Step, model: &mut Model| {
                    log.push(format!("{step:?}"));
                    model.act(step);
                };
                let letter = char::from(b'a' + (step % 26) as u8).to_string();
                let kind = below(13);
                // What the app does by itself is not in a burst: it has no order among the keys.
                c.hurry = below(2) == 0 && kind < 9;
                if kind >= 9 {
                    c.settle();
                }
                match kind {
                    0..=2 if !model.disabled && !composing => {
                        c.insert(&letter);
                        act(Step::Text(letter), &mut model);
                    }
                    3 | 4 if !model.disabled && !composing => {
                        c.key(PASTE, false);
                        pastes += 1;
                        waiting.push(pastes);
                        act(Step::Paste(pastes, None), &mut model);
                        // The key repeats while its owner has not answered.
                        for _ in 0..below(3) {
                            c.key(PASTE, true);
                        }
                    }
                    5 | 6 if !model.disabled && !composing => {
                        c.key("enter", false);
                        act(Step::Submit, &mut model);
                    }
                    7 if !model.disabled => {
                        c.submit();
                        act(Step::Submit, &mut model);
                    }
                    8 if !model.disabled => {
                        if composing {
                            c.insert("\u{304b}");
                            act(Step::Commit("\u{304b}".into()), &mut model);
                        } else {
                            c.compose("k");
                            act(Step::Compose, &mut model);
                        }
                        composing = !composing;
                    }
                    9 if !composing => {
                        let text = if below(2) == 0 { "" } else { "new" };
                        if c.chat(|chat| chat.draft.text == text) {
                            continue;
                        }
                        c.change(|chat| chat.draft.text = text.into());
                        log.push(format!("the app writes {text:?}"));
                        model.replace(text);
                    }
                    10 if !composing => {
                        model.disabled = !model.disabled;
                        c.change(|chat| chat.disabled = model.disabled);
                        log.push(format!("disabled: {}", model.disabled));
                        if model.disabled {
                            model.drop_submits();
                        }
                    }
                    11 | 12 if !waiting.is_empty() => {
                        let at = below(waiting.len() as u64) as usize;
                        let paste = waiting.remove(at);
                        let (given, answer) = match below(6) {
                            0..=2 => (Given::Files(at + 1), some_files(at + 1)),
                            3 => (Given::Text("PP".into()), Ok(Some(ClipboardItem::new_string("PP".into())))),
                            4 => (Given::Nothing, Ok(None)),
                            // Another application took the clipboard, or this one did not answer.
                            _ => (Given::Unread, Err(FilesUnread)),
                        };
                        log.push(format!("paste {paste} gives {given:?}"));
                        c.answer(at, answer);
                        for step in &mut model.steps {
                            if let Step::Paste(id, slot) = step
                                && *id == paste
                            {
                                *slot = Some(given.clone());
                            }
                        }
                        model.run();
                    }
                    _ => continue,
                }
                if c.hurry {
                    continue;
                }
                c.settle();
                let sent = c.chat(|chat| chat.sent.clone());
                assert_eq!(sent, model.sent, "seed {seed}: {log:#?}");
                assert_eq!(c.reads.0.borrow().len(), waiting.len(), "seed {seed}: {log:#?}");
                if !model.waits() && !composing {
                    let left = c.chat(|chat| (chat.draft.text.to_string(), chat.draft.attachments.len()));
                    assert_eq!(left, (model.text.clone(), model.files), "seed {seed}: {log:#?}");
                }
            }
        }
    }

    const RANDOM_RUNS: u64 = 100;

    #[test]
    fn a_held_peek_shows_a_secure_fields_text() {
        let mut e = Editor::new(false, Commit::Text);
        (e.text, e.secure, e.mask) = ("pw\u{e9}".into(), true, '\u{25cf}');
        assert_eq!(e.display(), "\u{25cf}\u{25cf}\u{25cf}");
        assert_eq!(e.display_to_text(e.text_to_display(2)), 2);
        e.peek = true;
        assert_eq!(e.display(), "pw\u{e9}");
        assert_eq!(e.text_to_display(2), 2);
    }
}
