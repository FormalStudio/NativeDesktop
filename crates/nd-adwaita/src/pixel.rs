//! Whole device pixels. GPUI rounds the edges of every box on its own, so at a scale of 1.25 a
//! 20 px knob 3 px inside a 26 px track gets 4 device pixels above it and 3 below, and a 6 px dot
//! in a 20 px ring sits half a pixel off its centre at 1.5. Lengths that went through a [`Grid`]
//! are whole device pixels to begin with, so what is even in the design is even on the screen.

use nd_gpui::gpui::{Pixels, Window, px};

/// The device pixels of a window at one scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid(f32);

impl Default for Grid {
    fn default() -> Self {
        Grid(1.)
    }
}

impl Grid {
    pub fn new(scale: f32) -> Self {
        Grid(if scale > 0. { scale } else { 1. })
    }

    pub fn of(window: &Window) -> Self {
        Self::new(window.scale_factor())
    }

    pub fn scale(self) -> f32 {
        self.0
    }

    fn device(self, length: Pixels) -> f32 {
        // Halves go down, as GPUI's own strokes do: 1 px at 1.5 stays one line.
        (length.as_f32() * self.0 - 0.5 - 1e-3).ceil()
    }

    fn length(self, device: f32) -> Pixels {
        px(device / self.0)
    }

    /// `length` in whole device pixels. What is not zero keeps at least one.
    pub fn snap(self, length: Pixels) -> Pixels {
        match length.as_f32() {
            0. => length,
            l if l < 0. => -self.snap(-length),
            _ => self.length(self.device(length).max(1.)),
        }
    }

    /// `length` for something centred in `outer`: both odd or both even in device pixels, so the
    /// space round it is the same on both sides.
    pub fn centred(self, length: Pixels, outer: Pixels) -> Pixels {
        let (exact, outer) = (length.as_f32() * self.0, self.device(outer));
        let near = self.device(length).max(1.);
        if (near - outer) % 2. == 0. {
            return self.length(near);
        }
        self.length(if exact > near || near <= 1. { near + 1. } else { near - 1. })
    }

    /// The device pixel nearest to `length`, for a position on its way.
    pub fn round(self, length: Pixels) -> Pixels {
        self.length((length.as_f32() * self.0).round())
    }

    /// A 1 px line, in whole device pixels.
    pub fn hair(self) -> Pixels {
        self.snap(px(1.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALES: [f32; 6] = [1., 1.25, 1.5, 1.75, 2., 3.];

    #[test]
    fn a_centred_part_has_the_same_room_on_both_sides() {
        for scale in SCALES {
            let grid = Grid::new(scale);
            for (inner, outer) in [(6., 20.), (4., 20.), (14., 20.), (20., 26.), (16., 34.), (1., 18.)] {
                let (inner, outer) = (grid.centred(px(inner), px(outer)), grid.snap(px(outer)));
                let room = (outer - inner).as_f32() * scale / 2.;
                assert!((room - room.round()).abs() < 1e-3, "{scale}: {inner:?} in {outer:?} leaves {room}");
            }
        }
    }

    #[test]
    fn a_snapped_length_is_whole_and_never_gone() {
        for scale in SCALES {
            for length in [0.2, 1., 2., 3., 7., 34.] {
                let device = Grid::new(scale).snap(px(length)).as_f32() * scale;
                assert!(device >= 0.999 && (device - device.round()).abs() < 1e-3, "{length} at {scale}");
            }
        }
        assert_eq!(Grid::new(1.5).snap(px(0.)), px(0.));
        assert_eq!(Grid::new(1.5).snap(px(1.)).as_f32() * 1.5, 1., "a hairline stays one");
        assert_eq!(Grid::new(2.).snap(px(-3.)), px(-3.));
    }
}
