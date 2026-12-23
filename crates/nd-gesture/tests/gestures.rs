//! Tier 1: arbitration and momentum on the test clock (ARCHITECTURE.md 6.1, M4 gate).

mod gate_m4 {
    use nd_core::{NodeId, Point, Rect, Size};
    use nd_gesture::*;

    fn p(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    fn size(width: f32, height: f32) -> Size {
        Size { width, height }
    }

    const BOUNDS: Rect = Rect::new(0., 0., 400., 600.);

    fn scroll(phase: ScrollPhase, delta: Point, time: f64) -> ScrollInput {
        ScrollInput {
            position: p(10., 10.),
            delta,
            phase,
            momentum: MomentumPhase::None,
            time,
            modifiers: KeyModifiers::default(),
            reports_lift: None,
        }
    }

    /// Feeds `steps` scroll deltas at 120 Hz starting at `t`; returns the time after the last.
    fn fingers(router: &mut GestureRouter, hit: &[HitEntry<'_>], delta: Point, steps: usize, mut t: f64) -> f64 {
        router.scroll(&scroll(ScrollPhase::Began, Point::default(), t), hit);
        for _ in 0..steps {
            t += 1. / 120.;
            router.scroll(&scroll(ScrollPhase::Changed, delta, t), hit);
        }
        t
    }

    fn lift(router: &mut GestureRouter, t: f64) -> Vec<Output> {
        router.scroll(&scroll(ScrollPhase::Ended, Point::default(), t), &[])
    }

    /// Steps the frame clock at `hz` until nothing animates; returns the offsets seen and the end.
    fn run(router: &mut GestureRouter, node: NodeId, from: f64, hz: f64) -> (Vec<f32>, f64) {
        let mut t = from;
        let mut seen = Vec::new();
        for _ in 0..(hz as usize * 10) {
            t += 1. / hz;
            router.step(t);
            seen.push(router.scroll_offset(node).y);
            if !router.needs_frame() {
                break;
            }
        }
        (seen, t)
    }

    /// A router with AppKit's rubber band, which these physics tests were written against on
    /// every OS.
    fn bouncy() -> GestureRouter {
        GestureRouter::new(GestureConfig { overscroll: true, ..GestureConfig::default() })
    }

    fn vertical() -> GestureSet {
        GestureSet { scroll: Axes { horizontal: false, vertical: true }, ..GestureSet::default() }
    }

    /// GTK and WinUI stop at the edge: no rubber band while dragging, a fling ends there.
    #[test]
    fn without_overscroll_the_content_stops_at_the_edge() {
        let mut router = GestureRouter::new(GestureConfig { overscroll: false, ..GestureConfig::default() });
        let list = NodeId(1);
        let set = vertical();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(0., -30.), 10, 0.);
        assert_eq!(router.scroll_offset(list).y, 0., "pulling down at the top does nothing");
        let t = fingers(&mut router, &hit, p(0., 60.), 12, t);
        lift(&mut router, t);
        let (seen, _) = run(&mut router, list, t, 120.);
        assert!(seen.iter().all(|y| *y <= 400.), "the fling never passes the end: {seen:?}");
        assert_eq!(router.scroll_offset(list).y, 400.);
    }

    /// A trackpad that sends only moves (XI2 smooth scrolling): the gesture ends by itself once the
    /// deltas stop, and the next scroll over another scroller goes to that one.
    #[test]
    fn a_scroll_with_no_began_or_ended_ends_when_the_deltas_stop() {
        let mut router = bouncy();
        let (sidebar, thread) = (NodeId(1), NodeId(2));
        let set = vertical();
        router.set_scroll_extent(sidebar, &set, size(300., 600.), size(300., 3000.));
        router.set_scroll_extent(thread, &set, size(400., 600.), size(400., 3000.));
        let on_sidebar = [HitEntry { node: sidebar, gestures: &set, bounds: Rect::new(0., 0., 300., 600.) }];
        let on_thread = [HitEntry { node: thread, gestures: &set, bounds: Rect::new(300., 0., 400., 600.) }];
        let moved = |router: &mut GestureRouter, hit: &[HitEntry<'_>], t: f64| {
            router.scroll(&scroll(ScrollPhase::Changed, p(0., 10.), t), hit);
        };
        let mut t = 0.;
        for _ in 0..10 {
            t += 1. / 120.;
            moved(&mut router, &on_sidebar, t);
        }
        assert!(router.scroll_offset(sidebar).y > 0., "the sidebar follows the fingers");
        assert!(router.needs_frame(), "frames keep coming while the gesture may still be live");
        let paused = router.scroll_offset(sidebar);
        let (_, end) = run(&mut router, sidebar, t, 120.);
        if cfg!(target_os = "linux") {
            assert_eq!(router.scroll_offset(sidebar), paused, "a pause is not a fling");
        }
        assert!(!router.needs_frame(), "the gesture settled by {end}");
        let settled = router.scroll_offset(sidebar).y;
        t = end + 0.5;
        for _ in 0..10 {
            t += 1. / 120.;
            moved(&mut router, &on_thread, t);
        }
        assert!(router.scroll_offset(thread).y > 0., "the next scroll goes to the scroller under it");
        assert_eq!(router.scroll_offset(sidebar).y, settled, "and the sidebar stays put");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xi2_slow_motion_survives_idle_frames_and_gaps_between_events() {
        let mut router = GestureRouter::default();
        let list = NodeId(1);
        let set = vertical();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let moved = |t| scroll(ScrollPhase::Changed, p(0., 2.75), t);
        router.scroll(&moved(0.), &hit);
        router.step(0.11);
        assert!(!router.needs_frame());
        router.scroll(&moved(0.2), &hit);
        router.scroll(&moved(0.4), &hit);
        assert_eq!(router.scroll_offset(list), p(0., 8.25));
        router.step(0.51);
        assert!(!router.needs_frame());
        assert_eq!(router.scroll_offset(list), p(0., 8.25));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xi2_pending_motion_expires_after_a_missed_stop() {
        let mut router = GestureRouter::default();
        let list = NodeId(1);
        let set = vertical();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let moved = |t| scroll(ScrollPhase::Changed, p(0., 5.), t);
        router.scroll(&moved(0.), &hit);
        router.step(0.11);
        router.scroll(&moved(1.), &hit);
        assert_eq!(router.scroll_offset(list).y, 0.);
        router.scroll(&moved(2.), &hit);
        assert_eq!(router.scroll_offset(list).y, 0.);
        router.scroll(&moved(2.01), &hit);
        assert_eq!(router.scroll_offset(list).y, 10.);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xi2_pending_motion_never_crosses_targets_or_an_explicit_stop() {
        let mut router = GestureRouter::default();
        let set = vertical();
        let (a, b) = (NodeId(1), NodeId(2));
        for node in [a, b] {
            router.set_scroll_extent(node, &set, size(400., 600.), size(400., 1000.));
        }
        let hit = |node| [HitEntry { node, gestures: &set, bounds: BOUNDS }];
        let moved = |t| scroll(ScrollPhase::Changed, p(0., 5.), t);
        router.scroll(&moved(0.), &hit(a));
        router.scroll(&moved(0.2), &hit(b));
        assert_eq!(router.scroll_offset(b).y, 0.);
        router.step(0.31);
        lift(&mut router, 0.32);
        router.scroll(&moved(0.4), &hit(b));
        assert_eq!(router.scroll_offset(b).y, 0.);
        router.scroll(&moved(0.6), &hit(b));
        assert_eq!(router.scroll_offset(b).y, 10.);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xi2_shelf_keeps_the_swipe_at_its_edge_across_a_pause() {
        let mut router = GestureRouter::default();
        let shelf = NodeId(1);
        let room = |back| GestureSet {
            external_scroll: Some(HorizontalRoom { back, forward: true }),
            ..GestureSet::default()
        };
        let page = GestureSet { navigate: true, ..GestureSet::default() };
        let hit = |gestures| {
            [
                HitEntry { node: shelf, gestures, bounds: BOUNDS },
                HitEntry { node: NodeId(2), gestures: &page, bounds: BOUNDS },
            ]
        };
        let (middle, edge) = (room(true), room(false));
        let moved = |t| scroll(ScrollPhase::Changed, p(-220., 0.), t);
        let routed = [Output::ExternalScroll { node: shelf, dx: -220. }];
        assert_eq!(router.scroll(&moved(0.), &hit(&middle)), routed);
        assert!(router.step(0.11).is_empty());
        let resumed = router.scroll(&moved(0.2), &hit(&edge));
        assert!(lift(&mut router, 0.21).is_empty());
        assert_eq!(resumed, routed);
        router.scroll(&moved(0.3), &hit(&edge));
        assert_eq!(
            lift(&mut router, 0.31),
            [Output::Event(NodeId(2), GestureEvent::Navigate(NavigateEvent { direction: SwipeDirection::Back }))]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shelf_yields_to_the_outer_scroller_after_a_missed_stop() {
        let mut router = GestureRouter::default();
        let (shelf, outer) = (NodeId(1), NodeId(2));
        let set = GestureSet { scroll: Axes { horizontal: true, vertical: false }, ..GestureSet::default() };
        router.set_scroll_extent(outer, &set, size(400., 600.), size(1000., 600.));
        let mut moved = |time, forward| {
            let inner =
                GestureSet { external_scroll: Some(HorizontalRoom { back: true, forward }), ..GestureSet::default() };
            let hit = [
                HitEntry { node: shelf, gestures: &inner, bounds: BOUNDS },
                HitEntry { node: outer, gestures: &set, bounds: BOUNDS },
            ];
            router.scroll(&scroll(ScrollPhase::Changed, p(20., 0.), time), &hit)
        };
        let routed = [Output::ExternalScroll { node: shelf, dx: 20. }];
        assert_eq!(moved(0., true), routed);
        assert_eq!(moved(1., false), routed);
        assert_eq!(moved(3., false), [Output::Scroll { node: outer, offset: p(20., 0.) }]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xi2_only_an_explicit_stop_can_navigate() {
        let mut router = GestureRouter::default();
        let page = GestureSet { navigate: true, ..GestureSet::default() };
        let hit = [HitEntry { node: NodeId(1), gestures: &page, bounds: BOUNDS }];
        router.scroll(&scroll(ScrollPhase::Changed, p(-220., 0.), 0.), &hit);
        assert!(router.step(0.11).is_empty());
        assert!(lift(&mut router, 0.12).is_empty());
        router.scroll(&scroll(ScrollPhase::Changed, p(-220., 0.), 1.), &hit);
        assert_eq!(
            lift(&mut router, 1.01),
            [Output::Event(NodeId(1), GestureEvent::Navigate(NavigateEvent { direction: SwipeDirection::Back }))]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xi2_retargets_after_a_pause_even_before_the_next_frame() {
        let mut router = GestureRouter::default();
        let page = GestureSet { swipe_page: true, ..GestureSet::default() };
        let mut moved = |node, time| {
            let input = scroll(ScrollPhase::Changed, p(-250., 0.), time);
            router.scroll(&input, &[HitEntry { node, gestures: &page, bounds: BOUNDS }])
        };
        moved(NodeId(1), 0.);
        let out = moved(NodeId(2), 0.2);
        assert!(matches!(
            out.as_slice(),
            [
                Output::Event(
                    NodeId(1),
                    GestureEvent::SwipePage(SwipePageEvent { phase: GesturePhase::Cancelled, .. })
                ),
                Output::Event(NodeId(2), GestureEvent::SwipePage(SwipePageEvent { phase: GesturePhase::Began, .. })),
            ]
        ));
    }

    fn native(gesture: TrackpadGesture, fingers: u32, phase: GesturePhase, time: f64) -> TrackpadInput {
        TrackpadInput { gesture, fingers, phase, time, position: p(10., 10.), modifiers: KeyModifiers::default() }
    }

    #[test]
    fn pinch_and_rotation_keep_their_own_targets_until_cancellation() {
        let mut router = GestureRouter::default();
        let zoom = GestureSet { pinch: true, ..GestureSet::default() };
        let turn = GestureSet { rotate: true, ..GestureSet::default() };
        let hit = [
            HitEntry { node: NodeId(1), gestures: &zoom, bounds: BOUNDS },
            HitEntry { node: NodeId(2), gestures: &turn, bounds: BOUNDS },
        ];
        let pinch = |phase| native(TrackpadGesture::Pinch { scale: 1.25, degrees: -6. }, 2, phase, 0.);
        router.trackpad(&pinch(GesturePhase::Began), &hit);
        for phase in [GesturePhase::Changed, GesturePhase::Cancelled] {
            assert_eq!(
                router.trackpad(&pinch(phase), &[]),
                [
                    Output::Event(
                        NodeId(1),
                        GestureEvent::Pinch(PinchEvent { position: p(10., 10.), scale: 1.25, phase })
                    ),
                    Output::Event(
                        NodeId(2),
                        GestureEvent::Rotate(RotateEvent { position: p(10., 10.), degrees: -6., phase })
                    ),
                ]
            );
        }
        assert!(router.trackpad(&pinch(GesturePhase::Changed), &hit).is_empty());
    }

    #[test]
    fn native_swipe_reserves_shell_fingers_and_cancellation_never_commits() {
        let mut router = GestureRouter::default();
        let page = GestureSet { swipe_page: true, ..GestureSet::default() };
        let hit = [HitEntry { node: NodeId(1), gestures: &page, bounds: BOUNDS }];
        let swipe = |count, phase, x| native(TrackpadGesture::Swipe { delta: p(x, 0.) }, count, phase, 0.);
        for count in [2, 3, 4] {
            for phase in [GesturePhase::Began, GesturePhase::Changed, GesturePhase::Ended] {
                assert!(router.trackpad(&swipe(count, phase, 300.), &hit).is_empty());
            }
        }
        router.scroll(&scroll(ScrollPhase::Began, Point::default(), 0.), &hit);
        for (x, progress, phase) in
            [(100., 0.25, GesturePhase::Began), (200., 0.75, GesturePhase::Changed), (0., 0., GesturePhase::Cancelled)]
        {
            let input_phase = if x == 0. { ScrollPhase::Cancelled } else { ScrollPhase::Changed };
            let event = SwipePageEvent {
                direction: SwipeDirection::Back,
                progress,
                travel: if x == 0. { 300. } else { progress * 400. },
                phase,
                end: (x == 0.).then_some(SwipeEnd::Cancelled),
            };
            assert_eq!(
                router.scroll(&scroll(input_phase, p(-x, 0.), 0.), &[]),
                [Output::Event(NodeId(1), GestureEvent::SwipePage(event))]
            );
        }
    }

    #[test]
    fn cancelling_a_full_row_swipe_restores_the_row_without_an_action() {
        let mut router = GestureRouter::default();
        let row = NodeId(1);
        let config = RowSwipeConfig {
            leading: 0.,
            trailing: 80.,
            full_swipe: Some(RowEdge::Trailing),
            ..RowSwipeConfig::default()
        };
        let set = GestureSet { row_swipe: Some(config), ..GestureSet::default() };
        router.set_row_config(row, &set, 400.);
        let hit = [HitEntry { node: row, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(30., 0.), 10, 0.);
        let out = router.scroll(&scroll(ScrollPhase::Cancelled, Point::default(), t), &hit);
        assert!(matches!(
            out.as_slice(),
            [Output::Event(
                _,
                GestureEvent::RowSwipe(RowSwipeEvent { phase: GesturePhase::Cancelled, full: false, .. })
            )]
        ));
        router.step(t + 2.);
        assert_eq!(router.row(row).unwrap().offset(), 0.);
    }

    #[test]
    fn cancelling_an_overscroll_springs_from_the_displayed_offset() {
        let mut router = bouncy();
        let list = NodeId(1);
        let set = vertical();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(0., -30.), 10, 0.);
        let pulled = router.scroll_offset(list).y;
        assert!(pulled < 0.);
        router.scroll(&scroll(ScrollPhase::Cancelled, Point::default(), t), &[]);
        assert_eq!(router.scroll_offset(list).y, pulled);
        router.step(t + 0.02);
        assert!((pulled..0.).contains(&router.scroll_offset(list).y));
        router.step(t + 2.);
        assert_eq!(router.scroll_offset(list).y, 0.);
    }

    #[test]
    fn holding_or_starting_twice_during_a_bounce_never_snaps_to_the_edge() {
        for hold in [false, true] {
            let mut router = bouncy();
            let list = NodeId(1);
            let set = vertical();
            router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
            let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
            let t = fingers(&mut router, &hit, p(0., -30.), 10, 0.) + 0.1;
            lift(&mut router, t);
            let t = t + 0.02;
            router.step(t);
            let bouncing = router.scroll_offset(list).y;
            assert!(bouncing < 0.);
            if hold {
                router.trackpad(&native(TrackpadGesture::Hold, 1, GesturePhase::Began, t), &hit);
            } else {
                fingers(&mut router, &hit, Point::default(), 0, t);
                fingers(&mut router, &hit, Point::default(), 0, t);
                lift(&mut router, t);
            }
            assert_eq!(router.scroll_offset(list).y, bouncing, "hold = {hold}");
            router.step(t + 0.02);
            assert!(router.scroll_offset(list).y > bouncing);
            router.step(t + 2.);
            assert_eq!(router.scroll_offset(list).y, 0.);
        }
    }

    #[test]
    fn a_hold_catches_a_fling_and_only_linux_reduces_the_next_one() {
        let mut router = bouncy();
        let list = NodeId(1);
        let set = vertical();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 10000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(0., 12.), 12, 0.);
        lift(&mut router, t);
        router.step(t + 0.05);
        let caught = router.scroll_offset(list);
        assert!(caught.y > 144.);
        router.trackpad(&native(TrackpadGesture::Hold, 1, GesturePhase::Began, t + 0.05), &hit);
        router.step(t + 1.);
        assert_eq!(router.scroll_offset(list), caught);
        assert!(!router.needs_frame());
        router.set_reduce_motion(true);
        let t = fingers(&mut router, &hit, p(0., 12.), 12, 2.);
        lift(&mut router, t);
        assert_eq!(router.needs_frame(), !cfg!(target_os = "linux"));
        assert_eq!(router.scroll_offset(list).y, caught.y + 144.);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn navigation_tracks_its_own_pane_and_reverses_without_navigating() {
        let mut router = GestureRouter::default();
        let pane = NodeId(1);
        let set = GestureSet { navigate: true, ..GestureSet::default() };
        let hit = [HitEntry { node: pane, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(-15., 0.), 4, 0.);
        assert_eq!(router.navigation_offset(pane, t), 60.);
        assert_eq!(router.navigation_offset(NodeId(2), t), 0.);
        assert!(lift(&mut router, t + 0.2).is_empty());
        router.step(1.);
        assert_eq!(router.navigation_offset(pane, 1.), 0.);
        for (delta, direction) in [(30., SwipeDirection::Forward), (-30., SwipeDirection::Back)] {
            let t = fingers(&mut router, &hit, p(delta, 0.), 10, 2.);
            assert_eq!(
                lift(&mut router, t),
                [Output::Event(pane, GestureEvent::Navigate(NavigateEvent { direction }))]
            );
        }
        router.set_reduce_motion(true);
        assert_eq!(router.navigation_offset(pane, 3.), 0.);
        assert!(!router.needs_frame());
        assert!((project(1200.) - 300.).abs() < 0.01);
    }

    // Momentum and rubber band.

    #[test]
    fn a_fling_travels_its_projected_distance_and_stops() {
        let mut s = Scroller::new(Axes::BOTH);
        s.set_extent(size(400., 600.), size(400., 100_000.));
        s.begin(0.);
        let mut t = 0.;
        for _ in 0..12 {
            t += 1. / 120.;
            s.track(p(0., 10.), None, t);
        }
        let released = s.offset().y;
        s.end(t);
        assert!(s.is_animating(), "a 1200 pt/s release flings");
        while s.is_animating() {
            t += 1. / 60.;
            s.step(t);
        }
        let travelled = s.offset().y - released;
        let expected = project(1200.);
        assert!((travelled - expected).abs() < expected * 0.02, "travelled {travelled}, projected {expected}");
    }

    #[test]
    fn the_fling_path_is_the_same_at_60_and_240_hz() {
        let fling = |hz: f64| {
            let mut s = Scroller::new(Axes::BOTH);
            s.set_extent(size(400., 600.), size(400., 100_000.));
            s.begin(0.);
            for i in 1..=12 {
                s.track(p(0., 10.), None, f64::from(i) / 120.);
            }
            s.end(0.1);
            let mut t = 0.1;
            while t < 0.6 {
                t += 1. / hz;
                s.step(t.min(0.6));
            }
            s.offset().y
        };
        assert!((fling(60.) - fling(240.)).abs() < 0.01);
    }

    #[test]
    fn pulling_past_the_edge_rubber_bands_and_springs_back_without_overshoot() {
        let list = NodeId(1);
        let set = vertical();
        let mut router = bouncy();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 2000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        // Pull down 120 pt from the top: offset goes negative, resisted.
        let t = fingers(&mut router, &hit, p(0., -10.), 12, 0.);
        let shown = router.scroll_offset(list).y;
        assert!(shown < 0., "content moved past the top");
        assert!((shown - rubber_band(-120., 600.)).abs() < 1., "shown {shown}");
        assert!(shown > -120., "resisted");
        // Hold still, then lift: no fling, a spring back to 0.
        lift(&mut router, t + 0.1);
        let (seen, end) = run(&mut router, list, t + 0.1, 120.);
        assert_eq!(router.scroll_offset(list).y, 0.);
        assert!(seen.iter().all(|y| *y <= 0.), "critically damped: never crosses the edge");
        assert!(end - t < 1.2, "settles within a second, took {}", end - t);
    }

    #[test]
    fn a_fling_into_the_end_bounces_past_it_and_back() {
        let list = NodeId(1);
        let set = vertical();
        let mut router = bouncy();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(0., 25.), 8, 0.);
        lift(&mut router, t);
        let (seen, _) = run(&mut router, list, t, 120.);
        let peak = seen.iter().copied().fold(f32::MIN, f32::max);
        assert!(peak > 400., "carried past the end ({peak})");
        assert!(peak < 400. + 120., "but not far ({peak})");
        assert_eq!(router.scroll_offset(list).y, 400.);
    }

    #[test]
    fn os_momentum_replaces_the_framework_fling() {
        let list = NodeId(1);
        let set = vertical();
        let mut router = bouncy();
        if !cfg!(target_os = "linux") {
            router.set_reduce_motion(true);
        }
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 10_000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(0., 10.), 12, 0.);
        lift(&mut router, t);
        assert!(router.needs_frame(), "framework fling started");
        let at_lift = router.scroll_offset(list).y;
        router.scroll(
            &ScrollInput {
                position: p(10., 10.),
                delta: p(0., 7.),
                phase: ScrollPhase::Changed,
                momentum: MomentumPhase::Began,
                time: t + 0.008,
                modifiers: KeyModifiers::default(),
                reports_lift: None,
            },
            &hit,
        );
        assert!(!router.needs_frame(), "the OS drives it now");
        assert_eq!(router.scroll_offset(list).y, at_lift + 7.);
        router.step(t + 0.5);
        assert_eq!(router.scroll_offset(list).y, at_lift + 7., "no framework motion on top");
    }

    #[test]
    fn touching_during_a_fling_catches_it() {
        let list = NodeId(1);
        let set = vertical();
        let mut router = bouncy();
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 100_000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let t = fingers(&mut router, &hit, p(0., 20.), 12, 0.);
        lift(&mut router, t);
        router.step(t + 0.1);
        let caught_at = router.scroll_offset(list).y;
        router.scroll(
            &ScrollInput {
                position: p(10., 10.),
                delta: p(0., 0.),
                phase: ScrollPhase::Began,
                momentum: MomentumPhase::None,
                time: t + 0.1,
                modifiers: KeyModifiers::default(),
                reports_lift: None,
            },
            &hit,
        );
        router.step(t + 0.5);
        assert_eq!(router.scroll_offset(list).y, caught_at);
    }

    #[test]
    fn gpui_style_phases_mark_os_momentum() {
        let mut m = MomentumInference::default();
        assert_eq!(m.classify(Some(ScrollPhase::Began)), (ScrollPhase::Began, MomentumPhase::None));
        assert_eq!(m.classify(Some(ScrollPhase::Changed)), (ScrollPhase::Changed, MomentumPhase::None));
        assert_eq!(m.classify(Some(ScrollPhase::Ended)), (ScrollPhase::Ended, MomentumPhase::None));
        assert_eq!(m.classify(Some(ScrollPhase::Changed)).1, MomentumPhase::Began);
        assert_eq!(m.classify(Some(ScrollPhase::Changed)).1, MomentumPhase::Changed);
        assert_eq!(m.classify(Some(ScrollPhase::Ended)).1, MomentumPhase::Ended);
        assert_eq!(m.classify(None), (ScrollPhase::Wheel, MomentumPhase::None));
    }

    #[test]
    fn velocity_is_the_slope_of_recent_samples_and_zero_after_a_pause() {
        let mut v = VelocityTracker::default();
        for i in 0..10 {
            v.add(f64::from(i) / 100., i as f32 * 5.);
        }
        assert!((v.velocity(0.09) - 500.).abs() < 1.);
        assert_eq!(v.velocity(0.2), 0.);
    }

    // Scroll arbitration.

    #[test]
    fn a_row_swipe_wins_horizontal_and_the_list_wins_vertical() {
        let (list, row) = (NodeId(1), NodeId(2));
        let list_set = vertical();
        let row_set = GestureSet {
            row_swipe: Some(RowSwipeConfig {
                leading: 0.,
                trailing: 80.,
                full_swipe: Some(RowEdge::Trailing),
                ..RowSwipeConfig::default()
            }),
            ..GestureSet::default()
        };
        let mut router = bouncy();
        router.set_scroll_extent(list, &list_set, size(400., 600.), size(400., 4000.));
        router.set_row_config(row, &row_set, 400.);
        let hit = [
            HitEntry { node: row, gestures: &row_set, bounds: Rect::new(0., 0., 400., 44.) },
            HitEntry { node: list, gestures: &list_set, bounds: BOUNDS },
        ];

        // Mostly horizontal, fingers moving left (offset delta positive x): the row.
        fingers(&mut router, &hit, p(6., 1.), 6, 0.);
        assert_eq!(router.scroll_offset(list).y, 0., "the list never moved");
        assert!(router.row(row).unwrap().offset() < -30., "row followed the fingers");
        lift(&mut router, 1.);

        // Mostly vertical: the list, and the row stays as it is.
        let row_before = router.row(row).unwrap().offset();
        fingers(&mut router, &hit, p(1., 6.), 6, 2.);
        assert!(router.scroll_offset(list).y > 30.);
        assert_eq!(router.row(row).unwrap().offset(), row_before);
    }

    #[test]
    fn an_inner_scroller_at_its_edge_yields_to_the_page_swipe() {
        let (pager, carousel) = (NodeId(1), NodeId(2));
        let page_set = GestureSet { swipe_page: true, ..GestureSet::default() };
        let carousel_set = GestureSet { scroll: Axes { horizontal: true, vertical: false }, ..GestureSet::default() };
        let mut router = bouncy();
        router.set_scroll_extent(carousel, &carousel_set, size(400., 200.), size(1200., 200.));
        let hit = [
            HitEntry { node: carousel, gestures: &carousel_set, bounds: Rect::new(0., 0., 400., 200.) },
            HitEntry { node: pager, gestures: &page_set, bounds: BOUNDS },
        ];
        // Fingers right at offset 0 (offset delta negative): the carousel has no room, so back.
        let mut out = Vec::new();
        out.extend(router.scroll(
            &ScrollInput {
                position: p(10., 10.),
                delta: p(0., 0.),
                phase: ScrollPhase::Began,
                momentum: MomentumPhase::None,
                time: 0.,
                modifiers: KeyModifiers::default(),
                reports_lift: None,
            },
            &hit,
        ));
        for i in 1..=10 {
            out.extend(router.scroll(
                &ScrollInput {
                    position: p(10., 10.),
                    delta: p(-30., 0.),
                    phase: ScrollPhase::Changed,
                    momentum: MomentumPhase::None,
                    time: f64::from(i) / 120.,
                    modifiers: KeyModifiers::default(),
                    reports_lift: None,
                },
                &hit,
            ));
        }
        out.extend(lift(&mut router, 10. / 120.));
        let swipes: Vec<SwipePageEvent> = out
            .iter()
            .filter_map(|o| match o {
                Output::Event(n, GestureEvent::SwipePage(e)) if *n == pager => Some(*e),
                _ => None,
            })
            .collect();
        assert_eq!(swipes.first().map(|e| e.phase), Some(GesturePhase::Began));
        assert_eq!(swipes.last().map(|e| (e.direction, e.phase)), Some((SwipeDirection::Back, GesturePhase::Ended)));
        assert_eq!(router.scroll_offset(carousel).x, 0.);

        // Fingers left: the carousel has room and takes it.
        fingers(&mut router, &hit, p(30., 0.), 10, 1.);
        assert!(router.scroll_offset(carousel).x > 200.);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_owner_of_a_precise_scroll_can_show_overshoot() {
        let (inner, outer) = (NodeId(1), NodeId(2));
        let set = GestureSet { scroll: Axes::BOTH, ..Default::default() };
        let page = GestureSet { navigate: true, ..Default::default() };
        let mut router = GestureRouter::default();
        for node in [inner, outer] {
            router.set_scroll_extent(node, &set, size(400., 600.), size(800., 1200.));
            router.scroller_mut(node).unwrap().set_overshoot_scale(2.5);
        }
        let hit = [
            HitEntry { node: inner, gestures: &set, bounds: BOUNDS },
            HitEntry { node: outer, gestures: &set, bounds: BOUNDS },
            HitEntry { node: NodeId(3), gestures: &page, bounds: BOUNDS },
        ];
        router.scroller_mut(outer).unwrap().scroll_to(p(0., 20.));
        fingers(&mut router, &hit, p(0., -20.), 2, 0.);
        assert_eq!(router.scroller(inner).unwrap().overshoot(), Point::default());
        assert_eq!(router.scroller(outer).unwrap().overshoot(), p(0., -50.));
        lift(&mut router, 0.2);
        router.step(2.);
        fingers(&mut router, &hit, p(-25., 0.), 2, 3.);
        assert!(router.tracking_navigation());
        for node in [inner, outer] {
            assert_eq!(router.scroller(node).unwrap().overshoot(), Point::default());
        }
    }

    #[test]
    fn a_nested_scroller_with_no_room_rubber_bands_when_nothing_outer_takes_it() {
        let (outer, inner) = (NodeId(1), NodeId(2));
        let set = vertical();
        let mut router = bouncy();
        router.set_scroll_extent(outer, &set, size(400., 600.), size(400., 3000.));
        router.set_scroll_extent(inner, &set, size(400., 300.), size(400., 900.));
        let hit = [
            HitEntry { node: inner, gestures: &set, bounds: Rect::new(0., 0., 400., 300.) },
            HitEntry { node: outer, gestures: &set, bounds: BOUNDS },
        ];
        // Down, at the inner's top: the outer has room down too? No, both at 0; pulling down
        // (negative) gives neither room, so the innermost rubber bands.
        fingers(&mut router, &hit, p(0., -10.), 6, 0.);
        assert!(router.scroll_offset(inner).y < 0.);
        assert_eq!(router.scroll_offset(outer).y, 0.);
        lift(&mut router, 0.2);
        run(&mut router, inner, 0.2, 120.);

        // Scroll the outer forward a bit, then pull down over the inner: the outer has room.
        router.scroller_mut(outer).unwrap().scroll_to(p(0., 200.));
        fingers(&mut router, &hit, p(0., -10.), 6, 5.);
        assert_eq!(router.scroll_offset(inner).y, 0.);
        assert!(router.scroll_offset(outer).y < 200.);
    }

    #[test]
    fn a_full_row_swipe_ticks_a_haptic_and_settles_fully_open() {
        let row = NodeId(2);
        let set = GestureSet {
            row_swipe: Some(RowSwipeConfig {
                leading: 0.,
                trailing: 80.,
                full_swipe: Some(RowEdge::Trailing),
                ..RowSwipeConfig::default()
            }),
            ..GestureSet::default()
        };
        let mut router = bouncy();
        router.set_row_config(row, &set, 400.);
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        let mut out = Vec::new();
        out.extend(router.scroll(
            &ScrollInput {
                position: p(10., 10.),
                delta: p(0., 0.),
                phase: ScrollPhase::Began,
                momentum: MomentumPhase::None,
                time: 0.,
                modifiers: KeyModifiers::default(),
                reports_lift: None,
            },
            &hit,
        ));
        for i in 1..=30 {
            out.extend(router.scroll(
                &ScrollInput {
                    position: p(10., 10.),
                    delta: p(10., 0.),
                    phase: ScrollPhase::Changed,
                    momentum: MomentumPhase::None,
                    time: f64::from(i) / 120.,
                    modifiers: KeyModifiers::default(),
                    reports_lift: None,
                },
                &hit,
            ));
        }
        assert_eq!(out.iter().filter(|o| **o == Output::Haptic(Haptic::LevelChange)).count(), 1);
        out.extend(lift(&mut router, 30. / 120.));
        let end = out.iter().rev().find_map(|o| match o {
            Output::Event(_, GestureEvent::RowSwipe(e)) => Some(*e),
            _ => None,
        });
        assert_eq!(end.map(|e| (e.phase, e.open, e.full)), Some((GesturePhase::Ended, Some(RowEdge::Trailing), true)));
        let mut t = 30. / 120.;
        while router.needs_frame() {
            t += 1. / 120.;
            router.step(t);
        }
        assert_eq!(router.row(row).unwrap().offset(), -400.);
    }

    #[test]
    fn a_short_row_swipe_springs_closed() {
        let row = NodeId(2);
        let set = GestureSet {
            row_swipe: Some(RowSwipeConfig {
                leading: 0.,
                trailing: 80.,
                full_swipe: None,
                ..RowSwipeConfig::default()
            }),
            ..GestureSet::default()
        };
        let mut router = bouncy();
        router.set_row_config(row, &set, 400.);
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        let t = fingers(&mut router, &hit, p(5., 0.), 4, 0.);
        lift(&mut router, t + 0.1);
        let mut t = t + 0.1;
        while router.needs_frame() {
            t += 1. / 120.;
            router.step(t);
        }
        assert_eq!(router.row(row).unwrap().offset(), 0.);
        assert_eq!(router.row(row).unwrap().open_edge(), None);
    }

    // Swipe to act.

    /// A row of messages: pulling right past 64 points acts, left has no action.
    fn act_row(trailing: f32) -> GestureSet {
        let config = RowSwipeConfig { leading: 1., trailing, act_at: Some(64.), ..RowSwipeConfig::default() };
        GestureSet { row_swipe: Some(config), ..GestureSet::default() }
    }

    fn row_events(out: &[Output]) -> Vec<RowSwipeEvent> {
        out.iter()
            .filter_map(|o| match o {
                Output::Event(_, GestureEvent::RowSwipe(e)) => Some(*e),
                _ => None,
            })
            .collect()
    }

    fn haptics(out: &[Output]) -> usize {
        out.iter().filter(|o| matches!(o, Output::Haptic(_))).count()
    }

    #[test]
    fn a_swipe_to_act_row_arms_at_the_distance_and_springs_back_after_acting() {
        let (row, set) = (NodeId(2), act_row(0.));
        let mut router = bouncy();
        router.set_row_config(row, &set, 400.);
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        router.scroll(&scroll(ScrollPhase::Began, Point::default(), 0.), &hit);
        let pull = |router: &mut GestureRouter, dx: f32, t: f64| {
            router.scroll(&scroll(ScrollPhase::Changed, p(-dx, 0.), t), &hit)
        };
        let out = pull(&mut router, 40., 0.01);
        assert_eq!((router.row(row).unwrap().offset(), haptics(&out)), (40., 0), "the row is under the fingers");
        assert_eq!(router.row(row).unwrap().armed(), None);

        let out = pull(&mut router, 24., 0.02);
        assert_eq!(row_events(&out).last().unwrap().armed, Some(RowEdge::Leading));
        assert_eq!(haptics(&out), 1, "crossing the distance ticks");
        pull(&mut router, 100., 0.03);
        assert_eq!(router.row(row).unwrap().offset(), 64. + 100. * 0.2, "past it the row resists");

        let out = router.scroll(&scroll(ScrollPhase::Ended, Point::default(), 0.04), &hit);
        let last = *row_events(&out).last().unwrap();
        assert_eq!((last.phase, last.full, last.armed), (GesturePhase::Ended, true, Some(RowEdge::Leading)));
        assert_eq!(last.open, None, "it never stays open");
        router.step(3.);
        assert_eq!((router.row(row).unwrap().offset(), router.row(row).unwrap().armed()), (0., None));
    }

    /// A move with no begin before it, from a driver that does or does not report the lift.
    #[cfg(target_os = "linux")]
    fn bare(dx: f32, time: f64, reports_lift: Option<bool>) -> ScrollInput {
        ScrollInput { reports_lift, ..scroll(ScrollPhase::Changed, p(-dx, 0.), time) }
    }

    /// A touchpad that says neither when the fingers land nor when they lift
    /// (xf86-input-synaptics): the swipe ends where the motion stops.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_swipe_to_act_ends_with_the_motion_when_the_driver_sends_no_stop() {
        let (row, set) = (NodeId(2), act_row(0.));
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        let mut router = GestureRouter::default();
        router.set_row_config(row, &set, 400.);
        for (dx, start, acts) in [(80., 0., true), (40., 5., false), (80., 10., true)] {
            // The pointer goes elsewhere between them, which takes a finger off the touchpad.
            let swipe = ScrollInput { position: p(10. + start as f32, 10.), ..bare(dx, start, Some(false)) };
            router.scroll(&swipe, &hit);
            assert!(row_events(&router.step(start + 0.05)).iter().all(|e| e.phase != GesturePhase::Ended));
            let out = router.step(start + 0.11);
            let end = row_events(&out).into_iter().find(|e| e.phase == GesturePhase::Ended).expect("released");
            assert_eq!((end.full, end.armed.is_some()), (acts, acts), "{dx}");
            router.step(start + 3.);
            assert_eq!(router.row(row).unwrap().offset(), 0.);
        }
    }

    /// libinput repeats the valuators as the fingers lift, so still fingers are not a release.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_swipe_to_act_waits_for_the_stop_of_a_driver_that_sends_them() {
        let (row, set) = (NodeId(2), act_row(0.));
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        let mut router = GestureRouter::default();
        router.set_row_config(row, &set, 400.);
        let pull = bare(80., 1., Some(true));
        router.scroll(&pull, &hit);
        assert!(row_events(&router.step(2.)).is_empty(), "held past the distance");
        let end = *row_events(&lift(&mut router, 2.1)).last().unwrap();
        assert_eq!((end.phase, end.full), (GesturePhase::Ended, true));
        router.step(5.);

        router.scroll(&ScrollInput { time: 6., ..pull }, &hit);
        let end = *row_events(&router.step(7.6)).first().unwrap();
        assert_eq!((end.phase, end.full), (GesturePhase::Cancelled, false), "the stop went elsewhere");
    }

    /// Pulled past the distance, rested, moved on in the same touch, then lifted or not.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pause_with_the_fingers_down_runs_a_row_action_once_at_most() {
        let full = RowSwipeConfig { leading: 80., full_swipe: Some(RowEdge::Leading), ..RowSwipeConfig::default() };
        let full = GestureSet { row_swipe: Some(full), ..GestureSet::default() };
        for (set, pull) in [(act_row(0.), 80.), (full, 260.)] {
            let row = NodeId(2);
            let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
            let runs =
                |out: &[Output]| row_events(out).iter().filter(|e| e.phase == GesturePhase::Ended && e.full).count();
            let play = |reports_lift: Option<bool>, stop: bool| {
                let mut router = GestureRouter::default();
                router.set_row_config(row, &set, 400.);
                router.scroll(&bare(pull, 0., reports_lift), &hit);
                let at_the_pause = runs(&router.step(0.11));
                let mut after = 0;
                for i in 1..=4 {
                    after += runs(&router.scroll(&bare(pull, 0.11 + f64::from(i) * 0.008, reports_lift), &hit));
                }
                if stop {
                    after += runs(&lift(&mut router, 0.16));
                }
                after += runs(&router.step(0.4));
                after += runs(&router.step(4.));
                (at_the_pause, after)
            };
            assert_eq!(play(None, true), (0, 1), "a driver not known yet: only the lift acts");
            assert_eq!(play(None, false), (0, 0), "never lifted as far as anyone can tell");
            assert_eq!(play(Some(true), true), (0, 1), "libinput");
            assert_eq!(play(Some(false), false), (1, 0), "synaptics: the pause was the release");
        }
    }

    /// A mouse beside the touchpad moves the pointer while the touch that acted goes on.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pointer_moved_by_another_device_does_not_let_a_touch_act_twice() {
        let (row, set) = (NodeId(2), act_row(0.));
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        let mut router = GestureRouter::default();
        router.set_row_config(row, &set, 400.);
        let acts = |out: &[Output]| row_events(out).iter().any(|e| e.full);
        router.scroll(&bare(80., 0., Some(false)), &hit);
        assert!(acts(&router.step(0.11)));
        router.step(3.);
        for i in 0..10 {
            let position = p(if i < 5 { 10. } else { 11. }, 10.);
            let time = 3. + f64::from(i) * 0.05;
            let out = router.scroll(&ScrollInput { position, ..bare(40., time, Some(false)) }, &hit);
            assert!(row_events(&out).is_empty(), "move {i}");
        }
        assert!(row_events(&router.step(4.)).is_empty(), "the pause after it");

        router.scroll(&ScrollInput { position: p(12., 10.), ..bare(80., 5., Some(false)) }, &hit);
        assert!(acts(&router.step(5.11)), "a swipe that began after the pointer moved");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_page_swipe_without_a_stop_falls_short_or_is_cancelled() {
        let node = NodeId(1);
        let set = GestureSet { swipe_page: true, ..GestureSet::default() };
        let hit = [HitEntry { node, gestures: &set, bounds: BOUNDS }];
        let end = |dx: f32, reports_lift: Option<bool>| {
            let mut router = GestureRouter::default();
            router.scroll(&bare(dx, 0., reports_lift), &hit);
            let out = router.step(0.11);
            match events(&out).last() {
                Some((_, GestureEvent::SwipePage(e))) => (e.end, e.travel),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(end(80., Some(false)), (Some(SwipeEnd::FellShort), 80.));
        assert_eq!(end(250., Some(false)), (Some(SwipeEnd::Cancelled), 250.));
        assert_eq!(end(80., None), (Some(SwipeEnd::Cancelled), 80.));
    }

    #[test]
    fn a_swipe_to_act_released_early_or_pulled_back_does_nothing() {
        let (row, set) = (NodeId(2), act_row(0.));
        let hit = [HitEntry { node: row, gestures: &set, bounds: Rect::new(0., 0., 400., 44.) }];
        // Short and fast (a fling), past and back, and past but cancelled.
        for (moves, end) in [
            (&[30., 30.][..], ScrollPhase::Ended),
            (&[80., -40.][..], ScrollPhase::Ended),
            (&[80.][..], ScrollPhase::Cancelled),
        ] {
            let mut router = bouncy();
            router.set_row_config(row, &set, 400.);
            router.scroll(&scroll(ScrollPhase::Began, Point::default(), 0.), &hit);
            let mut t = 0.;
            for &dx in moves {
                t += 0.008;
                router.scroll(&scroll(ScrollPhase::Changed, p(-dx, 0.), t), &hit);
            }
            let out = router.scroll(&scroll(end, Point::default(), t + 0.004), &hit);
            let last = *row_events(&out).last().unwrap();
            assert_eq!((last.full, last.armed), (false, None), "{moves:?} {end:?}");
            router.step(3.);
            assert_eq!(router.row(row).unwrap().offset(), 0.);
        }
    }

    #[test]
    fn a_swipe_to_act_leaves_vertical_and_unused_directions_to_what_is_around() {
        let (list, row) = (NodeId(1), NodeId(2));
        let (list_set, row_set) = (GestureSet { swipe_page: true, ..vertical() }, act_row(0.));
        let hit = [
            HitEntry { node: row, gestures: &row_set, bounds: Rect::new(0., 0., 400., 44.) },
            HitEntry { node: list, gestures: &list_set, bounds: BOUNDS },
        ];
        let open = || {
            let mut router = bouncy();
            router.set_scroll_extent(list, &list_set, size(400., 600.), size(400., 4000.));
            router.set_row_config(row, &row_set, 400.);
            router
        };
        let mut router = open();
        fingers(&mut router, &hit, p(-4., 12.), 10, 0.);
        assert_eq!(router.row(row).unwrap().offset(), 0., "a slanted scroll never pulls the row");
        assert!(router.scroll_offset(list).y > 0.);

        let mut router = open();
        router.scroll(&scroll(ScrollPhase::Began, Point::default(), 0.), &hit);
        let out = router.scroll(&scroll(ScrollPhase::Changed, p(30., 0.), 0.01), &hit);
        assert!(row_events(&out).is_empty(), "no action to the left");
        assert!(events(&out).iter().any(|(n, e)| *n == list && matches!(e, GestureEvent::SwipePage(_))));
    }

    #[test]
    fn a_page_swipe_tells_a_short_release_from_a_cancel() {
        let node = NodeId(1);
        let set = GestureSet { swipe_page: true, ..GestureSet::default() };
        let hit = [HitEntry { node, gestures: &set, bounds: BOUNDS }];
        let finish = |dx: f32, phase: ScrollPhase| {
            let mut router = GestureRouter::default();
            router.scroll(&scroll(ScrollPhase::Began, Point::default(), 0.), &hit);
            router.scroll(&scroll(ScrollPhase::Changed, p(-dx, 0.), 0.01), &hit);
            // Held still, so no fling carries it.
            router.scroll(&scroll(ScrollPhase::Changed, Point::default(), 1.), &hit);
            let out = router.scroll(&scroll(phase, Point::default(), 1.2), &hit);
            match events(&out).last() {
                Some((_, GestureEvent::SwipePage(e))) => *e,
                other => panic!("{other:?}"),
            }
        };
        let turned = finish(300., ScrollPhase::Ended);
        assert_eq!((turned.phase, turned.end, turned.travel), (GesturePhase::Ended, Some(SwipeEnd::Committed), 300.));
        let short = finish(70., ScrollPhase::Ended);
        assert_eq!((short.phase, short.end, short.travel), (GesturePhase::Cancelled, Some(SwipeEnd::FellShort), 70.));
        let taken = finish(70., ScrollPhase::Cancelled);
        assert_eq!((taken.phase, taken.end), (GesturePhase::Cancelled, Some(SwipeEnd::Cancelled)));
    }

    // The pointer arena.

    fn press(router: &mut GestureRouter, hit: &[HitEntry<'_>], at: Point, t: f64) -> Vec<Output> {
        router.pointer(&PointerInput::new(PointerPhase::Down, at, t), hit)
    }

    fn pointer(router: &mut GestureRouter, phase: PointerPhase, at: Point, t: f64) -> Vec<Output> {
        router.pointer(&PointerInput::new(phase, at, t), &[])
    }

    fn events(out: &[Output]) -> Vec<(NodeId, GestureEvent)> {
        out.iter()
            .filter_map(|o| match o {
                Output::Event(n, e) => Some((*n, *e)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_tap_inside_a_draggable_card_is_a_tap_and_a_drag_is_a_drag() {
        let (card, button) = (NodeId(1), NodeId(2));
        let card_set = GestureSet { drag: Some(None), ..GestureSet::default() };
        let button_set = GestureSet { tap: true, ..GestureSet::default() };
        let hit = [
            HitEntry { node: button, gestures: &button_set, bounds: BOUNDS },
            HitEntry { node: card, gestures: &card_set, bounds: BOUNDS },
        ];
        let mut router = bouncy();

        let mut out = press(&mut router, &hit, p(50., 50.), 0.);
        out.extend(pointer(&mut router, PointerPhase::Move, p(51., 51.), 0.02));
        out.extend(pointer(&mut router, PointerPhase::Up, p(51., 51.), 0.05));
        assert_eq!(
            events(&out),
            [(button, GestureEvent::Tap(TapEvent::new(p(51., 51.), 1)))],
            "a jitter under the slop stays a tap"
        );

        let mut out = press(&mut router, &hit, p(50., 50.), 1.);
        for i in 1..=10 {
            out.extend(pointer(&mut router, PointerPhase::Move, p(50. + i as f32 * 5., 50.), 1. + f64::from(i) / 120.));
        }
        out.extend(pointer(&mut router, PointerPhase::Up, p(100., 50.), 1. + 10. / 120.));
        let got = events(&out);
        assert!(got.iter().all(|(n, e)| *n == card && matches!(e, GestureEvent::Drag(_))), "{got:?}");
        let GestureEvent::Drag(last) = got.last().unwrap().1 else { unreachable!() };
        assert_eq!(last.phase, GesturePhase::Ended);
        assert_eq!(last.translation, p(50., 0.));
        assert!((last.velocity.x - 600.).abs() < 5., "fling velocity {}", last.velocity.x);
    }

    /// A press whose release never arrived (a compositor grab took it) is over once the next
    /// press comes: that press drags afresh and the lost one ends as cancelled.
    #[test]
    fn a_press_after_a_lost_release_drags_again() {
        let card = NodeId(1);
        let set = GestureSet { drag: Some(None), ..GestureSet::default() };
        let hit = [HitEntry { node: card, gestures: &set, bounds: BOUNDS }];
        let mut router = bouncy();
        let drag = |router: &mut GestureRouter, t: f64| {
            let mut out = press(router, &hit, p(50., 50.), t);
            for i in 1..=10 {
                out.extend(pointer(router, PointerPhase::Move, p(50. + i as f32 * 5., 50.), t + f64::from(i) / 120.));
            }
            out
        };
        let phases = |out: &[Output]| -> Vec<GesturePhase> {
            events(out)
                .into_iter()
                .filter_map(|(_, e)| if let GestureEvent::Drag(d) = e { Some(d.phase) } else { None })
                .collect()
        };

        assert_eq!(phases(&drag(&mut router, 0.)).first(), Some(&GesturePhase::Began));
        let again = phases(&drag(&mut router, 1.));
        assert_eq!(again.first(), Some(&GesturePhase::Cancelled), "the lost press ends first: {again:?}");
        assert!(again.contains(&GesturePhase::Began), "the new press drags: {again:?}");
    }

    #[test]
    fn nested_taps_go_to_the_innermost() {
        let (outer, inner) = (NodeId(1), NodeId(2));
        let set = GestureSet { tap: true, ..GestureSet::default() };
        let hit = [
            HitEntry { node: inner, gestures: &set, bounds: BOUNDS },
            HitEntry { node: outer, gestures: &set, bounds: BOUNDS },
        ];
        let mut router = bouncy();
        let mut out = press(&mut router, &hit, p(5., 5.), 0.);
        out.extend(pointer(&mut router, PointerPhase::Up, p(5., 5.), 0.05));
        assert_eq!(events(&out).iter().map(|(n, _)| *n).collect::<Vec<_>>(), [inner]);
    }

    #[test]
    fn a_tap_carries_the_modifiers_held_at_the_press() {
        let node = NodeId(1);
        let set = GestureSet { tap: true, ..GestureSet::default() };
        let hit = [HitEntry { node, gestures: &set, bounds: BOUNDS }];
        let mut router = bouncy();
        let shift = KeyModifiers { shift: true, ..KeyModifiers::default() };
        let mut out = router.pointer(&PointerInput::new(PointerPhase::Down, p(5., 5.), 0.).with_modifiers(shift), &hit);
        out.extend(pointer(&mut router, PointerPhase::Up, p(5., 5.), 0.05));
        let [(_, GestureEvent::Tap(tap))] = events(&out)[..] else { panic!("one tap, got {:?}", events(&out)) };
        assert_eq!(tap.modifiers, shift);
    }

    #[test]
    fn a_middle_click_and_the_back_button_reach_the_innermost_listener() {
        let (row, list, root) = (NodeId(1), NodeId(2), NodeId(3));
        let tap = GestureSet { tap: true, ..GestureSet::default() };
        let middle = GestureSet { middle_click: true, ..GestureSet::default() };
        let navigate = GestureSet { navigate: true, ..GestureSet::default() };
        let hit = [
            HitEntry { node: row, gestures: &tap, bounds: BOUNDS },
            HitEntry { node: list, gestures: &middle, bounds: BOUNDS },
            HitEntry { node: root, gestures: &navigate, bounds: BOUNDS },
        ];
        let mut router = bouncy();
        let ctrl = KeyModifiers { control: true, ..KeyModifiers::default() };
        assert_eq!(router.button(PointerButton::Middle, PointerPhase::Down, p(5., 5.), ctrl, &hit), None);
        let out = router.button(PointerButton::Middle, PointerPhase::Up, p(6., 5.), ctrl, &hit);
        assert_eq!(
            out,
            Some(Output::Event(
                list,
                GestureEvent::MiddleClick(MiddleClickEvent { position: p(6., 5.), modifiers: ctrl })
            ))
        );
        router.button(PointerButton::Back, PointerPhase::Down, p(5., 5.), KeyModifiers::default(), &hit);
        let out = router.button(PointerButton::Back, PointerPhase::Up, p(5., 5.), KeyModifiers::default(), &hit);
        let back = NavigateEvent { direction: SwipeDirection::Back };
        assert_eq!(out, Some(Output::Event(root, GestureEvent::Navigate(back))));

        // A release away from the press, or of another button, is no click.
        router.button(PointerButton::Middle, PointerPhase::Down, p(5., 5.), KeyModifiers::default(), &hit);
        assert_eq!(
            router.button(PointerButton::Middle, PointerPhase::Up, p(60., 5.), KeyModifiers::default(), &hit),
            None
        );
        router.button(PointerButton::Forward, PointerPhase::Down, p(5., 5.), KeyModifiers::default(), &hit);
        assert_eq!(
            router.button(PointerButton::Back, PointerPhase::Up, p(5., 5.), KeyModifiers::default(), &hit),
            None
        );
        // Nothing listening: nothing to report, and the primary arena never saw the press.
        assert_eq!(router.button(PointerButton::Middle, PointerPhase::Down, p(5., 5.), ctrl, &hit[..1]), None);
        assert_eq!(router.button(PointerButton::Middle, PointerPhase::Up, p(5., 5.), ctrl, &hit[..1]), None);
        assert!(!router.pointer_active());
    }

    #[test]
    fn a_long_press_beats_the_tap_on_the_clock() {
        let node = NodeId(1);
        let set = GestureSet { tap: true, long_press: true, ..GestureSet::default() };
        let hit = [HitEntry { node, gestures: &set, bounds: BOUNDS }];
        let mut router = bouncy();
        let mut out = press(&mut router, &hit, p(5., 5.), 0.);
        assert_eq!(router.next_deadline(), Some(0.5));
        out.extend(router.step(0.49));
        assert!(events(&out).is_empty());
        out.extend(router.step(0.51));
        out.extend(pointer(&mut router, PointerPhase::Up, p(5., 5.), 0.8));
        let phases: Vec<_> = events(&out)
            .into_iter()
            .map(|(_, e)| match e {
                GestureEvent::LongPress(e) => e.phase,
                other => panic!("only the long press reports, got {other:?}"),
            })
            .collect();
        assert_eq!(phases, [GesturePhase::Began, GesturePhase::Ended]);
    }

    #[test]
    fn a_double_tap_never_fires_the_single_tap() {
        let node = NodeId(1);
        let set = GestureSet { tap: true, double_tap: true, ..GestureSet::default() };
        let hit = [HitEntry { node, gestures: &set, bounds: BOUNDS }];
        let mut router = bouncy();
        let mut out = press(&mut router, &hit, p(5., 5.), 0.);
        out.extend(pointer(&mut router, PointerPhase::Up, p(5., 5.), 0.05));
        out.extend(router.step(0.2));
        out.extend(press(&mut router, &hit, p(6., 5.), 0.25));
        out.extend(pointer(&mut router, PointerPhase::Up, p(6., 5.), 0.3));
        out.extend(router.step(2.));
        assert_eq!(events(&out), [(node, GestureEvent::Tap(TapEvent::new(p(6., 5.), 2)))]);

        // A single tap fires once the double-tap wait runs out.
        let mut out = press(&mut router, &hit, p(5., 5.), 10.);
        out.extend(pointer(&mut router, PointerPhase::Up, p(5., 5.), 10.05));
        out.extend(router.step(10.3));
        assert!(events(&out).is_empty());
        out.extend(router.step(10.6));
        assert_eq!(events(&out), [(node, GestureEvent::Tap(TapEvent::new(p(5., 5.), 1)))]);
    }

    #[test]
    fn an_axis_drag_leaves_cross_axis_movement_to_the_outer_drag() {
        let (slider, sheet) = (NodeId(1), NodeId(2));
        let slider_set = GestureSet { drag: Some(Some(Axis::Horizontal)), ..GestureSet::default() };
        let sheet_set = GestureSet { drag: Some(Some(Axis::Vertical)), ..GestureSet::default() };
        let hit = [
            HitEntry { node: slider, gestures: &slider_set, bounds: BOUNDS },
            HitEntry { node: sheet, gestures: &sheet_set, bounds: BOUNDS },
        ];
        let mut router = bouncy();
        let mut out = press(&mut router, &hit, p(50., 50.), 0.);
        for i in 1..=5 {
            out.extend(pointer(&mut router, PointerPhase::Move, p(50., 50. + i as f32 * 4.), f64::from(i) / 120.));
        }
        assert!(events(&out).iter().all(|(n, _)| *n == sheet));
        assert_eq!(router.pointer_winner(), Some(sheet));
    }

    #[test]
    fn os_gestures_route_to_the_innermost_listener() {
        let (canvas, editor) = (NodeId(1), NodeId(2));
        let none = GestureSet::default();
        let pinch = GestureSet { pinch: true, ..GestureSet::default() };
        let hit = [
            HitEntry { node: canvas, gestures: &none, bounds: BOUNDS },
            HitEntry { node: editor, gestures: &pinch, bounds: BOUNDS },
        ];
        let router = bouncy();
        let event = GestureEvent::Pinch(PinchEvent { position: p(1., 1.), scale: 1.1, phase: GesturePhase::Changed });
        assert_eq!(router.route(event, &hit), Some(Output::Event(editor, event)));
        let rotate =
            GestureEvent::Rotate(RotateEvent { position: p(1., 1.), degrees: 3., phase: GesturePhase::Changed });
        assert_eq!(router.route(rotate, &hit), None);
    }

    #[test]
    fn springs_carry_velocity_and_settle_on_target() {
        let m = Spring::SETTLE.start(0., 100., 0., 0.);
        assert!(m.settled(1.2));
        let (x, _) = m.sample(0.2);
        assert!(x > 50. && x < 100.);
        let fling = Spring::FLING.start(0., 100., 2000., 0.);
        let peak = (1..200).map(|i| fling.sample(f64::from(i) / 200.).0).fold(f64::MIN, f64::max);
        assert!(peak > 100., "an underdamped spring with velocity overshoots");
    }

    #[test]
    fn a_wheel_with_the_secondary_key_zooms_instead_of_scrolling() {
        let mut router = bouncy();
        let list = NodeId(1);
        let set = GestureSet { scroll_zoom: true, ..vertical() };
        router.set_scroll_extent(list, &set, size(400., 600.), size(400., 1000.));
        let hit = [HitEntry { node: list, gestures: &set, bounds: BOUNDS }];
        let held = KeyModifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..KeyModifiers::default()
        };
        let wheel = |delta: f32, modifiers: KeyModifiers, time: f64| ScrollInput {
            position: p(10., 10.),
            delta: p(0., delta),
            phase: ScrollPhase::Wheel,
            momentum: MomentumPhase::None,
            time,
            modifiers,
            reports_lift: None,
        };
        let out = router.scroll(&wheel(-2. * WHEEL_LINE, held, 0.), &hit);
        let Some(Output::Event(node, GestureEvent::ScrollZoom(zoom))) = out.first() else {
            panic!("no zoom: {out:?}");
        };
        assert_eq!((*node, zoom.steps, zoom.modifiers), (list, 2., held), "two notches up zoom in by two");
        assert_eq!(out.len(), 1);
        assert_eq!(router.scroll_offset(list).y, 0., "nothing scrolled");
        let out = router.scroll(&wheel(WHEEL_LINE / 2., held, 0.1), &hit);
        assert!(matches!(out.first(), Some(Output::Event(_, GestureEvent::ScrollZoom(z))) if z.steps == -0.5));

        router.scroll(&wheel(3. * WHEEL_LINE, KeyModifiers::default(), 0.2), &hit);
        router.step(1.);
        assert!(router.scroll_offset(list).y > 0., "without the key the wheel scrolls");

        let plain = vertical();
        let other = [HitEntry { node: NodeId(2), gestures: &plain, bounds: BOUNDS }];
        let out = router.scroll(&wheel(WHEEL_LINE, held, 2.), &other);
        assert!(
            !out.iter().any(|o| matches!(o, Output::Event(_, GestureEvent::ScrollZoom(_)))),
            "no zoom where none was asked"
        );
    }
}

#[test]
fn a_shift_keeps_a_fling_going() {
    use nd_core::{Point, Size};
    use nd_gesture::{Axes, Scroller};
    let mut s = Scroller::new(Axes { horizontal: false, vertical: true });
    s.set_extent(Size { width: 100., height: 100. }, Size { width: 100., height: 10_000. });
    s.begin(0.);
    for i in 1..=10 {
        s.track(Point { x: 0., y: 20. }, None, f64::from(i) * 0.008);
    }
    s.end(0.08);
    assert!(s.is_animating());
    s.step(0.1);
    let before = s.offset().y;
    s.shift(Point { x: 0., y: 500. });
    assert_eq!(s.offset().y, before + 500.);
    assert!(s.is_animating(), "the fling survives the shift");
    s.step(0.12);
    assert!(s.offset().y > before + 500., "and keeps moving forward from the shifted position");
}
