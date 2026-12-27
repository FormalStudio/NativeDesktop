//! When input was made, against what was on screen then. An input that waited while the app was
//! busy is delivered after the frame that replaced what the user saw, and must not act on it.

use collections::FxHashMap;
use scheduler::Instant;
use std::{hash::Hash, time::Duration};

/// Past this, a stamp is on another clock than the ones before it (a tool that makes input can put
/// any number in), not old.
const LONGEST_WAIT_MS: u32 = 60_000;

/// How long the least offset seen holds before it is looked for again, for a display server whose
/// clock runs at another rate than this machine's.
const CALIBRATION: Duration = Duration::from_secs(600);

/// How long after the first stamp the guess at the clock's base stands in for measurement: enough
/// for input that waited for the first screen, which has nothing else to be measured against.
const GUESS_HOLDS: Duration = Duration::from_secs(1);

/// Reads the millisecond stamps a display server puts on input, whose base it does not say.
///
/// Input is never received before it is made. So the least distance seen between a stamp and its
/// receipt is the distance of input that did not wait, and what an event has over it is how long
/// that event waited.
#[derive(Default)]
pub struct InputClock {
    epoch: Option<Instant>,
    guess: Option<u32>,
    first: Option<Instant>,
    /// The least offset since `since`, and that of the span before.
    least: Option<u32>,
    before: Option<u32>,
    since: Option<Instant>,
    /// The last stamped event: when it was received, and how long it had waited.
    last: Option<(Instant, Duration)>,
}

impl InputClock {
    /// A clock that at `at` most likely says `stamp`.
    pub fn guessed(stamp: u32, at: Instant) -> Self {
        Self {
            epoch: Some(at),
            guess: Some(0u32.wrapping_sub(stamp)),
            ..Self::default()
        }
    }

    /// When the event stamped `stamp` and received at `received` was made.
    pub fn made_at(&mut self, stamp: u32, received: Instant) -> Instant {
        let epoch = *self.epoch.get_or_insert(received);
        let offset =
            (received.saturating_duration_since(epoch).as_millis() as u32).wrapping_sub(stamp);
        let first = *self.first.get_or_insert(received);
        if received.saturating_duration_since(first) > GUESS_HOLDS {
            self.guess = None;
        }
        if self
            .since
            .is_none_or(|since| received.saturating_duration_since(since) > CALIBRATION)
        {
            self.since = Some(received);
            self.before = self.least.take().or(self.before);
        }
        // Offsets wrap as the stamps do, so only their distance orders them.
        let over = |least: u32| offset.wrapping_sub(least) as i32;
        let is_other_clock = |known: u32| over(known).unsigned_abs() > LONGEST_WAIT_MS;
        self.guess = self.guess.filter(|guess| !is_other_clock(*guess));
        if [self.least, self.before]
            .into_iter()
            .flatten()
            .any(is_other_clock)
        {
            self.least = None;
            self.before = None;
        }
        if self.least.is_none_or(|least| over(least) < 0) {
            self.least = Some(offset);
        }
        let waited = [self.least, self.before, self.guess]
            .into_iter()
            .flatten()
            .map(over)
            .max()
            .unwrap_or_default();
        let waited = Duration::from_millis(waited.max(0) as u64);
        self.last = Some((received, waited));
        received.checked_sub(waited).unwrap_or(received)
    }

    /// When an event without a stamp, received at `received`, was made: it is taken to have waited
    /// as long as the last stamped one, less the time since that was received.
    pub fn made_unstamped(&self, received: Instant) -> Instant {
        let waited = self.last.map_or(Duration::ZERO, |(at, waited)| {
            waited.saturating_sub(received.saturating_duration_since(at))
        });
        received.checked_sub(waited).unwrap_or(received)
    }
}

/// Since when each control has been on screen without a break. The one rule for input that waited:
/// it acts only on a control that was on screen when it was made.
pub struct Shown<K> {
    since: FxHashMap<K, (Instant, u64)>,
    frame: u64,
}

impl<K> Default for Shown<K> {
    fn default() -> Self {
        Self {
            since: FxHashMap::default(),
            frame: 0,
        }
    }
}

impl<K: Eq + Hash> Shown<K> {
    /// A frame with `controls` on it reached the screen at `at`.
    pub fn frame(&mut self, controls: impl IntoIterator<Item = K>, at: Instant) {
        self.frame += 1;
        for control in controls {
            self.since.entry(control).or_insert((at, 0)).1 = self.frame;
        }
        self.since.retain(|_, (_, frame)| *frame == self.frame);
    }

    /// Whether input made at `made` came before `control` was on screen.
    pub fn predates(&self, control: &K, made: Instant) -> bool {
        self.since.get(control).is_none_or(|(since, _)| made < *since)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Context, Entity, FocusHandle, InputEvent as _, InteractiveElement as _, IntoElement,
        KeyDownEvent, KeyUpEvent, Keystroke, MouseDownEvent, MouseUpEvent, ParentElement as _,
        PlatformInput, Render, StatefulInteractiveElement as _, Styled as _, TestAppContext,
        TouchEvent, TouchId, TouchPhase, VisualTestContext, Window, div, point, px,
    };
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn input_waited_for_what_its_stamp_has_over_the_least_offset() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // The stamps wrap on the way.
        let base = u32::MAX - 1_000;
        let stamp = |ms: u32| base.wrapping_add(ms);
        let mut clock = InputClock::default();
        // The first has nothing to be measured against, and waited 40 ms itself.
        assert_eq!(clock.made_at(stamp(0), at(40)), at(40));
        assert_eq!(clock.made_at(stamp(100), at(102)), at(102));
        assert_eq!(clock.made_at(stamp(1_200), at(2_052)), at(1_202));
        assert_eq!(clock.made_unstamped(at(2_052)), at(1_202));
        assert_eq!(clock.made_unstamped(at(2_152)), at(1_402));
        assert_eq!(clock.made_unstamped(at(4_000)), at(4_000));
        assert_eq!(clock.made_at(stamp(5_000), at(5_002)), at(5_002));
    }

    #[test]
    fn the_first_input_is_measured_against_the_guess() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = InputClock::guessed(5_000, start);
        assert_eq!(clock.made_at(5_100, at(950)), at(100));
        assert_eq!(clock.made_at(5_700, at(951)), at(700));
        assert_eq!(clock.made_at(7_000, at(2_001)), at(2_001));
        // A clock that is behind the guess is measured once the guess has had its time.
        let mut clock = InputClock::guessed(5_000, start);
        assert_eq!(clock.made_at(1_000, at(0)), at(0) - Duration::from_secs(4));
        assert_eq!(clock.made_at(2_500, at(1_500)), at(1_500));
        // One on another base is not measured against it at all.
        let mut clock = InputClock::guessed(5_000, start);
        assert_eq!(clock.made_at(900_000, at(10)), at(10));
    }

    #[test]
    fn input_stamped_by_another_clock_did_not_wait() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = InputClock::default();
        for round in 0..3 {
            let now = 10_000 * round;
            assert_eq!(clock.made_at(7_000_000 + now as u32, at(now)), at(now));
            assert_eq!(clock.made_at(0, at(now + 10)), at(now + 10));
        }
        let now = 40_000;
        assert_eq!(clock.made_at(7_000_000 + now as u32, at(now)), at(now));
        assert_eq!(
            clock.made_at(7_000_100 + now as u32, at(now + 700)),
            at(now + 100)
        );
    }

    #[test]
    fn a_clock_that_drifts_is_measured_again() {
        let start = Instant::now();
        let mut clock = InputClock::default();
        // Half a millisecond a second slow, over two hours.
        for second in (0..7_200u64).step_by(30) {
            let received = start + Duration::from_secs(second);
            let stamp = (second * 1_000 - second / 2) as u32;
            let made = clock.made_at(stamp, received);
            assert!(received - made <= Duration::from_millis(700));
        }
    }

    #[test]
    fn a_control_is_on_screen_from_its_first_frame_until_one_goes_without() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut shown = Shown::default();
        shown.frame(["a"], at(10));
        shown.frame(["a", "b"], at(20));
        assert!(!shown.predates(&"a", at(10)));
        assert!(shown.predates(&"a", at(9)));
        assert!(shown.predates(&"b", at(19)));
        assert!(shown.predates(&"c", at(30)));
        shown.frame(["b"], at(30));
        shown.frame(["a", "b"], at(40));
        assert!(shown.predates(&"a", at(35)));
        assert!(!shown.predates(&"b", at(35)));
    }

    /// A screen of one button. Screen 1 comes where screen 0 was, and its button takes the focus.
    struct Screens {
        screen: usize,
        focus: [FocusHandle; 2],
        clicks: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for Screens {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (screen, clicks) = (self.screen, self.clicks.clone());
            div().size_full().child(
                div()
                    .id(("button", screen))
                    .size(px(50.))
                    .track_focus(&self.focus[screen])
                    .on_click(move |_, _, _| clicks.borrow_mut().push(screen)),
            )
        }
    }

    fn screens(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Screens>,
        Rc<RefCell<Vec<usize>>>,
        &mut VisualTestContext,
    ) {
        let clicks = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = [cx.focus_handle(), cx.focus_handle()];
            window.focus(&focus[0], cx);
            Screens {
                screen: 0,
                focus,
                clicks: clicks.clone(),
            }
        });
        cx.run_until_parked();
        (view, clicks, cx)
    }

    fn show(view: &Entity<Screens>, screen: usize, cx: &mut VisualTestContext) {
        view.update_in(cx, |view, window, cx| {
            view.screen = screen;
            window.focus(&view.focus[screen], cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn send(events: Vec<PlatformInput>, made: Instant, cx: &mut VisualTestContext) {
        for event in events {
            cx.update(|window, cx| {
                window.with_input_made_at(made, |window| window.dispatch_event(event, cx))
            });
        }
        cx.run_until_parked();
    }

    fn click() -> Vec<PlatformInput> {
        let position = point(px(10.), px(10.));
        vec![
            MouseDownEvent {
                position,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input(),
            MouseUpEvent {
                position,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input(),
        ]
    }

    fn key_down(key: &'static str, is_held: bool) -> PlatformInput {
        KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held,
            prefer_character_input: false,
        }
        .to_platform_input()
    }

    fn key_up(key: &'static str) -> PlatformInput {
        KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        }
        .to_platform_input()
    }

    #[gpui::test]
    fn a_click_acts_only_on_a_button_shown_when_it_was_made(cx: &mut TestAppContext) {
        let (view, clicks, cx) = screens(cx);
        let before = Instant::now();
        send(click(), before, cx);
        send(click(), before, cx);
        assert_eq!(clicks.take(), [0, 0]);
        show(&view, 1, cx);
        send(click(), before, cx);
        assert_eq!(clicks.take(), [0; 0]);
        send(click(), Instant::now(), cx);
        assert_eq!(clicks.take(), [1]);
        // The press went to the screen before, so the release has nothing to finish.
        let mut click = click();
        let release = click.split_off(1);
        send(click, Instant::now(), cx);
        show(&view, 0, cx);
        send(release, Instant::now(), cx);
        assert_eq!(clicks.take(), [0; 0]);
    }

    #[gpui::test]
    fn a_tap_acts_only_on_a_button_shown_when_the_finger_came_down(cx: &mut TestAppContext) {
        let (view, clicks, cx) = screens(cx);
        let touch = |phase| {
            TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(10.), px(10.)),
                predicted_position: None,
                force: None,
            }
            .to_platform_input()
        };
        let before = Instant::now();
        show(&view, 1, cx);
        send(vec![touch(TouchPhase::Started)], before, cx);
        send(vec![touch(TouchPhase::Ended)], Instant::now(), cx);
        assert_eq!(clicks.take(), [0; 0]);
        send(vec![touch(TouchPhase::Started)], Instant::now(), cx);
        send(vec![touch(TouchPhase::Ended)], Instant::now(), cx);
        assert_eq!(clicks.take(), [1]);
    }

    #[gpui::test]
    fn a_key_activates_only_a_button_shown_when_it_went_down(cx: &mut TestAppContext) {
        let (view, clicks, cx) = screens(cx);
        for key in ["enter", "space"] {
            show(&view, 0, cx);
            let before = Instant::now();
            send(vec![key_down(key, false), key_up(key)], before, cx);
            assert_eq!(clicks.take(), [0]);
            show(&view, 1, cx);
            send(vec![key_down(key, false)], before, cx);
            send(vec![key_down(key, true), key_up(key)], Instant::now(), cx);
            assert_eq!(clicks.take(), [0; 0], "{key}");
            send(vec![key_down(key, false), key_up(key)], Instant::now(), cx);
            assert_eq!(clicks.take(), [1]);
        }
    }

    #[gpui::test]
    fn a_held_key_does_not_activate_what_takes_the_focus(cx: &mut TestAppContext) {
        let (view, clicks, cx) = screens(cx);
        for key in ["enter", "space"] {
            show(&view, 0, cx);
            cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            });
            show(&view, 1, cx);
            // Dispatched with no age too, where only the focus says whose press it was.
            for _ in 0..2 {
                cx.update(|window, cx| window.dispatch_event(key_down(key, true), cx));
            }
            cx.update(|window, cx| window.dispatch_event(key_up(key), cx));
            assert_eq!(clicks.take(), [0; 0], "{key}");
            // Held on one button, it is still one click.
            for held in [false, true, true] {
                cx.update(|window, cx| window.dispatch_event(key_down(key, held), cx));
            }
            cx.update(|window, cx| window.dispatch_event(key_up(key), cx));
            assert_eq!(clicks.take(), [1], "{key}");
        }
    }
}
