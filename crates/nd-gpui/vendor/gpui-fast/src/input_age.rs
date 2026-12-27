//! When input was made, against what was on screen then. An input that waited while the app was
//! busy is delivered after the frame that replaced what the user saw, and must not act on it.

use crate::{Bounds, Pixels, Point};
use collections::FxHashMap;
use scheduler::Instant;
use std::{collections::VecDeque, hash::Hash, time::Duration};

/// Reads the millisecond stamps a display server puts on input, whose base it does not say.
///
/// Input is never received before it is made, and what an event has over the distance between a stamp
/// and the receipt of input that did not wait is how long it waited. That distance comes from the
/// clock the server is taken to use, and from then on from input known to be read as it was made.
#[derive(Default)]
pub struct InputClock {
    epoch: Option<Instant>,
    /// Received less stamped, for input that did not wait.
    base: Option<u32>,
    /// The last stamped event: when it was received, and how long it had waited.
    last: Option<(Instant, Duration)>,
}

impl InputClock {
    /// A clock that at `at` most likely says `stamp`.
    pub fn guessed(stamp: u32, at: Instant) -> Self {
        Self {
            epoch: Some(at),
            base: Some(0u32.wrapping_sub(stamp)),
            last: None,
        }
    }

    fn offset(&mut self, stamp: u32, received: Instant) -> u32 {
        let epoch = *self.epoch.get_or_insert(received);
        (received.saturating_duration_since(epoch).as_millis() as u32).wrapping_sub(stamp)
    }

    /// When the event stamped `stamp` and received at `received` was made.
    pub fn made_at(&mut self, stamp: u32, received: Instant) -> Instant {
        let offset = self.offset(stamp, received);
        // Offsets wrap as the stamps do, so only their distance orders them.
        let over = offset.wrapping_sub(*self.base.get_or_insert(offset)) as i32;
        if over < 0 {
            self.base = Some(offset);
        }
        let waited = Duration::from_millis(over.max(0) as u64);
        self.last = Some((received, waited));
        received.checked_sub(waited).unwrap_or(received)
    }

    /// The event stamped `stamp` was received at `received` as it was made: the clock is measured
    /// against it from here on, whatever it said before.
    pub fn made_now(&mut self, stamp: u32, received: Instant) {
        self.base = Some(self.offset(stamp, received));
        self.last = Some((received, Duration::ZERO));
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

/// Since when each control has been on screen without a break. Input acts only on a control that was
/// there when it was made. One that comes to stand for something else needs another key.
pub struct Shown<K> {
    /// Since when, and the last frame with it.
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
    /// A frame reached the screen with `controls` on it, each with since when it counts if it was not
    /// there before.
    pub fn frame(&mut self, controls: impl IntoIterator<Item = (K, Instant)>) {
        self.frame += 1;
        let frame = self.frame;
        for (control, since) in controls {
            self.since.entry(control).or_insert((since, frame)).1 = frame;
        }
        self.since.retain(|_, (_, last)| *last == frame);
    }

    /// Since when `control` has been on screen.
    pub fn since(&self, control: &K) -> Option<Instant> {
        self.since.get(control).map(|(since, _)| *since)
    }

    /// Whether input made at `made` came before `control` was on screen.
    pub fn predates(&self, control: &K, made: Instant) -> bool {
        self.since(control).is_none_or(|since| made < since)
    }
}

/// Where a press lands in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Region<K> {
    /// What it acts on there, or `None` for something that is only in the way.
    pub control: Option<K>,
    /// The visible part, in the window.
    pub bounds: Bounds<Pixels>,
    /// It keeps presses from what is under it.
    pub blocks: bool,
}

/// How many frames that differ are kept. An app that is busy draws none, so what the user saw is
/// among the last few, except while something moves.
const KEPT_FRAMES: usize = 64;

/// Where presses landed in the last frames. A press acts only on what it would have hit when it was
/// made, not on something that has come under the pointer since.
pub struct Reach<K> {
    /// Each frame's regions from the back to the front, and since when they were on screen.
    frames: VecDeque<(Instant, Vec<Region<K>>)>,
}

impl<K> Default for Reach<K> {
    fn default() -> Self {
        Self {
            frames: VecDeque::new(),
        }
    }
}

impl<K: PartialEq> Reach<K> {
    /// A frame with `regions` on it, from the back to the front, reached the screen at `at`.
    pub fn frame(&mut self, regions: Vec<Region<K>>, at: Instant) {
        if self.frames.back().is_some_and(|(_, last)| *last == regions) {
            return;
        }
        if self.frames.len() == KEPT_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back((at, regions));
    }

    /// What a press at `position` made at `made` landed on, from the front to the back.
    pub fn at(&self, position: Point<Pixels>, made: Instant) -> impl Iterator<Item = &K> {
        let shown = self.frames.iter().rev().find(|(at, _)| *at <= made);
        let mut blocked = false;
        shown
            .into_iter()
            .flat_map(|(_, regions)| regions.iter().rev())
            .filter(move |region| region.bounds.contains(&position))
            .take_while(move |region| {
                let reached = !blocked;
                blocked |= region.blocks;
                reached
            })
            .filter_map(|region| region.control.as_ref())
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
    fn input_waited_for_what_its_stamp_has_over_input_that_did_not() {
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
    fn input_is_measured_against_the_guess_until_some_is_known_not_to_have_waited() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = InputClock::guessed(1_000, start);
        // Not one of them is read in time, for as long as that goes on.
        assert_eq!(clock.made_at(1_100, at(950)), at(100));
        assert_eq!(clock.made_at(2_300, at(2_150)), at(1_300));
        assert_eq!(clock.made_at(2_600, at(61_601)), at(1_600));
        assert_eq!(clock.made_at(2_601, at(61_601)), at(1_601));
        assert_eq!(clock.made_at(62_602, at(61_602)), at(61_602));
        // The server's clock is another one after all, or a tool's that starts again.
        clock.made_now(700, at(62_000));
        assert_eq!(clock.made_unstamped(at(62_000)), at(62_000));
        assert_eq!(clock.made_at(800, at(62_900)), at(62_100));
        assert_eq!(clock.made_at(1_700, at(63_000)), at(63_000));
    }

    #[test]
    fn a_control_is_on_screen_from_its_first_frame_until_one_goes_without() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut shown = Shown::default();
        let frame = |shown: &mut Shown<&'static str>, ms, controls: &[&'static str]| {
            shown.frame(controls.iter().map(|control| (*control, at(ms))));
        };
        frame(&mut shown, 10, &["a"]);
        // Two that share a name are there for as long as one is.
        frame(&mut shown, 20, &["a", "b", "a"]);
        assert!(!shown.predates(&"a", at(10)));
        assert!(shown.predates(&"a", at(9)));
        assert!(shown.predates(&"b", at(19)));
        assert!(shown.predates(&"c", at(30)));
        frame(&mut shown, 30, &["b"]);
        frame(&mut shown, 40, &["a", "b"]);
        assert!(shown.predates(&"a", at(35)));
        assert!(!shown.predates(&"b", at(35)));
    }

    #[test]
    fn a_press_reaches_what_was_there_when_it_was_made() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let region = |control, y: f32, blocks| Region {
            control,
            bounds: Bounds::new(point(px(0.), px(y)), crate::size(px(10.), px(10.))),
            blocks,
        };
        let (row, a, b) = (Some("row"), Some("a"), Some("b"));
        let mut reach = Reach::default();
        let hit = |reach: &Reach<&'static str>, y: f32, ms| {
            let hit = reach.at(point(px(5.), px(y)), at(ms));
            hit.copied().collect::<Vec<_>>()
        };
        reach.frame(
            vec![
                region(row, 0., false),
                region(a, 0., false),
                region(b, 10., false),
            ],
            at(10),
        );
        // Drawn again as it was, it has been there since the first time.
        reach.frame(
            vec![
                region(row, 0., false),
                region(a, 0., false),
                region(b, 10., false),
            ],
            at(20),
        );
        reach.frame(vec![region(b, 0., false), region(None, 0., true)], at(30));
        assert_eq!(hit(&reach, 5., 9), [""; 0]);
        assert_eq!(hit(&reach, 5., 10), ["a", "row"]);
        assert_eq!(hit(&reach, 15., 29), ["b"]);
        assert_eq!(hit(&reach, 5., 30), [""; 0]);
        reach.frame(vec![region(b, 0., false), region(a, 0., true)], at(40));
        assert_eq!(hit(&reach, 5., 40), ["a"]);
        // Nobody knows any more what was there then.
        for ms in 50..50 + KEPT_FRAMES as u64 {
            reach.frame(vec![region(b, ms as f32, false)], at(ms));
        }
        assert_eq!(hit(&reach, 5., 45), [""; 0]);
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

    #[gpui::test]
    fn a_frame_that_was_not_presented_is_not_on_screen(cx: &mut TestAppContext) {
        let (view, clicks, cx) = screens(cx);
        cx.update(|window, _| window.set_presents(false));
        show(&view, 1, cx);
        let between = Instant::now();
        send(click(), between, cx);
        send(vec![key_down("enter", false), key_up("enter")], between, cx);
        assert_eq!(clicks.take(), [0; 0]);
        cx.update(|window, _| window.set_presents(true));
        show(&view, 1, cx);
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        send(click(), between, cx);
        send(vec![key_down("enter", false), key_up("enter")], between, cx);
        assert_eq!(clicks.take(), [0; 0]);
        send(click(), Instant::now(), cx);
        assert_eq!(clicks.take(), [1]);
    }

    /// Two buttons that stay where they are, and count what they are pressed with.
    struct Pair {
        focus: [FocusHandle; 2],
        clicks: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for Pair {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children((0..2).map(|i| {
                let (clicks, next) = (self.clicks.clone(), self.focus[1].clone());
                div()
                    .id(("button", i))
                    .size(px(50.))
                    .track_focus(&self.focus[i])
                    .on_key_down(move |event, window, cx| {
                        if event.keystroke.key == "down" {
                            window.focus(&next, cx);
                        }
                    })
                    .on_click(move |_, _, _| clicks.borrow_mut().push(i))
            }))
        }
    }

    #[gpui::test]
    fn a_key_is_for_what_had_the_focus_unless_the_user_moved_it(cx: &mut TestAppContext) {
        let clicks = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = [cx.focus_handle(), cx.focus_handle()];
            window.focus(&focus[0], cx);
            Pair {
                focus,
                clicks: clicks.clone(),
            }
        });
        cx.run_until_parked();
        let focus = |i: usize, cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| window.focus(&view.focus[i], cx));
            cx.run_until_parked();
        };
        let enter = || vec![key_down("enter", false), key_up("enter")];
        let before = Instant::now();
        focus(1, cx);
        send(enter(), before, cx);
        assert_eq!(clicks.take(), [0; 0]);
        send(enter(), Instant::now(), cx);
        assert_eq!(clicks.take(), [1]);
        focus(0, cx);
        // Typed one after the other, before either was read.
        let (moved, pressed) = (Instant::now(), Instant::now());
        send(vec![key_down("down", false), key_up("down")], moved, cx);
        send(enter(), pressed, cx);
        assert_eq!(clicks.take(), [1]);
        // A repeat of a key that went down elsewhere.
        focus(0, cx);
        send(
            vec![key_down("enter", true), key_up("enter")],
            Instant::now(),
            cx,
        );
        assert_eq!(clicks.take(), [0; 0]);
    }

    #[gpui::test]
    fn an_undated_drop_is_for_what_the_drag_was_over(cx: &mut TestAppContext) {
        struct Bin(usize, Rc<RefCell<Vec<usize>>>);
        impl Render for Bin {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (bin, dropped) = (self.0, self.1.clone());
                div().size_full().child(
                    div().id(("bin", bin)).size(px(50.)).on_drop(
                        move |_: &crate::ExternalPaths, _, _| dropped.borrow_mut().push(bin),
                    ),
                )
            }
        }
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|_, _| Bin(0, dropped.clone()));
        let position = point(px(10.), px(10.));
        let handle = cx.update(|window, _| window.window_handle());
        let deliver = |event: crate::FileDropEvent, cx: &mut VisualTestContext| {
            cx.test_window(handle)
                .simulate_input(PlatformInput::FileDrop(event));
            cx.run_until_parked();
        };
        use crate::FileDropEvent::{Entered, Pending, Submit};
        let paths = || crate::ExternalPaths(smallvec::smallvec![std::path::PathBuf::from("/a")]);
        for offered_again in [false, true] {
            deliver(
                Entered {
                    position,
                    paths: paths(),
                },
                cx,
            );
            view.update(cx, |bin, cx| {
                bin.0 += 1;
                cx.notify();
            });
            cx.run_until_parked();
            if offered_again {
                deliver(Pending { position }, cx);
            }
            deliver(Submit { position }, cx);
        }
        assert_eq!(dropped.take(), [2]);
    }
}
