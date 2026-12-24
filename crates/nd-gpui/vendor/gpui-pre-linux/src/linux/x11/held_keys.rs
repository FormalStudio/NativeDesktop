use std::collections::VecDeque;

/// More presses than an input method leaves unanswered while it still works.
const UNANSWERED: usize = 64;

struct Press {
    code: u8,
    time: u32,
    held: bool,
}

/// Which key presses are repeats of a held key, as the X server's own events tell it: it sends a
/// release and a press with one time for each repeat, whichever window had the focus when the key
/// went down. A `KeymapNotify` tells less: with a passive grab that replays the key, it lists a key
/// as down before the key's first press arrives.
///
/// An input method sends keys back later, some of them never, and may leave out their time. Where
/// that leaves a doubt the press counts as a new one.
#[derive(Default)]
pub(crate) struct HeldKeys {
    released: Option<(u8, u32)>,
    /// The presses that have not come back to be handled yet.
    presses: VecDeque<Press>,
}

impl HeldKeys {
    /// Records a press before an input method gets it. `sent` is for one from another client's
    /// `SendEvent`.
    pub(crate) fn press(&mut self, code: u8, time: u32, sent: bool) {
        let mut held = !sent && time != 0 && self.released == Some((code, time));
        if self.presses.len() == UNANSWERED {
            self.presses.clear();
            held = false;
        }
        self.presses.push_back(Press { code, time, held });
    }

    /// Records a release, also one that is dropped because a repeat follows it.
    pub(crate) fn release(&mut self, code: u8, time: u32, sent: bool) {
        if !sent {
            self.released = Some((code, time));
        }
    }

    /// Whether the press that is handled now is a repeat.
    pub(crate) fn take(&mut self, code: u8, time: u32) -> bool {
        let exact = self
            .presses
            .iter()
            .position(|press| time != 0 && press.code == code && press.time == time);
        let mut same = self.presses.iter().filter(|press| press.code == code);
        let held = match exact {
            Some(at) => self.presses[at].held,
            None => same.clone().next().is_some() && same.all(|press| press.held),
        };
        let first = || self.presses.iter().position(|press| press.code == code);
        if let Some(at) = exact.or_else(first) {
            self.presses.drain(..=at);
        }
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTER: u8 = 36;
    const LETTER: u8 = 40;

    fn handled(keys: &mut HeldKeys, code: u8, time: u32) -> bool {
        keys.press(code, time, false);
        keys.take(code, time)
    }

    /// A repeat, as the server sends it.
    fn repeat(keys: &mut HeldKeys, code: u8, time: u32) {
        keys.release(code, time, false);
        keys.press(code, time, false);
    }

    #[test]
    fn a_key_repeats_until_it_is_let_go() {
        let mut keys = HeldKeys::default();
        assert!(!handled(&mut keys, ENTER, 1000));
        for time in [1500, 1530] {
            repeat(&mut keys, ENTER, time);
            assert!(keys.take(ENTER, time));
        }
        assert!(!handled(&mut keys, LETTER, 1540));
        keys.release(ENTER, 1600, false);
        assert!(!handled(&mut keys, ENTER, 1700));
    }

    /// The press went to another window, and here only its repeats arrive.
    #[test]
    fn a_key_held_in_another_app_repeats_here() {
        let mut keys = HeldKeys::default();
        repeat(&mut keys, ENTER, 1500);
        assert!(keys.take(ENTER, 1500));
        keys.release(ENTER, 1600, false);
        assert!(!handled(&mut keys, ENTER, 1700));
    }

    /// sxhkd's `~Return` grabs each press and replays it. Its release can go to the grab.
    #[test]
    fn a_press_that_a_grab_replays_is_a_new_one() {
        let mut keys = HeldKeys::default();
        assert!(!handled(&mut keys, ENTER, 1000));
        keys.release(ENTER, 1080, false);
        assert!(!handled(&mut keys, ENTER, 2000));
        assert!(!handled(&mut keys, ENTER, 3000), "no release came");
    }

    #[test]
    fn a_press_without_a_usable_time_is_a_new_one() {
        let mut keys = HeldKeys::default();
        for _ in 0..2 {
            assert!(!handled(&mut keys, ENTER, 0));
            keys.release(ENTER, 0, false);
        }
        keys.release(ENTER, 5000, false);
        assert!(!handled(&mut keys, ENTER, 4990), "from before the release");
    }

    #[test]
    fn a_program_that_types_faster_than_a_hand_presses_anew() {
        let mut keys = HeldKeys::default();
        assert!(!handled(&mut keys, ENTER, 1000));
        keys.release(ENTER, 1007, false);
        assert!(!handled(&mut keys, ENTER, 1013), "xdotool key Return Return");
    }

    #[test]
    fn events_another_client_sends_hold_no_key() {
        let mut keys = HeldKeys::default();
        keys.press(ENTER, 1000, true);
        assert!(!keys.take(ENTER, 1000));
        assert!(!handled(&mut keys, ENTER, 1010), "a real press after it");
        keys.release(ENTER, 2000, true);
        assert!(!handled(&mut keys, ENTER, 2000));
        keys.release(ENTER, 3000, false);
        keys.press(ENTER, 3000, true);
        assert!(!keys.take(ENTER, 3000));
    }

    /// ibus-hangul: text, Return, text, Return, each sent back with time 0.
    #[test]
    fn a_return_an_input_method_sends_back_is_a_new_one() {
        let mut keys = HeldKeys::default();
        for start in [1000, 2000] {
            keys.press(LETTER, start, false);
            keys.release(LETTER, start + 80, false);
            keys.press(ENTER, start + 300, false);
            assert!(!keys.take(ENTER, 0));
            keys.release(ENTER, start + 380, false);
        }
        keys.press(ENTER, 3000, false);
        assert!(!keys.take(ENTER, 0));
        for time in [3500, 3530, 3560] {
            repeat(&mut keys, ENTER, time);
            assert!(keys.take(ENTER, 0), "held down");
        }
    }

    #[test]
    fn an_input_method_that_answers_late_or_never_swallows_no_press() {
        let mut keys = HeldKeys::default();
        keys.press(ENTER, 1000, false);
        repeat(&mut keys, ENTER, 1500);
        assert!(!keys.take(ENTER, 1000), "the first, back after its repeat");
        assert!(keys.take(ENTER, 1500));
        // The first of these is never sent back.
        keys.release(ENTER, 1600, false);
        keys.press(ENTER, 2000, false);
        repeat(&mut keys, ENTER, 2500);
        assert!(!keys.take(ENTER, 0));
        keys.release(ENTER, 2600, false);
        keys.press(ENTER, 3000, false);
        assert!(!keys.take(ENTER, 0));
        for time in 0..200 {
            repeat(&mut keys, ENTER, 4000 + time);
        }
        assert!(!keys.take(ENTER, 0));
    }
}
