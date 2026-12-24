//! The curves of GNOME's transitions, as CSS `cubic-bezier` control points.

/// libadwaita's `ease-out-quad`: states and focus rings.
pub const OUT_QUAD: [f32; 4] = [0.25, 0.46, 0.45, 0.94];
/// CSS `ease`: a toast coming in.
pub const EASE: [f32; 4] = [0.25, 0.1, 0.25, 1.];
/// CSS `ease-out`: a window going to its backdrop state.
pub const OUT: [f32; 4] = [0., 0., 0.58, 1.];
pub const LINEAR: [f32; 4] = [0., 0., 1., 1.];

/// y at `x` on the curve from (0, 0) to (1, 1) with control points `c`, solved for x by bisection.
pub fn bezier(c: [f32; 4], x: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    let (mut lo, mut hi) = (0f32, 1f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.;
        if at(c[0], c[2], mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(c[1], c[3], (lo + hi) / 2.)
}
