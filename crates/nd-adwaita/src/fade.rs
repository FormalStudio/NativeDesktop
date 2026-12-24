//! A control's fill easing between its rest, hover and pressed colours: libadwaita takes 200 ms on
//! its ease-out-quad. The caller keeps one [`Fades`] and samples it on every frame.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use nd_gpui::gpui::Hsla;
use nd_theme::color::mix;

use crate::ease::bezier;
use crate::pointer::State;

/// Where the pointer is on a control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub hovered: bool,
    pub pressed: bool,
}

impl Held {
    pub fn state(self) -> State {
        match self {
            Held { pressed: true, .. } => State::Pressed,
            Held { hovered: true, .. } => State::Hovered,
            _ => State::Rest,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Fade {
    from: Hsla,
    to: Hsla,
    start: f64,
    held: Held,
    epoch: u64,
}

/// Every faded control's state, by key.
pub struct Fades<K>(Rc<Shared<K>>);

struct Shared<K> {
    fades: RefCell<HashMap<K, Fade>>,
    /// Counts the changes of theme.
    epoch: Cell<u64>,
}

impl<K> Clone for Fades<K> {
    fn clone(&self) -> Self {
        Fades(self.0.clone())
    }
}

impl<K> Default for Fades<K> {
    fn default() -> Self {
        Fades(Rc::new(Shared { fades: RefCell::default(), epoch: Cell::new(0) }))
    }
}

impl<K: Eq + Hash + Copy> Fades<K> {
    pub fn pointer(&self, key: K) -> Held {
        self.0.fades.borrow().get(&key).map(|f| f.held).unwrap_or_default()
    }

    pub fn set_pointer(&self, key: K, f: impl FnOnce(&mut Held)) {
        if let Some(fade) = self.0.fades.borrow_mut().get_mut(&key) {
            f(&mut fade.held);
        }
    }

    pub fn forget(&self, key: K) {
        self.0.fades.borrow_mut().remove(&key);
    }

    /// The colour `key` shows at `now` while heading for `target` over `duration` seconds on
    /// `curve`, and whether it is still on its way.
    pub fn sample(&self, key: K, target: Hsla, now: f64, duration: f64, curve: [f32; 4]) -> (Hsla, bool) {
        let mut fades = self.0.fades.borrow_mut();
        let epoch = self.0.epoch.get();
        let fade =
            fades.entry(key).or_insert(Fade { from: target, to: target, start: now, held: Held::default(), epoch });
        if fade.epoch != epoch {
            (fade.from, fade.to, fade.epoch) = (target, target, epoch);
        }
        if fade.to != target {
            // Retargeted mid-fade: start from what is on screen, so nothing jumps.
            let shown = at(fade, now, duration, curve);
            *fade = Fade { from: shown, to: target, start: now, ..*fade };
        }
        let t = progress(fade.start, now, duration);
        (at(fade, now, duration, curve), t < 1. && fade.from != fade.to)
    }

    /// The theme's colours changed. Every control is at its new colour the next time it is sampled:
    /// what changed is the theme and not where the pointer is. Call it for each step of a theme
    /// that fades, the last one too.
    pub fn recolour(&self) {
        self.0.epoch.set(self.0.epoch.get() + 1);
    }
}

fn progress(start: f64, now: f64, duration: f64) -> f64 {
    if duration <= 0. { 1. } else { ((now - start) / duration).clamp(0., 1.) }
}

fn at(fade: &Fade, now: f64, duration: f64, curve: [f32; 4]) -> Hsla {
    let t = progress(fade.start, now, duration) as f32;
    if t >= 1. { fade.to } else { mix(fade.from, fade.to, bezier(curve, t)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ease::LINEAR;
    use nd_gpui::gpui::{black, white};

    #[test]
    fn a_state_change_fades_over_the_duration_and_a_retarget_starts_from_what_shows() {
        let fades = Fades::default();
        let id = 1;
        assert_eq!(fades.sample(id, white(), 0., 0.083, LINEAR), (white(), false), "first sight is at rest");
        let (start, moving) = fades.sample(id, black(), 1., 0.083, LINEAR);
        assert_eq!(start, white(), "the fade starts where the colour was");
        assert!(moving);
        let (mid, _) = fades.sample(id, black(), 1.0415, 0.083, LINEAR);
        assert!(mid.l > 0.2 && mid.l < 0.8, "halfway: {mid:?}");
        let (back, _) = fades.sample(id, white(), 1.0415, 0.083, LINEAR);
        assert_eq!(back, mid, "heading back starts from the halfway colour");
        assert_eq!(fades.sample(id, white(), 2., 0.083, LINEAR), (white(), false));
        assert_eq!(fades.sample(id, black(), 3., 0., LINEAR), (black(), false), "no duration: at once");
        fades.recolour();
        assert_eq!(fades.sample(id, white(), 3.01, 0.083, LINEAR), (white(), false), "a new theme is not a state");
        assert!(fades.sample(id, black(), 3.02, 0.083, LINEAR).1, "and the pointer still is one after it");
    }
}
