//! What a field and its app tell each other about a text that both change.
//!
//! Every edit a field reports has an [`EditNumber`], and a [`FieldText`] says which edit it answers. An answer
//! that is another text than the field has goes in only while the field is still at that edit. Once the user has
//! typed on it is dropped, for the app hears of the later edits too and answers the last one. A text of the app's
//! own replaces whatever the field has. What takes a submitted text away leaves what was typed after the submit.

use std::cell::Cell;
use std::ops::{Deref, Range};
use std::sync::atomic::{AtomicU64, Ordering};

use nd_ui::prelude::SharedString;
use nd_ui::styled_text::changed_range;

use super::{DraftId, Pasted, TextChanged, TextSubmitted, Unsent};

static LAST: AtomicU64 = AtomicU64::new(0);

/// A number above every other. Fields and drafts count together, so a field that is mounted anew, or a second
/// one on the same text, never takes another's number for its own.
pub(crate) fn next_number() -> u64 {
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// Which of the edits and pastes of the application's fields this is. A later one has a higher number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EditNumber(u64);

impl EditNumber {
    /// A number above every one before it. All fields and all drafts of the process count together, so numbers of
    /// one field go up but do not follow each other, and those of two fields can be compared.
    pub fn next() -> Self {
        Self(next_number())
    }
}

impl std::fmt::Display for EditNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

thread_local! {
    /// The last edit that an app's handler was given.
    static HEARD: Cell<EditNumber> = const { Cell::new(EditNumber(0)) };
}

/// The app's handler for this edit runs now.
pub(crate) fn heard(number: EditNumber) {
    HEARD.set(HEARD.get().max(number));
}

/// In an event that no field made: it is of whatever text the app has.
pub(crate) const ANY_WRITE: u64 = u64::MAX;

/// The text of a field, with the last edit the app has taken into it.
///
/// A plain string does for an app that changes its text in the field's `on_change`. Keep the text as a
/// `FieldText` in an app that gets to an edit later, that refuses edits, or that clears what was submitted.
///
/// Each one that is made, from a string as well, and each [`set`](Self::set) is a text of its own. The edits and
/// submits of a field belong to the one it showed when the user made them, and no other takes them.
#[derive(Clone, Debug)]
pub struct FieldText {
    text: SharedString,
    seen: EditNumber,
    /// The last paste of files or pictures the app has taken.
    taken: EditNumber,
    /// Which text of the app's own this is, or was before the edits it has taken.
    write: u64,
    /// That text is what [`Self::submit`] left when it took this edit and those before it from the one with this
    /// write.
    after: Option<(EditNumber, u64)>,
    /// A string the app rendered. Which edits the app has seen is then those it was given before that.
    plain: bool,
}

impl Default for FieldText {
    fn default() -> Self {
        Self::new("")
    }
}

/// The text, and for a kept one also what it answers: an app that refuses an edit changes only that.
impl PartialEq for FieldText {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && self.plain == other.plain
            && (self.plain || (self.seen, self.taken, self.write) == (other.seen, other.taken, other.write))
    }
}

impl FieldText {
    pub fn new(text: impl Into<SharedString>) -> Self {
        let none = EditNumber(0);
        Self { text: text.into(), seen: none, taken: none, write: next_number(), after: None, plain: false }
    }

    /// The text of a field that the app gives a mere string.
    pub(crate) fn plain(text: impl Into<SharedString>) -> Self {
        Self { plain: true, ..Self::new(text) }
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Takes the user's edit.
    pub fn apply(&mut self, edit: &TextChanged) {
        self.answer(edit, edit.text.clone());
    }

    /// Takes the user's edit as `text`, such as a formatted one. An edit from before the last one that was taken
    /// changes nothing: that one has it.
    pub fn answer(&mut self, edit: &TextChanged, text: impl Into<SharedString>) {
        if self.is_of(edit.write) && edit.number >= self.seen {
            self.text = text.into();
            self.saw(edit.number);
        }
    }

    /// Keeps the text as it is, and the field goes back to it.
    pub fn refuse(&mut self, edit: &TextChanged) {
        if self.is_of(edit.write) {
            self.saw(edit.number);
        }
    }

    /// Whether the field had this text when the user made an edit or a submit. Numbers do not tell: a text that was
    /// kept for later is older than the one shown before it.
    fn is_of(&self, write: u64) -> bool {
        write == self.write || write == ANY_WRITE
    }

    /// Takes the text the user submitted, for the app to send, and leaves the field with what was typed since.
    /// The edits before the submit need no answer any more. When this is another text than the one that was
    /// submitted, or has taken a later edit, nothing is sent.
    pub fn submit(&mut self, submitted: &TextSubmitted) -> Result<SharedString, Unsent> {
        if !self.is_of(submitted.write) || self.seen > submitted.edit {
            return Err(Unsent::Changed);
        }
        self.clear_to(submitted.edit);
        Ok(submitted.text.clone())
    }

    /// Takes away what was there up to this edit.
    pub(crate) fn clear_to(&mut self, edit: EditNumber) {
        let from = self.write;
        self.set("");
        self.after = Some((edit, from));
        self.saw(edit);
    }

    /// Replaces the text by one of the app's own, also what the user has typed that the app has not heard of yet.
    /// [`Self::submit`] is what clears a text that was sent.
    pub fn set(&mut self, text: impl Into<SharedString>) {
        self.text = text.into();
        self.write = next_number();
        self.after = None;
    }

    fn saw(&mut self, number: EditNumber) {
        self.seen = self.seen.max(number);
    }

    /// Notes that the app has taken a paste of files or pictures, which a message then does not name
    /// ([`TextSubmitted::pasted`]).
    pub fn took(&mut self, pasted: &Pasted) {
        self.taken = self.taken.max(pasted.number());
    }

    /// Whether it is a mere string, which does not tell a text of the app's own from an answer.
    pub fn is_plain(&self) -> bool {
        self.plain
    }

    /// Changes with every text of the app's own.
    pub(crate) fn writes(&self) -> u64 {
        self.write
    }

    pub(crate) fn seen(&self) -> EditNumber {
        self.seen
    }

    /// The text of an app that has kept count of its own, up to this edit and this paste.
    pub(crate) fn seen_to(&self, edit: EditNumber, paste: EditNumber) -> Self {
        Self { seen: self.seen.max(edit), taken: self.taken.max(paste), ..self.clone() }
    }

    /// Whether the app has taken this paste. It hears of pastes and edits in their order.
    pub fn has(&self, pasted: &Pasted) -> bool {
        pasted.number() <= self.taken.max(self.seen)
    }

    /// What a text that is given after this one is.
    pub fn next(&self, text: &FieldText) -> Given {
        match self == text {
            true => Given::Known,
            false if text.plain || text.write != self.write => Given::Wrote,
            false => Given::Answered,
        }
    }
}

impl Deref for FieldText {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Display for FieldText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl PartialEq<str> for FieldText {
    fn eq(&self, other: &str) -> bool {
        **self == *other
    }
}

impl PartialEq<&str> for FieldText {
    fn eq(&self, other: &&str) -> bool {
        **self == **other
    }
}

/// What a field shows: a string, which answers every edit the app was given before it renders, or a [`FieldText`]
/// that the app keeps, which says itself what it answers.
pub trait ControlledText {
    fn controlled(self) -> FieldText;
}

impl ControlledText for FieldText {
    fn controlled(self) -> FieldText {
        self
    }
}

impl ControlledText for &FieldText {
    fn controlled(self) -> FieldText {
        self.clone()
    }
}

impl ControlledText for &SharedString {
    fn controlled(self) -> FieldText {
        self.clone().controlled()
    }
}

impl ControlledText for &String {
    fn controlled(self) -> FieldText {
        self.clone().controlled()
    }
}

macro_rules! strings {
    ($($from:ty),*) => {$(
        impl From<$from> for FieldText {
            fn from(text: $from) -> Self {
                Self::new(text)
            }
        }

        impl ControlledText for $from {
            fn controlled(self) -> FieldText {
                FieldText { seen: HEARD.get(), ..FieldText::plain(self) }
            }
        }
    )*};
}

strings!(SharedString, String, &'static str, std::sync::Arc<str>);

impl From<&SharedString> for FieldText {
    fn from(text: &SharedString) -> Self {
        text.clone().into()
    }
}

impl From<&String> for FieldText {
    fn from(text: &String) -> Self {
        text.clone().into()
    }
}

impl From<&FieldText> for FieldText {
    fn from(text: &FieldText) -> Self {
        text.clone()
    }
}

/// `text` in place of a range of what the field had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub range: Range<usize>,
    pub text: String,
    /// Undo or redo brings the text back. It was typed when it was first.
    pub back: bool,
}

impl Change {
    /// What made `before` into `after`, for an edit that left the caret behind what it put in. Without the caret a
    /// letter typed beside its like could be either.
    pub fn found(before: &str, after: &str, caret: usize) -> Self {
        let same = |pair: &(char, char)| pair.0 == pair.1;
        let width = |chars: usize, of: &str| of.chars().rev().take(chars).map(char::len_utf8).sum::<usize>();
        let behind = after[caret..].chars().rev().zip(before.chars().rev()).take_while(same).count();
        let behind = width(behind, after);
        let (old, new) = (&before[..before.len() - behind], &after[..after.len() - behind]);
        let front: usize = old.chars().zip(new.chars()).take_while(same).map(|(c, _)| c.len_utf8()).sum();
        Self { range: front..old.len(), text: new[front..].to_owned(), back: false }
    }
}

/// What has to be done with a text of the app's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Given {
    /// Nothing: it was given before, or the field has it.
    Known,
    /// It is what the app made of an edit.
    Answered,
    /// It is a text of the app's own.
    Wrote,
}

/// What the field shows once the app's text is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub text: SharedString,
    /// Where what the user typed after the app's own text begins, and `None` for an answer.
    pub own: Option<usize>,
    /// The app does not know this text, and has to be given it as an edit.
    pub report: Option<EditNumber>,
}

/// A text of the app's that is not in the field yet.
#[derive(Clone, Debug)]
struct Waiting {
    text: FieldText,
    given: Given,
    /// The mark of what is typed since it came.
    since: u64,
}

/// A text that the user has taken out, with its parts.
#[derive(Clone, Debug)]
struct Gone {
    at: usize,
    text: String,
    parts: Vec<(usize, u64)>,
}

/// A field's text, and which edit it is at.
#[derive(Clone, Debug, Default)]
pub struct Edits {
    text: String,
    /// The text again, as lengths, each with the mark it was typed under.
    parts: Vec<(usize, u64)>,
    /// Goes up when the user submits and when a text of the app's has to wait. What is typed from then on is
    /// told by it from what was there.
    mark: u64,
    /// What was taken out since the mark first went up, for undo to bring back.
    gone: Vec<Gone>,
    /// The edit the field is at.
    at: u64,
    /// The app has answered the edits up to here.
    seen: u64,
    write: u64,
    given: Option<FieldText>,
    waiting: Option<Waiting>,
}

impl Edits {
    /// What the field shows.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The user's edit, for the app to hear with this number. `None` when it left the text as it was.
    pub fn edit(&mut self, changes: impl IntoIterator<Item = Change>) -> Option<EditNumber> {
        let before = (self.text.clone(), self.parts.clone());
        for Change { range, text, back } in changes {
            let new = match back {
                true => self.bring_back(&text),
                false => vec![(text.len(), self.mark)],
            };
            let removed = self.text[range.clone()].to_owned();
            self.text.replace_range(range.clone(), &text);
            let (from, to) = (split(&mut self.parts, range.start), split(&mut self.parts, range.end));
            let parts = self.parts.splice(from..to, new.into_iter().filter(|(len, _)| *len > 0)).collect();
            self.bury(Gone { at: range.start, text: removed, parts });
            self.parts.dedup_by(|part, before| {
                let joins = part.1 == before.1;
                before.0 += if joins { part.0 } else { 0 };
                joins
            });
        }
        if self.text == before.0 {
            (self.text, self.parts) = before;
            return None;
        }
        self.at = next_number();
        Some(EditNumber(self.at))
    }

    fn bury(&mut self, gone: Gone) {
        if gone.text.is_empty() || self.mark == 0 {
            return;
        }
        match self.gone.last_mut() {
            // Backspace, letter by letter, which undo can bring back as one.
            Some(last) if gone.at + gone.text.len() == last.at => {
                last.at = gone.at;
                last.text.insert_str(0, &gone.text);
                last.parts.splice(0..0, gone.parts);
            }
            _ => self.gone.push(gone),
        }
    }

    /// The parts of a text that was taken out before. One that is not known is from before the first mark.
    fn bring_back(&mut self, text: &str) -> Vec<(usize, u64)> {
        let found = self.gone.iter().enumerate().rev().find_map(|(index, gone)| Some((index, gone.text.find(text)?)));
        let Some((index, from)) = found.filter(|_| !text.is_empty()) else { return vec![(text.len(), 0)] };
        let gone = &mut self.gone[index];
        gone.text.replace_range(from..from + text.len(), "");
        let start = split(&mut gone.parts, from);
        let end = split(&mut gone.parts, from + text.len());
        let parts = gone.parts.splice(start..end, []).collect();
        if gone.text.is_empty() {
            self.gone.remove(index);
        }
        parts
    }

    /// What the user typed under this mark and later ones.
    fn typed_since(&self, since: u64) -> String {
        let mut start = 0;
        let mut typed = String::new();
        for (len, mark) in &self.parts {
            if *mark >= since {
                typed.push_str(&self.text[start..start + len]);
            }
            start += len;
        }
        typed
    }

    /// What the field shows, submitted with `draft` and `pasted`.
    pub fn submitted(&mut self, draft: DraftId, pasted: Vec<Pasted>) -> TextSubmitted {
        self.mark = self.mark.max(self.at).max(1);
        let edit = EditNumber(self.at);
        TextSubmitted { text: self.text.clone().into(), draft, pasted, edit, write: self.write }
    }

    /// The edit with this number as the app is to hear it, right after it was made.
    pub fn report(&self, number: EditNumber) -> TextChanged {
        TextChanged { text: self.text.clone().into(), number, write: self.write }
    }

    /// The app gives `text`, which counts once [`Self::take`] is called: a field in which an input method
    /// composes waits with that, and only the last text given counts.
    pub fn give(&mut self, text: &FieldText) -> Given {
        let given = self.look(text);
        match (given, &mut self.waiting) {
            (Given::Known, Some(waiting)) if waiting.text == *text => waiting.text = text.clone(),
            // Whatever string comes later was rendered with the edits that are heard by now.
            (Given::Known, None) if self.given.as_ref() == Some(text) => {
                self.write = text.write;
                self.seen = self.seen.max(text.seen.0);
            }
            _ => self.give_as(text, given),
        }
        given
    }

    /// [`Self::give`], for a text that had to wait for its turn, and was looked at when it came.
    pub fn give_as(&mut self, text: &FieldText, given: Given) {
        let same = |waiting: &Waiting| waiting.given == given && waiting.text.write == text.write;
        let since = self.waiting.take().filter(same).map(|waiting| waiting.since);
        if given == Given::Wrote && since.is_none() {
            self.mark = next_number();
        }
        self.waiting = Some(Waiting { text: text.clone(), given, since: since.unwrap_or(self.mark) });
    }

    /// What `text` would be if it were given now.
    pub fn look(&self, text: &FieldText) -> Given {
        let last = self.waiting.as_ref().map(|waiting| &waiting.text).or(self.given.as_ref());
        match () {
            _ if last == Some(text) => Given::Known,
            _ if text.plain && *self.text == **text => Given::Known,
            // A string can only answer what the app has heard since the last one.
            _ if text.plain && text.seen.0.min(self.at) > self.seen => Given::Answered,
            _ if text.plain || text.write != self.write => Given::Wrote,
            // Another text for the edit it answered already is a new answer.
            _ if text.seen.0 > self.seen => Given::Answered,
            _ if text.seen.0 == self.seen && self.given.as_ref().is_some_and(|given| given.text != text.text) => {
                Given::Answered
            }
            _ => Given::Known,
        }
    }

    /// The last paste the app has taken. It hears of pastes and edits in their order.
    pub fn taken(&self) -> EditNumber {
        let last = self.waiting.as_ref().map(|waiting| &waiting.text).or(self.given.as_ref());
        last.map_or(EditNumber(0), |text| text.taken).max(EditNumber(self.seen))
    }

    /// What the text is that was given and not taken yet.
    pub fn waits(&self) -> Option<Given> {
        self.waiting.as_ref().map(|waiting| waiting.given)
    }

    /// Has the app's text in the field, if it is to be there. `None` leaves the field as it is.
    pub fn take(&mut self) -> Option<Shown> {
        let Waiting { text, given, since } = self.waiting.take()?;
        if given != Given::Wrote {
            let (late, same) = (text.seen.0 < self.at, *self.text == *text);
            if given == Given::Known && !text.plain {
                return None;
            }
            // The app can have this string still when it has heard the rest.
            if text.plain && late && !same {
                self.given = None;
                return None;
            }
            (self.write, self.seen) = (text.write, self.seen.max(text.seen.0));
            let shown = text.text.clone();
            self.given = Some(text);
            if late {
                return None;
            }
            self.at = self.seen;
            self.put(&shown, "");
            return (!same).then_some(Shown { text: shown, own: None, report: None });
        }
        // An app that has gone on from the empty text would lose that.
        // What was typed on another text than the submitted one is not of this one either.
        let after = text.after.filter(|(_, from)| text.is_empty() && *from == self.write);
        let since = after.map_or(since, |(edit, _)| edit.0.clamp(1, since));
        let typed = self.typed_since(since);
        // An app that keeps a mere string has it replaced by the edits it has yet to hear of.
        let unheard = !typed.is_empty() || text.plain && text.seen.0 < self.at;
        (self.write, self.seen) = (text.write, text.seen.0);
        self.at = if unheard { next_number() } else { self.seen };
        self.put(&text.text, &typed);
        self.gone.clear();
        let shown = Shown {
            text: self.text.clone().into(),
            own: Some(text.len()),
            report: unheard.then_some(EditNumber(self.at)),
        };
        self.given = Some(text);
        Some(shown)
    }

    fn put(&mut self, text: &str, typed: &str) {
        self.text = format!("{text}{typed}");
        self.parts = [(text.len(), 0), (typed.len(), self.mark)].into_iter().filter(|(len, _)| *len > 0).collect();
    }
}

/// The part that begins at this place in the text.
fn split(parts: &mut Vec<(usize, u64)>, at: usize) -> usize {
    let mut start = 0;
    for index in 0..parts.len() {
        let (len, mark) = parts[index];
        if at <= start {
            return index;
        }
        if at < start + len {
            parts[index].0 = at - start;
            parts.insert(index + 1, (start + len - at, mark));
            return index + 1;
        }
        start += len;
    }
    parts.len()
}

/// Where a caret at `at` in `before` goes in `after`: at the end of what was replaced it stays there, and where
/// something was only added it stays before that.
pub fn caret_after(before: &str, after: &str, at: usize) -> usize {
    let (old, new_len) = changed_range(before, after);
    if at > old.end || at == old.end && !old.is_empty() {
        return at - old.len() + new_len;
    }
    after.floor_char_boundary(at.min(old.start + new_len))
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet, VecDeque};

    use super::*;

    /// A field and an app that keeps its text, with the edits that are on their way.
    #[derive(Default)]
    struct Rig {
        edits: Edits,
        shown: String,
        app: FieldText,
        owed: VecDeque<TextChanged>,
    }

    impl Rig {
        fn new() -> Self {
            let mut rig = Self::default();
            rig.render();
            rig
        }

        fn edit(&mut self, range: Range<usize>, text: &str) {
            self.shown.replace_range(range.clone(), text);
            if let Some(number) = self.edits.edit([Change { range, text: text.into(), back: false }]) {
                self.owed.push_back(self.edits.report(number));
            }
            assert_eq!(self.edits.text(), self.shown);
        }

        fn typed(&mut self, text: &str) {
            for c in text.chars() {
                self.edit(self.shown.len()..self.shown.len(), &c.to_string());
            }
        }

        fn next(&mut self) -> TextChanged {
            self.owed.pop_front().expect("an edit")
        }

        /// The app takes so many edits.
        fn hears(&mut self, count: usize) {
            for _ in 0..count {
                let Some(edit) = self.owed.pop_front() else { return };
                self.app.apply(&edit);
            }
        }

        fn render(&mut self) {
            let app = self.app.clone();
            self.give(&app);
        }

        fn give(&mut self, text: &FieldText) {
            self.edits.give(text);
            let Some(shown) = self.edits.take() else { return };
            self.shown = shown.text.to_string();
            assert_eq!(self.edits.text(), self.shown);
            if let Some(number) = shown.report {
                self.owed.push_back(self.edits.report(number));
            }
        }

        fn submits(&mut self) -> TextSubmitted {
            self.edits.submitted(DraftId::default(), Vec::new())
        }

        /// The app catches up, and both have the same text.
        fn settled(&mut self) -> &str {
            while !self.owed.is_empty() {
                self.hears(1);
                self.render();
            }
            assert_eq!(self.shown, *self.app);
            &self.shown
        }
    }

    #[test]
    fn an_answer_to_an_older_edit_changes_nothing() {
        let mut rig = Rig::new();
        rig.typed("hij");
        for _ in 0..3 {
            rig.hears(1);
            rig.render();
            assert_eq!(rig.shown, "hij");
        }
        // One that comes when a newer one has been given.
        let old = rig.app.clone();
        rig.typed("k");
        rig.hears(1);
        rig.render();
        rig.give(&old);
        assert_eq!(rig.shown, "hijk");
    }

    #[test]
    fn an_answer_counts_only_while_the_field_is_at_its_edit() {
        let mut rig = Rig::new();
        rig.typed("a");
        let first = rig.next();
        rig.app.answer(&first, "A");
        rig.render();
        assert_eq!(rig.shown, "A");
        rig.typed("bc");
        for (answer, at) in [("AB", 0), ("ABC", 1)] {
            let edit = rig.next();
            rig.app.answer(&edit, answer);
            rig.render();
            assert_eq!(rig.shown, ["Abc", "ABC"][at]);
        }
        // Another answer to the same edit, once the app has thought about it.
        rig.app.text = "A B C".into();
        rig.render();
        assert_eq!(rig.settled(), "A B C");

        // A refusal is an answer too.
        let mut rig = Rig::new();
        rig.typed("1x2");
        rig.hears(1);
        let refused = rig.next();
        rig.app.refuse(&refused);
        rig.render();
        assert_eq!(rig.shown, "1x2");
        let last = rig.next();
        rig.app.answer(&last, "12");
        rig.render();
        assert_eq!(rig.settled(), "12");
        rig.typed("x");
        let refused = rig.next();
        rig.app.refuse(&refused);
        rig.render();
        assert_eq!(rig.settled(), "12");
    }

    #[test]
    fn what_is_typed_between_two_answers_stays_where_it_is() {
        let mut rig = Rig::new();
        rig.typed("abc");
        let first = rig.next();
        rig.app.answer(&first, "A");
        rig.render();
        rig.edit(0..0, "x");
        let second = rig.next();
        rig.app.answer(&second, "AB");
        rig.render();
        assert_eq!(rig.shown, "xabc");
        // The app gets to the edits that made that, and answers the last one with capitals.
        rig.hears(1);
        let last = rig.next();
        assert_eq!(last.text, "xabc");
        rig.app.answer(&last, "xABC");
        rig.render();
        assert_eq!(rig.settled(), "xABC");

        let mut rig = Rig::new();
        rig.typed("axc");
        let first = rig.next();
        rig.app.answer(&first, "A");
        rig.render();
        rig.edit(0..0, "y");
        let refused = rig.next();
        rig.app.refuse(&refused);
        rig.render();
        assert_eq!(rig.shown, "yaxc");
        rig.hears(1);
        let last = rig.next();
        rig.app.answer(&last, last.text.replace('x', ""));
        rig.render();
        assert_eq!(rig.settled(), "yac");
    }

    #[test]
    fn an_edit_that_is_taken_behind_a_newer_one_changes_nothing() {
        let mut rig = Rig::new();
        rig.typed("ab");
        let first = rig.next();
        rig.hears(1);
        for late in
            [FieldText::apply, FieldText::refuse, |app: &mut FieldText, edit: &TextChanged| app.answer(edit, "A")]
        {
            late(&mut rig.app, &first);
            assert_eq!(rig.app, "ab");
        }
        rig.render();
        rig.typed("c");
        assert_eq!(rig.settled(), "abc");
    }

    /// Undo and redo between a submit and what the app makes of it.
    #[test]
    fn what_undo_brings_back_is_as_old_as_it_was() {
        let back = |rig: &mut Rig, range: Range<usize>, text: &str| {
            rig.shown.replace_range(range.clone(), text);
            let edit = rig.edits.edit([Change { range, text: text.into(), back: true }]).expect("an edit");
            rig.owed.push_back(rig.edits.report(edit));
        };
        for letters in [true, false] {
            let mut rig = Rig::new();
            rig.typed("ab");
            let sent = rig.submits();
            rig.typed("x");
            match letters {
                true => (0..3).rev().for_each(|at| rig.edit(at..at + 1, "")),
                false => rig.edit(0..3, ""),
            }
            back(&mut rig, 0..0, "abx");
            back(&mut rig, 0..3, "");
            back(&mut rig, 0..0, "abx");
            assert_eq!(rig.app.submit(&sent).as_deref(), Ok("ab"));
            rig.render();
            assert_eq!(rig.settled(), "x", "letter by letter: {letters}");
        }
        // The text from before the message.
        let mut rig = Rig::new();
        rig.typed("old");
        rig.edit(0..3, "hi");
        let sent = rig.submits();
        back(&mut rig, 0..2, "old");
        assert_eq!(rig.app.submit(&sent).as_deref(), Ok("hi"));
        rig.render();
        assert_eq!(rig.settled(), "");
    }

    /// Every way to make a text that the app keeps.
    const MADE: [fn(&'static str) -> FieldText; 4] = [
        |text| text.into(),
        |text| String::from(text).into(),
        |text| FieldText::new(text),
        |text| {
            let mut kept = FieldText::default();
            kept.set(text);
            kept
        },
    ];

    #[test]
    fn an_edit_or_a_submit_is_of_the_text_it_was_made_on() {
        for (first, second) in MADE.into_iter().flat_map(|first| MADE.map(|second| (first, second))) {
            for kept_first in [true, false] {
                let (one, two) = (first("one"), second("two"));
                let (kept, current) = if kept_first { (one, two) } else { (two, one) };
                let mut rig = Rig { app: current.clone(), ..Rig::default() };
                rig.render();
                rig.typed("x");
                let (edit, sent) = (rig.next(), rig.submits());
                rig.app = kept.clone();
                rig.render();
                rig.app.apply(&edit);
                rig.app.refuse(&edit);
                assert_eq!(rig.app.submit(&sent), Err(Unsent::Changed));
                assert_eq!(rig.app, kept);
                rig.typed("y");
                assert_eq!(rig.settled(), format!("{kept}y"));
                // And back at the one it is of.
                rig.app = current.clone();
                rig.render();
                assert_eq!(rig.app.submit(&sent), Ok(format!("{current}x").into()));
                rig.render();
                assert_eq!(rig.settled(), "");
            }
        }
        // What is typed in another text does not follow the clear of this one.
        let mut rig = Rig::new();
        rig.typed("a");
        let sent = rig.submits();
        rig.app.submit(&sent).expect("the text");
        let cleared = std::mem::replace(&mut rig.app, "other".into());
        rig.render();
        rig.typed("y");
        rig.app = cleared;
        rig.render();
        assert_eq!(rig.settled(), "");
    }

    #[test]
    fn a_text_of_the_apps_own_wins() {
        for app in ["", "app", "a", "abx"] {
            let mut rig = Rig::new();
            rig.typed("ab");
            rig.hears(1);
            rig.app.set(app);
            rig.typed("x");
            rig.render();
            assert_eq!(rig.shown, app);
            // What is on its way is of the text that is gone.
            rig.hears(1);
            rig.render();
            assert_eq!(rig.settled(), app);
            rig.typed("y");
            assert_eq!(rig.settled(), format!("{app}y"));
        }
    }

    /// Every way to make the text, each kept by the app from then on.
    #[test]
    fn a_text_of_the_apps_own_is_not_what_was_submitted() {
        for text in MADE.map(|make| move || make("first")) {
            let change: [fn(&mut FieldText); 3] =
                [|app| app.set("second"), |app| *app = "second".into(), |app| *app = FieldText::new("second")];
            for change in change {
                let mut rig = Rig { app: text(), ..Rig::default() };
                rig.render();
                let sent = rig.submits();
                rig.typed("x");
                change(&mut rig.app);
                assert_eq!(rig.app.submit(&sent), Err(Unsent::Changed));
                rig.hears(1);
                assert_eq!(rig.app, "second");
                rig.render();
                assert_eq!(rig.shown, "second");
            }
            let mut rig = Rig { app: text(), ..Rig::default() };
            rig.render();
            let sent = rig.submits();
            assert_eq!(rig.app.submit(&sent).as_deref(), Ok("first"));
            rig.render();
            assert_eq!(rig.settled(), "");
        }
    }

    #[test]
    fn a_submit_takes_what_was_there_and_leaves_what_was_typed_since() {
        let mut rig = Rig::new();
        rig.typed("ab");
        let sent = rig.submits();
        rig.typed("x");
        rig.edit(0..0, "y");
        rig.edit(2..2, "z");
        assert_eq!(rig.shown, "yazbx");
        assert_eq!(rig.app.submit(&sent).as_deref(), Ok("ab"));
        rig.render();
        assert_eq!(rig.shown, "yzx");
        assert_eq!(rig.settled(), "yzx");

        // The app has an edit from behind it, and would lose that one.
        let mut rig = Rig::new();
        rig.typed("ab");
        let sent = rig.submits();
        rig.typed("x");
        rig.hears(3);
        assert_eq!(rig.app.submit(&sent), Err(Unsent::Changed));
        assert_eq!(rig.app, "abx");

        // Messages that are sent before the app has cleared the one in front of them.
        let mut rig = Rig::new();
        rig.typed("hi");
        let first = rig.submits();
        rig.typed("yo");
        let second = rig.submits();
        rig.hears(2);
        assert_eq!(rig.app.submit(&first).as_deref(), Ok("hi"));
        // It has not rendered, and what is still on its way has the first message in it.
        rig.hears(2);
        assert_eq!(rig.app, "");
        assert_eq!(rig.app.submit(&second), Err(Unsent::Changed));
        rig.render();
        assert_eq!(rig.settled(), "yo");

        // The text is another one again before the field shows the clear.
        let mut rig = Rig::new();
        rig.typed("hi");
        let sent = rig.submits();
        rig.typed("yo");
        rig.app.submit(&sent).expect("the text");
        rig.app.set("next");
        rig.render();
        assert_eq!(rig.settled(), "next");
    }

    /// An input method composes, so the app's text waits.
    #[test]
    fn what_is_typed_while_a_text_of_the_apps_waits_goes_behind_it() {
        let mut rig = Rig::new();
        rig.typed("hi");
        rig.hears(2);
        rig.app.set("app");
        let app = rig.app.clone();
        rig.edits.give(&app);
        rig.typed("\u{304b}");
        // It takes a paste meanwhile.
        rig.app.taken = EditNumber::next();
        rig.render();
        assert_eq!(rig.settled(), "app\u{304b}");

        // An answer is of a text that is not there any more by then.
        rig.typed("x");
        let edit = rig.next();
        rig.app.answer(&edit, "X");
        let app = rig.app.clone();
        rig.edits.give(&app);
        rig.typed("\u{304b}");
        rig.render();
        assert_eq!(rig.shown, "app\u{304b}x\u{304b}");
    }

    /// The app keeps a text for each conversation, and shows one after the other.
    #[test]
    fn an_older_text_of_the_apps_wins_as_well() {
        let mut rig = Rig::new();
        rig.typed("one");
        rig.hears(3);
        rig.render();
        let one = rig.app.clone();
        rig.app = FieldText::new("");
        rig.render();
        rig.typed("two");
        rig.hears(3);
        rig.render();
        rig.app = one;
        rig.render();
        assert_eq!(rig.shown, "one");
        rig.app.text = "One".into();
        rig.render();
        assert_eq!(rig.shown, "One", "another answer to its last edit");
        rig.typed("s");
        assert_eq!(rig.settled(), "Ones");
    }

    #[test]
    fn a_string_answers_what_was_heard_before_it_was_rendered() {
        let mut edits = Edits::default();
        let give = |edits: &mut Edits, text: &str| {
            edits.give(&text.to_owned().controlled());
            edits.take().map(|shown| (shown.text.to_string(), shown.report))
        };
        let insert = |edits: &mut Edits, at: usize, text: &str| {
            edits.edit([Change { range: at..at, text: text.into(), back: false }]).expect("an edit")
        };
        give(&mut edits, "");
        let first = insert(&mut edits, 0, "a");
        assert_eq!(give(&mut edits, ""), None, "one that stays the same says nothing");
        let second = insert(&mut edits, 1, "b");
        heard(first);
        assert_eq!(give(&mut edits, "a"), None);
        assert_eq!(give(&mut edits, "A"), None, "the field has gone on");
        assert_eq!(edits.text(), "ab");
        heard(second);
        assert_eq!(give(&mut edits, "A"), Some(("A".into(), None)), "it refuses the second");
        let third = insert(&mut edits, 1, "b");
        let fourth = insert(&mut edits, 2, "c");
        heard(third);
        assert_eq!(give(&mut edits, "AB"), None);
        heard(fourth);
        assert_eq!(give(&mut edits, "A"), Some(("A".into(), None)), "it goes back to the string before that");
        // Not an answer, for the app has heard nothing since. It hears of the edit on its way, and then of its own text.
        let fifth = insert(&mut edits, 1, "c");
        let (text, own) = give(&mut edits, "own").expect("the app's text");
        assert_eq!(text, "own");
        heard(fifth);
        assert_eq!(give(&mut edits, "Ac"), None);
        assert_eq!(edits.text(), "own");
        heard(own.expect("an edit"));
        assert_eq!(give(&mut edits, "own"), None);
        for _ in 0..10 {
            heard(insert(&mut edits, 0, "x"));
            assert_eq!(give(&mut edits, "own"), None);
        }
        assert_eq!(edits.text(), "xxxxxxxxxxown");
        assert_eq!(edits.parts.len(), 2, "nothing more is kept for an app that never answers");
    }

    #[test]
    fn the_caret_tells_which_of_two_equal_letters_is_new() {
        let found = |before: &str, after: &str, caret| {
            let Change { range, text, .. } = Change::found(before, after, caret);
            (range, text)
        };
        assert_eq!(found("bb", "bbb", 1), (0..0, "b".into()));
        assert_eq!(found("bb", "bbb", 3), (2..2, "b".into()));
        assert_eq!(found("bbb", "bb", 1), (1..2, "".into()));
        assert_eq!(found("a\u{e8}b", "a\u{e9}b", 3), (1..3, "\u{e9}".into()));
        assert_eq!(found("he", "hello", 5), (2..2, "llo".into()));
    }

    #[test]
    fn a_caret_stays_behind_the_text_it_was_behind() {
        assert_eq!(caret_after("hix", "x", 3), 1);
        assert_eq!(caret_after("ab", "AB", 2), 2);
        assert_eq!(caret_after("123", "123-", 3), 3);
        assert_eq!(caret_after("abc", "", 2), 0);
        assert_eq!(caret_after("xabc", "xABC", 1), 1);
    }

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % sides as u64) as usize
        }
    }

    /// The app gets to the edits and submits late and in another order, makes other texts of them, refuses them,
    /// answers one twice, gives an old text again and writes its own. It also keeps three texts and shows now one
    /// and now another, when what the user did in the one before is still on its way. Whatever the field shows then is what the user
    /// typed, what the app answered for the edit the field is at, or the app's own text. An edit or a submit changes only
    /// the text it was made on. A message is the text at the moment of the submit, and every letter, each another one,
    /// goes once.
    #[test]
    fn random_edits_and_answers() {
        for seed in 1..=20_000u64 {
            let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut rig = Rig::new();
            let mut letters = '\u{430}'..='\u{44f}';
            let shuffles = dice.roll(2) == 0;
            // Every answer the app gave, and the edit the field is at if the user made it.
            let mut answers: HashMap<EditNumber, HashSet<String>> = HashMap::new();
            let mut at: Option<EditNumber> = None;
            let mut submits: VecDeque<TextSubmitted> = VecDeque::new();
            let mut since_submit: HashMap<EditNumber, String> = HashMap::new();
            let mut sent: Vec<String> = Vec::new();
            let mut old: Vec<FieldText> = Vec::new();
            let mut log = Vec::new();
            // The app's texts. Each has an id that is another one after every text of the app's own, and says which
            // submit left it, and of which id that was.
            let mut texts: Vec<FieldText> = ["", "3", ""].map(|text| MADE[dice.roll(4)](text)).into();
            texts[0] = rig.app.clone();
            let mut ids: Vec<(u64, Option<(EditNumber, u64)>)> = vec![(0, None), (1, None), (2, None)];
            let (mut last_id, mut current, mut shown_id) = (2, 0, 0);
            let mut made_on: HashMap<EditNumber, u64> = HashMap::new();
            let mut submitted_on: VecDeque<u64> = VecDeque::new();
            for step in 0..500 {
                let ends = step >= 40;
                if ends && rig.owed.is_empty() {
                    break;
                }
                let places: Vec<usize> = rig.shown.char_indices().map(|(at, _)| at).chain([rig.shown.len()]).collect();
                let place = dice.roll(places.len());
                let kind = if ends { 7 + 2 * dice.roll(2) } else { dice.roll(16) };
                log.push(format!("{kind} at {place}: {:?}, app {:?}, {} owed", rig.shown, &*rig.app, rig.owed.len()));
                match kind {
                    0..=4 => {
                        let Some(letter) = letters.next() else { continue };
                        rig.edit(places[place]..places[place], &letter.to_string());
                        at = rig.owed.back().map(|edit| edit.number);
                        since_submit.values_mut().for_each(|typed| typed.push(letter));
                        made_on.extend(at.map(|at| (at, shown_id)));
                    }
                    5 if place + 1 < places.len() => {
                        rig.edit(places[place]..places[place + 1], "");
                        at = rig.owed.back().map(|edit| edit.number);
                        made_on.extend(at.map(|at| (at, shown_id)));
                    }
                    6 => {
                        let submitted = rig.submits();
                        assert_eq!(submitted.text, rig.shown);
                        since_submit.insert(submitted.edit, String::new());
                        submits.push_back(submitted);
                        submitted_on.push_back(shown_id);
                    }
                    7 | 8 => {
                        old.push(rig.app.clone());
                        let next = if shuffles && !ends { dice.roll(rig.owed.len().clamp(1, 3)) } else { 0 };
                        // Back at a text without a render in between, the app would not know that it threw an edit of
                        // it away, and nor would the field.
                        let on = rig.owed.get(next).map(|edit| made_on[&edit.number]);
                        if on == Some(shown_id)
                            && ids.iter().any(|(id, _)| *id == shown_id)
                            && shown_id != ids[current].0
                        {
                            continue;
                        }
                        let Some(edit) = rig.owed.remove(next) else { continue };
                        let before = rig.app.clone();
                        match dice.roll(4) {
                            0 => rig.app.refuse(&edit),
                            1 => rig.app.answer(&edit, edit.text.to_uppercase()),
                            2 if !ends => {
                                rig.app.answer(&edit, "#");
                                rig.app.answer(&edit, format!("{}-", edit.text));
                            }
                            _ => rig.app.apply(&edit),
                        }
                        if made_on[&edit.number] != ids[current].0 {
                            assert_eq!(rig.app, before, "seed {seed}: {log:#?}");
                            continue;
                        }
                        answers.entry(rig.app.seen).or_default().insert(rig.app.to_string());
                    }
                    9..=11 => {
                        let before = rig.shown.clone();
                        let owed = rig.owed.len();
                        let again = old.pop().filter(|old| kind == 11 && old.write == rig.app.write);
                        rig.render();
                        if let Some(old) = again.filter(|old| old.seen < rig.app.seen) {
                            let shown = rig.shown.clone();
                            rig.give(&old);
                            assert_eq!(rig.shown, shown, "seed {seed}: {log:#?}");
                        }
                        let was = at;
                        let was_id = std::mem::replace(&mut shown_id, ids[current].0);
                        if was_id != shown_id {
                            at = None;
                        }
                        if rig.owed.len() > owed {
                            at = rig.owed.back().map(|edit| edit.number);
                            made_on.extend(at.map(|at| (at, shown_id)));
                        }
                        if was_id != shown_id {
                            let left = ids[current].1.filter(|(_, from)| *from == was_id);
                            let typed = left.map_or("", |(submit, _)| &since_submit[&submit]);
                            let rest = rig.shown.strip_prefix(&*rig.app);
                            let is_own = rest.is_some_and(|rest| rest.chars().all(|c| typed.contains(c)));
                            assert!(is_own, "seed {seed}: {:?} from {before:?} {log:#?}", rig.shown);
                        } else if rig.shown != before {
                            // One that is shown again is at none of its edits until the app has answered them.
                            let at = was.unwrap_or(rig.app.seen);
                            let given = answers.get(&at).is_some_and(|given| given.contains(&rig.shown));
                            let answered = rig.app.seen == at && given;
                            assert!(answered, "seed {seed}: {:?} from {before:?} {log:#?}", rig.shown);
                        }
                    }
                    12 => {
                        let digit = ["", "1", "2"][dice.roll(3)];
                        rig.app.set(digit);
                        last_id += 1;
                        ids[current] = (last_id, None);
                    }
                    13 => {
                        let Some((submitted, on)) = submits.pop_front().zip(submitted_on.pop_front()) else { continue };
                        let before = rig.app.clone();
                        let (id, takes) = (ids[current].0, ids[current].0 == on && before.seen <= submitted.edit);
                        let result = rig.app.submit(&submitted);
                        assert_eq!(result.is_ok(), takes, "seed {seed}: {log:#?}");
                        let Ok(text) = result else {
                            assert_eq!(rig.app, before, "seed {seed}: {log:#?}");
                            continue;
                        };
                        assert_eq!(text, submitted.text);
                        sent.push(text.to_lowercase());
                        last_id += 1;
                        ids[current] = (last_id, Some((submitted.edit, id)));
                    }
                    14 => {
                        texts[current] = rig.app.clone();
                        current = dice.roll(3);
                        rig.app = texts[current].clone();
                    }
                    _ => {}
                }
            }
            rig.render();
            while !rig.owed.is_empty() {
                rig.hears(1);
                rig.render();
            }
            assert_eq!(rig.shown, *rig.app, "seed {seed}: {log:#?}");
            texts[current] = rig.app.clone();
            let kept: String = texts.iter().map(|text| text.to_lowercase()).collect();
            let all = sent.concat() + &kept;
            for letter in all.chars().filter(|c| c.is_alphabetic()) {
                assert_eq!(all.matches(letter).count(), 1, "seed {seed}: {letter} is there twice {sent:?} {log:#?}");
            }
        }
    }
}
