//! How a document zooms and how a swipe turns to the next item. Pictures zoom by
//! [`ImageZoom`](nd_components::ImageZoom).

use nd_components::ZOOM_STEP;
use nd_ui::prelude::{SwipeDirection, SwipeEnd};

/// How much of a pinch past the limits shows, as a power of its scale.
const STRETCH: f32 = 0.35;
/// How much of a swipe shows where there is nothing to turn to.
const RESIST: f32 = 0.25;

/// The size of a document's text or pages, 1 at 100%.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Zoom {
    min: f32,
    max: f32,
    value: f32,
    /// What a pinch under way asks for, limits aside.
    pinch: Option<f32>,
}

impl Zoom {
    pub fn new(min: f32, max: f32) -> Self {
        Self { min, max, value: 1., pinch: None }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    /// What the document is scaled by on top of its zoom: the rubber band of a pinch past a limit,
    /// 1 at any other time.
    pub fn stretch(&self) -> f32 {
        self.pinch.map_or(1., |asked| (asked / self.value).powf(STRETCH))
    }

    /// Each of these returns what the document's size was multiplied by.
    pub fn set(&mut self, to: f32) -> f32 {
        let to = to.clamp(self.min, self.max);
        to / std::mem::replace(&mut self.value, to)
    }

    pub fn pinch(&mut self, scale: f32) -> f32 {
        let asked = self.pinch.unwrap_or(self.value) * scale.clamp(0.1, 10.);
        self.pinch = Some(asked);
        self.set(asked)
    }

    pub fn release(&mut self) {
        self.pinch = None;
    }

    /// `steps` of a key or the wheel, in for positive ones.
    pub fn step(&mut self, steps: f32) -> f32 {
        self.set(self.value * ZOOM_STEP.powf(steps))
    }
}

/// Where a row that was `into` of its height `before` under the pointer at `at` has to start for
/// the same part to stay there once the rows are `by` times as large.
pub(super) fn anchored(at: f64, into: f64, height: f64, by: f64) -> f64 {
    at - into * height * by
}

/// How far the page is drawn from its place for a swipe of `travel`: with the fingers where there
/// is an item on that side, and a part of it where there is none.
pub(super) fn follow(travel: f32, previous: bool, next: bool) -> f32 {
    if (travel > 0. && previous) || (travel < 0. && next) { travel } else { travel * RESIST }
}

/// The items to move by once a swipe ends.
pub(super) fn turns(direction: SwipeDirection, end: Option<SwipeEnd>, previous: bool, next: bool) -> isize {
    match (end, direction) {
        (Some(SwipeEnd::Committed), SwipeDirection::Back) if previous => -1,
        (Some(SwipeEnd::Committed), SwipeDirection::Forward) if next => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinch_past_the_limit_stretches_and_settles() {
        let mut z = Zoom::new(0.5, 4.);
        assert_eq!(z.pinch(2.), 2.);
        assert_eq!((z.value(), z.stretch()), (2., 1.));
        assert_eq!(z.pinch(4.), 2., "only up to the limit");
        assert_eq!(z.value(), 4.);
        assert!(z.stretch() > 1. && z.stretch() < 2., "{}", z.stretch());
        // The fingers coming back give the stretch up before the zoom moves.
        assert_eq!(z.pinch(0.5), 1.);
        z.pinch(0.5);
        assert_eq!((z.value(), z.stretch()), (2., 1.));
        z.pinch(0.01);
        z.release();
        assert_eq!((z.value(), z.stretch()), (0.5, 1.));
    }

    #[test]
    fn steps_out_and_in_come_back_to_where_they_were() {
        let mut z = Zoom::new(0.5, 4.);
        let by = z.step(1.) * z.step(-1.);
        assert!((by - 1.).abs() < 1e-5 && (z.value() - 1.).abs() < 1e-5);
        z.step(50.);
        assert_eq!(z.value(), 4.);
        z.set(1.);
        assert_eq!(z.value(), 1.);
    }

    #[test]
    fn the_part_under_the_fingers_stays_there() {
        // A row 200 high from 50 has 0.25 of it at 100.
        let top = anchored(100., 0.25, 200., 2.);
        assert_eq!(top + 0.25 * 400., 100.);
    }

    #[test]
    fn a_swipe_turns_only_to_an_item_that_is_there() {
        use SwipeDirection::{Back, Forward};
        assert_eq!(follow(-80., false, true), -80.);
        assert_eq!(follow(80., false, true), 20.);
        assert_eq!(turns(Forward, Some(SwipeEnd::Committed), false, true), 1);
        assert_eq!(turns(Back, Some(SwipeEnd::Committed), false, true), 0);
        assert_eq!(turns(Back, Some(SwipeEnd::Committed), true, true), -1);
        assert_eq!(turns(Forward, Some(SwipeEnd::FellShort), true, true), 0);
        assert_eq!(turns(Forward, None, true, true), 0);
    }
}
