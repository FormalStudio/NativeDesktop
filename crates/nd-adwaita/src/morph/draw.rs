//! The pieces each morph is made of, on a 16 unit grid. A piece that both icons have goes to its new
//! place as itself, strokes stay 2 units thick (1.5 where the icon has them so), and at its ends a
//! drawing has the shape of the icon theme's own.

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::fmt::Write;

/// One icon in two or more states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Motif {
    /// `[pause]`
    Play,
    /// `[close]`
    Menu,
    /// `[close]`
    Plus,
    /// `[quarter turns clockwise from pointing right, arm length, centre x, centre y]`
    Chevron,
    /// `[waves, muted]`
    Volume,
    /// `[bars, off]`
    Wifi,
    /// `[off]`
    Microphone,
    /// `[off]`
    Bell,
    /// `[concealed]`
    Eye,
    /// `[filled]`
    Star,
    /// `[night]`
    Daylight,
    /// `[done]`
    Copy,
    /// `[ring, share of it, done]`
    Download,
    /// `[open]`
    Lock,
    /// `[restore]`
    Fullscreen,
    /// `[hidden]`
    Sidebar,
    /// `[hidden]`
    SidebarRight,
}

/// Where a motif is between its states, an axis each.
pub type Pose = [f32; 4];

type P = (f32, f32);

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn between(a: P, b: P, t: f32) -> P {
    (mix(a.0, b.0, t), mix(a.1, b.1, t))
}

/// `t` of the way from `from` to `to` as 0 to 1, eased at both ends.
fn during(t: f32, from: f32, to: f32) -> f32 {
    let x = ((t - from) / (to - from)).clamp(0., 1.);
    x * x * (3. - 2. * x)
}

fn turned((x, y): P, angle: f32) -> P {
    let (sin, cos) = angle.sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}

/// The pieces as SVG.
#[derive(Default)]
struct Ink(String);

impl Ink {
    fn fill(&mut self, d: &str) {
        let _ = write!(self.0, r#"<path d="{d}"/>"#);
    }

    fn shape(&mut self, points: &[P]) {
        self.fill(&format!("{}Z", line(points)));
    }

    fn stroke(&mut self, d: &str, width: f32, opacity: f32) {
        let _ = write!(
            self.0,
            r#"<path d="{d}" fill="none" stroke="black" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round" stroke-opacity="{opacity}"/>"#
        );
    }

    /// A stroke that ends square, with sharp corners.
    fn cut(&mut self, d: &str, width: f32, opacity: f32) {
        let _ = write!(
            self.0,
            r#"<path d="{d}" fill="none" stroke="black" stroke-width="{width}" stroke-opacity="{opacity}"/>"#
        );
    }

    fn disc(&mut self, (x, y): P, radius: f32, opacity: f32) {
        let _ = write!(self.0, r#"<circle cx="{x}" cy="{y}" r="{radius}" fill-opacity="{opacity}"/>"#);
    }

    /// What `inside` draws, with `hole` taken out of it.
    fn without(&mut self, name: &str, hole: &[P], inside: impl FnOnce(&mut Self)) {
        let _ = write!(
            self.0,
            r#"<mask id="{name}" maskUnits="userSpaceOnUse" x="0" y="0" width="16" height="16"><path fill="white" d="M0 0H16V16H0Z"/><path fill="black" d="{}Z"/></mask><g mask="url(#{name})">"#,
            line(hole)
        );
        inside(self);
        self.0.push_str("</g>");
    }
}

fn line(points: &[P]) -> String {
    let mut d = String::new();
    for (i, (x, y)) in points.iter().enumerate() {
        let _ = write!(d, "{}{x:.3} {y:.3}", if i == 0 { 'M' } else { 'L' });
    }
    d
}

/// The part of `points` from `from` to `to` of its length.
fn part(points: &[P], from: f32, to: f32) -> Vec<P> {
    let lengths: Vec<f32> = points.windows(2).map(|p| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1)).collect();
    let whole: f32 = lengths.iter().sum();
    let (from, to) = (from.clamp(0., 1.) * whole, to.clamp(0., 1.) * whole);
    let mut out = Vec::new();
    let mut at = 0.;
    for (ends, length) in points.windows(2).zip(lengths) {
        let (a, b) = ((from - at) / length, (to - at) / length);
        if b > 0. && a < 1. {
            if out.is_empty() {
                out.push(between(ends[0], ends[1], a.max(0.)));
            }
            out.push(between(ends[0], ends[1], b.min(1.)));
        }
        at += length;
    }
    out
}

/// Points along a circle, angles clockwise from three o'clock.
fn arc((x, y): P, radius: f32, from: f32, to: f32) -> Vec<P> {
    let steps = ((to - from).abs() * radius * 3.).ceil().max(2.) as usize;
    (0..=steps)
        .map(|i| {
            let (sin, cos) = mix(from, to, i as f32 / steps as f32).sin_cos();
            (x + radius * cos, y + radius * sin)
        })
        .collect()
}

/// A bar round `centre`, 2 thick and `long` to each end. `tip` turns its square ends into the corner
/// of a square, as the close icon's have it.
fn bar(centre: P, angle: f32, long: f32, tip: f32) -> Vec<P> {
    let (shoulder, neck) = (tip * 0.707, tip * 1.45);
    let end = [
        (-long + neck, -1.),
        (-long + shoulder, -mix(1., 0.72, tip)),
        (-long, 0.),
        (-long + shoulder, mix(1., 0.72, tip)),
        (-long + neck, 1.),
    ];
    let other = end.map(|(x, y)| (-x, -y));
    end.into_iter()
        .chain(other)
        .map(|p| {
            let (x, y) = turned(p, angle);
            (centre.0 + x, centre.1 + y)
        })
        .collect()
}

/// A line struck through an icon from its top left corner, `t` of the way drawn, with a gap under it.
fn strike(ink: &mut Ink, t: f32, drawing: impl FnOnce(&mut Ink)) {
    if t == 0. {
        return drawing(ink);
    }
    let e = 14. * t;
    let gap = 3.06;
    // The hole goes up to the middle of the line, so no edge of it shows beside the line's own.
    let hole = [(1., 1.), (1. + e, 1. + e), (1. + e - gap / 2., 1. + e + gap / 2.), (1. - gap, 1.)];
    ink.without("under", &hole, drawing);
    ink.shape(&[(1.53, 0.47), (1.53 + e, 0.47 + e), (0.47 + e, 1.53 + e), (0.47, 1.53)]);
}

fn play(ink: &mut Ink, t: f32) {
    // Each half of the triangle becomes a bar. Corner by corner: where it starts, its two controls,
    // where it ends; first in the triangle, then in the bar.
    type Corner = [P; 4];
    let sharp = |p: P| [p; 4];
    let halves: [[(Corner, Corner); 5]; 2] = [
        [
            ([(2., 2.5), (2., 1.), (3.27, 1.), (3.27, 1.)], [(2., 2.), (2., 1.45), (2.45, 1.), (3., 1.)]),
            ([(3.4, 1.), (3.64, 1.), (3.89, 1.055), (4.1, 1.176)], sharp((4., 1.))),
            (sharp((8., 3.405)), [(6., 1.), (6.55, 1.), (7., 1.45), (7., 2.)]),
            (sharp((8., 12.595)), [(7., 14.), (7., 14.55), (6.55, 15.), (6., 15.)]),
            ([(4.1, 14.82), (3.6, 15.1), (2., 15.4), (2., 13.5)], [(3., 15.), (2.45, 15.), (2., 14.55), (2., 14.)]),
        ],
        [
            (sharp((8., 3.405)), [(9., 2.), (9., 1.45), (9.45, 1.), (10., 1.)]),
            (
                [(13.9, 6.777), (14.33, 7.016), (14.55, 7.508), (14.55, 8.)],
                [(13., 1.), (13.55, 1.), (14., 1.45), (14., 2.)],
            ),
            (sharp((14.55, 8.)), sharp((14., 8.))),
            (
                [(14.55, 8.), (14.55, 8.492), (14.33, 8.98), (13.9, 9.223)],
                [(14., 14.), (14., 14.55), (13.55, 15.), (13., 15.)],
            ),
            (sharp((8., 12.595)), [(10., 15.), (9.45, 15.), (9., 14.55), (9., 14.)]),
        ],
    ];
    for half in halves {
        let mut d = String::new();
        for (i, (a, b)) in half.into_iter().enumerate() {
            let [from, c1, c2, to] = std::array::from_fn(|k| between(a[k], b[k], t));
            let _ = write!(
                d,
                "{}{:.3} {:.3}C{:.3} {:.3} {:.3} {:.3} {:.3} {:.3}",
                if i == 0 { 'M' } else { 'L' },
                from.0,
                from.1,
                c1.0,
                c1.1,
                c2.0,
                c2.1,
                to.0,
                to.1
            );
        }
        ink.fill(&(d + "Z"));
    }
}

/// The close icon's reach from its centre to a corner.
const CLOSE: f32 = 5.657;

fn menu(ink: &mut Ink, t: f32) {
    // The outer bars meet as they turn. The one between them is gone before they close on it.
    let (long, angle) = (mix(7., CLOSE, t), t * PI / 4.);
    ink.shape(&bar((8., mix(3., 8., t)), angle, long, t));
    ink.shape(&bar((8., mix(13., 8., t)), -angle, long, t));
    let left = 7. * (1. - during(t, 0., 0.4));
    if left > 0. {
        let thick = left.min(1.);
        ink.shape(&[
            (8. - left, 8. - thick),
            (8. + left, 8. - thick),
            (8. + left, 8. + thick),
            (8. - left, 8. + thick),
        ]);
    }
}

fn plus(ink: &mut Ink, t: f32) {
    let long = mix(7., CLOSE, t);
    for angle in [0., FRAC_PI_2] {
        ink.shape(&bar((8., 8.), angle + t * PI / 4., long, t));
    }
}

fn chevron(ink: &mut Ink, [turns, arm, x, y]: Pose) {
    let points = [(-arm / 2., -arm), (arm / 2., 0.), (-arm / 2., arm)].map(|p| {
        let p = turned(p, turns * FRAC_PI_2);
        (x + p.0, y + p.1)
    });
    ink.stroke(&line(&points), 2., 1.);
}

fn volume(ink: &mut Ink, [level, muted, ..]: Pose, speaker: &str) {
    ink.fill(speaker);
    // A wave comes out of the mouth, the second one off the first.
    let mut wave = |start: f32, radius: f32, spread: f32, out: f32, opacity: f32| {
        if out > 0. {
            let points = arc((6., 8.), mix(start, radius, out), -spread * out, spread * out);
            ink.stroke(&line(&points), 2. * (out * 5.).min(1.), opacity);
        }
    };
    // Muted, they go back in one after the other, and the last of them opens into the cross.
    wave(5., 9., 0.594, during(level, 1., 2.) * (1. - during(muted, 0., 0.3)), mix(0.35, 1., during(level, 2., 3.)));
    wave(3., 5., 0.6435, during(level, 0., 1.) * (1. - during(muted, 0.25, 0.55)), 1.);
    let cross = during(muted, 0.5, 1.);
    if cross > 0. {
        let (x, reach) = (mix(9.2, 12., cross), 2. * cross);
        for side in [-1., 1.] {
            let arm = [(x - reach, 8. - side * reach), (x + reach, 8. + side * reach)];
            ink.stroke(&line(&arm), 2. * (cross * 5.).min(1.), 1.);
        }
    }
}

fn wifi(ink: &mut Ink, [level, off, ..]: Pose) {
    let bow = |ends: [P; 3]| -> Vec<P> {
        let curve = (0..=24).map(|i| {
            let (t, u) = (i as f32 / 24., 1. - i as f32 / 24.);
            let at = |c: [f32; 4]| u * u * u * c[0] + 3. * u * u * t * c[1] + 3. * u * t * t * c[2] + t * t * t * c[3];
            let (a, b) = (ends[1], ends[2]);
            (at([a.0, b.0, 16. - b.0, 16. - a.0]), at([a.1, b.1, b.1, a.1]))
        });
        std::iter::once(ends[0]).chain(curve).chain(std::iter::once((16. - ends[0].0, ends[0].1))).collect()
    };
    let bows = [bow([(4., 9.04), (4.5, 8.49), (6.3, 6.5)]), bow([(1., 6.), (1.49, 5.52), (4.9, 2.15)])];
    strike(ink, off, |ink| {
        let lit = during(level, 0., 1.);
        if lit < 1. {
            ink.disc((8., 12.), 2., 0.35);
        }
        if lit > 0. {
            ink.disc((8., 12.), 2. * lit, 1.);
        }
        for (i, points) in bows.iter().enumerate() {
            let lit = during(level, i as f32 + 1., i as f32 + 2.);
            if lit < 1. {
                ink.stroke(&line(points), 2., 0.35);
            }
            if lit > 0. {
                ink.stroke(&line(&part(points, 0.5 - lit / 2., 0.5 + lit / 2.)), 2., 1.);
            }
        }
    });
}

fn microphone(ink: &mut Ink, off: f32) {
    strike(ink, off, |ink| {
        ink.fill(&format!("M5 {0}A3 3 0 0 1 11 {0}V8A3 3 0 0 1 5 8Z", 3. + off));
        ink.cut(&format!("M2.75 {0}V8A5.25 5.2 0 0 0 13.25 8V{0}", 6. + off), 1.5, 1.);
        ink.fill("M7 13H9V16H7Z");
    });
}

fn bell(ink: &mut Ink, off: f32) {
    let t = off;
    strike(ink, off, |ink| {
        let (top, foot) = (mix(5., 6.5, t), mix(10., 12., t));
        let (waist, wide, hem) = (mix(7.6, 9., t), mix(3.35, 4., t), mix(3., 4., t));
        ink.stroke(
            &format!(
                "M{hem} {foot}L{wide} {}C{} {waist} 4 {} 4 {top}A4 4 0 0 1 12 {top}C12 {} {} {waist} {} {}L{} {foot}Z",
                foot - 1.08,
                mix(3.78, 4., t),
                top + 1.33,
                top + 1.33,
                mix(12.22, 12., t),
                16. - wide,
                foot - 1.08,
                16. - hem,
            ),
            2.,
            1.,
        );
        ink.stroke(&line(&[(mix(3., 2.5, t), foot), (mix(13., 13.5, t), foot)]), 2., 1.);
        if t > 0. {
            ink.disc((8., mix(2.5, 1.5, t)), 1.5, 1.);
        }
        // The clapper: a line that hangs under the bell, then the half disc under its hem.
        if t < 0.5 {
            let k = t * 2.;
            let half = mix(2., 1.2, k);
            let y = mix(13., 14.2, k);
            ink.stroke(&format!("M{} {y}Q8 15 {} {y}", 8. - half, 8. + half), 2., 1.);
        } else {
            let r = mix(1.8, 2., t * 2. - 1.);
            ink.fill(&format!("M{} 14A{r} {r} 0 0 0 {} 14Z", 8. - r, 8. + r));
        }
    });
}

fn eye(ink: &mut Ink, off: f32, open: &str) {
    strike(ink, off, |ink| ink.fill(open));
}

fn star(ink: &mut Ink, t: f32, full: &str, empty: &str) {
    let _ = write!(ink.0, r#"<path d="{empty}" fill-opacity="0.349"/>"#);
    if t > 0. {
        let _ = write!(ink.0, r#"<path d="{full}" transform="translate(8 8.3) scale({t:.4}) translate(-8 -8.3)"/>"#);
    }
}

fn daylight(ink: &mut Ink, t: f32) {
    let radius = mix(3., 6.08, during(t, 0., 0.7));
    let centre = (8., 8.);
    // The shadow comes in from the top right.
    let far = mix(12.5, 4.91, during(t, 0.25, 1.));
    let shade = 4.88;
    let from = -PI / 4.;
    let mut d = String::new();
    if far < radius + shade {
        // Where the two circles cross, as angles round each centre.
        let a = ((far * far + radius * radius - shade * shade) / (2. * far * radius)).clamp(-1., 1.).acos();
        let b = ((far * far + shade * shade - radius * radius) / (2. * far * shade)).clamp(-1., 1.).acos();
        let mut points = arc(centre, radius, from + a, from + TAU - a);
        let other = (8. + far * from.cos(), 8. + far * from.sin());
        points.extend(arc(other, shade, from + PI + b, from + PI - b));
        d.push_str(&line(&points));
    } else {
        d.push_str(&line(&arc(centre, radius, 0., TAU)));
    }
    ink.stroke(&(d + "Z"), 2., 1.);
    let short = during(t, 0., 0.45);
    if short < 1. {
        for i in 0..8 {
            let (sin, cos) = (i as f32 * PI / 4.).sin_cos();
            let at = |r: f32| (8. + r * cos, 8. + r * sin);
            ink.stroke(&line(&[at(mix(6., radius, short)), at(mix(7., radius, short))]), 2., 1.);
        }
    }
}

fn copy(ink: &mut Ink, t: f32) {
    // The sheet behind slides under the one in front. Their outline opens at its top right and draws
    // back to the corner at the bottom left, and that corner turns into the tick.
    let slide = during(t, 0., 0.45);
    let open = during(t, 0.2, 0.55);
    let turn = during(t, 0.5, 1.);
    let sheet = |at: f32, points: &mut Vec<P>, corners: &[f32]| {
        for quarter in corners {
            let (sin, cos) = (quarter * FRAC_PI_2 + PI / 4.).sin_cos();
            let centre = (at + 4.5 + 2.5 * cos.signum(), at + 4.5 + 2.5 * sin.signum());
            points.extend(arc(centre, 2., quarter * FRAC_PI_2, (quarter + 1.) * FRAC_PI_2));
        }
    };
    if slide < 1. {
        let mut points = Vec::new();
        sheet(mix(1., 3.5, slide), &mut points, &[1., 2., 3.]);
        ink.stroke(&line(&points), 2., 1.);
    }
    let at = mix(6., 3.5, slide);
    if open == 0. {
        let mut points = Vec::new();
        sheet(at, &mut points, &[1., 2., 3., 0.]);
        ink.stroke(&(line(&points) + "Z"), 2., 1.);
        return;
    }
    let (short, long) = (mix(18., 4.243, open), mix(18., mix(8., 10.63, turn), open));
    let corner = between((at, at + 9.), TICK[1], turn);
    if turn == 0. && (short > 9. || long > 9.) {
        let corner = (at, at + 9.);
        let mut points = vec![(corner.0 + long.min(9.), corner.1)];
        if long > 9. {
            points = vec![(at + 9., at + 9. - (long - 9.)), (at + 9., at + 9.)];
        }
        points.extend([corner, (at, at + 9. - short.min(9.))]);
        if short > 9. {
            points.push((at + short - 9., at));
        }
        ink.stroke(&rounded(&points, 2.), 2., 1.);
        return;
    }
    let (up, along) = (turned((0., -short), -turn * PI / 4.), turned((long, 0.), -turn * 0.852));
    let ends = [(corner.0 + up.0, corner.1 + up.1), corner, (corner.0 + along.0, corner.1 + along.1)];
    ink.stroke(&rounded(&ends, 2. * (1. - turn)), 2., 1.);
}

/// `points` joined by lines, with corners of `radius`.
fn rounded(points: &[P], radius: f32) -> String {
    let mut d = line(&points[..1]);
    for corner in points.windows(3) {
        let towards = |p: P| {
            let c = corner[1];
            let long = (p.0 - c.0).hypot(p.1 - c.1).max(0.001);
            between(c, p, (radius / long).min(0.5))
        };
        let (a, b) = (towards(corner[0]), towards(corner[2]));
        let _ = write!(d, "L{:.3} {:.3}Q{:.3} {:.3} {:.3} {:.3}", a.0, a.1, corner[1].0, corner[1].1, b.0, b.1);
    }
    let end = points[points.len() - 1];
    let _ = write!(d, "L{:.3} {:.3}", end.0, end.1);
    d
}

const TICK: [P; 3] = [(3., 9.), (6., 12.), (13., 4.)];

fn download(ink: &mut Ink, [ring, share, done, _]: Pose) {
    // The tray bends up and closes into the ring, which fills from its top; the arrow's head turns
    // into the tick.
    let bend = during(ring, 0., 0.5);
    let close = during(ring, 0.4, 0.85);
    let gone = during(done, 0., 0.7);
    if ring == 0. {
        let half = 6. * (1. - during(done, 0., 0.45));
        if half > 0. {
            let thick = half.min(1.);
            ink.shape(&[
                (8. - half, 15. - thick),
                (8. + half, 15. - thick),
                (8. + half, 15. + thick),
                (8. - half, 15. + thick),
            ]);
        }
    } else if gone < 1. {
        let radius = 7. / bend.max(0.01);
        let half = mix(6. / radius, PI, close);
        let points = arc((8., 15. - radius), radius, FRAC_PI_2 + half, FRAC_PI_2 - half);
        ink.cut(&line(&part(&points, 0., 1. - gone)), 2., mix(1., 0.35, during(ring, 0.65, 0.9)));
        let filled = share * during(ring, 0.7, 1.) * TAU;
        if filled > 0. {
            ink.cut(&line(&arc((8., 8.), 7., gone * filled - FRAC_PI_2, filled - FRAC_PI_2)), 2., 1.);
        }
    }
    let head = [(4., 8.), (8., 12.), (12., 8.)];
    let small = [(5.25, 8.25), (8., 11.), (10.75, 8.25)];
    let turn = during(done, 0.1, 1.);
    let points: Vec<P> = (0..3).map(|i| between(between(head[i], small[i], ring), TICK[i], turn)).collect();
    let up = during(done, 0., 0.55);
    if up < 1. {
        let top = mix(mix(1., 5., ring), points[1].1, up);
        ink.stroke(&line(&[(points[1].0, top), (points[1].0, points[1].1)]), 2., 1.);
    }
    ink.stroke(&line(&points), 2., 1.);
}

fn lock(ink: &mut Ink, t: f32) {
    let top = mix(7., 8., t);
    ink.fill(&format!("M4 {top}h8c1.1 0 2 .9 2 2v5c0 .55-.45 1-1 1h-10c-.55 0-1-.45-1-1v-5c0-1.1.9-2 2-2Z"));
    let bow = mix(5., 4., t);
    ink.stroke(&format!("M5 {}V{bow}A3 3 0 0 1 11 {bow}V9", mix(8., 5., t)), 2., 1.);
}

fn fullscreen(ink: &mut Ink, t: f32) {
    // The shafts stay and move in; the heads draw back into their outer ends and come out of the
    // inner ones.
    for flip in [1., -1.] {
        let at = |x: f32, y: f32| (8. + flip * x, 8. + flip * y);
        let place = mix(-7., -6., t);
        let (outer, inner) = ((place, -place), (place + 5., -place - 5.));
        ink.stroke(&line(&[at(outer.0, outer.1), at(inner.0, inner.1)]), 2., 1.);
        for (tip, way, long) in [(outer, 1., 5. * (1. - during(t, 0., 0.5))), (inner, -1., 5. * during(t, 0.5, 1.))] {
            if long == 0. {
                continue;
            }
            let (x, y) = tip;
            ink.stroke(&line(&[at(x, y - way * long), at(x, y), at(x + way * long, y)]), 2., 1.);
            // The head's own corner is square.
            let out = way * (long / 3.).min(1.);
            ink.shape(&[at(x - out, y), at(x - out, y + out), at(x, y + out), at(x, y)]);
        }
    }
}

fn sidebar(ink: &mut Ink, t: f32, right: bool) {
    let edge = mix(6., 3., t);
    let x = |v: f32| if right { 16. - v } else { v };
    ink.stroke("M3 2H13A2 2 0 0 1 15 4V12A2 2 0 0 1 13 14H3A2 2 0 0 1 1 12V4A2 2 0 0 1 3 2Z", 2., 1.);
    let _ = write!(
        ink.0,
        r#"<path fill-opacity="0.349" d="{}Z"/>"#,
        line(&[(x(2.), 3.), (x(edge), 3.), (x(edge), 13.), (x(2.), 13.)])
    );
    ink.shape(&[(x(edge), 3.), (x(edge + 1.), 3.), (x(edge + 1.), 13.), (x(edge), 13.)]);
}

/// The names of the still icons whose own outlines `motif` is drawn with.
pub fn sources(motif: Motif) -> &'static [&'static str] {
    match motif {
        Motif::Volume => &["audio-volume-high-symbolic"],
        Motif::Eye => &["view-reveal-symbolic"],
        Motif::Star => &["starred-symbolic", "non-starred-symbolic"],
        _ => &[],
    }
}

/// `motif` at `pose` as an SVG on a 16 unit grid. `outlines` are the path data of its [`sources`].
pub fn svg(motif: Motif, pose: Pose, outlines: &[String]) -> String {
    let mut ink = Ink::default();
    let t = pose[0].clamp(0., 1.);
    let outline = |i: usize| outlines.get(i).map_or("", String::as_str);
    let unit = |v: f32| v.clamp(0., 1.);
    match motif {
        Motif::Play => play(&mut ink, t),
        Motif::Menu => menu(&mut ink, t),
        Motif::Plus => plus(&mut ink, t),
        Motif::Chevron => chevron(&mut ink, pose),
        Motif::Volume => {
            // The speaker is the first piece of the icon, the waves come after it.
            let all = outline(0);
            let speaker = all.find(['z', 'Z']).map_or(all, |end| &all[..=end]);
            volume(&mut ink, [pose[0].clamp(0., 3.), unit(pose[1]), 0., 0.], speaker);
        }
        Motif::Wifi => wifi(&mut ink, [pose[0].clamp(0., 3.), unit(pose[1]), 0., 0.]),
        Motif::Microphone => microphone(&mut ink, t),
        Motif::Bell => bell(&mut ink, t),
        Motif::Eye => eye(&mut ink, t, outline(0)),
        Motif::Star => star(&mut ink, t, outline(0), outline(1)),
        Motif::Daylight => daylight(&mut ink, t),
        Motif::Copy => copy(&mut ink, t),
        Motif::Download => download(&mut ink, pose.map(unit)),
        Motif::Lock => lock(&mut ink, t),
        Motif::Fullscreen => fullscreen(&mut ink, t),
        Motif::Sidebar => sidebar(&mut ink, t, false),
        Motif::SidebarRight => sidebar(&mut ink, t, true),
    }
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">{}</svg>"#, ink.0)
}
