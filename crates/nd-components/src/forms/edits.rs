//! What a field and its app tell each other about a text that both change.
//!
//! Every edit a field reports has an [`EditNumber`], and a [`FieldText`] says which edit the app had seen
//! when it gave that text. A field that has gone on since puts the app's text under what was typed after
//! that edit, and reports what came of it as an edit of its own.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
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

    /// Takes the user's edit as `text`, such as a formatted one. An edit from before the last one that was taken
    /// changes nothing: that one has it.
    pub fn answer(&mut self, edit: &TextChanged, text: impl Into<SharedString>) {
        if self.is_before(edit) && edit.number >= self.seen {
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

    /// Takes the text the user submitted, for the app to send, and leaves the field with what was typed since.
    /// The edits before the submit need no answer any more. An app that has given a text of its own since then,
    /// or has taken a later edit, sends nothing.
    pub fn submit(&mut self, submitted: &TextSubmitted) -> Result<SharedString, Unsent> {
        if !self.plain && (self.write > submitted.write || self.seen > submitted.edit) {
            return Err(Unsent::Changed);
        }
        self.set("");
        self.saw(submitted.edit);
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

    /// Whether the app has taken this paste. It hears of pastes and edits in their order.
    pub fn has(&self, pasted: &Pasted) -> bool {
        pasted.number() <= self.taken.max(self.seen)
    }

    /// Whether it answers this edit.
    pub fn has_edit(&self, number: EditNumber) -> bool {
        self.seen >= number
    }

    /// What a text that is given after this one is.
    pub fn next(&self, text: &FieldText) -> Given {
        match self == text {
            true => Given::Known,
            false if text.plain || text.write != self.write => Given::Wrote,
            false => Given::Answered,
        }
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
    /// Where a place in the text before is after this: one behind the change stays behind it.
    pub fn moved(&self, at: usize) -> usize {
        match at {
            _ if at >= self.range.end => at - self.range.len() + self.text.len(),
            _ if at > self.range.start => self.range.start + self.text.len(),
            _ => at,
        }
    }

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

/// Who took a text away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    User,
    /// The app wrote another text in its place.
    Replaced,
    /// The app has nothing in its place.
    Refused,
}

/// The edits between which a text was there.
#[derive(Clone, Copy, Debug)]
struct Life {
    born: u64,
    /// The user typed it, and no answer brought it.
    typed: bool,
    gone: Option<(u64, By)>,
}

/// A stretch of text that comes and goes as one. One that is gone is kept for as long as the app can still
/// answer an edit in which it was there.
#[derive(Clone, Debug)]
struct Run {
    text: String,
    /// The parts of one that was split have the same.
    id: u64,
    /// The one that the app has put in its place, 0 for none.
    form: u64,
    /// Never empty. The app can take a text away and then take an edit that has it after all.
    lives: Vec<Life>,
}

impl Run {
    fn new(text: String, born: u64, typed: bool) -> Self {
        Self { text, id: next_number(), form: 0, lives: vec![Life { born, typed, gone: None }] }
    }

    fn at(&self, number: u64) -> bool {
        self.lives.iter().any(|life| life.born <= number && life.gone.is_none_or(|(gone, _)| gone > number))
    }

    fn last(&self) -> Life {
        *self.lives.last().expect("a life")
    }

    fn live(&self) -> bool {
        self.last().gone.is_none()
    }

    fn gone_by(&self, by: By) -> bool {
        self.last().gone.is_some_and(|(_, who)| who == by)
    }

    fn end(&mut self, number: u64, by: By) {
        if let Some(life @ Life { gone: None, .. }) = self.lives.last_mut() {
            life.gone = Some((number, by));
        }
    }

    /// The app has it. What the user took away since stays away.
    fn revive(&mut self, number: u64) {
        if !self.live() && !self.gone_by(By::User) {
            self.lives.push(Life { born: number, typed: false, gone: None });
        }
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
    /// The app wrote a text of its own, and did not answer the user's.
    pub own: bool,
    /// The app does not know this text, and has to be given it as an edit.
    pub report: Option<EditNumber>,
}

impl Rebased {
    /// Where a caret goes: behind what the app put in at its place.
    pub fn moved(&self, at: usize) -> usize {
        self.changes.iter().fold(at, |at, change| change.moved(at))
    }
}

/// A field's text since the last edit that the app is known to have seen.
#[derive(Clone, Debug, Default)]
pub struct Edits {
    runs: Vec<Run>,
    /// The app has seen the edits up to here.
    seen: u64,
    /// The last edit.
    last: u64,
    write: u64,
    given: Option<FieldText>,
    waits: bool,
    /// The last text of the app's that counted.
    known: Option<SharedString>,
}

/// What a text of the app's says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Says {
    /// Nothing: a newer answer has overtaken it.
    Nothing,
    /// The app took the edit as it was. That is no word on what the app has made of an earlier one since.
    Same,
    Answer,
    Own,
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
        let edit = EditNumber(self.last.max(self.seen));
        TextSubmitted { text: self.text().into(), draft, pasted, edit, write: self.write }
    }

    /// The edit with this number as the app is to hear it, right after it was made.
    pub fn report(&self, number: EditNumber) -> TextChanged {
        TextChanged { text: self.text().into(), number, write: self.write }
    }

    fn change(&mut self, range: Range<usize>, text: String, number: u64) {
        let (mut at, mut index) = (0, 0);
        while index < self.runs.len() && at < range.end.max(range.start + 1) {
            let run = &mut self.runs[index];
            if !run.live() {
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
                run.end(number, By::User);
            }
            index += 1;
        }
        if !text.is_empty() {
            self.runs.insert(index, Run::new(text, number, true));
        }
        self.end_forms(number);
        self.runs.retain(|run| !matches!(run.lives[..], [Life { born, gone: Some((gone, _)), .. }] if gone == born));
    }

    /// The user has taken away what the app had put in the place of another text, and so that one too.
    fn end_forms(&mut self, number: u64) {
        let taken = self.runs.iter().filter(|run| run.last().gone == Some((number, By::User)));
        let mut taken: Vec<u64> = taken.map(|run| run.id).collect();
        while let Some(id) = taken.pop() {
            if self.runs.iter().any(|run| run.id == id && run.live()) {
                continue;
            }
            for run in self.runs.iter_mut().filter(|run| run.form == id) {
                if let Some(Life { gone: Some((_, by @ By::Replaced)), .. }) = run.lives.last_mut() {
                    *by = By::User;
                    taken.push(run.id);
                }
            }
        }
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
        let given = self.look(text);
        self.given = Some(text.clone());
        self.waits = true;
        given
    }

    /// Gives a text that had to wait for its turn behind what the user did. A string is then the text after all
    /// of that. Says whether the app has to be told of it, for it heard other edits since the one with the number
    /// `last`.
    pub fn give_in_turn(&mut self, text: &FieldText, last: EditNumber) -> bool {
        let seen = if text.plain { EditNumber(self.last) } else { text.seen };
        self.give(&FieldText { seen, ..text.clone() });
        text.plain && self.last > last.0
    }

    /// What `text` would be if it were given now.
    pub fn look(&self, text: &FieldText) -> Given {
        if self.given.as_ref() == Some(text) {
            return Given::Known;
        }
        match self.says(text) {
            Says::Nothing | Says::Same => Given::Agreed,
            Says::Own if !text.plain || text.seen.0 <= self.seen => Given::Wrote,
            Says::Own | Says::Answer => Given::Answered,
        }
    }

    fn says(&self, text: &FieldText) -> Says {
        let (seen, known) = (text.seen.0, || self.text_at(text.seen.0.max(self.seen)) == **text);
        match () {
            _ if text.plain && known() => Says::Same,
            _ if text.plain || text.write != self.write => Says::Own,
            _ if seen < self.seen => Says::Nothing,
            _ if seen == self.seen && self.known.as_ref() == Some(&text.text) => Says::Nothing,
            // Another text for the edit it answered already is a new answer, whichever text that is.
            _ if seen > self.seen && known() => Says::Same,
            _ => Says::Answer,
        }
    }

    /// The last edit the field has reported.
    pub fn last(&self) -> EditNumber {
        EditNumber(self.last)
    }

    /// The last paste the app has taken. It hears of pastes and edits in their order.
    pub fn taken(&self) -> EditNumber {
        self.given.as_ref().map_or(EditNumber(0), |given| given.taken).max(EditNumber(self.seen))
    }

    /// Whether a text of the app's was given and not taken yet.
    pub fn waits(&self) -> bool {
        self.waits
    }

    /// A number for the text as it is, for the app to hear it again.
    pub fn again(&mut self) -> EditNumber {
        self.last = next_number();
        EditNumber(self.last)
    }

    /// Puts the app's text under what was typed after the edit it answers. `None` leaves the field as it is.
    pub fn take(&mut self) -> Option<Rebased> {
        if !std::mem::take(&mut self.waits) {
            return None;
        }
        let given = self.given.clone()?;
        let says = self.says(&given);
        if says == Says::Nothing {
            return None;
        }
        let (text, own) = (given.text, says == Says::Own);
        self.write = given.write;
        self.known = Some(text.clone());
        self.saw(given.seen.0);
        let (known, before) = (self.text_at(self.seen), self.text());
        if self.last <= self.seen {
            if says == Says::Same || known == *text {
                return None;
            }
            let (range, len) = changed_range(&known, &text);
            let changes = vec![Change { text: text[range.start..range.start + len].to_owned(), range }];
            self.runs = vec![Run::new(text.to_string(), self.seen, false)];
            return Some(Rebased { text, changes, own, report: None });
        }
        let (number, runs) = (next_number(), self.runs.clone());
        // The app took an edit as it was that has what it refused in one before.
        let takes_back = || self.runs.iter().any(|run| run.at(self.seen) && run.gone_by(By::Refused));
        if says != Says::Same || takes_back() {
            self.rebase(&known, &text, own, number);
        }
        if self.text() == before {
            self.runs = runs;
            // The app takes no edit from before its own text, so it hears of them again.
            return (own && !given.plain).then(|| {
                let report = Some(self.again());
                Rebased { text: before.into(), changes: Vec::new(), own, report }
            });
        }
        self.last = number;
        Some(Rebased {
            text: self.text().into(),
            changes: self.changes_at(number),
            own,
            report: Some(EditNumber(number)),
        })
    }

    fn saw(&mut self, number: u64) {
        self.seen = self.seen.max(number);
        let seen = self.seen;
        self.runs.retain_mut(|run| {
            run.lives.retain(|life| life.gone.is_none_or(|(gone, _)| gone > seen));
            !run.lives.is_empty()
        });
        let old = |run: &Run| matches!(run.lives[..], [Life { born, gone: None, .. }] if born <= seen);
        self.runs.dedup_by(|run, before| {
            let joins = old(run) && old(before);
            if joins {
                before.text.push_str(&run.text);
            }
            joins
        });
    }

    fn rebase(&mut self, known: &str, text: &str, own: bool, number: u64) {
        let seen = self.seen;
        let mut old: VecDeque<Run> = std::mem::take(&mut self.runs).into();
        let mut runs: Vec<Run> = Vec::new();
        // What an answer before this one put there is not in the app's text any more, unless it is part of the new one.
        let newer = |mut run: Run| {
            if !run.last().typed {
                run.end(number, By::Replaced);
            }
            run
        };
        let mut forms: HashMap<u64, u64> = HashMap::new();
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
                    if !run.live() {
                        forms.insert(run.form, run.id);
                    }
                    run.revive(number);
                    runs.push(run);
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
            let by = if own || !new.is_empty() { By::Replaced } else { By::Refused };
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
                deleted &= run.gone_by(By::User);
                run.end(number, by);
                runs.push(run);
                after = after.or(Some(runs.len()));
            }
            if len == 0 {
                let before = runs.iter().rev().find(|run| run.at(seen));
                deleted = before.is_some_and(|run| run.gone_by(By::User))
                    && old.iter().find(|run| run.at(seen)).is_some_and(|run| run.gone_by(By::User));
            }
            // The user took away what this is another form of.
            if !new.is_empty() && (own || !deleted) {
                let form = Run::new(text[new].to_owned(), number, false);
                for run in runs[place..].iter_mut().filter(|run| run.at(seen)) {
                    forms.insert(std::mem::replace(&mut run.form, form.id), form.id);
                }
                runs.insert(after.unwrap_or(place), form);
            }
        }
        runs.extend(old.into_iter().map(newer));
        // The forms from before this answer.
        for run in runs.iter_mut().filter(|run| !run.live() && !run.at(seen)) {
            run.form = forms.get(&run.id).copied().unwrap_or(run.form);
        }
        self.runs = runs;
    }

    /// What the app's text changed under this number.
    fn changes_at(&self, number: u64) -> Vec<Change> {
        let mut at = 0;
        let mut changes: Vec<Change> = Vec::new();
        for run in &self.runs {
            let Life { born, gone, .. } = run.last();
            let last = changes.last_mut().filter(|last| last.range.start + last.text.len() == at);
            if gone.is_some_and(|(gone, _)| gone == number) {
                match last {
                    Some(last) => last.range.end += run.text.len(),
                    None => changes.push(Change { range: at..at + run.text.len(), text: String::new() }),
                }
            } else if gone.is_none() {
                if born == number {
                    match last {
                        Some(last) => last.text.push_str(&run.text),
                        None => changes.push(Change { range: at..at, text: run.text.clone() }),
                    }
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
        assert_eq!(rig.shown, "12");
        let next = rig.owed.pop_front().expect("an edit");
        rig.app.answer(&next, "12");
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
    fn an_edit_that_is_taken_behind_a_newer_one_changes_nothing() {
        let mut rig = Rig::new();
        rig.typed("ab");
        let first = rig.owed.pop_front().expect("an edit");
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

    /// The field has put the answer to the first edit under what came after it by the time the second one is
    /// answered.
    #[test]
    fn each_answer_counts_for_the_edit_it_is_to() {
        let second = |typed: &str, answer: fn(&mut FieldText, &TextChanged)| {
            let mut rig = Rig::new();
            rig.typed(typed);
            for answer in [|app: &mut FieldText, edit: &TextChanged| app.answer(edit, "A"), answer] {
                let edit = rig.owed.pop_front().expect("an edit");
                answer(&mut rig.app, &edit);
                rig.render();
            }
            rig.typed("d");
            rig.shown
        };
        assert_eq!(second("axc", FieldText::refuse), "Acd");
        assert_eq!(second("abc", |app, edit| app.answer(edit, "AB")), "ABcd");
        assert_eq!(second("abc", FieldText::apply), "Abcd", "what it took as it was is no word on the first");

        // Digits only, and the whole text goes when it has another character.
        let mut rig = Rig::new();
        rig.typed("x1");
        for shown in ["1", ""] {
            let refused = rig.owed.pop_front().expect("an edit");
            rig.app.refuse(&refused);
            rig.render();
            assert_eq!(rig.shown, shown);
        }
        assert_eq!(rig.settled(), "1");
    }

    #[test]
    fn a_submit_answers_the_edits_in_front_of_it() {
        let mut rig = Rig::new();
        rig.typed("ab");
        let sent = rig.edits.submitted(DraftId::default(), Vec::new());
        rig.typed("x");
        assert_eq!(rig.app.submit(&sent).as_deref(), Ok("ab"));
        rig.render();
        assert_eq!(rig.shown, "x");
        assert_eq!(rig.settled(), "x");

        // The app has an edit from behind it, and would lose that one.
        let mut rig = Rig::new();
        rig.typed("ab");
        let sent = rig.edits.submitted(DraftId::default(), Vec::new());
        rig.typed("x");
        rig.hears(3);
        assert_eq!(rig.app.submit(&sent), Err(Unsent::Changed));
        assert_eq!(rig.app, "abx");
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
                edits.runs.iter().filter(|run| run.live()).count() <= 1,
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
    /// capitals and groups of them, takes no hash or no text with one, gets to them in another order, and gives an old
    /// text again.
    #[test]
    fn random_edits_and_answers() {
        for seed in 1..=20_000u64 {
            let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut rig = Rig::new();
            let (mut letters, mut digits) = ('\u{430}'..='\u{44f}', '0'..='9');
            let formats = dice.roll(3) == 0;
            let refuses = !formats && dice.roll(2) == 0;
            let shuffles = !refuses && dice.roll(2) == 0;
            // The letters that count, and the digit.
            let mut alive: Vec<char> = Vec::new();
            let mut digit: Option<char> = None;
            let mut old: Vec<FieldText> = Vec::new();
            let mut log = Vec::new();
            let hear = |rig: &mut Rig, dice: &mut Dice| {
                let next = if shuffles { dice.roll(rig.owed.len().clamp(1, 3)) } else { 0 };
                let Some(edit) = rig.owed.remove(next) else { return };
                if refuses && edit.text.contains('#') {
                    return rig.app.refuse(&edit);
                }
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
                        (0..=dice.roll(4)).for_each(|_| hear(&mut rig, &mut dice));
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
                hear(&mut rig, &mut dice);
                rig.render();
            }
            assert_eq!(rig.shown, *rig.app, "seed {seed}: the two have to end the same");
            let mut left: Vec<char> = rig.shown.to_lowercase().chars().filter(|c| *c != '-').collect();
            let mut expected: Vec<char> = alive.iter().copied().chain(digit).collect();
            left.sort();
            if refuses {
                // What was typed or deleted beside a hash can be refused with it. Nothing is there twice.
                expected = left.clone();
                expected.dedup();
            }
            expected.sort();
            assert_eq!(left, expected, "seed {seed}: {:?} {log:#?}", rig.shown);
        }
    }
}
