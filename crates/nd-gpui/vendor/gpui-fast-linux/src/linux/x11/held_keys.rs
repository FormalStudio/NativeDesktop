use std::collections::VecDeque;

/// X11 reports a held key as a release and a press at most this many milliseconds apart.
const REPEAT_GAP: u32 = 20;

/// More presses than an input method leaves unanswered while it still works.
const UNANSWERED: usize = 64;

/// Whether a key released at `released` and pressed at `pressed` was held all along. A press
/// without a time (0, as synthetic ones have) or from before the release never was.
pub(crate) fn is_repeat(released: u32, pressed: u32) -> bool {
    pressed != 0
        && pressed
            .checked_sub(released)
            .is_some_and(|gap| gap <= REPEAT_GAP)
}

struct Press {
    code: u8,
    time: u32,
    held: bool,
}

/// Which key presses are repeats of a held key, as the X server's own events tell it. An input
/// method sends keys back later, some of them never, and may leave out their time. Where that
/// leaves a doubt the press counts as a new one.
#[derive(Default)]
pub(crate) struct HeldKeys {
    /// One bit for each keycode.
    down: [u8; 32],
    released: Option<(u8, u32)>,
    /// The presses that have not come back to be handled yet.
    presses: VecDeque<Press>,
}

impl HeldKeys {
    /// Takes over the keys of a `KeymapNotify`, which leaves out the first eight keycodes. The
    /// server sends one with each `FocusIn`, in order with the key events around it.
    pub(crate) fn set_down(&mut self, keys: &[u8; 31]) {
        self.down[1..].copy_from_slice(keys);
    }

    /// Records a press as the server sent it.
    pub(crate) fn press(&mut self, code: u8, time: u32) {
        let (byte, bit) = (usize::from(code / 8), 1 << (code % 8));
        let timed = time != 0 && self.released.is_none_or(|(_, at)| at <= time);
        let repeats = self
            .released
            .is_some_and(|(last, at)| last == code && is_repeat(at, time));
        let mut held = timed && (self.down[byte] & bit != 0 || repeats);
        self.down[byte] |= bit;
        if self.presses.len() == UNANSWERED {
            self.presses.clear();
            held = false;
        }
        self.presses.push_back(Press { code, time, held });
    }

    /// Records a release as the server sent it.
    pub(crate) fn release(&mut self, code: u8, time: u32) {
        self.down[usize::from(code / 8)] &= !(1 << (code % 8));
        self.released = Some((code, time));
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
        keys.press(code, time);
        keys.take(code, time)
    }

    #[test]
    fn a_key_repeats_until_it_is_let_go() {
        let mut keys = HeldKeys::default();
        assert!(!handled(&mut keys, ENTER, 1000));
        assert!(handled(&mut keys, ENTER, 1500), "its release was left out");
        keys.release(ENTER, 1530);
        assert!(handled(&mut keys, ENTER, 1530));
        assert!(!handled(&mut keys, LETTER, 1540));
        keys.release(ENTER, 1600);
        assert!(!handled(&mut keys, ENTER, 1700));
    }

    #[test]
    fn a_press_without_a_usable_time_is_a_new_one() {
        let mut keys = HeldKeys::default();
        for _ in 0..2 {
            assert!(!handled(&mut keys, ENTER, 0));
            keys.release(ENTER, 0);
        }
        keys.release(ENTER, 5000);
        assert!(!handled(&mut keys, ENTER, 4990), "from before the release");
        assert!(!is_repeat(0, 0) && !is_repeat(5000, 4990) && is_repeat(5000, 5020));
    }

    /// ibus-hangul: text, Return, text, Return, each sent back with time 0.
    #[test]
    fn a_return_an_input_method_sends_back_is_a_new_one() {
        let mut keys = HeldKeys::default();
        for start in [1000, 2000] {
            keys.press(LETTER, start);
            keys.release(LETTER, start + 80);
            keys.press(ENTER, start + 300);
            assert!(!keys.take(ENTER, 0));
            keys.release(ENTER, start + 380);
        }
        keys.press(ENTER, 3000);
        assert!(!keys.take(ENTER, 0));
        for time in [3500, 3530, 3560] {
            keys.press(ENTER, time);
            assert!(keys.take(ENTER, 0), "held down");
        }
    }

    #[test]
    fn an_input_method_that_answers_late_or_never_swallows_no_press() {
        let mut keys = HeldKeys::default();
        keys.press(ENTER, 1000);
        keys.press(ENTER, 1500);
        assert!(!keys.take(ENTER, 1000), "the first, back after its repeat");
        assert!(keys.take(ENTER, 1500));
        // The first of these is never sent back.
        keys.release(ENTER, 1600);
        keys.press(ENTER, 2000);
        keys.press(ENTER, 2500);
        assert!(!keys.take(ENTER, 0));
        keys.release(ENTER, 2600);
        keys.press(ENTER, 3000);
        assert!(!keys.take(ENTER, 0));
        for time in 0..200 {
            keys.press(ENTER, 4000 + time);
        }
        assert!(!keys.take(ENTER, 0));
    }

    #[test]
    fn a_key_held_in_another_app_repeats_here() {
        let mut keys = HeldKeys::default();
        let mut down = [0; 31];
        down[usize::from(ENTER / 8) - 1] = 1 << (ENTER % 8);
        keys.set_down(&down);
        assert!(handled(&mut keys, ENTER, 1000));
        assert!(!handled(&mut keys, LETTER, 1010));
        keys.release(ENTER, 1100);
        assert!(!handled(&mut keys, ENTER, 1300));
        // Let go while another app had the focus, so no release came.
        keys.set_down(&[0; 31]);
        assert!(!handled(&mut keys, ENTER, 9000));
    }
}
