//! The text an app gives back to a field the user goes on typing in. The app answers each edit it is
//! told of with the text it now has, at once or much later, and the field has to tell an answer to an
//! older edit from a text of the app's own.

use std::collections::VecDeque;

use nd_gpui::gpui::SharedString;

use crate::styled_text::changed_range;

/// What a field knows of the app's text. The backend tells it every edit it reports
/// ([`Answers::reported`]) and every text the app gives ([`Answers::answer`]).
#[derive(Clone, Debug, Default)]
pub struct Answers {
    app: Option<SharedString>,
    /// What the field holds: the last edit reported, or the app's text written since.
    held: SharedString,
    /// The edits the app has not answered, oldest first.
    owed: VecDeque<SharedString>,
    /// The app has given a text since it heard of the last edit.
    asked: bool,
    /// The app answers an edit in the frame it hears of it, so a text it leaves as it was refuses the edit.
    /// One that answers later is only not done yet.
    prompt: bool,
}

/// What the app's text means for the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Nothing new, or the answer to an edit the user has typed past.
    Nothing,
    /// The app has the text the field reported last.
    Current,
    /// The app's own text.
    Write(Write),
}

/// A text of the app's own, to put in the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Write {
    pub text: SharedString,
    base: SharedString,
    keep: bool,
}

impl Write {
    /// For a write that has to wait: what the user puts in the field meanwhile stays.
    pub fn waits(self) -> Self {
        Self { keep: true, ..self }
    }

    /// The field's text once this is written over `now`.
    pub fn over(&self, now: &str) -> SharedString {
        if !self.keep || now == &*self.base {
            return self.text.clone();
        }
        let (mine, len) = changed_range(&self.base, now);
        let (theirs, their_len) = changed_range(&self.base, &self.text);
        let moved = |at: usize| match at {
            _ if at >= theirs.end => at - theirs.len() + their_len,
            _ if at > theirs.start => theirs.start + their_len,
            _ => at,
        };
        let typed = &now[mine.start..mine.start + len];
        let end = moved(mine.end);
        // Where both changed the same text, the app's stays, and what was typed goes behind it.
        let both = mine.start < theirs.end && theirs.start < mine.end;
        let start = if both { end } else { moved(mine.start) };
        format!("{}{typed}{}", &self.text[..start], &self.text[end..]).into()
    }
}

impl Answers {
    /// The app's text as it last gave it.
    pub fn app(&self) -> Option<&SharedString> {
        self.app.as_ref()
    }

    /// The text the field last reported or was given.
    pub fn held(&self) -> &SharedString {
        &self.held
    }

    /// The user's edit left `text` in the field, and the app is told.
    pub fn reported(&mut self, text: SharedString) {
        self.held = text.clone();
        // An app that changes every edit answers none of them with its text.
        if self.owed.len() == 256 {
            self.owed.pop_front();
        }
        self.owed.push_back(text);
        self.asked = false;
    }

    /// The field has the app's `text` again, which was written later than it was given.
    pub fn written(&mut self, text: SharedString) {
        self.held = text;
    }

    /// The app gives `text`. `heard` is whether it has handled every edit reported so far.
    pub fn answer(&mut self, text: &SharedString, heard: bool) -> Answer {
        let first = heard && !self.asked;
        self.asked |= heard;
        let current = self.held == *text;
        let base = self.held.clone();
        if self.app.as_ref() == Some(text) {
            if !first || !self.prompt {
                return Answer::Nothing;
            }
            self.owed.clear();
            return if current { Answer::Nothing } else { self.write(text, base, false) };
        }
        let before = self.app.replace(text.clone());
        // Of two edits with the same text, the answer to the first comes first. It makes no difference once
        // there is nothing typed that the second one would be too early for.
        let typed = self.owed.back() == Some(&base);
        let mut owed = self.owed.iter();
        let found = match typed && !(first && self.prompt) {
            true => owed.position(|edit| edit == text),
            false => owed.rposition(|edit| edit == text),
        };
        if let Some(at) = found {
            let last = at + 1 == self.owed.len();
            self.owed.drain(..=at);
            if last && first {
                self.prompt = true;
            } else if heard {
                self.prompt = false;
            }
            return match last {
                false => Answer::Nothing,
                true if current => Answer::Current,
                true => self.write(text, base, false),
            };
        }
        // What comes with the first word of an edit can still be older than it, except from an app that
        // always answers at once.
        if self.owed.is_empty() || first && self.prompt {
            self.owed.clear();
            return if current { Answer::Current } else { self.write(text, base, false) };
        }
        self.prompt = false;
        // Which edit this follows is not known, but a field that was emptied had what the app gave last.
        match before {
            Some(before) if text.is_empty() => self.write(text, before, true),
            _ => self.write(text, base, false),
        }
    }

    fn write(&mut self, text: &SharedString, base: SharedString, keep: bool) -> Answer {
        self.held = text.clone();
        Answer::Write(Write { text: text.clone(), base, keep })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field and what it shows, as the backends drive it.
    #[derive(Default)]
    struct Field {
        answers: Answers,
        text: String,
    }

    impl Field {
        fn edit(&mut self, text: &str) -> SharedString {
            self.text = text.to_owned();
            self.answers.reported(text.to_owned().into());
            text.to_owned().into()
        }

        /// What the app hears of its own text, if it does.
        fn answer(&mut self, text: &str, heard: bool) -> Option<SharedString> {
            let Answer::Write(write) = self.answers.answer(&text.to_owned().into(), heard) else { return None };
            let now = write.over(&self.text);
            self.text = now.to_string();
            (now != write.text).then(|| self.edit(&now))
        }
    }

    #[test]
    fn an_answer_to_an_older_edit_changes_nothing() {
        let mut f = Field::default();
        f.answer("", true);
        for text in ["h", "hi", "hix"] {
            f.edit(text);
        }
        for text in ["", "h", "h", "hi", "hix"] {
            assert_eq!(f.answer(text, true), None);
            assert_eq!(f.text, "hix", "{text:?}");
        }
        f.answer("h", true);
        assert_eq!(f.text, "h", "answered, it is a text of the app's own");

        // The letter that was typed and deleted again is still to be answered.
        f.edit("ha");
        f.edit("h");
        for text in ["h", "ha", "h"] {
            f.answer(text, true);
            assert_eq!(f.text, "h");
        }
    }

    #[test]
    fn a_text_of_the_apps_own_wins() {
        let mut f = Field::default();
        f.edit("teh");
        f.answer("the", true);
        assert_eq!(f.text, "the");
        f.answer("teh", true);
        assert_eq!(f.text, "teh", "the user's text again, by an undo of the app's");
        f.edit("");
        f.answer("", true);
        f.edit("tag,");
        f.answer("tag,", true);
        f.answer("", true);
        assert_eq!(f.text, "", "a text that was typed before is no answer once the edits are answered");
    }

    #[test]
    fn an_app_that_answers_at_once_can_refuse() {
        let mut f = Field::default();
        f.edit("1");
        f.answer("1", true);
        f.edit("1a");
        f.answer("1", false);
        assert_eq!(f.text, "1a", "it has not heard of the edit");
        f.answer("1", true);
        assert_eq!(f.text, "1");
        f.edit("12");
        f.answer("12", true);
        f.edit("12");
        f.answer("12", true);
        f.answer("12", true);
        assert_eq!(f.text, "12");

        // One that has answered late is given its time from then on.
        f.edit("123");
        f.edit("1234");
        f.answer("123", true);
        f.edit("12345");
        f.answer("123", true);
        assert_eq!(f.text, "12345");
    }

    #[test]
    fn a_field_emptied_late_keeps_what_was_typed_since() {
        let mut f = Field::default();
        f.answer("", true);
        f.edit("hi");
        f.answer("", true);
        f.answer("hi", true);
        f.edit("hiy");
        f.edit("hiyo");
        assert_eq!(f.answer("", true).as_deref(), Some("yo"), "and the app hears it");
        for text in ["hiy", "hiyo", "yo"] {
            f.answer(text, true);
            assert_eq!(f.text, "yo");
        }
    }

    #[test]
    fn a_write_that_waited_goes_under_what_was_composed() {
        let over = |base: &str, text: &str, now: &str| {
            let write = Write { text: text.to_owned().into(), base: base.to_owned().into(), keep: false };
            assert_eq!(write.over(now), text);
            write.waits().over(now).to_string()
        };
        assert_eq!(over("hi", "", "hi\u{e9}"), "\u{e9}");
        assert_eq!(over("hi", "HI", "hi\u{e9}"), "HI\u{e9}");
        assert_eq!(over("hi", "oh, hi", "h\u{e9}i"), "oh, h\u{e9}i");
        assert_eq!(over("hi there", "hi you", "hi there"), "hi you");
        assert_eq!(over("old", "app", "\u{e9}"), "app\u{e9}", "composed over the selected text");
        assert_eq!(over("hi you", "hi you!", "you"), "you!");
        assert_eq!(over("\u{e8}", "\u{ea}", "\u{e8}\u{e9}"), "\u{ea}\u{e9}");
    }

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % sides
        }
    }

    /// An app that answers when it gets to it, and now and then writes a text of its own. Each letter typed is
    /// another one, so a letter that is gone shows.
    #[test]
    fn random_keys_answers_and_writes() {
        for seed in 1..=20_000u64 {
            let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let (mut f, mut app) = (Field::default(), SharedString::default());
            let mut owed: VecDeque<SharedString> = VecDeque::new();
            let mut letters = ('a'..='z').chain('A'..='Z');
            let writes = dice.roll(2) == 0;
            f.answer("", true);
            for _ in 0..dice.roll(40) {
                match dice.roll(8) {
                    0..=3 => {
                        let mut text = f.text.clone();
                        let at = dice.roll(text.len() as u64 + 1) as usize;
                        text.insert(at, letters.next().expect("a letter"));
                        owed.push_back(f.edit(&text));
                    }
                    4 if !f.text.is_empty() => {
                        let text = f.text[1..].to_owned();
                        owed.push_back(f.edit(&text));
                    }
                    5 | 6 => {
                        let before = f.text.clone();
                        // The frame that lets the app hear of the edits, which it leaves for later.
                        owed.extend(f.answer(&app, true));
                        for _ in 0..=dice.roll(3) {
                            app = owed.pop_front().unwrap_or(app);
                        }
                        owed.extend(f.answer(&app, true));
                        assert!(writes || f.text == before, "seed {seed}: {before:?} became {:?}", f.text);
                    }
                    7 if writes => {
                        let answered = owed.is_empty();
                        app = if dice.roll(2) == 0 { "".into() } else { format!("[{}]", dice.roll(99)).into() };
                        owed.extend(f.answer(&app, true));
                        assert!(!answered || f.text == *app, "seed {seed}: {app:?} did not win over {:?}", f.text);
                    }
                    _ => {}
                }
            }
            while let Some(next) = owed.pop_front() {
                app = next;
                owed.extend(f.answer(&app, true));
            }
            assert_eq!(f.text, *app, "seed {seed}: the two have to end the same");
        }
    }
}
