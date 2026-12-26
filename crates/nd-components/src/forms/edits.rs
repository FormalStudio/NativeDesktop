//! What a field and its app tell each other about a text that both change.
//!
//! Every edit a field reports has an [`EditNumber`], and a [`FieldText`] says which edit the app had seen
//! when it gave that text. A field that has gone on since puts the app's text under what was typed after
//! that edit, and reports what came of it as an edit of its own.

use std::cell::Cell;
use std::collections::VecDeque;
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

/// The text of a field, with the last edit the app has taken into it.
///
/// A plain string does for an app that changes its text in the field's `on_change`. Keep the text as a
/// `FieldText` in an app that gets to an edit later (what the user types meanwhile stays), or that refuses
/// edits.
#[derive(Clone, Debug)]
pub struct FieldText {
    text: SharedString,
    seen: EditNumber,
    /// The last paste of files or pictures the app has taken.
    taken: EditNumber,
    /// The app's last text of its own, 0 for none.
    write: u64,
    /// Made of a string. Which edits the app has seen is then those it was given before it rendered.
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
        Self { text: text.into(), write: next_number(), ..Self::nothing() }
    }

    fn nothing() -> Self {
        let none = EditNumber(0);
        Self { text: SharedString::default(), seen: none, taken: none, write: 0, plain: false }
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Takes the user's edit.
    pub fn apply(&mut self, edit: &TextChanged) {
        self.answer(edit, edit.text.clone());
    }

    /// Takes the user's edit as `text`, such as a formatted one.
    pub fn answer(&mut self, edit: &TextChanged, text: impl Into<SharedString>) {
        if self.is_before(edit) {
            self.text = text.into();
            self.saw(edit.number);
        }
    }

    /// Keeps the text as it is, and the field goes back to it.
    pub fn refuse(&mut self, edit: &TextChanged) {
        if self.is_before(edit) {
            self.saw(edit.number);
        }
    }

    /// Whether the field had the app's last own text when the user made this edit. One from before is of the text
    /// that is gone, and comes again as an edit of the new one.
    fn is_before(&self, edit: &TextChanged) -> bool {
        self.plain || self.write <= edit.write
    }

    /// Takes the text the user submitted, for the app to send, and leaves the field empty. An app that has given
    /// a text of its own since then sends nothing.
    pub fn submit(&mut self, submitted: &TextSubmitted) -> Result<SharedString, Unsent> {
        if !self.plain && self.write > submitted.write {
            return Err(Unsent::Changed);
        }
        self.set("");
        Ok(submitted.text.clone())
    }

    /// Replaces the text by one of the app's own. What the user typed and the app has not seen yet stays,
    /// behind it.
    pub fn set(&mut self, text: impl Into<SharedString>) {
        self.text = text.into();
        self.write = next_number();
    }

    fn saw(&mut self, number: EditNumber) {
        self.seen = self.seen.max(number);
        // From here on the app says what it has seen.
        self.plain = false;
    }

    /// Notes that the app has taken a paste of files or pictures, which a message then does not name
    /// ([`TextSubmitted::pasted`]).
    pub fn took(&mut self, pasted: &Pasted) {
        self.taken = self.taken.max(pasted.number());
        self.plain = false;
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
        Self { seen: self.seen.max(edit), taken: self.taken.max(paste), plain: false, ..self.clone() }
    }

    /// The text as it is rendered now.
    pub(crate) fn rendered(mut self) -> Self {
        if self.plain {
            self.seen = HEARD.get();
        }
        self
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

macro_rules! plain {
    ($($from:ty),*) => {$(
        impl From<$from> for FieldText {
            fn from(text: $from) -> Self {
                Self { plain: true, ..Self::new(text) }
            }
        }
    )*};
}

plain!(SharedString, String, &'static str, std::sync::Arc<str>);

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
        Self { range: front..old.len(), text: new[front..].to_owned() }
    }
}

/// A stretch of text that came and went as one. One that is gone is kept for as long as the app can still
/// answer an edit in which it was there.
#[derive(Clone, Debug)]
struct Run {
    text: String,
    born: u64,
    gone: Option<u64>,
    /// The app wrote it, and the app took it away.
    by_app: (bool, bool),
}

impl Run {
    fn at(&self, number: u64) -> bool {
        self.born <= number && self.gone.is_none_or(|gone| gone > number)
    }

    /// The user took it away.
    fn deleted(&self) -> bool {
        self.gone.is_some() && !self.by_app.1
    }

    fn split(&mut self, at: usize) -> Run {
        let text = self.text.split_off(at);
        Run { text, ..self.clone() }
    }
}

/// What has to be done with a text of the app's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Given {
    /// It was given before.
    Known,
    /// It is what the field had at the edit it answers.
    Agreed,
    /// It is what the app made of an edit it had not answered before.
    Answered,
    /// It is a text of the app's own.
    Wrote,
}

/// What the field shows once the app's text is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rebased {
    pub text: SharedString,
    /// What to do with the text before for that, one behind the other.
    pub changes: Vec<Change>,
    /// The app does not know this text, and has to be given it as an edit.
    pub report: Option<EditNumber>,
}

impl Rebased {
    /// Where a caret goes: behind what the app put in at its place.
    pub fn moved(&self, at: usize) -> usize {
        self.changes.iter().fold(at, |at, Change { range, text }| match at {
            _ if at >= range.end => at - range.len() + text.len(),
            _ if at > range.start => range.start + text.len(),
            _ => at,
        })
    }
}

/// A field's text since the last edit that the app is known to have seen.
#[derive(Clone, Debug, Default)]
pub struct Edits {
    runs: Vec<Run>,
    /// The app has seen the edits up to here.
    seen: u64,
    /// The last edit, and the last one that put a text of the app's under newer ones. What the app answers to
    /// one before that is replaced when it gets there.
    last: u64,
    rebased: u64,
    write: u64,
    given: Option<FieldText>,
    waits: bool,
}

impl Edits {
    /// The field's text at an edit the app has not seen, or the last it has.
    fn text_at(&self, number: u64) -> String {
        self.runs.iter().filter(|run| run.at(number)).map(|run| run.text.as_str()).collect()
    }

    /// What the field shows.
    pub fn text(&self) -> String {
        self.text_at(u64::MAX)
    }

    /// The user's edit, for the app to hear with this number. `None` when it left the text as it was.
    pub fn edit(&mut self, changes: impl IntoIterator<Item = Change>) -> Option<EditNumber> {
        let (before, runs) = (self.text(), self.runs.clone());
        let number = next_number();
        for Change { range, text } in changes {
            self.change(range, text, number);
        }
        if self.text() == before {
            self.runs = runs;
            return None;
        }
        self.last = number;
        Some(EditNumber(number))
    }

    /// What the field shows, submitted with `draft` and `pasted`.
    pub fn submitted(&self, draft: DraftId, pasted: Vec<Pasted>) -> TextSubmitted {
        TextSubmitted { text: self.text().into(), draft, pasted, write: self.write }
    }

    /// The edit with this number as the app is to hear it, right after it was made.
    pub fn report(&self, number: EditNumber) -> TextChanged {
        TextChanged { text: self.text().into(), number, write: self.write }
    }

    fn change(&mut self, range: Range<usize>, text: String, number: u64) {
        let (mut at, mut index) = (0, 0);
        while index < self.runs.len() && at < range.end.max(range.start + 1) {
            let run = &mut self.runs[index];
            if run.gone.is_some() {
                index += 1;
                continue;
            }
            let end = at + run.text.len();
            if at < range.start && range.start < end {
                let rest = run.split(range.start - at);
                self.runs.insert(index + 1, rest);
                at = range.start;
            } else if at < range.start {
                at = end;
            } else {
                if at >= range.end {
                    break;
                }
                if range.end < end {
                    let rest = run.split(range.end - at);
                    self.runs.insert(index + 1, rest);
                }
                let run = &mut self.runs[index];
                at += run.text.len();
                run.gone = Some(number);
            }
            index += 1;
        }
        if !text.is_empty() {
            self.runs.insert(index, Run { text, born: number, gone: None, by_app: (false, false) });
        }
        self.runs.retain(|run| run.gone != Some(run.born));
    }

    /// The app gives `text`, which counts once [`Self::take`] is called: a field in which an input method
    /// composes waits with that, and only the last text given counts.
    pub fn give(&mut self, text: &FieldText) -> Given {
        if self.given.as_ref() == Some(text) {
            // Whatever string comes later was rendered with the edits that are heard by now.
            if text.plain && !self.waits {
                self.saw(HEARD.get().0);
            }
            return Given::Known;
        }
        self.given = Some(text.clone());
        self.waits = true;
        let number = text.seen.0.max(self.seen);
        if self.stale() || self.text_at(number) == **text && !self.restores() {
            return Given::Agreed;
        }
        match text.plain && number == self.seen || !text.plain && text.write > self.write {
            true => Given::Wrote,
            false => Given::Answered,
        }
    }

    /// The last paste the app has taken. It hears of pastes and edits in their order.
    pub fn taken(&self) -> EditNumber {
        self.given.as_ref().map_or(EditNumber(0), |given| given.taken).max(EditNumber(self.seen))
    }

    /// Whether the app's text is an answer that a newer one has overtaken.
    fn stale(&self) -> bool {
        let given = self.given.as_ref().expect("a text");
        !given.plain && given.write <= self.write && given.seen.0 < self.seen.max(self.rebased)
    }

    /// Whether the app writes anew over a text of its own that the field has put under newer edits.
    fn restores(&self) -> bool {
        let given = self.given.as_ref().expect("a text");
        !given.plain && given.write > self.write && self.rebased > self.seen.max(given.seen.0)
    }

    /// Whether a text of the app's was given and not taken yet.
    pub fn waits(&self) -> bool {
        self.waits
    }

    /// Puts the app's text under what was typed after the edit it answers. `None` leaves the field as it is.
    pub fn take(&mut self) -> Option<Rebased> {
        if !std::mem::take(&mut self.waits) {
            return None;
        }
        let (stale, restores) = (self.stale(), self.restores());
        let given = self.given.as_ref()?;
        let (text, own) = (given.text.clone(), given.plain || given.write > self.write);
        let unheard = !given.plain && own;
        self.write = self.write.max(given.write);
        self.saw(given.seen.0);
        let known = self.text_at(self.seen);
        // The app takes no edit from before its own text, so it hears of them again, also when that text changes
        // nothing here.
        let again = |edits: &mut Self| {
            (unheard && edits.last > edits.seen).then(|| {
                let number = next_number();
                (edits.last, edits.rebased) = (number, number);
                Rebased { text: edits.text().into(), changes: Vec::new(), report: Some(EditNumber(number)) }
            })
        };
        if stale || known == *text && !restores {
            return again(self);
        }
        if self.last <= self.seen {
            let (range, len) = changed_range(&known, &text);
            let changes = vec![Change { text: text[range.start..range.start + len].to_owned(), range }];
            self.runs = vec![Run { text: text.to_string(), born: self.seen, gone: None, by_app: (true, false) }];
            return Some(Rebased { text, changes, report: None });
        }
        let number = next_number();
        let changes = self.rebase(&known, &text, own, number);
        if changes.is_empty() {
            return again(self);
        }
        (self.last, self.rebased) = (number, number);
        Some(Rebased { text: self.text().into(), changes, report: Some(EditNumber(number)) })
    }

    fn saw(&mut self, number: u64) {
        self.seen = self.seen.max(number);
        self.runs.retain(|run| run.gone.is_none_or(|gone| gone > self.seen));
        let old = |run: &Run| run.born <= self.seen && run.gone.is_none();
        self.runs.dedup_by(|run, before| {
            let joins = old(run) && old(before);
            if joins {
                before.text.push_str(&run.text);
            }
            joins
        });
    }

    fn rebase(&mut self, known: &str, text: &str, own: bool, number: u64) -> Vec<Change> {
        let seen = self.seen;
        let mut old: VecDeque<Run> = std::mem::take(&mut self.runs).into();
        let mut runs: Vec<Run> = Vec::new();
        let write = |text: &str| Run { text: text.to_owned(), born: number, gone: None, by_app: (true, false) };
        // What the app wrote before is not in its text any more, unless it is part of the new one.
        let newer = |mut run: Run| {
            if run.by_app.0 && run.gone.is_none() {
                (run.gone, run.by_app.1) = (Some(number), true);
            }
            run
        };
        for Block { kept, len, new } in blocks(known, text, own) {
            if kept {
                let mut left = len;
                while left > 0 {
                    let mut run = old.pop_front().expect("the known text");
                    if !run.at(seen) {
                        runs.push(newer(run));
                        continue;
                    }
                    if run.text.len() > left {
                        old.push_front(run.split(left));
                    }
                    left -= run.text.len();
                    let back = (run.gone.is_some() && run.by_app.1).then(|| write(&run.text));
                    runs.push(run);
                    runs.extend(back);
                }
                continue;
            }
            // What is typed right before a text the app replaces stays before it, and what is typed in it or
            // right behind it goes behind.
            while len > 0 && old.front().is_some_and(|run| !run.at(seen)) {
                runs.extend(old.pop_front().map(newer));
            }
            let place = runs.len();
            let (mut left, mut after) = (len, None);
            let mut deleted = true;
            while left > 0 {
                let mut run = old.pop_front().expect("the known text");
                if !run.at(seen) {
                    runs.push(newer(run));
                    continue;
                }
                if run.text.len() > left {
                    old.push_front(run.split(left));
                }
                left -= run.text.len();
                deleted &= run.deleted();
                if run.gone.is_none() {
                    (run.gone, run.by_app.1) = (Some(number), true);
                }
                runs.push(run);
                after = after.or(Some(runs.len()));
            }
            if len == 0 {
                let before = runs.iter().rev().find(|run| run.at(seen));
                deleted =
                    before.is_some_and(Run::deleted) && old.iter().find(|run| run.at(seen)).is_some_and(Run::deleted);
            }
            // The user took away what this is another form of.
            if !new.is_empty() && (own || !deleted) {
                runs.insert(after.unwrap_or(place), write(&text[new]));
            }
        }
        runs.extend(old.into_iter().map(newer));
        self.runs = runs;
        let mut at = 0;
        let mut changes = Vec::new();
        for run in &self.runs {
            if run.gone == Some(number) {
                changes.push(Change { range: at..at + run.text.len(), text: String::new() });
            } else if run.gone.is_none() {
                if run.born == number {
                    changes.push(Change { range: at..at, text: run.text.clone() });
                }
                at += run.text.len();
            }
        }
        changes
    }
}

/// A part of the text the app has changed: `len` bytes of the old one, which it kept or made into `new`.
struct Block {
    kept: bool,
    len: usize,
    new: Range<usize>,
}

/// How the app got from `old` to `new`. A text of its own has one place where they differ. What it made of the
/// user's can have more, such as the spaces in a number.
fn blocks(old: &str, new: &str, own: bool) -> Vec<Block> {
    let (range, len) = changed_range(old, new);
    let (a, b) = (&old[range.clone()], &new[range.start..range.start + len]);
    let mut found = vec![Block { kept: true, len: range.start, new: 0..0 }];
    let (mut from, mut to) = (0, 0);
    let mut change = |from: &mut usize, to: &mut usize, (next, next_to): (usize, usize)| {
        let (gone, put) = (&a[*from..next], &b[*to..next_to]);
        let start = range.start + *to;
        if !own && gone.chars().count() == put.chars().count() {
            let mut at = start;
            for (gone, put) in gone.chars().zip(put.chars()) {
                found.push(Block { kept: false, len: gone.len_utf8(), new: at..at + put.len_utf8() });
                at += put.len_utf8();
            }
        } else {
            found.push(Block { kept: false, len: gone.len(), new: start..start + put.len() });
        }
        (*from, *to) = (next, next_to);
        if let (Some(gone), Some(put)) = (a[next..].chars().next(), b[next_to..].chars().next()) {
            let start = range.start + next_to;
            found.push(Block { kept: gone == put, len: gone.len_utf8(), new: start..start + put.len_utf8() });
            (*from, *to) = (next + gone.len_utf8(), next_to + put.len_utf8());
        }
    };
    if !own {
        for pair in common(a, b) {
            change(&mut from, &mut to, pair);
        }
    }
    change(&mut from, &mut to, (a.len(), b.len()));
    found.push(Block { kept: true, len: old.len() - range.end, new: 0..0 });
    found
}

/// The places of the longest run of characters that `a` and `b` have in the same order, in capitals or not. None for
/// texts too long to compare that way.
fn common(a: &str, b: &str) -> Vec<(usize, usize)> {
    let (a, b): (Vec<_>, Vec<_>) = (a.char_indices().collect(), b.char_indices().collect());
    if a.len().saturating_mul(b.len()) > 1 << 20 {
        return Vec::new();
    }
    // One letter counts for more than all the separators there can be: a format moves those.
    let worth = |a: char, b: char| match a == b || a.to_lowercase().eq(b.to_lowercase()) {
        true if a.is_alphanumeric() => 1 << 10,
        true => 1,
        false => 0,
    };
    let width = b.len() + 1;
    let mut best = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            let both = best[(i + 1) * width + j + 1] + worth(a[i].1, b[j].1);
            best[i * width + j] = both.max(best[(i + 1) * width + j]).max(best[i * width + j + 1]);
        }
    }
    let (mut i, mut j, mut found) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        let worth = worth(a[i].1, b[j].1);
        if worth > 0 && best[i * width + j] == best[(i + 1) * width + j + 1] + worth {
            found.push((a[i].0, b[j].0));
            (i, j) = (i + 1, j + 1);
        } else if best[(i + 1) * width + j] >= best[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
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

        /// Each change on the text that the one before it left.
        fn edit(&mut self, changes: &[(Range<usize>, &str)]) {
            for (range, text) in changes {
                self.shown.replace_range(range.clone(), text);
                let change = Change { range: range.clone(), text: text.to_string() };
                if let Some(number) = self.edits.edit([change]) {
                    self.owed.push_back(self.edits.report(number));
                }
                assert_eq!(self.edits.text(), self.shown);
            }
        }

        fn typed(&mut self, text: &str) {
            for c in text.chars() {
                self.edit(&[(self.shown.len()..self.shown.len(), &c.to_string())]);
            }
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
            let Some(rebased) = self.edits.take() else { return };
            for Change { range, text } in &rebased.changes {
                self.shown.replace_range(range.clone(), text);
            }
            assert_eq!((&*self.shown, self.edits.text()), (&*rebased.text, rebased.text.to_string()));
            if let Some(number) = rebased.report {
                self.owed.push_back(self.edits.report(number));
            }
        }

        /// The app catches up, and both have the same text.
        fn settled(&mut self) -> &str {
            while !self.owed.is_empty() {
                self.hears(1);
                self.render();
            }
            assert_eq!(self.shown, *self.app);
            assert_eq!(self.edits.runs.len(), usize::from(!self.shown.is_empty() || self.edits.runs.len() == 1));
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
    fn a_clear_leaves_what_was_typed_after_the_edit_it_follows() {
        let mut rig = Rig::new();
        rig.typed("abcx");
        rig.edit(&[(0..0, "y")]);
        rig.hears(3);
        rig.app.set("");
        rig.render();
        assert_eq!(rig.shown, "yx");
        for _ in 0..2 {
            rig.hears(1);
            rig.render();
            assert_eq!(rig.shown, "yx", "the edits from before it heard of the clear");
        }
        assert_eq!(rig.settled(), "yx");

        // Messages that are sent before the app has cleared the one in front of them.
        let mut rig = Rig::new();
        let mut sends = Vec::new();
        for text in ["hi", "yo"] {
            rig.typed(text);
            sends.push(rig.edits.submitted(DraftId::default(), Vec::new()));
        }
        rig.hears(2);
        assert_eq!(rig.app.submit(&sends[0]).as_deref(), Ok("hi"));
        // It has not rendered, and what is still on its way has the first message in it.
        rig.hears(2);
        assert_eq!(rig.app, "");
        assert_eq!(rig.app.submit(&sends[1]), Err(Unsent::Changed));
        rig.render();
        assert_eq!(rig.settled(), "yo");
    }

    #[test]
    fn a_late_format_or_refusal_keeps_what_was_typed_since() {
        let mut rig = Rig::new();
        rig.typed("ab");
        let first = rig.owed.pop_front().expect("an edit");
        rig.app.answer(&first, "A");
        rig.render();
        assert_eq!(rig.shown, "Ab");
        rig.typed("c");
        assert_eq!(rig.settled(), "Abc");

        let mut rig = Rig::new();
        rig.typed("1x2");
        rig.hears(1);
        let refused = rig.owed.pop_front().expect("an edit");
        rig.app.refuse(&refused);
        rig.render();
        assert_eq!(rig.settled(), "12");

        // Refused from the first edit on.
        let mut rig = Rig::new();
        rig.typed("x");
        let refused = rig.owed.pop_front().expect("an edit");
        rig.app.refuse(&refused);
        rig.render();
        assert_eq!(rig.settled(), "");

        // Deleted by now, and it does not come back in capitals.
        rig.typed("ab");
        rig.edit(&[(1..2, "")]);
        rig.hears(1);
        let second = rig.owed.pop_front().expect("an edit");
        rig.app.answer(&second, "AB");
        rig.render();
        assert_eq!(rig.settled(), "A");
    }

    #[test]
    fn any_number_of_edits_can_wait() {
        let mut rig = Rig::new();
        rig.typed(&"b".repeat(1000));
        rig.hears(1);
        rig.render();
        rig.typed("x");
        assert_eq!(rig.settled(), "b".repeat(1000) + "x");
    }

    #[test]
    fn a_text_of_the_apps_own_goes_before_what_is_typed_in_its_place() {
        let over = |before: &str, app: &str, changes: &[(Range<usize>, &str)]| {
            let mut rig = Rig::new();
            rig.app.set(before.to_owned());
            rig.render();
            rig.edit(changes);
            rig.app.set(app.to_owned());
            rig.render();
            rig.settled().to_owned()
        };
        assert_eq!(over("hi", "", &[(2..2, "\u{e9}")]), "\u{e9}");
        assert_eq!(over("hi", "oh, hi", &[(1..1, "\u{e9}")]), "oh, h\u{e9}i");
        assert_eq!(over("old", "app", &[(0..3, "\u{e9}")]), "app\u{e9}");
        assert_eq!(over("hi you", "hi you!", &[(0..3, "")]), "you!");
        assert_eq!(over("\u{e8}", "\u{ea}", &[(2..2, "\u{e9}")]), "\u{ea}\u{e9}");
        assert_eq!(over("", "app", &[(0..0, "x")]), "appx");
        assert_eq!(over("hi", "app", &[(1..1, "x")]), "appx");
        assert_eq!(over("a", "app", &[(0..1, "")]), "pp", "the letter the two had in common is deleted");
    }

    #[test]
    fn a_string_answers_what_was_heard_before_it_was_rendered() {
        let mut edits = Edits::default();
        let give = |edits: &mut Edits, text: &str| {
            edits.give(&FieldText::from(text.to_owned()).rendered());
            edits.take().map(|rebased| rebased.text.to_string())
        };
        let insert = |edits: &mut Edits, at: usize, text: &str| {
            edits.edit([Change { range: at..at, text: text.into() }]).expect("an edit")
        };
        give(&mut edits, "");
        let first = insert(&mut edits, 0, "a");
        assert_eq!(give(&mut edits, ""), None, "one that stays the same says nothing");
        let second = insert(&mut edits, 1, "b");
        heard(first);
        assert_eq!(give(&mut edits, "a"), None);
        assert_eq!(edits.text(), "ab");
        assert_eq!(give(&mut edits, "A").as_deref(), Some("Ab"));
        heard(second);
        for _ in 0..10 {
            let next = insert(&mut edits, 0, "x");
            heard(next);
            assert_eq!(give(&mut edits, "A"), None);
            assert!(
                edits.runs.iter().filter(|run| run.gone.is_none()).count() <= 1,
                "nothing is kept for an app that never answers"
            );
        }
    }

    #[test]
    fn the_caret_tells_which_of_two_equal_letters_is_new() {
        let found = |before: &str, after: &str, caret| {
            let Change { range, text } = Change::found(before, after, caret);
            (range, text)
        };
        assert_eq!(found("bb", "bbb", 1), (0..0, "b".into()));
        assert_eq!(found("bb", "bbb", 3), (2..2, "b".into()));
        assert_eq!(found("bbb", "bb", 1), (1..2, "".into()));
        assert_eq!(found("a\u{e8}b", "a\u{e9}b", 3), (1..3, "\u{e9}".into()));
        assert_eq!(found("he", "hello", 5), (2..2, "llo".into()));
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

    /// Every letter typed is another one, and the app's own texts are digits. A letter is in the text at the end,
    /// once, unless the user deleted it or the app wrote over a text that had it. The app takes edits late, makes
    /// capitals and groups of them, takes no hash, and gives an old text again.
    #[test]
    fn random_edits_and_answers() {
        for seed in 1..=20_000u64 {
            let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut rig = Rig::new();
            let (mut letters, mut digits) = ('\u{430}'..='\u{44f}', '0'..='9');
            let formats = dice.roll(3) == 0;
            // The letters that count, and the digit.
            let mut alive: Vec<char> = Vec::new();
            let mut digit: Option<char> = None;
            let mut old: Vec<FieldText> = Vec::new();
            let mut log = Vec::new();
            let hear = |rig: &mut Rig| {
                let Some(edit) = rig.owed.pop_front() else { return };
                let text = edit.text.replace(['#', '-'], "");
                let text = if formats { text.to_uppercase() } else { text };
                let groups: Vec<String> =
                    text.chars().collect::<Vec<_>>().chunks(3).map(|group| group.iter().collect()).collect();
                let text = if formats { groups.join("-") } else { text };
                match text {
                    text if *text == *rig.app => rig.app.refuse(&edit),
                    text if *text == *edit.text => rig.app.apply(&edit),
                    text => rig.app.answer(&edit, text),
                }
            };
            for _ in 0..dice.roll(40) {
                let places: Vec<usize> = rig.shown.char_indices().map(|(at, _)| at).chain([rig.shown.len()]).collect();
                let at = dice.roll(places.len());
                let kind = dice.roll(12);
                log.push(format!("{kind} at {at}: {:?}, app {:?}, {} owed", rig.shown, &*rig.app, rig.owed.len()));
                match kind {
                    0..=4 => {
                        let Some(letter) = letters.next() else { break };
                        alive.push(letter);
                        rig.edit(&[(places[at]..places[at], &letter.to_string())]);
                    }
                    5 => rig.edit(&[(places[at]..places[at], "#")]),
                    6 if at + 1 < places.len() => {
                        let end = places[(at + 1 + dice.roll(2)).min(places.len() - 1)];
                        let gone = rig.shown[places[at]..end].to_lowercase();
                        alive.retain(|c| !gone.contains(*c));
                        digit = digit.filter(|c| !gone.contains(*c));
                        rig.edit(&[(places[at]..end, "")]);
                    }
                    7 | 8 => {
                        old.push(rig.app.clone());
                        (0..=dice.roll(4)).for_each(|_| hear(&mut rig));
                    }
                    9 => rig.render(),
                    10 => {
                        let Some(text) = old.pop() else { continue };
                        // The app has given a newer one since.
                        rig.render();
                        if text.writes() == rig.app.writes() && text.seen < rig.app.seen {
                            let before = rig.shown.clone();
                            rig.give(&text);
                            assert_eq!(rig.shown, before, "seed {seed}");
                        }
                    }
                    _ => {
                        let seen = rig.app.to_lowercase();
                        // A letter the app was told of and the user deleted since is dead already.
                        alive.retain(|c| !seen.contains(*c));
                        digit = if dice.roll(2) == 0 { digits.next() } else { None };
                        rig.app.set(digit.map(String::from).unwrap_or_default());
                        if dice.roll(2) == 0 {
                            rig.render();
                        }
                    }
                }
            }
            rig.render();
            for _ in 0..500 {
                if rig.owed.is_empty() {
                    break;
                }
                hear(&mut rig);
                rig.render();
            }
            assert_eq!(rig.shown, *rig.app, "seed {seed}: the two have to end the same");
            let mut left: Vec<char> = rig.shown.to_lowercase().chars().filter(|c| *c != '-').collect();
            let mut expected: Vec<char> = alive.iter().copied().chain(digit).collect();
            left.sort();
            expected.sort();
            assert_eq!(left, expected, "seed {seed}: {:?} {log:#?}", rig.shown);
        }
    }
}
