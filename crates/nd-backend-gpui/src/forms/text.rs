//! Drawn text entry: `text_field` (plain, secure, search), `text_area` and `combo_box`, plus the
//! single-line fields of the date picker, colour well and stepper, which commit a parsed value
//! on Return or when focus leaves instead of reporting every edit.
//!
//! The [`Editor`] holds a copy of the text while the user edits. [`Edits`] says whether a text of the
//! app's goes in: an answer only while the field is at the edit it answers. During IME composition the
//! text waits until that ends, and what was composed goes behind a text of the app's own.
//!
//! What the app makes of an edit is in the text before the next input is, as long as it answers in
//! the frame it hears of the edit: input that comes sooner is held like input behind a paste. A
//! submit that is held is no different. An answer that comes later than that goes in behind it.
//!
//! A paste is in the text once the clipboard's owner has answered. What the user does to the field
//! before that (`Later`) is held and done behind the paste, in order and with the app's answer to
//! each in between, so it ends as it would have with an owner that answers at once.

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

use nd_ui::backend::NodeKind;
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

/// What is selected in a text.
#[derive(Clone, Default)]
struct Selection {
    range: Range<usize>,
    /// The caret is at its start.
    reversed: bool,
    /// It is the ending that a suggestion added to what was typed.
    suggested: bool,
}

/// One undo step: `inserted` replaced `removed` at `at`.
struct Step {
    at: usize,
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
    when: nd_core::time::Instant,
    /// More typing may join it.
    open: bool,
    /// It is of a text the user has submitted.
    sent: bool,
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
    /// [`Editor::surround`].
    Surround {
        before: usize,
        after: usize,
        text: Option<String>,
    },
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
    /// The app's own value, for a parsed field.
    Write(SharedString),
    /// A text of the app's, and what it was when it came.
    Given {
        text: FieldText,
        given: Given,
    },
    /// The app lets the user edit from here on, or not.
    Allow(bool),
    /// [`Editor::request`], or one that waited for a composition to end.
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
    /// The text as the app is told of it, and what was done to it since.
    edits: Edits,
    changes: Vec<Change>,
    /// The pastes the app was given and has not taken yet.
    pasted: Vec<nd_components::forms::Pasted>,
    draft: DraftId,
    /// The sink's count of answers when the app was last sent something, until the field is built
    /// with the answer to it, and whether that was a submit.
    asked: Option<(u64, bool)>,
    /// The place of a submit the app asked for that no build has seen yet.
    requested: Option<u64>,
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
    /// The text composition replaced, where, and what was selected: what undoing the composed text
    /// puts back.
    composing: Option<(usize, String, Selection)>,
    /// Where the text was last painted: the element's bounds and the text origin.
    painted: Option<(Bounds<Pixels>, Point<Pixels>)>,
    line_height: Pixels,
    multiline: bool,
    secure: bool,
    /// What a secure field shows for each character, and whether its peek button is held.
    mask: char,
    peek: bool,
    enabled: bool,
    /// The user may edit, for the input that has its turn now, and as the last build has it.
    editable: bool,
    allowed: bool,
    /// Combo box suggestions and whether typed text completes from them.
    options: Vec<SharedString>,
    completes: bool,
    /// See [`Selection::suggested`].
    suggested: bool,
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
    /// So many submits wait for the composed text to be committed or given up.
    submitting: usize,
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
            edits: Edits::default(),
            changes: Vec::new(),
            pasted: Vec::new(),
            draft: DraftId::default(),
            asked: None,
            requested: None,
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
            enabled: true,
            editable: true,
            allowed: true,
            options: Vec::new(),
            completes: false,
            suggested: false,
            open: false,
            highlight: None,
            commit,
            dirty: false,
            sink: None,
            submit_on_return: false,
            accepts_media: false,
            takes_files: false,
            attached: false,
            submitting: 0,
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

    /// Takes the app's text and draft, as this build has them.
    pub fn sync(&mut self, prop: &FieldText, draft: DraftId, cx: &mut App) {
        let answers = self.sink.as_ref().map_or(u64::MAX, Sink::answers);
        let answered = self.asked.take_if(|(asked, _)| *asked != answers);
        if matches!(self.commit, Commit::Parse(_)) {
            return self.sync_value(prop.text());
        }
        self.pasted.retain(|pasted| !prop.has(pasted));
        let queued = self.held.iter().rev().find_map(|later| match later {
            Later::Given { text, .. } => Some(text),
            _ => None,
        });
        let (waits, given) = match queued {
            Some(last) if last == prop || !prop.is_plain() => (true, last.next(prop)),
            queued => (queued.is_some(), self.edits.look(prop)),
        };
        let changed = std::mem::replace(&mut self.draft, draft) != draft || given == Given::Wrote;
        // A submit that is held behind another one is for what the app makes of that.
        if changed && !matches!(answered, Some((_, true))) {
            self.drop_submits(Unsent::Changed, cx);
        }
        if waits && given == Given::Known {
            return;
        }
        // What the app makes of the input that has its turn goes in front of what is held. All else it gives comes
        // behind that, so a submit has the text that was there when it was asked for.
        let in_turn = match given {
            Given::Wrote => self.replaying || answered.is_some(),
            _ => matches!(answered, Some((_, false))),
        };
        if in_turn && !prop.is_plain() {
            // It has more than the late answers that are held.
            self.held.retain(|later| !matches!(later, Later::Given { given: Given::Answered, .. }));
        }
        let waits = self.held.iter().any(|later| matches!(later, Later::Given { .. }));
        let answers = in_turn && (prop.is_plain() || !waits);
        let submits = self.held.iter().any(|later| self.sends(later));
        let holds = waits || submits || !prop.is_plain() || given == Given::Wrote;
        if self.held.waits() && given != Given::Known && !answers && holds {
            return self.hold_text(prop, given);
        }
        self.edits.give(prop);
        self.settled(cx);
    }

    fn hold_text(&mut self, prop: &FieldText, given: Given) {
        let text = prop.clone();
        // A kept text has all that the ones in front of it had.
        let replaying = self.replaying && !prop.is_plain();
        if let Some(Later::Given { text: held, given: was }) = self.held.iter_mut().last() {
            *held = text;
            *was = if *was == Given::Wrote { *was } else { given };
            return;
        }
        let queued = self.held.iter_mut().filter_map(|later| match later {
            Later::Given { text, .. } => Some(text),
            _ => None,
        });
        match queued.last().filter(|_| replaying) {
            Some(held) => *held = text,
            None => self.held.hold(Later::Given { text, given }),
        }
    }

    /// Has the app's text in the field, unless an input method composes there, and the app told of what came of it.
    fn settled(&mut self, cx: &mut App) {
        if self.marked.is_none()
            && let Some(number) = self.settle()
        {
            self.report(number, None, cx);
        }
    }

    /// The user may edit from now on, or not. What the user did before that keeps its effect.
    fn allow(&mut self, editable: bool) {
        if std::mem::replace(&mut self.allowed, editable) == editable {
            return;
        }
        match self.held.waits() {
            true => self.held.hold(Later::Allow(editable)),
            false => self.editable = editable,
        }
    }

    /// Gives what the user did a number, and has the app's text in the field if one waits. `None` when that left
    /// the app nothing to hear.
    fn settle(&mut self) -> Option<EditNumber> {
        let edit = self.edits.edit(std::mem::take(&mut self.changes));
        // A submit that waits for the composed text was asked for before the app gave this.
        if self.submitting > 0 && self.edits.waits() == Some(Given::Answered) {
            return edit;
        }
        let Some(shown) = self.edits.take() else { return edit };
        self.show(&shown);
        shown.report
    }

    fn show(&mut self, shown: &Shown) {
        // Undo would bring back a message that is gone, also when the user has emptied the field since.
        let sent = shown.own.is_some() && self.undo.iter().chain(&self.redo).any(|step| step.sent);
        if self.text == *shown.text && !sent {
            return;
        }
        let Some(typed) = shown.own else {
            let (before, undo) = (self.text.clone(), std::mem::take(&mut self.undo));
            self.adopt(&shown.text);
            self.undo = undo;
            return self.join(before);
        };
        self.adopt(&shown.text);
        self.undo.clear();
        self.redo.clear();
        if typed < shown.text.len() {
            let before = Selection { range: typed..typed, ..Default::default() };
            self.record(typed, String::new(), &shown.text[typed..], before);
            self.ends_step();
        }
    }

    /// Makes the last undo step one with what the app has made of the text `before`.
    fn join(&mut self, before: String) {
        let after = self.selection();
        self.redo.clear();
        let Some(step) = self.undo.last_mut() else { return };
        let range = step.at..step.at + step.inserted.len();
        if before.get(range.clone()) != Some(&step.inserted) {
            return self.undo.clear();
        }
        let mut start = before;
        start.replace_range(range, &step.removed);
        if start == self.text {
            self.undo.pop();
            return;
        }
        let (range, len) = nd_ui::styled_text::changed_range(&start, &self.text);
        step.at = range.start;
        step.inserted = self.text[range.start..range.start + len].to_owned();
        step.removed = start[range].to_owned();
        step.after = after;
    }

    /// What is typed from now on is another undo step.
    fn ends_step(&mut self) {
        if let Some(last) = self.undo.last_mut() {
            last.open = false;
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

    /// Lets go of every submit that waits, for the text or what goes with it is not there, and tells the app.
    fn drop_submits(&mut self, why: Unsent, cx: &mut App) {
        let dropped = self.let_go();
        if let Some(sink) = &self.sink {
            (0..dropped).for_each(|_| sink.send(NotSubmitted { why }, cx));
        }
    }

    /// Takes the submits that wait away, and says how many there were.
    fn let_go(&mut self) -> usize {
        let mut dropped = std::mem::take(&mut self.submitting);
        let mut held = std::mem::take(&mut self.held);
        held.retain(|later| {
            let submits = self.sends(later);
            dropped += usize::from(submits);
            !submits
        });
        self.held = held;
        if matches!(self.commit, Commit::Text) { dropped } else { 0 }
    }

    fn sends(&self, later: &Later) -> bool {
        matches!(later, Later::Submit) || matches!(later, Later::Key(ks) if self.submits(ks))
    }

    /// The app's own submit, for its send button. It has its turn behind what is held by now, and in front of what
    /// comes later.
    pub fn request(&mut self) {
        let Some(sink) = &self.sink else { return };
        if !self.enabled {
            return sink.tell(NotSubmitted { why: Unsent::Disabled });
        }
        if !self.held.waits() {
            self.requested = Some(self.held.expect(Later::Paste { at: None, files: false, item: Ok(None) }));
        }
        self.held.hold(Later::Submit);
    }

    /// The field was taken away.
    pub fn gone(&mut self) {
        let dropped = self.let_go();
        if let Some(sink) = &self.sink {
            (0..dropped).for_each(|_| sink.tell(NotSubmitted { why: Unsent::Gone }));
        }
    }

    /// Has `text`, as the app's.
    #[cfg(test)]
    fn start(&mut self, text: &str) {
        self.edits.give(&text.to_owned().into());
        self.settle();
    }

    fn adopt(&mut self, prop: &SharedString) {
        self.dirty = false;
        if self.text != prop.as_ref() {
            let (old, new_len) = nd_ui::styled_text::changed_range(&self.text, prop);
            self.held.iter_mut().for_each(|later| later.shift(&old, new_len));
            let selected = [self.selected.start, self.selected.end].map(|at| caret_after(&self.text, prop, at));
            self.selected = selected[0]..selected[1];
            self.text = prop.to_string();
            self.suggested = false;
            self.doc.edit(&self.text, old.clone(), new_len);
            self.undo.clear();
            self.redo.clear();
        }
    }

    /// Replaces `range` with `new` in the text and the paragraphs, nothing more.
    fn splice(&mut self, range: Range<usize>, new: &str) {
        self.changed(range.clone(), new, false);
        self.swap(range, new);
    }

    fn swap(&mut self, range: Range<usize>, new: &str) {
        self.held.iter_mut().for_each(|later| later.shift(&range, new.len()));
        self.text.replace_range(range.clone(), new);
        self.suggested = false;
        if self.multiline {
            self.doc.edit(&self.text, range, new.len());
        }
    }

    /// With `back`, undo or redo does it.
    fn changed(&mut self, range: Range<usize>, new: &str, back: bool) {
        if matches!(self.commit, Commit::Text) {
            self.changes.push(Change { range, text: new.to_owned(), back });
        }
    }

    /// Remembers an edit for undo, folding it into the last step when it is more typing right
    /// after it.
    fn record(&mut self, at: usize, removed: String, inserted: &str, before: Selection) {
        let after = self.selection();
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
            last.after = after;
            last.when = now;
            return;
        }
        let open = removed.is_empty() && !inserted.contains('\n');
        self.undo.push(Step {
            at,
            removed,
            inserted: inserted.to_owned(),
            before,
            after,
            when: now,
            open,
            sent: false,
        });
    }

    /// Undoes (`back`) or redoes the last step, and reports the text. False with nothing to
    /// undo or redo, so the key goes on to the app.
    fn step(&mut self, back: bool, cx: &mut App) -> bool {
        if !self.editable || self.marked.is_some() {
            return false;
        }
        let Some(step) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return false };
        let (gone, put) = if back { (&step.inserted, &step.removed) } else { (&step.removed, &step.inserted) };
        let range = step.at..step.at + gone.len();
        self.changed(range.clone(), put, true);
        self.swap(range, put);
        let Selection { range, reversed, suggested } = if back { &step.before } else { &step.after }.clone();
        self.select(range, reversed);
        self.suggested = suggested;
        self.reveal = true;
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
            let before = self.selection();
            self.splice(range.clone(), &text);
            self.select_within(selection.start + start..selection.end + start);
            // Its own undo step, even straight after typing.
            let when = nd_core::time::Instant::now();
            let after = self.selection();
            self.undo.push(Step {
                at: range.start,
                removed,
                inserted: text,
                before,
                after,
                when,
                open: false,
                sent: false,
            });
            self.redo.clear();
            self.edited(cx);
        } else {
            self.select_within(selection.start + start..selection.end + start);
        }
        self.reveal = true;
        true
    }

    /// A click on the task box over `run`: the styler ticks or clears it, and the selection
    /// stays where it was.
    fn toggle_task(&mut self, run: Range<usize>, cx: &mut App) -> bool {
        let (before, steps) = (self.selection(), self.undo.len());
        self.selected = run;
        let toggled = self.styled_edit(EditKey::Toggle, cx);
        self.select_within(before.range.clone());
        self.reversed = before.reversed;
        self.reveal = false;
        let after = self.selection();
        if let Some(step) = self.undo.get_mut(steps) {
            (step.before, step.after) = (before, after);
        }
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

    fn selection(&self) -> Selection {
        Selection { range: self.selected.clone(), reversed: self.reversed, suggested: self.suggested }
    }

    /// Selects `range`. An ending that was suggested is the user's own text from here on.
    fn select(&mut self, range: Range<usize>, reversed: bool) {
        self.selected = range;
        self.reversed = reversed;
        self.suggested = false;
    }

    fn select_within(&mut self, range: Range<usize>) {
        let end = self.text.len();
        self.select(range.start.min(end)..range.end.min(end), false);
    }

    fn move_to(&mut self, offset: usize) {
        self.select(offset..offset, false);
        self.reveal = true;
    }

    fn select_to(&mut self, offset: usize) {
        self.suggested = false;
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

    /// Replaces the composed text, or else the selection, with `text`, along with this many bytes on each
    /// side of it. Without a text the selection stays, unless it is an ending that a combo box suggested: that
    /// goes with what it followed. A character that is cut in half stays.
    fn surround(&mut self, before: usize, after: usize, text: Option<&str>, cx: &mut App) {
        fn whole(chars: impl Iterator<Item = char>, bytes: usize) -> usize {
            chars
                .scan(0, |end, c| {
                    *end += c.len_utf8();
                    (*end <= bytes).then_some(*end)
                })
                .last()
                .unwrap_or(0)
        }
        let inner = self.marked.clone().unwrap_or(self.selected.clone());
        let range = inner.start - whole(self.text[..inner.start].chars().rev(), before)
            ..inner.end + whole(self.text[inner.end..].chars(), after);
        if text.is_some() || self.marked.is_some() || self.suggested {
            self.replace(range, text.unwrap_or_default(), cx);
        } else if range != inner {
            let kept = self.text[inner].to_owned();
            self.put(range, &kept, Some(self.reversed), cx);
        }
    }

    /// Replaces `range` with `new`, leaving the caret after it, and reports the edit.
    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut App) {
        self.put(range, new, None, cx);
    }

    /// [`Editor::replace`], or with `keeps`, `new` was selected before, in this direction, and still is.
    fn put(&mut self, range: Range<usize>, new: &str, keeps: Option<bool>, cx: &mut App) {
        if !self.editable {
            return;
        }
        let mut new = if self.multiline { new.to_owned() } else { new.replace(['\n', '\r'], " ") };
        let mut before = self.selection();
        let mut removed = self.text[range.clone()].to_owned();
        // Composition ends: undo puts back what it replaced, and the selection that was.
        if let Some((at, original, selection)) = self.composing.take() {
            let composed = self.marked.clone().unwrap_or(at..at);
            let ends = self.marked.is_some() || self.selected == composed;
            if ends && range.start <= composed.start && composed.end <= range.end {
                removed.replace_range(composed.start - range.start..composed.end - range.start, &original);
                before = selection;
            }
        }
        let mut changed = removed != new;
        self.splice(range.clone(), &new);
        self.marked = None;
        let mut at = range.start;
        let end = at + new.len();
        match keeps {
            Some(reversed) => {
                self.select(at..end, reversed);
                self.reveal = true;
            }
            None => self.move_to(end),
        }
        if keeps.is_none() && self.completes && end == self.text.len() && !new.is_empty() {
            let typed = self.text[..at].to_owned();
            // The suggestion is there as the app writes it, which can be other letters than those typed.
            if self.complete() {
                removed.insert_str(0, &typed);
                (at, new, changed) = (0, self.text.clone(), true);
            }
        }
        if changed {
            self.record(at, removed, &new, before);
            self.edited(cx);
        }
    }

    /// Composition ends with its text where it is.
    fn unmark(&mut self, cx: &mut App) {
        let Some(marked) = self.marked.take() else { return };
        if let Some((at, original, before)) = self.composing.take() {
            let composed = self.text[marked].to_owned();
            if composed != original {
                self.record(at, original, &composed, before);
            }
        }
        self.edited(cx);
    }

    /// Takes the first suggestion the typed text starts (ignoring case), selecting what it added.
    /// Says whether there is one.
    fn complete(&mut self) -> bool {
        let typed = self.text.to_lowercase();
        let Some(option) =
            self.options.iter().find(|o| o.to_lowercase().starts_with(&typed) && o.len() > self.text.len())
        else {
            return false;
        };
        let typed_chars = self.text.chars().count();
        let start = option.char_indices().nth(typed_chars).map_or(option.len(), |(i, _)| i);
        let option = option.to_string();
        let (range, len) = nd_ui::styled_text::changed_range(&self.text, &option);
        self.changed(range.clone(), &option[range.start..range.start + len], false);
        self.text = option;
        self.select(start..self.text.len(), false);
        self.suggested = true;
        true
    }

    fn edited(&mut self, cx: &mut App) {
        self.editing = true;
        if matches!(self.commit, Commit::Parse(_)) {
            self.dirty = true;
            return;
        }
        if let Some(number) = self.settle() {
            self.report(number, None, cx);
        }
    }

    /// The app was sent something it can change the text for.
    fn ask(&mut self, submitted: bool) {
        self.asked = self.sink.as_ref().map(|sink| (sink.answers(), submitted));
    }

    fn submit(&mut self, cx: &mut App) {
        match &self.commit {
            Commit::Text => {
                if let Some(number) = self.edits.edit(std::mem::take(&mut self.changes)) {
                    self.report(number, None, cx);
                }
                let submitted = self.edits.submitted(self.draft, self.pasted.clone());
                if let Some(sink) = &self.sink {
                    sink.send(submitted, cx);
                }
                self.ends_step();
                self.undo.iter_mut().chain(&mut self.redo).for_each(|step| step.sent = true);
                self.ask(true);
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
            self.select(at(r.start)..at(r.end.max(r.start)), false);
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
                    self.adopt(&prop);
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
                self.select(0..self.text.len(), false);
            }
            "c" | "x" if shortcut => {
                if !self.secure && !self.selected.is_empty() {
                    if !copy(self.text[self.selected.clone()].to_owned(), cx) {
                        // What was typed behind it counts on a clipboard and a field that are not there.
                        self.drop_submits(Unsent::NotCopied, cx);
                        self.held.retain(|later| {
                            let of_app = matches!(later, Later::Write(_) | Later::Given { .. } | Later::Allow(_));
                            of_app || matches!(later, Later::Focus(_) | Later::Unmark)
                        });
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
        !self.composes() && shortcut && ks.key == "v"
    }

    /// Whether the field uses `ks`, for a key that is held and cannot be tried.
    fn uses(&self, ks: &Keystroke) -> bool {
        if self.composes() {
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

    /// What the input method composes by the last of its input that is held: nothing once that ends it.
    fn held_composition(&self) -> Option<&str> {
        self.held.iter().rev().find_map(|later| match later {
            Later::Mark { text, .. } => Some(text.as_str()),
            Later::Insert { .. } | Later::Surround { .. } | Later::Unmark => Some(""),
            _ => None,
        })
    }

    /// Whether an input method composes, with what is held.
    fn composes(&self) -> bool {
        self.held_composition().map_or(self.marked.is_some(), |text| !text.is_empty())
    }

    /// The composed text that is held, where the input method takes it to be: at the caret.
    fn held_mark(&self) -> Option<Range<usize>> {
        let text = self.held_composition()?;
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
        self.composed(cx);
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
                self.composed(cx);
                Replayed::Input
            }
        }
    }

    /// Once no text is composed any more, the submits that waited for that go with what it came to. A text of the
    /// app's own goes in before them, and its answer to an edit behind them.
    fn composed(&mut self, cx: &mut App) {
        if self.marked.is_some() {
            return;
        }
        for submits in [0, self.submitting] {
            for _ in 0..submits {
                self.submit(cx);
            }
            self.submitting -= submits;
            if self.edits.waits().is_some() && self.composing.is_none() {
                self.settled(cx);
            }
        }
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
            Later::Unmark => self.unmark(cx),
            Later::Surround { before, after, text } => self.surround(before, after, text.as_deref(), cx),
            Later::Press { at, clicks, extend } => {
                let at = within(self, at);
                if clicks >= 3 {
                    self.select(self.line_start(at)..self.line_end(at), false);
                } else if clicks == 2 {
                    let (start, end) = (self.previous_word(self.next_boundary(at)), self.next_word(at));
                    self.select(start..end.max(start), false);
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
            Later::Submit if self.marked.is_some() => self.submitting += 1,
            Later::Submit => self.submit(cx),
            Later::Given { text, given } => {
                // Which edits a string answers shows only when it comes.
                match text.is_plain() {
                    true => self.edits.give_as(&text, given),
                    false => drop(self.edits.give(&text)),
                }
                self.settled(cx);
            }
            Later::Allow(editable) => self.editable = editable,
            Later::Write(text) => {
                let known = self.synced.as_ref() == Some(&text);
                self.adopt(&text);
                // The app has since taken the value of the input in front of this.
                if !known {
                    self.dirty = true;
                    self.commit(cx);
                }
            }
        }
    }

    fn report(&mut self, number: EditNumber, index: Option<usize>, cx: &mut App) {
        debug_assert_eq!(self.edits.text(), self.text);
        let Some(sink) = &self.sink else { return };
        sink.send(self.edits.report(number), cx);
        if let Some(index) = index {
            sink.send(SelectChanged { index }, cx);
        }
        self.ask(false);
    }

    /// A control beside the text replaces it.
    fn set(&mut self, text: SharedString, index: Option<usize>, cx: &mut App) {
        // Steps from before would not fit the new text.
        self.undo.clear();
        self.redo.clear();
        self.marked = None;
        self.composing = None;
        // The app's text that waits for a composition to end is part of what this replaces.
        if self.edits.waits().is_some() {
            self.settle();
        }
        self.splice(0..self.text.len(), &text);
        self.move_to(text.len());
        let number = self.settle().unwrap_or_else(EditNumber::next);
        self.report(number, index, cx);
    }

    /// Composes `text` over `range`. Composition is provisional: the app hears the text once it is
    /// committed.
    fn mark(&mut self, range: Range<usize>, text: &str, selected: Option<Range<usize>>) {
        if !self.editable {
            return;
        }
        if self.marked.is_none() {
            let original = self.text[range.clone()].to_owned();
            self.composing = Some((range.start, original, self.selection()));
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
        self.select(caret, false);
        self.reveal = true;
    }

    /// Hands pasted files to the app. A submit behind them goes only when they have got there.
    fn paste_files(&mut self, files: Result<Vec<std::path::PathBuf>, FilesUnread>, cx: &mut App) {
        let takes = self.takes_files && self.editable;
        if !takes {
            return self.drop_submits(Unsent::Changed, cx);
        }
        if files.is_err() {
            self.drop_submits(Unsent::FilesUnread, cx);
        }
        self.attached = true;
        let files = FilesPasted::new(files);
        self.pasted.push(nd_components::forms::Pasted::Files(files.clone()));
        if let Some(sink) = &self.sink {
            sink.send(files, cx);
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
            let images = ImagesPasted::new(images);
            self.pasted.push(nd_components::forms::Pasted::Images(images.clone()));
            if let Some(sink) = &self.sink {
                sink.send(images, cx);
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
        match e.held_composition() {
            Some(_) => e.held_mark(),
            None => e.marked.as_ref().map(|r| e.range_to_utf16_units(r)),
        }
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

    // Counted in the text as it is once the input has its turn, and here, so that a secure field shows it to nobody.
    fn replace_surrounding_text(
        &mut self,
        before: usize,
        after: usize,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut e = self.0.borrow_mut();
        e.picker_from = None;
        e.act(Later::Surround { before, after, text: text.map(str::to_owned) }, cx);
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
        let e = self.0.borrow();
        e.editable && e.allowed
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

pub(crate) fn takes_text(kind: NodeKind) -> bool {
    let NodeKind::Widget(kind) = kind else { return false };
    super::is::<TextFieldKind>(kind) || super::is::<TextAreaKind>(kind) || super::is::<ComboBoxKind>(kind)
}

/// The editor of a drawn control that is a text field.
pub(crate) fn editor_of(state: &Rc<dyn Any>) -> Option<Rc<std::cell::RefCell<Editor>>> {
    state.clone().downcast().ok()
}

/// What the builders below share: which editor, which prop text, how it behaves.
pub(crate) struct Field {
    pub multiline: bool,
    pub secure: bool,
    pub editable: bool,
    pub enabled: bool,
    pub text: FieldText,
    /// What goes with the text ([`TextArea::draft`]).
    pub draft: DraftId,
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
    if !b.ghost {
        let asked = b.backend.submits.borrow_mut().remove(&id).unwrap_or(0);
        (0..asked).for_each(|_| editor.borrow_mut().request());
        let requested = editor.borrow_mut().requested.take();
        if let Some(place) = requested {
            follow(Rc::downgrade(&editor), place, Box::pin(std::future::ready(Ok(None))), cx);
        }
    }
    (ctl, editor)
}

/// Brings the editor up to date with this build's props. Leaving the field ends a composition,
/// commits a parsed value and closes suggestions.
pub(crate) fn prepare(ctl: &Ctl, editor: &Rc<std::cell::RefCell<Editor>>, f: &Field, cx: &mut App) {
    let mut e = editor.borrow_mut();
    e.this = Rc::downgrade(editor);
    e.sink = Some(ctl.sink.clone());
    e.secure = f.secure;
    e.enabled = f.enabled;
    e.allow(f.editable && f.enabled);
    e.options = f.options.clone();
    e.completes = f.completes;
    if !f.enabled {
        e.drop_submits(Unsent::Disabled, cx);
    }
    if !ctl.focused {
        // What is composed stays, as text the user wrote.
        if e.composes() {
            e.act(Later::Unmark, cx);
        }
        // What is held can be a Return, or text for the commit.
        if !e.held.waits() {
            e.commit(cx);
        }
        e.open = false;
        e.selecting = false;
    }
    e.sync(&f.text, f.draft, cx);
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

/// Reads the files of the clipboard where GPUI's own reader does not say that it missed one. `None` when it has
/// none.
pub struct ClipboardFiles(pub fn() -> Option<Result<Vec<std::path::PathBuf>, FilesUnread>>);

impl gpui::Global for ClipboardFiles {}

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
    if !files {
        let read = nd_gpui::read_plain_clipboard(cx);
        return Box::pin(async move { Ok(read.await) });
    }
    if let Some(ClipboardFiles(native)) = cx.try_global()
        && let Some(files) = native()
    {
        let files = files.map(|paths| gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(paths.into())));
        return Box::pin(async move { files.map(|files| Some(ClipboardItem { entries: vec![files] })) });
    }
    let read = cx.read_files_from_clipboard_async();
    Box::pin(async move {
        match read.await {
            Err(gpui::ClipboardReadError::Incomplete) => Err(FilesUnread),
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
        draft: DraftId::default(),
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
        field = field.aria_value(p.text.text().clone());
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
        draft: p.draft,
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
        .aria_value(p.text.text().clone())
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
        draft: DraftId::default(),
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
        .aria_value(p.text.text().clone())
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
        text: text.into(),
        draft: DraftId::default(),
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

#[cfg(all(test, target_os = "linux"))]
mod input_method;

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
        let mut c = Composing::open();
        c.late();
        c.insert("h");
        c.insert("i");
        c.compose("\u{b4}");
        for text in ["h", "hi"] {
            c.hears(1);
            assert_eq!(c.chat(|chat| chat.draft.text.to_string()), text);
            assert_eq!((c.shown(), c.editor.borrow().marked.clone()), ("hi\u{b4}".to_owned(), Some(2..4)), "{text}");
        }
        c.insert("\u{e9}");
        assert_eq!(c.shown(), "hi\u{e9}");
        c.hears(1);

        c.compose("\u{b4}");
        for text in ["Reset", ""] {
            c.change(|chat| chat.draft.text.set(text));
            assert_eq!(c.shown(), "hi\u{e9}\u{b4}", "the app's text waits");
        }
        c.insert("\u{f3}");
        assert_eq!((c.shown(), c.editor.borrow().selected.clone()), ("\u{f3}".to_owned(), 2..2));
        c.hears(1);
        assert_eq!(c.chat(|chat| chat.draft.text.to_string()), "\u{f3}", "the app hears what stayed");

        c.compose("\u{b4}");
        c.change(|chat| chat.draft.text.set(""));
        c.compose("");
        assert_eq!(c.shown(), "", "nothing came of the accent");
        let writes: [fn(&mut Chat, &'static str); 2] =
            [|chat, text| chat.draft.text.set(text), |chat, text| chat.draft.text = text.into()];
        for write in writes {
            c.compose("k");
            c.change(|chat| write(chat, "Reset"));
            c.change(|chat| write(chat, "Other"));
            c.insert("\u{304b}");
            c.hears(9);
            assert_eq!(
                (c.shown(), c.chat(|chat| chat.draft.text.to_string())),
                ("Other\u{304b}".to_owned(), "Other\u{304b}".to_owned())
            );
        }
    }

    #[test]
    fn the_answer_to_a_value_leaves_the_next_one_alone() {
        headless().update(|cx| {
            let mut e = Editor::new(false, Commit::Parse(Rc::new(|text| Some(Box::new(text.to_owned())))));
            e.sync(&"1".into(), DraftId::default(), cx);
            e.committed = true;
            e.act(Later::Insert { range: None, text: "7".into() }, cx);
            let typed = e.text.clone();
            e.sync(&"5".into(), DraftId::default(), cx);
            assert_eq!(e.text, typed);
            e.sync(&"6".into(), DraftId::default(), cx);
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
    fn a_refused_cut_lets_the_focus_and_the_apps_value_through() {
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

    #[derive(Default)]
    struct Chat {
        draft: nd_components::media::Draft,
        disabled: bool,
        /// There is no composer.
        closed: bool,
        /// The app writes every text in capitals, and takes no hash.
        capitals: bool,
        /// Events wait here for [`Composing::hears`].
        late: bool,
        owed: std::collections::VecDeque<nd_components::media::ComposerEvent>,
        sent: Vec<(String, usize)>,
        /// What came of each request.
        ends: Vec<Result<nd_components::media::Outgoing, Unsent>>,
    }

    impl Chat {
        fn hear(&mut self, event: &nd_components::media::ComposerEvent) {
            use nd_components::media::ComposerEvent;
            let end = self.draft.apply(event);
            if let (ComposerEvent::Edited(edit), true) = (event, self.capitals) {
                self.draft.text.answer(edit, edit.text.to_uppercase().replace('#', ""));
            }
            if let Some(Ok(sent)) = &end {
                self.sent.push((sent.text.clone().unwrap_or_default().to_string(), sent.attachments.len()));
            }
            self.ends.extend(end);
        }
    }

    impl nd_ui::Render for Chat {
        fn render(&mut self, _: &mut nd_ui::Window, cx: &mut nd_ui::Context<Self>) -> impl nd_ui::IntoElement {
            use nd_components::media::{ComposerEvent, composer};
            use nd_ui::ParentElement as _;
            nd_ui::div().children((!self.closed).then(|| {
                composer("chat", &self.draft).disabled(self.disabled).on_event(cx.listener(
                    |this, event: &ComposerEvent, _, cx| {
                        if this.late {
                            return this.owed.push_back(event.clone());
                        }
                        this.hear(event);
                        cx.notify();
                    },
                ))
            }))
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
                        let view = cx.new(|_| Chat::default());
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
            let mut c = Self { cx, host, window, chat, editor, reads, hurry: false };
            c.focus();
            c
        }

        /// Input goes to the field, which loses the focus when it is disabled.
        fn focus(&mut self) {
            let focused = self.editor.borrow().sink.as_ref().map(|sink| sink.focus.clone()).expect("a sink");
            let Some(window) = self.host.window_handle(self.window) else { return };
            let has = self.cx.update(|cx| window.update(cx, |_, window, _| focused.is_focused(window)));
            if !has.expect("the window") {
                self.cx.update(|cx| {
                    self.host.update(cx, |app| {
                        app.blur(self.window);
                        app.focus_id(self.window, "chat.field");
                    });
                });
                self.settle();
            }
        }

        fn shown(&self) -> String {
            self.editor.borrow().text.clone()
        }

        /// The app gets to its events only in [`Self::hears`] from now on.
        fn late(&mut self) {
            self.change(|chat| chat.late = true);
        }

        /// The app gets to so many of its events.
        fn hears(&mut self, count: usize) {
            self.change(|chat| {
                for _ in 0..count {
                    let Some(event) = chat.owed.pop_front() else { return };
                    chat.hear(&event);
                }
            });
        }

        /// The app hears what the field reported, and its answer is drawn.
        fn settle(&mut self) {
            for _ in 0..3 {
                self.cx.run_until_parked();
                self.cx.update(|cx| self.host.draw(cx));
            }
        }

        fn in_window(&mut self, f: impl FnOnce(&Shared, &mut Window, &mut App)) {
            let Some(handle) = self.host.window_handle(self.window) else { return };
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

        fn submit(&mut self) -> bool {
            let mounted = self.cx.update(|cx| self.host.update(cx, |app| app.submit_id(self.window, "chat.field")));
            if !self.hurry {
                self.settle();
            }
            mounted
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
            self.focus();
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

    /// Return or a click on the button, whatever becomes of it: one message with all it had, or one reason.
    #[test]
    fn every_request_ends_once() {
        type Change = (&'static str, fn(&mut Composing), Result<(), Unsent>);
        let changes: [Change; 14] = [
            ("nothing", |_| {}, Ok(())),
            ("a text", |c| c.change(|chat| chat.draft.text = "new".into()), Err(Unsent::Changed)),
            (
                "a text and the old one",
                |c| {
                    c.change(|chat| chat.draft.text = "new".into());
                    c.change(|chat| chat.draft.text = "hi".into());
                },
                Err(Unsent::Changed),
            ),
            ("the same text", |c| c.change(|chat| chat.draft.text.set("hi")), Err(Unsent::Changed)),
            ("another file", |c| c.change(|chat| chat.draft.attach("/tmp/after")), Err(Unsent::Changed)),
            ("no file", |c| c.change(|chat| chat.draft.attachments.clear()), Err(Unsent::Changed)),
            ("another draft", |c| c.change(|chat| chat.draft = Default::default()), Err(Unsent::Changed)),
            ("disabled", |c| c.change(|chat| chat.disabled = true), Err(Unsent::Disabled)),
            (
                "disabled for a while",
                |c| {
                    c.change(|chat| chat.disabled = true);
                    c.change(|chat| chat.disabled = false);
                },
                Err(Unsent::Disabled),
            ),
            ("unmounted", |c| c.change(|chat| chat.closed = true), Err(Unsent::Gone)),
            (
                "mounted anew",
                |c| {
                    c.change(|chat| chat.closed = true);
                    c.change(|chat| chat.closed = false);
                },
                Err(Unsent::Gone),
            ),
            (
                "its window closed",
                |c| {
                    c.cx.update(|cx| c.host.update(cx, |app| app.close_window(c.window)));
                    c.settle();
                },
                Err(Unsent::Gone),
            ),
            ("unread files", |c| c.answer(0, Err(FilesUnread)), Err(Unsent::FilesUnread)),
            ("a late app", |c| c.late(), Ok(())),
        ];
        for (name, change, end) in changes {
            for (button, composes) in [(false, false), (true, false), (true, true)] {
                let mut c = Composing::open();
                c.insert("hi");
                c.change(|chat| chat.draft.attach("/tmp/before"));
                c.key(PASTE, false);
                if composes {
                    c.compose("k");
                }
                match button {
                    true => assert!(c.submit()),
                    false => c.key("enter", false),
                }
                change(&mut c);
                if !c.reads.0.borrow().is_empty() {
                    c.answer(0, some_files(1));
                }
                if composes {
                    c.insert("\u{304b}");
                }
                c.hears(99);
                let text = if composes { "hi\u{304b}" } else { "hi" };
                let ends = c.chat(|chat| {
                    chat.ends
                        .iter()
                        .map(|end| {
                            end.as_ref().map(|out| (out.text.clone(), out.attachments.len())).map_err(|why| *why)
                        })
                        .collect::<Vec<_>>()
                });
                assert_eq!(
                    ends,
                    [end.map(|()| (Some(text.into()), 2))],
                    "{name}, button: {button}, composes: {composes}"
                );
            }
        }
    }

    #[test]
    fn a_request_that_waits_for_nothing_ends_once_too() {
        let ends = |c: &mut Composing| {
            c.settle();
            c.chat(|chat| chat.ends.iter().map(|end| end.as_ref().err().copied()).collect::<Vec<_>>())
        };
        // The same update of the app's, so the field shows neither.
        let after: [fn(&mut Chat); 2] = [|chat| chat.draft.text = "new".into(), |chat| chat.draft.attach("/tmp/after")];
        for change in after {
            for first in [false, true] {
                let mut c = Composing::open();
                c.insert("hi");
                c.cx.update(|cx| {
                    c.host.update(cx, |app| {
                        if !first {
                            assert!(app.submit_id(c.window, "chat.field"));
                        }
                        c.chat.update(app, |chat, cx| {
                            change(chat);
                            cx.notify();
                        });
                        if first {
                            assert!(app.submit_id(c.window, "chat.field"));
                        }
                    });
                });
                assert_eq!(ends(&mut c), [Some(Unsent::Changed)]);
            }
        }

        let mut c = Composing::open();
        assert!(c.submit());
        assert_eq!(ends(&mut c), [Some(Unsent::Empty)]);
        c.insert("hi");
        c.hurry = true;
        assert!(c.submit() && c.submit());
        assert_eq!(ends(&mut c)[1..], [None, Some(Unsent::Empty)], "a double click sends once");

        let mut c = Composing::open();
        c.insert("hi");
        c.change(|chat| chat.disabled = true);
        assert!(c.submit());
        assert_eq!(ends(&mut c), [Some(Unsent::Disabled)]);

        let mut c = Composing::open();
        c.insert("hi");
        c.key(PASTE, false);
        let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        c.key(select_all, false);
        c.key(if cfg!(target_os = "macos") { "cmd-x" } else { "ctrl-x" }, false);
        assert!(c.submit());
        c.cx.update(|cx| cx.set_global(NoFocus));
        c.answer(0, Ok(None));
        assert_eq!(ends(&mut c), [Some(Unsent::NotCopied)]);

        // The field is not there, or is and has not been drawn.
        let mut c = Composing::open();
        c.change(|chat| chat.closed = true);
        assert!(!c.submit());
        assert_eq!(ends(&mut c), []);
        c.cx.update(|cx| {
            let open = |closed: bool, cx: &mut App| {
                c.host.update(cx, |app| {
                    c.chat.update(app, |chat, cx| {
                        chat.closed = closed;
                        cx.notify();
                    })
                })
            };
            open(false, cx);
            let mounted = c.host.update(cx, |app| app.submit_id(c.window, "chat.field"));
            open(true, cx);
            assert!(mounted, "it is in the tree");
        });
        assert_eq!(ends(&mut c), [Some(Unsent::Gone)]);
    }

    #[test]
    fn a_change_before_a_request_that_is_not_shown_yet_counts_as_one_after_it() {
        let mut c = Composing::open();
        c.insert("hi");
        c.key(PASTE, false);
        c.compose("k");
        c.change(|chat| chat.draft.text = "new".into());
        c.submit();
        c.change(|chat| chat.draft.text = "hi".into());
        c.answer(0, some_files(1));
        c.insert("\u{304b}");
        let left = c.chat(|chat| (chat.sent.clone(), chat.draft.text.to_string()));
        assert_eq!(left, (vec![], "hi\u{304b}".to_owned()));
    }

    /// The app gets to an edit behind the click on Send, and formats it.
    #[test]
    fn a_request_has_the_text_it_was_made_with() {
        use nd_components::media::ComposerEvent;
        let mut c = Composing::open();
        c.late();
        c.insert("hi");
        c.key(PASTE, false);
        assert!(c.submit());
        c.insert("x");
        c.change(|chat| {
            let event = chat.owed.pop_front().expect("the edit");
            chat.hear(&event);
            let ComposerEvent::Edited(edit) = event else { panic!("{event:?}") };
            chat.draft.text.answer(&edit, "HELLO");
        });
        c.answer(0, some_files(1));
        c.hears(99);
        c.hears(99);
        let left = c.chat(|chat| (chat.sent.clone(), chat.draft.text.to_string()));
        assert_eq!(left, (vec![("hi".to_owned(), 1)], "x".to_owned()));
        assert_eq!(c.shown(), "x");
    }

    /// The app answers "hi" while an input method composes behind it, before or after the click on Send.
    #[test]
    fn a_request_that_waits_for_composed_text_has_no_later_answer() {
        use nd_components::media::ComposerEvent;
        for requested_first in [true, false] {
            for commit in ["\u{304b}", ""] {
                let mut c = Composing::open();
                c.late();
                c.insert("hi");
                c.compose("ka");
                if requested_first {
                    assert!(c.submit());
                }
                c.change(|chat| {
                    let event = chat.owed.pop_front().expect("the edit");
                    chat.hear(&event);
                    let ComposerEvent::Edited(edit) = event else { panic!("{event:?}") };
                    chat.draft.text.answer(&edit, "HELLO");
                });
                if !requested_first {
                    assert!(c.submit());
                }
                assert_eq!((c.shown().as_str(), c.chat(|chat| chat.ends.len())), ("hika", 0));
                c.insert(commit);
                c.hears(99);
                c.hears(99);
                let left = c.chat(|chat| (chat.sent.clone(), chat.draft.text.to_string()));
                assert_eq!(left, (vec![(format!("hi{commit}"), 0)], String::new()), "{requested_first}");
                assert_eq!(c.shown(), "");
            }
        }
    }

    /// The app writes while an input method composes, which gives up in the end.
    #[test]
    fn a_request_has_the_apps_own_text_from_before_it() {
        let mut c = Composing::open();
        c.insert("hi");
        c.compose("ka");
        c.change(|chat| chat.draft.text.set("own"));
        assert!(c.submit());
        assert_eq!(c.shown(), "hika");
        c.insert("");
        assert_eq!(c.chat(|chat| chat.sent.clone()), [("own".to_owned(), 0)]);
        assert_eq!(c.shown(), "");
    }

    /// The app is late with the first edit, and in time with what the paste brings.
    #[test]
    fn an_answer_in_time_counts_behind_a_late_one() {
        use nd_components::media::ComposerEvent;
        let mut c = Composing::open();
        c.late();
        c.insert("hi");
        c.key(PASTE, false);
        assert!(c.submit());
        c.change(|chat| {
            let event = chat.owed.pop_front().expect("the edit");
            chat.hear(&event);
            let ComposerEvent::Edited(edit) = event else { panic!("{event:?}") };
            chat.draft.text.answer(&edit, "HELLO");
            (chat.late, chat.capitals) = (false, true);
        });
        assert_eq!(c.shown(), "hi");
        c.answer(0, Ok(Some(ClipboardItem::new_string("p".into()))));
        assert_eq!(c.chat(|chat| chat.sent.clone()), [("HIP".to_owned(), 0)]);
        assert_eq!(c.shown(), "");
    }

    /// It goes as it would if the clipboard had answered at once.
    #[test]
    fn a_paste_in_front_of_a_submit_is_sent_as_the_app_formats_it() {
        for button in [true, false] {
            let mut c = Composing::open();
            c.change(|chat| chat.capitals = true);
            c.insert("hi");
            c.key(PASTE, false);
            match button {
                true => assert!(c.submit()),
                false => c.key("enter", false),
            }
            c.insert("y");
            c.answer(0, Ok(Some(ClipboardItem::new_string("p".into()))));
            assert_eq!(c.chat(|chat| chat.sent.clone()), [("HIP".to_owned(), 0)], "button: {button}");
            assert_eq!(c.shown(), "Y", "button: {button}");
        }
    }

    #[test]
    fn what_is_typed_behind_a_late_send_is_undone_alone() {
        let undo = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
        let mut c = Composing::open();
        c.late();
        c.insert("hi");
        c.key("enter", false);
        c.insert("x");
        c.hears(2);
        assert_eq!(c.shown(), "x");
        c.key(undo, false);
        c.hears(99);
        assert_eq!((c.shown(), c.chat(|chat| chat.sent.clone())), (String::new(), vec![("hi".to_owned(), 0)]));
    }

    #[test]
    fn a_message_that_was_deleted_before_the_clear_is_not_undone() {
        let (undo, redo, all) = match cfg!(target_os = "macos") {
            true => ("cmd-z", "cmd-shift-z", "cmd-a"),
            false => ("ctrl-z", "ctrl-shift-z", "ctrl-a"),
        };
        let cases: [(&[&str], &str); 6] = [
            (&[all, "backspace"], ""),
            (&[undo], ""),
            (&[undo, redo], ""),
            (&[all, "backspace", undo], ""),
            (&["y"], "y"),
            (&[all, "x"], "x"),
        ];
        for (keys, left) in cases {
            let mut c = Composing::open();
            c.late();
            c.insert("old");
            c.key(all, false);
            c.insert("hi");
            c.key("enter", false);
            for key in keys {
                match *key {
                    "x" | "y" => c.insert(key),
                    key => c.key(key, false),
                }
            }
            c.hears(3);
            assert_eq!((c.shown().as_str(), c.chat(|chat| chat.sent.len())), (left, 1), "{keys:?}");
            for key in [undo, undo, redo, redo, undo, undo] {
                c.key(key, false);
                assert!([left, ""].contains(&c.shown().as_str()), "{keys:?} {:?}", c.shown());
            }
            c.hears(99);
            assert_eq!(c.shown(), "", "{keys:?}");
        }
    }

    #[test]
    fn a_text_of_the_apps_keeps_its_place_among_held_input() {
        for own in ["new", "a longer one"] {
            for kept in [true, false] {
                let mut c = Composing::open();
                c.insert("hi");
                c.key(PASTE, false);
                c.insert("x");
                c.key("enter", false);
                c.change(|chat| if kept { chat.draft.text.set(own) } else { chat.draft.text = own.into() });
                c.insert("y");
                c.answer(0, some_files(1));
                c.hears(99);
                assert_eq!(c.chat(|chat| chat.ends.clone()), [Err(Unsent::Changed)]);
                let text = c.chat(|chat| chat.draft.text.to_string());
                // It replaces what is held in front of it as well.
                assert_eq!((c.shown(), text), (format!("{own}y"), format!("{own}y")), "kept: {kept}");
            }
        }
    }

    #[test]
    fn what_was_typed_before_a_field_is_disabled_stays() {
        let mut c = Composing::open();
        c.insert("hi");
        c.key(PASTE, false);
        c.insert("x");
        c.key("enter", false);
        c.insert("y");
        c.change(|chat| chat.disabled = true);
        c.insert("n");
        c.answer(0, some_files(1));
        c.insert("n");
        assert_eq!(c.shown(), "hixy");
        c.change(|chat| chat.disabled = false);
        c.insert("z");
        assert_eq!(c.chat(|chat| chat.ends.clone()), [Err(Unsent::Disabled)]);
        let left = c.chat(|chat| (chat.draft.text.to_string(), chat.draft.attachments.len()));
        assert_eq!(left, ("hixyz".to_owned(), 1));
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

    /// The commit is held behind the click on Send.
    #[test]
    fn a_paste_right_behind_a_commit_is_one() {
        let mut c = Composing::open();
        c.insert("a");
        c.compose("k");
        c.hurry = true;
        assert!(c.submit());
        c.insert("b");
        c.key(PASTE, false);
        c.key("enter", false);
        c.settle();
        c.answer(0, some_files(1));
        assert_eq!(c.chat(|chat| chat.sent.clone()), [("ab".to_owned(), 0), (String::new(), 1)]);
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

    /// Nothing the user typed is lost or there twice, and each request ends once: in the message as it was when the
    /// user asked for it, or in a reason. Every letter typed is another one, and the app's own texts are digits.
    /// The app hears of it all at once or late, and formats, refuses, clears and writes.
    #[test]
    fn a_message_is_sent_whole_or_not_at_all_whatever_happens_meanwhile() {
        // Four at a time, for each run draws a window some hundred times.
        std::thread::scope(|scope| {
            for first in 0..4 {
                scope.spawn(move || (first..RANDOM_RUNS).step_by(4).for_each(a_random_talk));
            }
        });
    }

    fn a_random_talk(seed: u64) {
        use std::collections::HashSet;
        let mut random = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut below = move |n: u64| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random % n
        };
        let parts = |text: &str, files: &[nd_components::media::Attachment]| {
            let letters = text.to_lowercase();
            let letters = letters.chars().filter(|c| c.is_alphabetic()).map(String::from);
            let files = files.iter().map(|file| file.path.clone().expect("a file").display().to_string());
            letters.chain(files).collect::<Vec<_>>()
        };
        let mut c = Composing::open();
        let (capitals, late) = (below(3) == 0, below(3) > 0);
        c.change(|chat| (chat.capitals, chat.late) = (capitals, late));
        let mut letters = ('\u{430}'..='\u{44f}').chain('\u{3b1}'..='\u{3c1}').chain('a'..='z');
        // The step in which each letter and file came to be, and those that are gone: the app wrote over them or
        // took them out.
        let mut born: Vec<(String, usize)> = Vec::new();
        let mut gone: HashSet<String> = HashSet::new();
        let (mut pastes, mut composing, mut disabled) = (Vec::new(), None, false);
        // The step of each request, and those of the app's own changes.
        let (mut requests, mut changes): (Vec<usize>, Vec<usize>) = Default::default();
        // The steps in which the app gave a text of its own.
        let mut writes: Vec<usize> = Vec::new();
        // In which step the app got to the end of each request.
        let mut ended: Vec<usize> = Vec::new();
        let mut log = Vec::new();
        for step in 0..60 {
            let last = step >= 50;
            let kind = below(18);
            c.hurry = below(2) == 0 && kind < 9;
            if kind >= 9 {
                // What came in a burst goes in one update each.
                (0..4).for_each(|_| c.settle());
            }
            log.push(format!("{step}: {kind}, {:?}, app {:?}", c.shown(), c.chat(|chat| chat.draft.text.to_string())));
            match kind {
                0..=3 if !disabled && composing.is_none() && !last => {
                    let letter = letters.next().expect("a letter").to_string();
                    let text = if capitals && below(4) == 0 { format!("#{letter}") } else { letter.clone() };
                    c.insert(&text);
                    born.push((letter, step));
                }
                4 if !disabled && composing.is_none() && !last => {
                    c.key(PASTE, false);
                    // The key repeats while its owner has not answered.
                    for _ in 0..below(3) {
                        c.key(PASTE, true);
                    }
                    pastes.push(step);
                }
                5 if !disabled && composing.is_none() => {
                    c.key("enter", false);
                    requests.push(step);
                }
                6 if !disabled => {
                    assert!(c.submit());
                    requests.push(step);
                }
                7 if !disabled => match composing.take() {
                    Some(began) => {
                        let letter = letters.next().expect("a letter").to_string();
                        c.insert(&letter);
                        born.push((letter, began));
                    }
                    None if last => {}
                    None => {
                        c.compose("*");
                        composing = Some(step);
                    }
                },
                8 if !disabled && composing.is_none() => c.key(["home", "end", "left"][below(3) as usize], false),
                9 | 10 if !pastes.is_empty() => {
                    let at = below(pastes.len() as u64) as usize;
                    let made = pastes.remove(at);
                    let answer = match below(6) {
                        0..=2 => {
                            let count = 1 + below(2);
                            let names: Vec<_> = (0..count).map(|n| format!("/tmp/{made}-{n}")).collect();
                            let paths = names.iter().map(std::path::PathBuf::from).collect();
                            born.extend(names.into_iter().map(|name| (name, made)));
                            let files = gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(paths));
                            Ok(Some(ClipboardItem { entries: vec![files] }))
                        }
                        3 => {
                            let letter = letters.next().expect("a letter").to_string();
                            if writes.iter().any(|at| *at > made) {
                                gone.insert(letter.clone());
                            }
                            born.push((letter.clone(), made));
                            Ok(Some(ClipboardItem::new_string(letter)))
                        }
                        4 => Ok(None),
                        // Another application took the clipboard, or this one did not answer.
                        _ => Err(FilesUnread),
                    };
                    log.push(format!("the paste of {made} gives {:?}", answer.as_ref().map(|_| born.last())));
                    assert_eq!(c.reads.0.borrow().len(), pastes.len() + 1, "seed {seed}: {log:#?}");
                    c.answer(at, answer);
                }
                11 => {
                    // It replaces all that was typed by now, also what is held.
                    let digit = ["", "1", "2"][below(3) as usize];
                    let plain = c.chat(|chat| chat.owed.is_empty()) && below(2) == 0;
                    gone.extend(born.iter().filter(|(l, _)| !l.starts_with('/')).map(|(l, _)| l.clone()));
                    writes.push(step);
                    c.change(|chat| if plain { chat.draft.text = digit.into() } else { chat.draft.text.set(digit) });
                    changes.push(step);
                    log.push(format!("the app writes {digit:?}, plain: {plain}"));
                }
                12 => {
                    let name = format!("/tmp/{step}");
                    c.change(|chat| chat.draft.attach(name.clone()));
                    born.push((name, step));
                    changes.push(step);
                }
                13 if c.chat(|chat| !chat.draft.attachments.is_empty()) => {
                    let first = c.chat(|chat| chat.draft.attachments[0].clone());
                    let id = first.id.clone();
                    c.change(|chat| chat.draft.attachments.retain(|file| file.id != id));
                    gone.insert(first.path.expect("a file").display().to_string());
                    changes.push(step);
                }
                14 if composing.is_none() => {
                    disabled = !disabled;
                    c.change(|chat| chat.disabled = disabled);
                }
                15 | 16 => c.hears(1 + below(5) as usize),
                17 => {
                    c.change(|chat| {
                        chat.late = !chat.late;
                        while let Some(event) = chat.owed.pop_front() {
                            chat.hear(&event);
                        }
                    });
                }
                _ => {}
            }
            ended.resize(c.chat(|chat| chat.ends.len()), step);
        }
        c.hurry = false;
        if composing.take().is_some() {
            c.insert("");
        }
        while !c.reads.0.borrow().is_empty() {
            c.answer(0, Ok(None));
        }
        for _ in 0..20 {
            c.hears(usize::MAX);
        }
        let ends = c.chat(|chat| chat.ends.clone());
        ended.resize(ends.len(), usize::MAX);
        let context = format!("seed {seed}, capitals {capitals}: {log:#?} born {born:?} gone {gone:?} {ends:?}");
        assert_eq!(ends.len(), requests.len(), "{context}");

        let mut found: HashSet<String> = HashSet::new();
        for ((end, asked), ended) in ends.iter().zip(&requests).zip(&ended) {
            let Ok(message) = end else { continue };
            assert!(!changes.iter().any(|at| at > asked && at < ended), "changed after {asked}: {context}");
            let sent = parts(message.text.as_deref().unwrap_or_default(), &message.attachments);
            for part in &sent {
                let (_, born) = born.iter().find(|(name, _)| name == part).expect("one of these");
                assert!(born < asked, "{part} came after {asked}: {context}");
            }
            for (name, born) in &born {
                let has = sent.contains(name) || found.contains(name) || gone.contains(name);
                assert!(has || born > asked, "{asked} is without {name}: {context}");
            }
            for part in sent {
                assert!(found.insert(part.clone()), "{part} went twice: {context}");
            }
        }
        let left = c.chat(|chat| (chat.draft.text.to_string(), chat.draft.attachments.to_vec()));
        assert_eq!(c.shown(), left.0, "{context}");
        for part in parts(&left.0, &left.1) {
            assert!(found.insert(part.clone()), "{part} is there twice: {context}");
        }
        for (name, _) in &born {
            assert!(found.contains(name) || gone.contains(name), "{name} is lost: {context}");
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

    #[test]
    fn an_edit_that_does_not_parse_leaves_nothing_to_undo() {
        let mut cx = headless();
        cx.update(|cx| {
            let mut e = Editor::new(false, Commit::Parse(Rc::new(|_| None)));
            e.sync(&"5".into(), DraftId::default(), cx);
            e.replace(0..1, "abcd", cx);
            e.commit(cx);
            assert_eq!(e.text, "5");
            assert!(!e.step(true, cx));
        });
    }

    #[test]
    fn what_was_composed_stays_as_one_undo_step() {
        let mut cx = headless();
        cx.update(|cx| {
            let mut e = Editor::new(false, Commit::Text);
            e.start("a");
            e.mark(1..1, "pq", None);
            e.act(Later::Unmark, cx);
            assert_eq!((e.text.as_str(), e.marked.clone()), ("apq", None));
            assert!(e.step(true, cx));
            assert_eq!(e.text, "a");
        });
    }
}
