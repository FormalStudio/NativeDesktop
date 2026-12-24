//! What a fill becomes under the pointer and pressed, without taking anything from what is on it.
//!
//! libadwaita lays 10% of the ink over a hovered accent and 20% black over a pressed one. With white
//! on its blue the first costs the label its contrast, and with the accent of a dark wallpaper the
//! second sinks the control into the window. So each step goes only as far as `keeps` allows, and
//! the other way where that is nowhere.

use nd_gpui::gpui::{Hsla, black, white};
use nd_theme::color::{contrast, mix, over, with_alpha};

/// Whether `ink` stands `ratio` off `fill`.
pub fn reads(ink: Hsla, fill: Hsla, ratio: f32) -> bool {
    contrast(over(ink, fill), fill) >= ratio
}

pub fn hovered(fill: Hsla, ink: Hsla, keeps: impl Fn(Hsla) -> bool) -> Hsla {
    step(fill, [ink, black(), white()], 0.1, keeps)
}

pub fn pressed(fill: Hsla, keeps: impl Fn(Hsla) -> bool) -> Hsla {
    step(fill, [black(), white(), black()], 0.2, keeps)
}

fn step(fill: Hsla, towards: [Hsla; 3], share: f32, keeps: impl Fn(Hsla) -> bool) -> Hsla {
    towards
        .into_iter()
        // Under half a step nobody sees it.
        .flat_map(|to| [1., 0.75, 0.5].map(|part| mix(fill, with_alpha(to, fill.a), share * part)))
        .find(|fill| keeps(*fill))
        .unwrap_or(fill)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_gpui::gpui::rgb;

    #[test]
    fn a_label_reads_in_every_state() {
        for (fill, ink) in [(0x3074cf, 0xffffff), (0xfff04a, 0x000000), (0x0a0b3a, 0xffffff), (0x767676, 0xffffff)] {
            let (fill, ink): (Hsla, Hsla) = (rgb(fill).into(), rgb(ink).into());
            let keeps = |fill: Hsla| reads(ink, fill, 4.5);
            for next in [hovered(fill, ink, keeps), pressed(fill, keeps)] {
                assert!(keeps(next) && next != fill, "{fill:?} becomes {next:?}");
            }
        }
    }
}
