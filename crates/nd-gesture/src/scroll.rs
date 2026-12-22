use nd_core::{Point, Size};

use crate::set::{Axes, Axis};
use crate::spring::{Spring, SpringMotion};
use crate::velocity::VelocityTracker;

/// Velocity retained per millisecond. GtkScrolledWindow uses exp(-4t) with t in seconds.
pub const DECELERATION_RATE: f64 = if cfg!(target_os = "linux") { 0.9960079893439915 } else { 0.998 };
// GtkScrolledWindow caps the unclamped adjustment at 100 and GtkKineticScrolling uses friction 20.
const MAX_OVERSHOOT: f32 = 100.;
const RETURN: Spring = Spring { damping: 1., response: std::f64::consts::TAU / 10. };

/// Apple's rubber band constant.
const RUBBER_BAND: f32 = 0.55;
/// Below this a fling stops, in points per second.
const MIN_VELOCITY: f64 = 8.;

/// How far past an edge content shows when pulled `overshoot` points past it, in a viewport of
/// `dimension` points. Grows ever slower and never reaches `dimension`.
pub fn rubber_band(overshoot: f32, dimension: f32) -> f32 {
    if dimension <= 0. {
        return 0.;
    }
    let sign = overshoot.signum();
    let x = overshoot.abs();
    sign * (x * dimension * RUBBER_BAND) / (dimension + RUBBER_BAND * x)
}

/// Inverse of [`rubber_band`]: the pull that shows `shown` points of overshoot.
fn rubber_band_inverse(shown: f32, dimension: f32) -> f32 {
    if dimension <= 0. {
        return 0.;
    }
    let sign = shown.signum();
    let y = shown.abs().min(dimension * 0.999);
    sign * (y * dimension) / (RUBBER_BAND * (dimension - y))
}

/// Distance a fling at `velocity` (units per second) travels before it stops, at
/// [`DECELERATION_RATE`]. Snap targets are chosen from `position + project(velocity)`.
pub fn project(velocity: f32) -> f32 {
    (-f64::from(velocity) / (1000. * DECELERATION_RATE.ln())) as f32
}

#[derive(Clone, Copy, Debug)]
enum Motion {
    Idle,
    /// Fingers on the trackpad.
    Tracking,
    /// The framework's fling: exponential decay from `x0` at `v0`, started at `t0`.
    Decay {
        x0: f64,
        v0: f64,
        t0: f64,
    },
    /// The OS sends momentum deltas itself; the framework applies them.
    OsMomentum,
    /// A wheel notch eases from `from` to `to` over `duration` from `t0`, as WinUI's
    /// ScrollViewer animates a notched wheel instead of jumping a line at a time.
    Glide {
        from: f32,
        to: f32,
        t0: f64,
        duration: f64,
    },
    Spring(SpringMotion),
    WheelHold {
        until: f64,
    },
    Overshoot(SpringMotion),
}

/// One axis of a scroller.
#[derive(Clone, Debug)]
struct AxisState {
    /// Where the fingers have pulled the content, unclamped. The shown offset is this with the
    /// part past an edge rubber banded.
    raw: f32,
    offset: f32,
    max: f32,
    viewport: f32,
    motion: Motion,
    tracker: VelocityTracker,
    last_time: f64,
    /// Carries past an edge and springs back; otherwise stops at it.
    overscroll: bool,
    /// GtkScrolledWindow holds the content still and paints this excess at the edge.
    glow: f32,
    glow_scale: f32,
}

impl AxisState {
    fn new() -> Self {
        Self {
            raw: 0.,
            offset: 0.,
            max: 0.,
            viewport: 0.,
            motion: Motion::Idle,
            tracker: VelocityTracker::default(),
            last_time: 0.,
            overscroll: true,
            glow: 0.,
            glow_scale: 0.,
        }
    }

    fn excess(&self, value: f32) -> f32 {
        if value < 0. {
            value
        } else if value > self.max {
            value - self.max
        } else {
            0.
        }
    }

    fn edge(&self, value: f32) -> f32 {
        value.clamp(0., self.max)
    }

    fn show_raw(&mut self) {
        if self.glow_scale > 0. {
            self.offset = self.edge(self.raw);
            self.glow = if self.max > 0. {
                (self.excess(self.raw) * self.glow_scale).clamp(-MAX_OVERSHOOT, MAX_OVERSHOOT)
            } else {
                0.
            };
            self.raw = self.offset + self.glow / self.glow_scale;
            return;
        }
        if !self.overscroll {
            // Pulling past the edge does nothing, and pulling back moves at once.
            self.raw = self.edge(self.raw);
        }
        let excess = self.excess(self.raw);
        self.offset = self.edge(self.raw) + rubber_band(excess, self.viewport);
    }

    fn begin(&mut self, time: f64) {
        // Grabbing mid-flight continues from what is on screen.
        self.raw = if self.glow_scale > 0. {
            self.offset + self.glow / self.glow_scale
        } else {
            self.edge(self.offset) + rubber_band_inverse(self.excess(self.offset), self.viewport)
        };
        self.motion = Motion::Tracking;
        self.tracker.reset();
        self.tracker.add(time, self.raw);
        self.last_time = time;
    }

    fn track(&mut self, delta: f32, time: f64) {
        if !matches!(self.motion, Motion::Tracking) {
            self.begin(time);
        }
        self.raw += delta;
        self.tracker.add(time, self.raw);
        self.last_time = time;
        self.show_raw();
    }

    fn end(&mut self, time: f64) {
        let velocity = f64::from(self.tracker.velocity(time));
        self.release(velocity, time);
    }

    fn release(&mut self, velocity: f64, time: f64) {
        if self.glow != 0. {
            if self.overscroll {
                self.motion =
                    Motion::Overshoot(RETURN.start(self.glow.into(), 0., velocity * f64::from(self.glow_scale), time));
            } else {
                self.glow = 0.;
                self.motion = Motion::Idle;
            }
        } else if self.excess(self.offset) != 0. {
            let to = self.edge(self.offset);
            self.motion = Motion::Spring(Spring::SETTLE.start(f64::from(self.offset), f64::from(to), velocity, time));
        } else if velocity.abs() > MIN_VELOCITY {
            self.motion = Motion::Decay { x0: f64::from(self.offset), v0: velocity, t0: time };
        } else {
            self.motion = Motion::Idle;
        }
    }

    fn os_momentum(&mut self, delta: f32, time: f64) {
        match self.motion {
            Motion::Spring(_) => return,
            Motion::OsMomentum => {}
            _ => self.motion = Motion::OsMomentum,
        }
        let dt = (time - self.last_time).max(1. / 240.);
        let velocity = f64::from(delta) / dt;
        self.last_time = time;
        let next = self.offset + delta;
        if self.excess(next) != 0. {
            let edge = self.edge(next);
            self.offset = edge;
            self.motion = if self.overscroll {
                Motion::Spring(Spring::SETTLE.start(f64::from(edge), f64::from(edge), velocity, time))
            } else {
                Motion::Idle
            };
        } else {
            self.offset = next;
        }
    }

    fn os_momentum_end(&mut self, time: f64) {
        if matches!(self.motion, Motion::OsMomentum) {
            self.release(0., time);
        }
    }

    fn wheel(&mut self, delta: f32, time: f64, glide: f64, page: f32) {
        if self.glow_scale > 0. && self.max > 0. && self.overscroll {
            if delta == 0. {
                return;
            }
            let excess = self.excess(self.offset + delta);
            if excess != 0. {
                // GPUI reports three lines per detent. GTK uses page_size^(2/3) and waits 50 ms
                // after the last detent before returning the unclamped adjustment.
                let detents = excess / (3. * crate::WHEEL_LINE);
                let pull = detents * page.powf(2. / 3.);
                self.offset = self.edge(self.offset + delta);
                let previous = if self.glow.signum() == pull.signum() { self.glow } else { 0. };
                self.glow = (previous + pull).clamp(-MAX_OVERSHOOT, MAX_OVERSHOOT);
                self.motion = Motion::WheelHold { until: time + 0.05 };
                return;
            }
        }
        self.glow = 0.;
        // Notches that come while one glides add to where it is heading.
        let from_target = match self.motion {
            Motion::Glide { to, .. } => self.edge(to),
            _ => self.offset,
        };
        // Unclamped: a glide past the end follows the end as the content grows under it (a
        // virtual list measuring the rows it reveals). Each frame clamps.
        let to = from_target + delta;
        if glide <= 0. || self.edge(to) == self.offset {
            self.motion = Motion::Idle;
            self.offset = self.edge(to);
            return;
        }
        self.motion = Motion::Glide { from: self.offset, to, t0: time, duration: glide };
    }

    fn step(&mut self, time: f64) {
        if let Motion::WheelHold { until } = self.motion
            && time >= until
        {
            self.release(0., until);
        }
        match self.motion {
            Motion::Decay { x0, v0, t0 } => {
                let t = (time - t0).max(0.);
                let k = 1000. * DECELERATION_RATE.ln();
                let decay = (k * t).exp();
                let x = x0 + v0 * (decay - 1.) / k;
                let v = v0 * decay;
                if (x < 0. || x > f64::from(self.max)) && !self.overscroll {
                    // The fling stops at the edge.
                    self.offset = self.edge(x as f32);
                    self.motion = Motion::Idle;
                } else if x < 0. || x > f64::from(self.max) {
                    if self.glow_scale > 0. {
                        self.raw = x as f32;
                        self.show_raw();
                        self.release(v, time);
                        return;
                    }
                    // The fling hit an edge: the content carries past it on the spring and comes
                    // back, the bounce.
                    let edge = self.edge(x as f32);
                    let hit = crossing_time(x0, v0, k, f64::from(edge)).map_or(time, |dt| t0 + dt);
                    let at_edge_velocity = v0 * (k * (hit - t0)).exp();
                    let spring = Spring::SETTLE.start(f64::from(edge), f64::from(edge), at_edge_velocity, hit);
                    self.motion = Motion::Spring(spring);
                    self.offset = spring.sample(time).0 as f32;
                } else if v.abs() < MIN_VELOCITY {
                    self.offset = x as f32;
                    self.motion = Motion::Idle;
                } else {
                    self.offset = x as f32;
                }
            }
            Motion::Overshoot(spring) => {
                let x = spring.sample(time).0 as f32;
                // GTK tests displacement against the adjustment bounds plus half the overshoot width.
                let limited = x.clamp(-MAX_OVERSHOOT / 2., self.max + MAX_OVERSHOOT / 2.);
                if x.abs() < 0.1 || x.signum() != self.glow.signum() {
                    self.glow = 0.;
                    self.motion = Motion::Idle;
                } else {
                    if x != limited {
                        self.motion = Motion::Overshoot(RETURN.start(limited.into(), 0., 0., time));
                    }
                    self.glow = limited.min(MAX_OVERSHOOT);
                }
            }
            Motion::Spring(spring) => {
                if spring.settled(time) {
                    self.offset = spring.target() as f32;
                    self.motion = Motion::Idle;
                } else {
                    self.offset = spring.sample(time).0 as f32;
                }
            }
            Motion::Glide { from, to, t0, duration } => {
                let t = ((time - t0) / duration).clamp(0., 1.);
                // Ease out cubic: the notch lands at once and settles.
                let eased = 1. - (1. - t).powi(3);
                self.offset = self.edge(from + (to - from) * eased as f32);
                if t >= 1. {
                    self.motion = Motion::Idle;
                }
            }
            Motion::Idle | Motion::Tracking | Motion::OsMomentum | Motion::WheelHold { .. } => {}
        }
    }

    fn shift(&mut self, delta: f32) {
        self.raw += delta;
        self.offset += delta;
        self.tracker.shift(delta);
        self.clear_detached_glow();
        self.motion = match self.motion {
            Motion::Decay { x0, v0, t0 } => Motion::Decay { x0: x0 + f64::from(delta), v0, t0 },
            Motion::Spring(s) => Motion::Spring(s.shifted(f64::from(delta))),
            Motion::Glide { from, to, t0, duration } => {
                Motion::Glide { from: from + delta, to: to + delta, t0, duration }
            }
            m => m,
        };
    }

    fn animating(&self) -> bool {
        matches!(
            self.motion,
            Motion::Decay { .. }
                | Motion::Spring(_)
                | Motion::Overshoot(_)
                | Motion::WheelHold { .. }
                | Motion::Glide { .. }
        )
    }

    fn clear_detached_glow(&mut self) {
        if (self.glow < 0. && self.offset > 0.)
            || (self.glow > 0. && self.offset < self.max)
            || (self.glow != 0. && self.max == 0.)
        {
            self.tracker.shift(self.offset - self.raw);
            self.raw = self.offset;
            self.glow = 0.;
            if matches!(self.motion, Motion::Overshoot(_) | Motion::WheelHold { .. }) {
                self.motion = Motion::Idle;
            }
        }
    }

    fn set_extent(&mut self, viewport: f32, content: f32) {
        self.viewport = viewport;
        self.max = (content - viewport).max(0.);
        if self.glow_scale > 0. {
            self.offset = self.edge(self.offset);
            self.clear_detached_glow();
            self.raw = self.offset + self.glow / self.glow_scale;
        }
        if matches!(self.motion, Motion::Idle) {
            self.offset = self.edge(self.offset);
        }
    }
}

/// When the decay from `x0` at `v0` reaches `edge`, if it does.
fn crossing_time(x0: f64, v0: f64, k: f64, edge: f64) -> Option<f64> {
    // x0 + v0 (e^{kt} - 1) / k = edge  =>  e^{kt} = 1 + (edge - x0) k / v0
    let arg = 1. + (edge - x0) * k / v0;
    (arg > 0.).then(|| arg.ln() / k)
}

/// Momentum and rubber band for one scroll view, on the frame clock. Offsets are points from the
/// content's top-left; `max` is content minus viewport.
#[derive(Clone, Debug)]
pub struct Scroller {
    axes: Axes,
    x: AxisState,
    y: AxisState,
}

impl Scroller {
    pub fn new(axes: Axes) -> Self {
        Self { axes, x: AxisState::new(), y: AxisState::new() }
    }

    /// Whether content carries past an edge and springs back (the default) or stops there.
    pub fn set_overscroll(&mut self, overscroll: bool) {
        self.x.overscroll = overscroll;
        self.y.overscroll = overscroll;
    }

    /// Use a clamped adjustment and report excess separately. Zero restores the platform default.
    pub fn set_overshoot_scale(&mut self, scale: f32) {
        for a in [&mut self.x, &mut self.y] {
            if a.glow_scale != scale {
                a.glow_scale = scale;
                a.glow = 0.;
                a.raw = a.edge(a.offset);
                a.offset = a.raw;
                a.motion = Motion::Idle;
            }
        }
    }

    /// Signed whole pixels past the start or end, independent of the content offset.
    pub fn overshoot(&self) -> Point {
        Point { x: self.x.glow.trunc(), y: self.y.glow.trunc() }
    }

    pub(crate) fn shows_overshoot(&self) -> bool {
        self.x.glow_scale > 0.
    }

    pub fn axes(&self) -> Axes {
        self.axes
    }

    pub fn set_axes(&mut self, axes: Axes) {
        self.axes = axes;
    }

    /// The viewport and content sizes, as laid out this frame.
    pub fn set_extent(&mut self, viewport: Size, content: Size) {
        self.x.set_extent(viewport.width, content.width);
        self.y.set_extent(viewport.height, content.height);
    }

    pub fn offset(&self) -> Point {
        Point { x: self.x.offset, y: self.y.offset }
    }

    pub fn max_offset(&self) -> Point {
        Point { x: self.x.max, y: self.y.max }
    }

    /// Whether the content can move on `axis` in the direction of `delta`'s sign, before rubber
    /// banding. A scroller without room in that direction yields the gesture to an outer one.
    pub fn has_room(&self, axis: Axis, delta: f32) -> bool {
        let a = self.axis(axis);
        if !self.axes.has(axis) || a.max <= 0. {
            return false;
        }
        if delta < 0. { a.offset > 0. } else { a.offset < a.max }
    }

    /// Scrollable on `axis` at all (content larger than the viewport).
    pub fn scrolls(&self, axis: Axis) -> bool {
        self.axes.has(axis) && self.axis(axis).max > 0.
    }

    fn axis(&self, axis: Axis) -> &AxisState {
        match axis {
            Axis::Horizontal => &self.x,
            Axis::Vertical => &self.y,
        }
    }

    /// Fingers touched: any fling or bounce stops where it is.
    pub fn begin(&mut self, time: f64) {
        self.x.begin(time);
        self.y.begin(time);
    }

    /// Fingers moved by `delta` in offset units, on the axes this scroller tracks. `locked`
    /// restricts it to one axis after the direction lock.
    pub fn track(&mut self, delta: Point, locked: Option<Axis>, time: f64) {
        if self.axes.horizontal && locked != Some(Axis::Vertical) {
            self.x.track(delta.x, time);
        }
        if self.axes.vertical && locked != Some(Axis::Horizontal) {
            self.y.track(delta.y, time);
        }
    }

    /// Fingers lifted: fling with the release velocity, or spring back from an overscroll.
    pub fn end(&mut self, time: f64) {
        self.x.end(time);
        self.y.end(time);
    }

    pub(crate) fn cancel(&mut self, time: f64) {
        self.x.release(0., time);
        self.y.release(0., time);
    }

    pub(crate) fn hold(&mut self) {
        for axis in [&mut self.x, &mut self.y] {
            if matches!(axis.motion, Motion::Decay { .. } | Motion::Glide { .. }) {
                axis.motion = Motion::Idle;
            }
        }
    }

    /// A momentum delta from the OS. Replaces the framework's own fling; a delta that crosses an
    /// edge becomes a bounce.
    pub fn os_momentum(&mut self, delta: Point, time: f64) {
        if self.axes.horizontal {
            self.x.os_momentum(delta.x, time);
        }
        if self.axes.vertical {
            self.y.os_momentum(delta.y, time);
        }
    }

    pub fn os_momentum_end(&mut self, time: f64) {
        self.x.os_momentum_end(time);
        self.y.os_momentum_end(time);
    }

    /// A notched wheel's step, eased in over `glide` seconds from `time` (0 jumps).
    pub fn wheel(&mut self, delta: Point, time: f64, glide: f64) {
        self.wheel_in(delta, time, glide, Size { width: self.x.viewport, height: self.y.viewport });
    }

    pub(crate) fn wheel_in(&mut self, delta: Point, time: f64, glide: f64, page: Size) {
        if self.axes.horizontal {
            self.x.wheel(delta.x, time, glide, page.width);
        }
        if self.axes.vertical {
            self.y.wheel(delta.y, time, glide, page.height);
        }
    }

    /// Sets the offset (a programmatic scroll), clamped, stopping any animation.
    pub fn scroll_to(&mut self, offset: Point) {
        self.x.glow = 0.;
        self.y.glow = 0.;
        self.x.motion = Motion::Idle;
        self.y.motion = Motion::Idle;
        self.x.offset = self.x.edge(offset.x);
        self.y.offset = self.y.edge(offset.y);
    }

    /// Moves the content's coordinates by `delta` without touching the motion: a fling keeps its
    /// velocity and a bounce its spring. A virtualized list calls it when rows above the viewport
    /// change height, so what is on screen stays where it is mid-fling.
    pub fn shift(&mut self, delta: Point) {
        self.x.shift(delta.x);
        self.y.shift(delta.y);
    }

    /// Advances flings and springs to `time`. Returns whether the offset or edge effect changed.
    pub fn step(&mut self, time: f64) -> bool {
        let before = (self.offset(), self.overshoot());
        self.x.step(time);
        self.y.step(time);
        (self.offset(), self.overshoot()) != before
    }

    /// A fling or a spring is in flight: the backend keeps requesting frames.
    pub fn is_animating(&self) -> bool {
        self.x.animating() || self.y.animating()
    }

    pub fn is_tracking(&self) -> bool {
        matches!(self.x.motion, Motion::Tracking) || matches!(self.y.motion, Motion::Tracking)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overshoot_is_linear_capped_and_independent_of_the_content() {
        let mut s = Scroller::new(Axes { horizontal: true, vertical: true });
        s.set_overshoot_scale(2.5);
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 100., height: 300. });
        s.track(Point { x: -40., y: -7.5 }, None, 0.);
        assert_eq!(s.overshoot(), Point { x: 0., y: -18. });
        s.track(Point { x: 0., y: -120. }, None, 0.01);
        assert_eq!(s.overshoot().y, -100.);
        assert_eq!(s.offset(), Point::default());
        s.track(Point { x: 0., y: 48. }, None, 0.02);
        assert_eq!(s.offset().y, 8.);
        assert_eq!(s.overshoot(), Point::default());
        s.wheel(Point { x: 0., y: 300. }, 0.03, 0.);
        assert_eq!(s.offset().y, 200.);
        assert!(s.overshoot().y > 0.);
    }

    #[test]
    fn shifting_away_from_either_horizontal_edge_cancels_the_return() {
        let mut s = Scroller::new(Axes { horizontal: true, vertical: false });
        s.set_overshoot_scale(1.);
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 300., height: 100. });
        for (x, dx) in [(0., -40.), (200., 40.)] {
            s.scroll_to(Point { x, y: 0. });
            s.track(Point { x: dx, y: 0. }, None, 0.);
            s.end(1.);
            assert_eq!(s.overshoot().x, dx);
            s.shift(Point { x: -dx, y: 0. });
            assert!(!s.is_animating());
            s.step(1.1);
            assert_eq!(s.overshoot().x, 0.);
            assert_eq!(s.offset().x, x - dx);
        }
    }

    #[test]
    fn overshoot_returns_on_the_gtk_spring_and_stops() {
        let mut s = Scroller::new(Axes { horizontal: true, vertical: false });
        s.set_overshoot_scale(1.);
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 300., height: 100. });
        s.track(Point { x: -100., y: 0. }, None, 0.);
        s.end(1.);
        for (t, x) in [(0., -50.), (0.1, -36.), (0.2, -20.), (0.4, -4.), (0.9, 0.)] {
            s.step(1. + t);
            assert_eq!(s.overshoot().x, x);
            assert_eq!(s.offset().x, 0.);
        }
        assert!(!s.is_animating());
        s.track(Point { x: 120., y: 0. }, None, 2.);
        s.track(Point { x: 60., y: 0. }, None, 2.02);
        s.end(2.02);
        s.step(2.04);
        assert_eq!(s.offset().x, 200.);
        assert!(s.overshoot().x > 0.);
        s.step(2.08);
        assert!(s.overshoot().x > 30.);
        s.step(4.);
        assert!(!s.is_animating());
        s.set_overscroll(false);
        s.track(Point { x: 20., y: 0. }, None, 5.);
        assert_eq!(s.overshoot().x, 20.);
        s.cancel(5.1);
        assert!(!s.is_animating());
        assert_eq!(s.overshoot().x, 0.);
    }

    #[test]
    fn a_wheel_detent_holds_then_releases_the_gtk_glow() {
        let mut s = Scroller::new(Axes { horizontal: false, vertical: true });
        s.set_overshoot_scale(2.5);
        s.set_extent(Size { width: 640., height: 480. }, Size { width: 640., height: 1440. });
        s.scroll_to(Point { x: 0., y: 960. });
        let notch = Point { x: 0., y: 3. * crate::WHEEL_LINE };
        s.wheel(notch, 0., 0.);
        for (t, glow) in [(0., 61.), (0.05, 61.), (0.15, 45.), (0.25, 24.), (0.65, 1.), (1., 0.)] {
            s.step(t);
            assert_eq!(s.overshoot().y, glow);
            assert_eq!(s.offset().y, 960.);
        }
        assert!(!s.is_animating());
        s.wheel(notch, 2., 0.);
        s.wheel(notch, 2.04, 0.);
        s.step(2.08);
        assert_eq!(s.overshoot().y, 100.);
        s.set_overscroll(false);
        s.wheel(notch, 3., 0.);
        assert_eq!(s.overshoot().y, 0.);
        assert!(!s.is_animating());
    }

    #[test]
    fn a_wheel_notch_glides_to_its_step_and_notches_add_up() {
        let mut s = Scroller::new(Axes { horizontal: false, vertical: true });
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 100., height: 1000. });
        const GLIDE: f64 = 0.12;
        s.wheel(Point { x: 0., y: 60. }, 0., GLIDE);
        assert!(s.is_animating(), "the notch eases instead of jumping");
        s.step(GLIDE / 2.);
        let mid = s.offset().y;
        assert!(mid > 0. && mid < 60., "halfway through the glide: {mid}");
        s.wheel(Point { x: 0., y: 60. }, GLIDE / 2., GLIDE);
        s.step(GLIDE * 2.);
        assert_eq!(s.offset().y, 120., "a second notch mid-glide lands one step past the first");
        assert!(!s.is_animating());
    }

    #[test]
    fn a_wheel_notch_stops_at_the_edge() {
        let mut s = Scroller::new(Axes { horizontal: false, vertical: true });
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 100., height: 150. });
        s.wheel(Point { x: 0., y: 200. }, 0., 0.12);
        s.step(1.);
        assert_eq!(s.offset().y, 50.);
        s.wheel(Point { x: 0., y: -20. }, 2., 0.);
        assert_eq!(s.offset().y, 30., "with no glide the step lands at once");
    }

    #[test]
    fn a_glide_past_the_end_lands_on_the_end_the_content_grew_to() {
        let mut s = Scroller::new(Axes { horizontal: false, vertical: true });
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 100., height: 150. });
        s.wheel(Point { x: 0., y: 1e6 }, 0., 0.12);
        s.step(0.06);
        s.set_extent(Size { width: 100., height: 100. }, Size { width: 100., height: 400. });
        s.step(1.);
        assert_eq!(s.offset().y, 300.);
        s.wheel(Point { x: 0., y: -20. }, 2., 0.12);
        s.step(3.);
        assert_eq!(s.offset().y, 280., "notches after the end count from the end");
    }
}
