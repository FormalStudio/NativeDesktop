//! What a text field or a terminal was given while a paste into it waits for the clipboard's owner, which can take
//! seconds. Input that comes behind the paste is held until its text is in, then goes in after it.

use std::collections::VecDeque;

/// Input in the order it came, held for as long as a paste in front of it waits.
#[derive(Debug)]
pub struct Held<T> {
    /// In the order the user gave them. A paste has the number of its read until that is done.
    queue: VecDeque<(Option<u64>, T)>,
    reads: u64,
}

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self { queue: VecDeque::new(), reads: 0 }
    }
}

impl<T> Held<T> {
    /// Whether input has to be held.
    pub fn waits(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Takes the place of a paste, for [`Held::arrived`] with the number this returns.
    pub fn expect(&mut self, paste: T) -> u64 {
        self.reads += 1;
        self.queue.push_back((Some(self.reads), paste));
        self.reads
    }

    /// [`Held::expect`], for a paste in front of what is held.
    pub fn expect_next(&mut self, paste: T) -> u64 {
        self.reads += 1;
        self.queue.push_front((Some(self.reads), paste));
        self.reads
    }

    /// Puts input behind what is held.
    pub fn hold(&mut self, input: T) {
        self.queue.push_back((None, input));
    }

    /// Puts input in front of what is held.
    pub fn hold_next(&mut self, input: T) {
        self.queue.push_front((None, input));
    }

    /// The read is done, and `fill` puts what it gave into the paste.
    pub fn arrived(&mut self, read: u64, fill: impl FnOnce(&mut T)) {
        if let Some((waiting, paste)) = self.queue.iter_mut().find(|(waiting, _)| *waiting == Some(read)) {
            *waiting = None;
            fill(paste);
        }
    }

    /// The next input that waits for no read.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<T> {
        self.queue.pop_front_if(|(waiting, _)| waiting.is_none()).map(|(_, input)| input)
    }

    /// What is held, oldest first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> {
        self.queue.iter().map(|(_, input)| input)
    }

    /// [`Held::iter`], to change.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.queue.iter_mut().map(|(_, input)| input)
    }

    /// Lets go of what is not to be kept. A read that is still under way for it then fills nothing.
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        self.queue.retain(|(_, input)| keep(input));
    }

    /// Lets go of everything. A read that is still under way then fills nothing.
    pub fn clear(&mut self) {
        self.queue.clear();
    }
}
