//! Text on the pixel grid.

use nd_gpui::gpui::{Font, Pixels, Window, px};

use crate::pixel::Grid;

/// How far down to move a line of text so that its capitals, not its line box, sit in the middle of
/// the box it is centred in. Zero for a font drawn for that, as Adwaita Sans is; whole device
/// pixels, so glyphs stay as sharp as they were.
pub fn caps_shift(window: &Window, font: &Font, size: Pixels, line_height: Pixels) -> Pixels {
    let text = window.text_system();
    let id = text.resolve_font(font);
    let (up, down, caps) = (text.ascent(id, size), text.descent(id, size).abs(), text.cap_height(id, size));
    let baseline = (line_height - up - down) / 2. + up;
    centre_shift(Grid::of(window), baseline, caps, line_height)
}

fn centre_shift(grid: Grid, baseline: Pixels, caps: Pixels, line_height: Pixels) -> Pixels {
    if caps <= px(0.) {
        return px(0.);
    }
    let above = baseline - caps;
    let below = line_height - baseline;
    // Towards zero: only a whole pixel off is worth a move.
    let device = (below - above).as_f32() / 2. * grid.scale();
    px(device.round() / grid.scale())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitals_end_up_as_far_from_the_top_as_from_the_bottom() {
        for scale in [1., 1.25, 1.5, 2.] {
            let grid = Grid::new(scale);
            for (baseline, caps, line) in [(14., 10., 18.), (16., 10., 18.), (12., 10., 18.), (15.3, 10.6, 20.)] {
                let shift = centre_shift(grid, px(baseline), px(caps), px(line)).as_f32();
                let (above, below) = (baseline - caps + shift, line - baseline - shift);
                assert!((above - below).abs() * scale <= 1.001, "{scale}: {above} above, {below} below");
                assert!((shift * scale).fract().abs() < 1e-3);
            }
        }
        assert_eq!(centre_shift(Grid::new(1.), px(14.), px(10.), px(18.)), px(0.), "already there");
    }
}
