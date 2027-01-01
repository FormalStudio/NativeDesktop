use std::collections::HashMap;

use nd_core::{NodeId, Point, Rect, Size};

use crate::arena::{Arena, ArenaMember};
use crate::events::{
    GestureEvent, KeyModifiers, MiddleClickEvent, NavigateEvent, PointerButton, RowSwipeEvent, ScrollZoomEvent,
    SwipeDirection,
};
use crate::haptic::Haptic;
use crate::input::{MomentumPhase, PointerInput, PointerPhase, ScrollInput, ScrollPhase};
use crate::recognizer::{LongPress, Pan, Tap};
use crate::scroll::Scroller;
use crate::set::{Axis, GestureConfig, GestureSet};
use crate::spring::{Spring, SpringMotion};
use crate::swipe::{PageSwipe, RowSwipe};

/// One node under the pointer, as the backend's hit test found it. A hit path lists them
/// innermost first.
#[derive(Clone, Copy, Debug)]
pub struct HitEntry<'a> {
    pub node: NodeId,
    pub gestures: &'a GestureSet,
    /// The node's bounds in window coordinates: a row's width, a page's width.
    pub bounds: Rect,
}

/// What the backend does with the router's result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Output {
    /// Queue `event` for `node`'s handler.
    Event(NodeId, GestureEvent),
    /// Show the scroller's content at `offset`.
    Scroll {
        node: NodeId,
        offset: Point,
    },
    #[cfg(target_os = "linux")]
    ExternalScroll {
        node: NodeId,
        dx: f32,
    },
    Haptic(Haptic),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PageHandler {
    Preview,
    History,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Candidate {
    #[cfg(target_os = "linux")]
    External(NodeId, crate::HorizontalRoom),
    Scroller(NodeId),
    Row(NodeId, f32),
    Page(NodeId, f32, PageHandler),
}

enum Route {
    #[cfg(target_os = "linux")]
    External(NodeId),
    Scroller(NodeId),
    Row(NodeId),
    Page(NodeId, PageSwipe, PageHandler),
}

struct ScrollSession {
    position: Point,
    candidates: Vec<Candidate>,
    accumulated: Point,
    lock: Option<Axis>,
    route: Option<Route>,
    /// Scrollers whose fling the touch caught, released again if they do not win.
    caught: Vec<NodeId>,
    /// Last move of a sequence without a begin, in case the driver omits the stop.
    implicit: Option<f64>,
    reports_lift: Option<bool>,
}

/// Seconds without a delta after which a trackpad scroll with no Ended is over.
pub const IMPLICIT_SCROLL_END: f64 = 0.1;

#[cfg(target_os = "linux")]
const PENDING_SCROLL_TIMEOUT: f64 = 0.5;

#[cfg(target_os = "linux")]
const PENDING_EXTERNAL_TIMEOUT: f64 = 1.5;

/// How long a swipe rests under still fingers before it is given up, on a driver that reports the
/// lift. A stop that went to another window never arrives here.
const HELD_SWIPE_TIMEOUT: f64 = 1.5;

/// A window's gesture state: the pointer arena, the scroll arbiter, every scroller's physics and
/// every row's swipe state. The backend feeds it raw input with the hit path and applies its
/// [`Output`]s; it calls [`Self::step`] once per frame while [`Self::needs_frame`].
#[derive(Default)]
pub struct GestureRouter {
    config: GestureConfig,
    arena: Arena,
    scrollers: HashMap<NodeId, Scroller>,
    rows: HashMap<NodeId, RowSwipe>,
    session: Option<ScrollSession>,
    #[cfg(target_os = "linux")]
    pending_scroll: Option<(Vec<Candidate>, Point, f64)>,
    #[cfg(target_os = "linux")]
    pending_external: Option<(NodeId, f64)>,
    /// Where the pointer was when a row acted on a pause because its driver reports no lift. The
    /// fingers can still be down, and two of them do not move the pointer: until it has moved,
    /// what follows can be the same touch.
    acted_at: Option<Point>,
    momentum_target: Option<NodeId>,
    pinch_targets: Option<(Option<NodeId>, Option<NodeId>)>,
    navigation: Option<(NodeId, SpringMotion)>,
    reduce_motion: bool,
    /// A press of a non-primary button: which, where, and the node that listens for it there.
    pressed: Option<(PointerButton, Point, NodeId)>,
}

/// Picks the axis and the winner of a two-finger scroll, as in [`GestureRouter`]: the innermost
/// candidate that takes the locked axis in the gesture's direction wins; a scroller with no room
/// that way yields to an outer candidate, and only rubber bands when nothing outer takes it.
pub struct ScrollArbiter;

impl ScrollArbiter {
    /// The locked axis once `accumulated` passes `lock_distance`.
    pub fn lock(accumulated: Point, lock_distance: f32) -> Option<Axis> {
        let (ax, ay) = (accumulated.x.abs(), accumulated.y.abs());
        if ax.max(ay) < lock_distance {
            None
        } else if ax > ay {
            Some(Axis::Horizontal)
        } else {
            Some(Axis::Vertical)
        }
    }
}

impl GestureRouter {
    pub fn new(config: GestureConfig) -> Self {
        Self { config, ..Self::default() }
    }

    pub fn config(&self) -> GestureConfig {
        self.config
    }

    pub fn set_config(&mut self, config: GestureConfig) {
        self.config = config;
    }

    pub fn set_reduce_motion(&mut self, reduce: bool) {
        if !cfg!(target_os = "linux") {
            return;
        }
        self.reduce_motion = reduce;
        if reduce {
            self.navigation = None;
            self.momentum_target = None;
            for s in self.scrollers.values_mut().filter(|s| s.is_animating()) {
                s.scroll_to(s.offset());
            }
            for row in self.rows.values_mut() {
                row.finish_motion();
            }
        }
        for s in self.scrollers.values_mut() {
            s.set_overscroll(self.config.overscroll && !reduce);
        }
    }

    /// The built-in transition for a history handler without a custom page preview.
    pub fn navigation_offset(&self, node: NodeId, time: f64) -> f32 {
        if self.reduce_motion {
            return 0.;
        }
        if let Some(Route::Page(target, page, PageHandler::History)) =
            self.session.as_ref().and_then(|s| s.route.as_ref())
            && *target == node
        {
            return page.offset();
        }
        self.navigation.filter(|(target, _)| *target == node).map_or(0., |(_, motion)| motion.sample(time).0 as f32)
    }

    pub fn tracking_navigation(&self) -> bool {
        matches!(self.session.as_ref().and_then(|s| s.route.as_ref()), Some(Route::Page(_, _, PageHandler::History)))
    }

    // Pointer gestures.

    /// A primary-button event. `hit` is read on a press only; the press's members stay until
    /// release.
    pub fn pointer(&mut self, input: &PointerInput, hit: &[HitEntry<'_>]) -> Vec<Output> {
        let events = if input.phase == PointerPhase::Down {
            let members = self.members(hit);
            if members.is_empty() && !self.arena.is_active() {
                return Vec::new();
            }
            self.arena.down(members, input)
        } else {
            self.arena.pointer(input)
        };
        events.into_iter().map(|(n, e)| Output::Event(n, e)).collect()
    }

    fn members(&self, hit: &[HitEntry<'_>]) -> Vec<ArenaMember> {
        let mut members = Vec::new();
        for entry in hit {
            let set = entry.gestures;
            if let Some(axis) = set.drag {
                members.push(ArenaMember::new(entry.node, Pan::new(self.config, axis)));
            }
            if set.long_press {
                members.push(ArenaMember::new(entry.node, LongPress::new(self.config)));
            }
            if set.tap || set.double_tap {
                members.push(ArenaMember::new(entry.node, Tap::new(self.config, set.double_tap)));
            }
        }
        members
    }

    /// A press or release of a button other than the primary and secondary ones. The release
    /// over the node the press was on, within the slop, is a middle click or a navigation for the
    /// innermost node under the press that listens for it. `hit` is read on both.
    pub fn button(
        &mut self,
        button: PointerButton,
        phase: PointerPhase,
        position: Point,
        modifiers: KeyModifiers,
        hit: &[HitEntry<'_>],
    ) -> Option<Output> {
        let wants = |set: &GestureSet| match button {
            PointerButton::Middle => set.middle_click,
            PointerButton::Back | PointerButton::Forward => set.navigate,
        };
        let target = hit.iter().find(|e| wants(e.gestures)).map(|e| e.node);
        match phase {
            PointerPhase::Down => {
                self.pressed = target.map(|node| (button, position, node));
                None
            }
            PointerPhase::Up => {
                let (pressed, at, node) = self.pressed.take()?;
                let dx = position.x - at.x;
                let dy = position.y - at.y;
                if pressed != button || target != Some(node) || (dx * dx + dy * dy).sqrt() > self.config.slop {
                    return None;
                }
                let event = match button {
                    PointerButton::Middle => GestureEvent::MiddleClick(MiddleClickEvent { position, modifiers }),
                    PointerButton::Back => GestureEvent::Navigate(NavigateEvent { direction: SwipeDirection::Back }),
                    PointerButton::Forward => {
                        GestureEvent::Navigate(NavigateEvent { direction: SwipeDirection::Forward })
                    }
                };
                Some(Output::Event(node, event))
            }
            PointerPhase::Move => None,
            PointerPhase::Cancel => {
                self.pressed = None;
                None
            }
        }
    }

    /// A press is being arbitrated, or a member still waits on a timer after release.
    pub fn pointer_active(&self) -> bool {
        self.arena.is_active()
    }

    /// The node whose pointer recognizer won the current press.
    pub fn pointer_winner(&self) -> Option<NodeId> {
        self.arena.winner()
    }

    /// The nodes listening for the current press, of whichever button.
    pub fn pressed_nodes(&self) -> Vec<NodeId> {
        self.arena.nodes().chain(self.pressed.map(|(_, _, node)| node)).collect()
    }

    /// The node whose drag won the current press.
    pub fn pointer_drag(&self) -> Option<NodeId> {
        self.arena.dragging()
    }

    // Discrete gestures the OS recognizes (pinch, rotate, force click, smart zoom).

    /// Routes an OS-recognized gesture to the innermost node listening for it.
    pub fn route(&self, event: GestureEvent, hit: &[HitEntry<'_>]) -> Option<Output> {
        let wants = |set: &GestureSet| match event {
            GestureEvent::Pinch(_) => set.pinch,
            GestureEvent::Rotate(_) => set.rotate,
            GestureEvent::ForceClick(_) => set.force_click,
            GestureEvent::SmartMagnify(_) => set.smart_magnify,
            GestureEvent::ScrollZoom(_) => set.scroll_zoom,
            GestureEvent::SwipePage(_) => set.swipe_page,
            GestureEvent::Tap(_) => set.tap || set.double_tap,
            GestureEvent::LongPress(_) => set.long_press,
            GestureEvent::Drag(_) => set.drag.is_some(),
            GestureEvent::RowSwipe(_) => set.row_swipe.is_some(),
            GestureEvent::MiddleClick(_) => set.middle_click,
            GestureEvent::Navigate(_) => set.navigate,
        };
        hit.iter().find(|e| wants(e.gestures)).map(|e| Output::Event(e.node, event))
    }

    // Scrolling.

    /// Registers a scroll view and its laid-out extent. Called every frame for each scroller the
    /// backend shows.
    pub fn set_scroll_extent(&mut self, node: NodeId, set: &GestureSet, viewport: Size, content: Size) {
        let overscroll = self.config.overscroll && !self.reduce_motion;
        let scroller = self.scrollers.entry(node).or_insert_with(|| {
            let mut s = Scroller::new(set.scroll);
            s.set_overscroll(overscroll);
            s
        });
        scroller.set_axes(set.scroll);
        scroller.set_extent(viewport, content);
    }

    /// The scroll view that won the current gesture, even if the pointer has since left it.
    pub fn scroll_target(&self) -> Option<NodeId> {
        match self.session.as_ref()?.route.as_ref()? {
            Route::Scroller(node) => Some(*node),
            #[cfg(target_os = "linux")]
            Route::External(node) => Some(*node),
            _ => None,
        }
    }

    pub fn scroll_offset(&self, node: NodeId) -> Point {
        self.scrollers.get(&node).map_or(Point::default(), Scroller::offset)
    }

    /// The window changed its look. Restore the platform's usual edge behavior.
    #[cfg(target_os = "linux")]
    pub fn clear_overshoot(&mut self) {
        for s in self.scrollers.values_mut() {
            s.set_overshoot_scale(0.);
        }
    }

    pub fn scroller(&self, node: NodeId) -> Option<&Scroller> {
        self.scrollers.get(&node)
    }

    pub fn scroller_mut(&mut self, node: NodeId) -> Option<&mut Scroller> {
        self.scrollers.get_mut(&node)
    }

    pub fn row(&self, node: NodeId) -> Option<&RowSwipe> {
        self.rows.get(&node)
    }

    /// Moves the node's scroll and swipe state to `to`, for a view that moved to another
    /// window's router.
    pub fn hand_over(&mut self, node: NodeId, to: &mut GestureRouter) {
        if let Some(scroller) = self.scrollers.remove(&node) {
            to.scrollers.insert(node, scroller);
        }
        if let Some(row) = self.rows.remove(&node) {
            to.rows.insert(node, row);
        }
    }

    /// The node was released: its physics go with it.
    pub fn forget(&mut self, node: NodeId) {
        if let Some((pinch, rotate)) = &mut self.pinch_targets {
            pinch.take_if(|target| *target == node);
            rotate.take_if(|target| *target == node);
        }
        self.scrollers.remove(&node);
        self.rows.remove(&node);
    }

    /// A native gesture. Pinch and rotation share a sequence, but can have different owners.
    pub fn trackpad(&mut self, input: &crate::TrackpadInput, hit: &[HitEntry<'_>]) -> Vec<Output> {
        use crate::{GesturePhase, PinchEvent, RotateEvent, TrackpadGesture};
        let crate::TrackpadInput { gesture, fingers, phase, position, .. } = *input;
        match gesture {
            TrackpadGesture::Pinch { scale, degrees } => {
                if phase == GesturePhase::Began {
                    self.pinch_targets = Some((
                        hit.iter().find(|e| e.gestures.pinch).map(|e| e.node),
                        hit.iter().find(|e| e.gestures.rotate).map(|e| e.node),
                    ));
                }
                let Some((pinch, rotate)) = self.pinch_targets else { return Vec::new() };
                if matches!(phase, GesturePhase::Ended | GesturePhase::Cancelled) {
                    self.pinch_targets = None;
                }
                let mut out = Vec::new();
                if let Some(node) = pinch {
                    out.push(Output::Event(node, GestureEvent::Pinch(PinchEvent { position, scale, phase })));
                }
                if let Some(node) = rotate {
                    out.push(Output::Event(node, GestureEvent::Rotate(RotateEvent { position, degrees, phase })));
                }
                out
            }
            TrackpadGesture::Hold if phase == GesturePhase::Began && fingers <= 2 => {
                for entry in hit {
                    if let Some(s) = self.scrollers.get_mut(&entry.node) {
                        s.hold();
                    }
                }
                Vec::new()
            }
            TrackpadGesture::Swipe { .. } | TrackpadGesture::Hold => Vec::new(),
        }
    }

    /// One scroll event with the hit path under it, read when a gesture begins and for wheels.
    pub fn scroll(&mut self, input: &ScrollInput, hit: &[HitEntry<'_>]) -> Vec<Output> {
        let mut out = Vec::new();
        if cfg!(target_os = "linux") {
            self.end_idle_scroll(input.time, &mut out);
        }
        if input.reports_lift != Some(false) || self.acted_at != Some(input.position) {
            self.acted_at = None;
        }
        #[cfg(target_os = "linux")]
        let pending = {
            if input.phase != ScrollPhase::Changed
                || self.pending_external.is_some_and(|(_, last)| input.time - last >= PENDING_EXTERNAL_TIMEOUT)
            {
                self.pending_external = None;
            }
            self.pending_scroll.take()
        };
        if let Some(zoom) = self.scroll_zoom(input, hit) {
            out.extend(zoom);
            return out;
        }
        let before = self.offsets();
        match (input.phase, input.momentum) {
            (ScrollPhase::Wheel, _) => self.wheel(input, hit),
            (ScrollPhase::Began, MomentumPhase::None) => {
                self.end_fingers(input.time, true, &mut out);
                self.begin_session(hit, input.time);
                self.track(input, &mut out);
            }
            (ScrollPhase::Changed, MomentumPhase::None) => {
                if self.session.is_none() {
                    // A trackpad that sent no Began (some Linux drivers): this delta starts one.
                    self.begin_session(hit, input.time);
                    if let Some(session) = self.session.as_mut() {
                        session.implicit = Some(input.time);
                        session.reports_lift = input.reports_lift;
                        #[cfg(target_os = "linux")]
                        if let Some((candidates, delta, last)) = pending
                            && input.time - last < PENDING_SCROLL_TIMEOUT
                            && session.candidates == candidates
                        {
                            session.accumulated = delta;
                        }
                    }
                }
                if let Some(ScrollSession { implicit: Some(last), .. }) = self.session.as_mut() {
                    *last = input.time;
                }
                self.track(input, &mut out);
            }
            (ScrollPhase::Ended | ScrollPhase::Cancelled, MomentumPhase::None) => {
                self.end_fingers(input.time, input.phase == ScrollPhase::Cancelled, &mut out)
            }
            (_, MomentumPhase::Began | MomentumPhase::Changed) => {
                if let Some(node) = self.momentum_target
                    && let Some(s) = self.scrollers.get_mut(&node)
                {
                    s.os_momentum(input.delta, input.time);
                }
            }
            (_, MomentumPhase::Ended) => {
                if let Some(node) = self.momentum_target.take()
                    && let Some(s) = self.scrollers.get_mut(&node)
                {
                    s.os_momentum_end(input.time);
                }
            }
        }
        self.push_moved(&before, &mut out);
        out
    }

    /// The secondary key held over a node that zooms on scroll: the event is that node's zoom
    /// and scrolls nothing. `Some(None)` takes an event with no delta (a trackpad's touch and
    /// lift). Only between scroll sessions, so pressing the key cuts no running scroll short.
    fn scroll_zoom(&self, input: &ScrollInput, hit: &[HitEntry<'_>]) -> Option<Option<Output>> {
        if !input.modifiers.secondary()
            || self.session.is_some()
            || (!cfg!(target_os = "linux") && self.momentum_target.is_some())
            || input.momentum != MomentumPhase::None
        {
            return None;
        }
        let node = hit.iter().find(|e| e.gestures.scroll_zoom)?.node;
        let steps = -input.delta.y / crate::input::WHEEL_LINE;
        Some((steps != 0.).then(|| {
            let zoom = ScrollZoomEvent { position: input.position, steps, modifiers: input.modifiers };
            Output::Event(node, GestureEvent::ScrollZoom(zoom))
        }))
    }

    fn wheel(&mut self, input: &ScrollInput, hit: &[HitEntry<'_>]) {
        let axis = if input.delta.y.abs() >= input.delta.x.abs() { Axis::Vertical } else { Axis::Horizontal };
        let along = match axis {
            Axis::Horizontal => input.delta.x,
            Axis::Vertical => input.delta.y,
        };
        let target = hit
            .iter()
            .filter(|e| e.gestures.scroll.any())
            .find(|e| self.scrollers.get(&e.node).is_some_and(|s| s.has_room(axis, along)))
            .or_else(|| {
                hit.iter().find(|e| self.scrollers.get(&e.node).is_some_and(|s| s.scrolls(axis) && s.shows_overshoot()))
            });
        if let Some(entry) = target
            && let Some(s) = self.scrollers.get_mut(&entry.node)
        {
            s.wheel_in(input.delta, input.time, self.config.wheel_glide, entry.bounds.size);
        }
    }

    fn begin_session(&mut self, hit: &[HitEntry<'_>], time: f64) {
        self.momentum_target = None;
        let mut candidates = Vec::new();
        let mut caught = Vec::new();
        for entry in hit {
            let set = entry.gestures;
            #[cfg(target_os = "linux")]
            if let Some(room) = set.external_scroll {
                candidates.push(Candidate::External(entry.node, room));
            }
            if set.scroll.any() && self.scrollers.contains_key(&entry.node) {
                candidates.push(Candidate::Scroller(entry.node));
                let s = self.scrollers.get_mut(&entry.node).expect("scroller");
                if s.is_animating() {
                    s.begin(time);
                    caught.push(entry.node);
                }
            }
            if set.row_swipe.is_some() {
                candidates.push(Candidate::Row(entry.node, entry.bounds.size.width));
            }
            if set.swipe_page || (cfg!(target_os = "linux") && set.navigate) {
                let handler = if set.swipe_page { PageHandler::Preview } else { PageHandler::History };
                candidates.push(Candidate::Page(entry.node, entry.bounds.size.width, handler));
            }
        }
        #[cfg(target_os = "linux")]
        if let Some((id, _)) = self.pending_external
            && !candidates.iter().any(|c| matches!(c, Candidate::External(node, _) if *node == id))
        {
            self.pending_external = None;
        }
        // Dropped here, so that a pointer moved by another device does not let them in halfway.
        if self.acted_at.is_some() {
            candidates.retain(|c| !matches!(c, Candidate::Row(..) | Candidate::Page(..)));
        }
        self.session = Some(ScrollSession {
            position: Point::default(),
            candidates,
            accumulated: Point::default(),
            lock: None,
            route: None,
            caught,
            implicit: None,
            reports_lift: None,
        });
    }

    fn track(&mut self, input: &ScrollInput, out: &mut Vec<Output>) {
        let Some(mut session) = self.session.take() else { return };
        session.position = input.position;
        let mut delta = input.delta;
        if session.route.is_none() {
            session.accumulated.x += delta.x;
            session.accumulated.y += delta.y;
            if let Some(axis) = ScrollArbiter::lock(session.accumulated, self.config.lock_distance) {
                session.lock = Some(axis);
                session.route = self.pick(&session.candidates, axis, session.accumulated, input.time, out);
                // The motion spent reaching the lock is applied, so nothing lags the fingers.
                delta = session.accumulated;
                for node in std::mem::take(&mut session.caught) {
                    if !matches!(session.route, Some(Route::Scroller(n)) if n == node)
                        && let Some(s) = self.scrollers.get_mut(&node)
                    {
                        s.end(input.time);
                    }
                }
            }
        }
        match &mut session.route {
            Some(Route::Scroller(node)) => {
                if let Some(s) = self.scrollers.get_mut(node) {
                    s.track(delta, session.lock, input.time);
                }
            }
            Some(Route::Row(node)) => {
                if let Some(row) = self.rows.get_mut(node) {
                    let (event, haptic) = row.update(-delta.x, input.time);
                    out.push(Output::Event(*node, GestureEvent::RowSwipe(event)));
                    out.extend(haptic.map(Output::Haptic));
                }
            }
            Some(Route::Page(node, page, handler)) => {
                let event = page.update(-delta.x, input.time);
                if *handler == PageHandler::Preview {
                    out.push(Output::Event(*node, GestureEvent::SwipePage(event)));
                }
            }
            #[cfg(target_os = "linux")]
            Some(Route::External(node)) => {
                out.extend((delta.x != 0.).then_some(Output::ExternalScroll { node: *node, dx: delta.x }));
            }
            None => {}
        }
        self.session = Some(session);
    }

    fn pick(
        &mut self,
        candidates: &[Candidate],
        axis: Axis,
        accumulated: Point,
        time: f64,
        out: &mut Vec<Output>,
    ) -> Option<Route> {
        #[cfg(target_os = "linux")]
        if let Some((node, _)) = self.pending_external.take()
            && axis == Axis::Horizontal
        {
            if let Some(s) = self.scrollers.get_mut(&node) {
                s.begin(time);
                return Some(Route::Scroller(node));
            }
            return Some(Route::External(node));
        }
        let along = match axis {
            Axis::Horizontal => accumulated.x,
            Axis::Vertical => accumulated.y,
        };
        let mut fallback = None;
        for candidate in candidates {
            match *candidate {
                #[cfg(target_os = "linux")]
                Candidate::External(node, room) => {
                    let can_scroll = if along < 0. { room.back } else { room.forward };
                    if axis == Axis::Horizontal && can_scroll && !self.scrollers.contains_key(&node) {
                        return Some(Route::External(node));
                    }
                }
                Candidate::Scroller(node) => {
                    let Some(s) = self.scrollers.get_mut(&node) else { continue };
                    if s.has_room(axis, along) {
                        s.begin(time);
                        return Some(Route::Scroller(node));
                    }
                    if fallback.is_none() && s.scrolls(axis) {
                        fallback = Some(node);
                    }
                }
                Candidate::Row(node, width)
                    if axis == Axis::Horizontal && self.rows.get(&node).is_none_or(|row| row.takes(-along)) =>
                {
                    self.open_row(node, width, time, out);
                    return Some(Route::Row(node));
                }
                Candidate::Page(node, width, handler) if axis == Axis::Horizontal => {
                    self.navigation = None;
                    let distance = if cfg!(target_os = "linux") { width.min(400.) } else { width };
                    return Some(Route::Page(node, PageSwipe::new(distance), handler));
                }
                Candidate::Row(..) | Candidate::Page(..) => {}
            }
        }
        let node = fallback?;
        self.scrollers.get_mut(&node).expect("scroller").begin(time);
        Some(Route::Scroller(node))
    }

    /// Starts tracking a row, closing any other open row first.
    fn open_row(&mut self, node: NodeId, width: f32, time: f64, out: &mut Vec<Output>) {
        for (other, row) in self.rows.iter_mut() {
            if *other != node && row.open_edge().is_some() {
                row.close(time);
                if self.reduce_motion {
                    row.finish_motion();
                }
                out.push(Output::Event(*other, GestureEvent::RowSwipe(close_event(row))));
            }
        }
        // A row the backend never configured through `set_row_config` has no actions: it resists.
        self.rows.entry(node).or_insert_with(|| RowSwipe::new(Default::default(), width)).begin(time);
    }

    /// The row's actions and width, from its props and layout. Called each frame like
    /// [`Self::set_scroll_extent`].
    pub fn set_row_config(&mut self, node: NodeId, set: &GestureSet, width: f32) {
        let Some(config) = set.row_swipe else {
            self.rows.remove(&node);
            return;
        };
        let replace = match self.rows.get(&node) {
            Some(row) => !row.is_animating() && row.open_edge().is_none() && row.offset() == 0.,
            None => true,
        };
        if replace {
            self.rows.insert(node, RowSwipe::new(config, width));
        }
    }

    fn end_fingers(&mut self, time: f64, cancelled: bool, out: &mut Vec<Output>) {
        let Some(session) = self.session.take() else { return };
        let release = |s: &mut Scroller| {
            if cancelled || self.reduce_motion {
                s.cancel(time);
            } else {
                s.end(time);
            }
        };
        for node in session.caught {
            if let Some(s) = self.scrollers.get_mut(&node) {
                release(s);
            }
        }
        match session.route {
            Some(Route::Scroller(node)) => {
                if let Some(s) = self.scrollers.get_mut(&node) {
                    release(s);
                }
                // Kept for the OS momentum that may follow.
                self.momentum_target = (!cancelled && !self.reduce_motion).then_some(node);
            }
            Some(Route::Row(node)) => {
                if let Some(row) = self.rows.get_mut(&node) {
                    let mut event = if cancelled { row.cancel(time) } else { row.end(time) };
                    if self.reduce_motion {
                        row.finish_motion();
                        event.offset = row.offset();
                    }
                    out.push(Output::Event(node, GestureEvent::RowSwipe(event)));
                }
            }
            Some(Route::Page(node, mut page, handler)) => {
                let event = if cancelled { page.cancel() } else { page.end(time) };
                if handler == PageHandler::History {
                    let committed = event.phase == crate::GesturePhase::Ended;
                    if committed {
                        let direction = event.direction;
                        out.push(Output::Event(node, GestureEvent::Navigate(NavigateEvent { direction })));
                    }
                    if !self.reduce_motion {
                        let x = page.offset();
                        let from = if committed { -x * 0.25 } else { x };
                        self.navigation = Some((node, Spring::SETTLE.start(f64::from(from), 0., 0., time)));
                    }
                } else {
                    out.push(Output::Event(node, GestureEvent::SwipePage(event)));
                }
            }
            #[cfg(target_os = "linux")]
            Some(Route::External(_)) => {}
            None => {}
        }
    }

    fn end_idle_scroll(&mut self, now: f64, out: &mut Vec<Output>) {
        let Some(session) = self.session.as_mut() else { return };
        if let Some(last) = session.implicit
            && now - last >= IMPLICIT_SCROLL_END
        {
            // A pause can still have fingers on the touchpad.
            let swipe = matches!(session.route, Some(Route::Row(_) | Route::Page(..)));
            if swipe && session.reports_lift == Some(true) && now - last < HELD_SWIPE_TIMEOUT {
                return;
            }
            // Only a driver known to report no lift makes the pause a release, since it is the
            // only one a swipe there gets. macOS and Windows report every lift: a sequence without
            // a begin is a mouse there, or a touch that began over another window. A page past half
            // stays a cancel even so: turning it is left to a release that was seen.
            let released = session.reports_lift == Some(false)
                && match &session.route {
                    Some(Route::Row(_)) => true,
                    Some(Route::Page(_, page, _)) => !page.past_half(),
                    _ => false,
                };
            #[cfg(target_os = "linux")]
            if let Some(Route::External(node)) = session.route {
                self.pending_external = Some((node, last));
            } else if let Some(Route::Scroller(node)) = session.route
                && session.candidates.iter().any(|c| matches!(c, Candidate::External(n, _) if *n == node))
            {
                self.pending_external = Some((node, last));
            } else if session.lock.is_none() && !session.candidates.is_empty() {
                self.pending_scroll = Some((std::mem::take(&mut session.candidates), session.accumulated, last));
            }
            let at = session.position;
            let ended = out.len();
            if cfg!(target_os = "linux") || swipe {
                self.end_fingers(now, !released, out);
            } else {
                self.end_fingers(last, false, out);
            }
            if out[ended..].iter().any(|o| matches!(o, Output::Event(_, GestureEvent::RowSwipe(e)) if e.full)) {
                self.acted_at = Some(at);
            }
            if !cfg!(target_os = "linux") {
                self.momentum_target = None;
            }
        }
    }

    // The frame clock.

    /// Advances timers, flings, springs and row settles to `now`, the frame being prepared.
    pub fn step(&mut self, now: f64) -> Vec<Output> {
        let mut out: Vec<Output> = self.arena.tick(now).into_iter().map(|(n, e)| Output::Event(n, e)).collect();
        let before = self.offsets();
        self.end_idle_scroll(now, &mut out);
        if self.navigation.is_some_and(|(_, motion)| motion.settled(now)) {
            self.navigation = None;
        }
        for s in self.scrollers.values_mut() {
            s.step(now);
        }
        self.push_moved(&before, &mut out);
        for (node, row) in self.rows.iter_mut() {
            if let Some(event) = row.step(now) {
                out.push(Output::Event(*node, GestureEvent::RowSwipe(event)));
            }
        }
        out
    }

    /// A fling, spring or timer needs the next frame.
    pub fn needs_frame(&self) -> bool {
        self.navigation.is_some()
            || self.scrollers.values().any(Scroller::is_animating)
            || self.session.as_ref().is_some_and(|s| s.implicit.is_some())
            || self.rows.values().any(RowSwipe::is_animating)
            || self.arena.next_deadline().is_some()
    }

    /// The next timer (long press, double-tap wait), for a backend that sleeps between frames.
    pub fn next_deadline(&self) -> Option<f64> {
        self.arena.next_deadline()
    }

    fn offsets(&self) -> Vec<(NodeId, Point, Point)> {
        self.scrollers.iter().map(|(n, s)| (*n, s.offset(), s.overshoot())).collect()
    }

    fn push_moved(&self, before: &[(NodeId, Point, Point)], out: &mut Vec<Output>) {
        for (node, old, glow) in before {
            if let Some(s) = self.scrollers.get(node)
                && (s.offset() != *old || s.overshoot() != *glow)
            {
                out.push(Output::Scroll { node: *node, offset: s.offset() });
            }
        }
    }
}

fn close_event(row: &RowSwipe) -> RowSwipeEvent {
    RowSwipeEvent {
        offset: row.offset(),
        phase: crate::events::GesturePhase::Changed,
        open: None,
        armed: None,
        full: false,
    }
}
