//! The IME's edits. `NdActivity`'s `InputConnection` reports them on Android's UI thread; they
//! queue here and the event loop applies them to GPUI's `PlatformInputHandler` on the native
//! thread.
//!
//! Each `show_keyboard`, `hide_keyboard` and composition reset starts a session, and the Java
//! side stamps every edit with the session it belongs to, so edits still in flight for a field
//! that lost focus are dropped instead of landing in the next one.

use std::{
    ops::Range,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use gpui::{KeyDownEvent, Keystroke, PlatformInput, PlatformInputHandler};
use parking_lot::Mutex;

use crate::CallbackSlot;

/// The kinds `NdActivity.nativeIme` passes; the template's Java uses the same numbers.
pub(crate) const COMPOSE: i32 = 0;
pub(crate) const COMMIT: i32 = 1;
/// Deletes `start` UTF-16 units before the selection and `end` after it.
pub(crate) const DELETE_UTF16: i32 = 2;
/// The same in code points.
pub(crate) const DELETE_CODE_POINTS: i32 = 3;
/// The IME's done action or Back while it is open.
pub(crate) const DISMISS: i32 = 4;

static SESSION: AtomicU64 = AtomicU64::new(0);
static COMPOSING: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<Vec<ImeEvent>> = Mutex::new(Vec::new());

pub(crate) struct ImeEvent {
    pub(crate) session: u64,
    pub(crate) kind: i32,
    pub(crate) text: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) fn new_session() -> u64 {
    let session = SESSION.fetch_add(1, Ordering::AcqRel) + 1;
    EVENTS.lock().clear();
    COMPOSING.store(false, Ordering::Release);
    session
}

/// From the UI thread.
pub(crate) fn enqueue(event: ImeEvent) {
    if event.session == SESSION.load(Ordering::Acquire) {
        EVENTS.lock().push(event);
        crate::frame_source::wake();
    }
}

/// Applies the queued edits. `dispatch` delivers the escape a [`DISMISS`] turns into.
pub(crate) fn drain(handler: &CallbackSlot<PlatformInputHandler>, mut dispatch: impl FnMut(PlatformInput)) {
    let events = std::mem::take(&mut *EVENTS.lock());
    for event in events {
        if event.session != SESSION.load(Ordering::Acquire) {
            continue;
        }
        if event.kind == DISMISS {
            finish_composition(handler);
            dispatch(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke { key: "escape".into(), ..Default::default() },
                is_held: false,
                prefer_character_input: false,
            }));
            continue;
        }
        handler.with(|handler| apply(handler, &event));
    }
}

fn apply(handler: &mut PlatformInputHandler, event: &ImeEvent) {
    match event.kind {
        COMPOSE => {
            COMPOSING.store(true, Ordering::Release);
            handler.replace_and_mark_text_in_range(None, &event.text, Some(event.start..event.end));
        }
        COMMIT => {
            COMPOSING.store(false, Ordering::Release);
            handler.replace_text_in_range(None, &event.text);
            handler.unmark_text();
        }
        DELETE_UTF16 | DELETE_CODE_POINTS => {
            let Some(selection) = handler.selected_text_range(false) else { return };
            let Some(text) = handler.text_for_range(0..usize::MAX, &mut None) else { return };
            let range =
                deletion_range(&text, selection.range, event.start, event.end, event.kind == DELETE_CODE_POINTS);
            handler.replace_text_in_range(Some(range), "");
        }
        _ => {}
    }
}

/// Commits a composition in progress, as a tap elsewhere or a focus change does, and restarts
/// the IME so it forgets the composition too.
pub(crate) fn finish_composition(handler: &CallbackSlot<PlatformInputHandler>) {
    if !COMPOSING.swap(false, Ordering::AcqRel) {
        return;
    }
    handler.with(|handler| handler.unmark_text());
    crate::java::reset_composition();
}

/// Rounds UTF-16 endpoints outwards so a surrogate pair is never split.
fn deletion_range(text: &str, selection: Range<usize>, before: usize, after: usize, code_points: bool) -> Range<usize> {
    let mut boundaries = vec![0];
    for ch in text.chars() {
        boundaries.push(boundaries.last().unwrap() + ch.len_utf16());
    }
    let length = *boundaries.last().unwrap();
    if code_points {
        let start = boundaries.partition_point(|offset| *offset < selection.start);
        let end = boundaries.partition_point(|offset| *offset < selection.end);
        boundaries[start.saturating_sub(before)]..boundaries[end.saturating_add(after).min(boundaries.len() - 1)]
    } else {
        let start = selection.start.saturating_sub(before);
        let end = selection.end.saturating_add(after).min(length);
        let start = boundaries.partition_point(|offset| *offset <= start).saturating_sub(1);
        let end = boundaries.partition_point(|offset| *offset < end);
        boundaries[start]..boundaries[end]
    }
}

#[cfg(test)]
mod tests {
    use super::deletion_range;

    #[test]
    fn deletion_keeps_surrogate_pairs_whole() {
        assert_eq!(deletion_range("你😀好", 3..3, 1, 0, false), 1..3);
        assert_eq!(deletion_range("你😀好", 1..1, 0, 1, false), 1..3);
        assert_eq!(deletion_range("你😀好", 3..3, 2, 0, true), 0..3);
        assert_eq!(deletion_range("你😀好", 1..1, 0, 2, true), 1..4);
        assert_eq!(deletion_range("你😀好", 0..0, 99, 99, true), 0..4);
    }
}
