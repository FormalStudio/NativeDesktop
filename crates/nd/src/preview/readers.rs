//! The threads that read files for the previews of an app. A call to a dead disk or server hangs
//! for as long as the system lets it and cannot be ended, so a read is given up after a time while
//! its thread stays, and there are only so many of those.

use std::sync::Arc;
use std::time::Duration;

use nd_preview::{Cancel, Loaded};

use super::{Asked, off_the_ui};
use crate::prelude::*;

type Read = Arc<dyn Fn(&Asked, &Cancel) -> Loaded + Send + Sync>;

#[derive(Clone)]
pub(super) struct Readers {
    pub read: Read,
    /// Threads at once, those of reads that were given up included.
    pub most: usize,
    /// How long a file waits for one of them.
    pub patience: Duration,
    /// How long a read may take, and then the drawing of its picture: longer than any helper gets.
    pub deadline: Duration,
    /// One clone for each thread.
    pub running: Arc<()>,
}

impl Default for Readers {
    fn default() -> Self {
        Self {
            read: Arc::new(|asked, cancel| nd_preview::read(&asked.data, &asked.name, &asked.mime, cancel)),
            most: 8,
            patience: Duration::from_secs(2),
            deadline: Duration::from_secs(30),
            running: Arc::default(),
        }
    }
}

impl Readers {
    /// Those of the app.
    pub fn of(cx: &mut App) -> Self {
        if let Some(readers) = cx.try_global::<Self>() {
            return readers.clone();
        }
        let readers = Self::default();
        cx.set_global(readers.clone());
        readers
    }

    pub fn has_room(&self) -> bool {
        // The app's own and this one are no threads.
        Arc::strong_count(&self.running) < self.most + 2
    }

    /// Reads `asked` on a thread of its own. False where the system gives none.
    pub fn start(&self, asked: Asked, cancel: Cancel, done: impl FnOnce(Loaded, &mut App) + 'static) -> bool {
        let (read, running) = (self.read.clone(), self.running.clone());
        off_the_ui(
            move || {
                let _running = running;
                read(&asked, &cancel)
            },
            done,
        )
    }
}
