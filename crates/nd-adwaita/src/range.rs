//! Sliders, progress bars and spinners.

use std::f32::consts::PI;

use nd_gpui::gpui::{
    self, AnyElement, Bounds, Div, Hsla, InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels, Styled,
    canvas, div, point, px, relative,
};
use nd_theme::color::with_alpha;

use crate::icon::arc;
use crate::look::Look;
use crate::pointer::Pointer;
use crate::ring::{focus, outline};
use crate::shadow;

/// What a slider shows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Range {
    pub vertical: bool,
    /// 0 to 1.
    pub at: f32,
    /// Marks along it, evenly spaced from end to end.
    pub ticks: usize,
    /// The filled part answers the pointer with the thumb.
    pub fill_answers: bool,
}

/// How thick a slider is across its axis.
pub fn slider_cross(look: &Look, ticks: usize) -> Pixels {
    look.slider_knob + if ticks > 0 { look.tick_length + px(3.) } else { px(0.) }
}

/// A slider's trough, filled part, ticks and `thumb`, over a parent as thick as [`slider_cross`].
/// The trough spans the travel of the thumb's centre.
pub fn slider(look: &Look, range: Range, pointer: &Pointer, thumb: impl IntoElement) -> Div {
    let Range { vertical, at, ticks, fill_answers } = range;
    let (knob, thickness, half) = (look.slider_knob, look.track_thickness, look.slider_knob / 2.);
    let rail = div().absolute();
    let rail = if vertical {
        rail.top(half).bottom(half).left_0().w(knob)
    } else {
        rail.left(half).right(half).top_0().h(knob)
    };
    let bar = |color: Hsla| {
        let bar = div().absolute().rounded_full().bg(color);
        let inset = (knob - thickness) / 2.;
        if vertical { bar.w(thickness).left(inset) } else { bar.h(thickness).top(inset) }
    };
    let trough = bar(look.track).id("trough");
    let trough = if vertical { trough.top_0().bottom_0() } else { trough.left_0().right_0() };
    let (hover, active) = (look.track_hover, look.track_active);
    let trough = if look.states { pointer.style(trough, move |s| s.bg(hover), move |s| s.bg(active)) } else { trough };
    let fill = bar(look.accent).id("fill");
    let fill = if vertical { fill.bottom_0().h(relative(at)) } else { fill.left_0().w(relative(at)) };
    let (hover, active) = (look.accent_hover, look.accent_active);
    let fill = if fill_answers { pointer.style(fill, move |s| s.bg(hover), move |s| s.bg(active)) } else { fill };
    let hair = look.grid.hair();
    let marks = (0..ticks).map(|i| {
        let at = if ticks == 1 { 0.5 } else { i as f32 / (ticks - 1) as f32 };
        let tick = div().absolute().bg(look.secondary_text);
        if vertical {
            tick.w(look.tick_length).h(hair).left(knob + px(3.)).bottom(relative(at))
        } else {
            tick.h(look.tick_length).w(hair).top(knob + px(3.)).left(relative(at))
        }
    });
    let place = div().absolute().size(knob);
    let place = if vertical {
        place.left_0().bottom(relative(at)).mb(-half)
    } else {
        place.top_0().left(relative(at)).ml(-half)
    };
    rail.child(trough).child(fill).children(marks).child(place.child(thumb))
}

/// A slider's knob: a disc with a shaded edge and a shadow, its focus ring round it.
pub fn thumb(look: &Look, pointer: &Pointer, focused: bool) -> Div {
    let (knob, hair) = (look.slider_knob, look.grid.hair());
    let lit = look.knob_hover;
    let face = div().id("thumb").absolute().size(knob).rounded_full().bg(look.knob);
    let face = match look.knob_shadow {
        Some(color) => face.shadow(shadow::knob(color)).child(outline(
            look.grid,
            with_alpha(color, color.a * 0.1),
            knob / 2.,
            px(0.),
            hair,
        )),
        None => match look.knob_edge {
            Some(edge) => face.border(hair).border_color(edge),
            None => face,
        },
    };
    let face = if look.states { pointer.style(face, move |s| s.bg(lit), |s| s) } else { face };
    div()
        .relative()
        .size(knob)
        .child(face)
        .children(focused.then(|| focus(look.grid, look.focus_ring, knob / 2., px(0.), look.ring_settles)))
}

/// A progress bar `value` full, or with a segment `phase` (0 to 1) of the way through its pass when
/// there is no value.
pub fn progress_bar(look: &Look, value: Option<f32>, phase: f32) -> Div {
    let (from, to) = match value {
        Some(v) => (0., v.clamp(0., 1.)),
        None => {
            let from = phase * (1. + look.indeterminate_segment) - look.indeterminate_segment;
            (from, from + look.indeterminate_segment)
        }
    };
    div()
        .relative()
        .h(look.progress_thickness)
        .min_w(look.slider_min_length)
        .rounded_full()
        .bg(look.track)
        .child(filled(from, to, look.accent).absolute().size_full())
}

/// The part of a capsule from `from` to `to` of its length, both ends round. Where an end falls in
/// the capsule's own round end, what is drawn is what the two have in common, so a bar at 1% does
/// not stand out of its trough.
fn filled(from: f32, to: f32, color: Hsla) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (width, height) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
            let (from, to) = (from * width, to * width);
            let (left, right) = (from.max(0.), to.min(width));
            if right - left < 0.01 || height <= 0. {
                return;
            }
            let r = height / 2.;
            if from >= 0. && to <= width && to - from >= height {
                let part = Bounds::from_corners(
                    point(bounds.left() + px(from), bounds.top()),
                    point(bounds.left() + px(to), bounds.bottom()),
                );
                window.paint_quad(gpui::fill(part, color).corner_radii(px(r)));
                return;
            }
            // Half the height at `x` of a round end whose circle's centre is `out` before it.
            let cap = |out: f32| (r * r - out.max(0.).powi(2)).max(0.).sqrt();
            let y =
                |x: f32| [r - x, x - (width - r), from + r - x, x - (to - r)].map(cap).into_iter().fold(r, f32::min);
            let steps = ((right - left) * 4.).ceil().clamp(8., 4096.) as usize;
            let at = |i: usize| left + (right - left) * i as f32 / steps as f32;
            let place = |x: f32, y: f32| point(bounds.left() + px(x), bounds.top() + px(r + y));
            let mut path = PathBuilder::fill();
            path.move_to(place(at(0), -y(at(0))));
            for i in 1..=steps {
                path.line_to(place(at(i), -y(at(i))));
            }
            for i in (0..=steps).rev() {
                path.line_to(place(at(i), y(at(i))));
            }
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
}

/// The spinner, `turn` (0 to 1) of the way round: three quarters of a circle.
pub fn spinner(look: &Look, turn: f32, color: Hsla) -> AnyElement {
    arc(look.spinner_size, turn * 2. * PI, 1.5 * PI, color, look.spinner_stroke).into_any_element()
}

/// Circular progress: `value` of the circle from the top, or a quarter of it `turn` of the way
/// round when there is no value. `track` is the whole circle under it.
pub fn circular(look: &Look, value: Option<f32>, turn: f32, track: bool) -> Div {
    let (size, stroke) = (look.spinner_size, look.grid.snap(look.spinner_stroke));
    let (start, sweep) = match value {
        Some(v) => (-PI / 2., v.clamp(0., 1.) * 2. * PI),
        None => (turn * 2. * PI, 0.5 * PI),
    };
    div()
        .relative()
        .size(size)
        // A border, not an arc of straight pieces: it is there whole, at rest.
        .children(track.then(|| div().absolute().size_full().rounded_full().border(stroke).border_color(look.track)))
        .child(div().absolute().child(arc(size, start, sweep, look.accent, stroke)))
}
