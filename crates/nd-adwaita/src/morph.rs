//! Icons that change into each other: play into pause, a bell into its struck out form, a level into
//! the next. Only two states of one thing do, and each pair is drawn by hand from the parts the two
//! icons share (`draw`). Any other icon is there at once.
//!
//! At rest the icon theme's own icon is drawn. A theme whose icons look different from what the parts
//! make (it is compared once, [`alike`]) gets no morph, so nothing jumps at either end.

mod draw;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use nd_gesture::{Spring, SpringMotion};
use nd_gpui::gpui::{
    self, AnyElement, App, Bounds, DevicePixels, ElementId, Hsla, IntoElement, Pixels, SharedString, Styled, SvgSize,
    TransformationMatrix, Window, canvas, size,
};
use nd_icons::Icon;

pub use draw::Motif;
use draw::Pose;

use crate::icon::{Glyph, paint_glyph};
use crate::selection::at_rest;

/// Critically damped, and there to the eye after 0.2 seconds: long enough to see a part travel.
const TURN: Spring = Spring { response: 0.24, damping: 1. };

/// Poses are drawn in steps this fine, so the frames of a morph are a bounded number of tiles.
const STEPS: f32 = 96.;

/// What an icon shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sign {
    Icon(Glyph),
    /// A download under way, this share of it done. It comes out of the download icon and becomes
    /// the check mark.
    Progress(f32),
    /// The sidebar icon with its pane open or folded away. The icon theme has only the open one.
    Sidebar {
        right: bool,
        shown: bool,
    },
}

impl From<Glyph> for Sign {
    fn from(glyph: Glyph) -> Self {
        Sign::Icon(glyph)
    }
}

/// A state of a motif. `None` is an axis the state says nothing of: a muted speaker keeps its level.
type State = [Option<f32>; 4];

const fn at(value: f32) -> State {
    [Some(value), Some(0.), Some(0.), Some(0.)]
}

const fn points(turns: f32, arm: f32, x: f32, y: f32) -> State {
    [Some(turns), Some(arm), Some(x), Some(y)]
}

const DOWNLOAD: State = at(0.);
const DONE: State = [None, None, Some(1.), Some(0.)];

/// The icons that are states of one thing, by their names in the icon theme.
pub const STATES: &[(&str, Motif, State)] = &[
    ("media-playback-start-symbolic", Motif::Play, at(0.)),
    ("media-playback-pause-symbolic", Motif::Play, at(1.)),
    ("open-menu-symbolic", Motif::Menu, at(0.)),
    ("window-close-symbolic", Motif::Menu, at(1.)),
    ("list-add-symbolic", Motif::Plus, at(0.)),
    ("window-close-symbolic", Motif::Plus, at(1.)),
    ("pan-end-symbolic", Motif::Chevron, points(0., 4., 9., 8.)),
    ("pan-down-symbolic", Motif::Chevron, points(1., 4., 8., 9.)),
    ("pan-start-symbolic", Motif::Chevron, points(2., 3.96, 7.04, 8.)),
    ("pan-up-symbolic", Motif::Chevron, points(3., 3.96, 8., 7.96)),
    ("go-next-symbolic", Motif::Chevron, points(0., 6., 8., 8.)),
    ("go-down-symbolic", Motif::Chevron, points(1., 6., 8., 8.)),
    ("go-previous-symbolic", Motif::Chevron, points(2., 6., 8., 8.)),
    ("go-up-symbolic", Motif::Chevron, points(3., 6., 8., 8.)),
    ("audio-volume-low-symbolic", Motif::Volume, at(1.)),
    ("audio-volume-medium-symbolic", Motif::Volume, at(2.)),
    ("audio-volume-high-symbolic", Motif::Volume, at(3.)),
    ("audio-volume-muted-symbolic", Motif::Volume, [None, Some(1.), Some(0.), Some(0.)]),
    ("network-wireless-signal-none-symbolic", Motif::Wifi, at(0.)),
    ("network-wireless-signal-weak-symbolic", Motif::Wifi, at(1.)),
    ("network-wireless-signal-ok-symbolic", Motif::Wifi, at(2.)),
    ("network-wireless-signal-good-symbolic", Motif::Wifi, at(3.)),
    ("network-wireless-signal-excellent-symbolic", Motif::Wifi, at(3.)),
    ("network-wireless-disabled-symbolic", Motif::Wifi, [Some(3.), Some(1.), Some(0.), Some(0.)]),
    ("audio-input-microphone-symbolic", Motif::Microphone, at(0.)),
    ("microphone-disabled-symbolic", Motif::Microphone, at(1.)),
    ("preferences-system-notifications-symbolic", Motif::Bell, at(0.)),
    ("notifications-disabled-symbolic", Motif::Bell, at(1.)),
    ("view-reveal-symbolic", Motif::Eye, at(0.)),
    ("view-conceal-symbolic", Motif::Eye, at(1.)),
    ("non-starred-symbolic", Motif::Star, at(0.)),
    ("starred-symbolic", Motif::Star, at(1.)),
    ("weather-clear-symbolic", Motif::Daylight, at(0.)),
    ("weather-clear-night-symbolic", Motif::Daylight, at(1.)),
    ("edit-copy-symbolic", Motif::Copy, at(0.)),
    ("object-select-symbolic", Motif::Copy, at(1.)),
    ("folder-download-symbolic", Motif::Download, DOWNLOAD),
    ("object-select-symbolic", Motif::Download, DONE),
    ("changes-prevent-symbolic", Motif::Lock, at(0.)),
    ("changes-allow-symbolic", Motif::Lock, at(1.)),
    ("view-fullscreen-symbolic", Motif::Fullscreen, at(0.)),
    ("view-restore-symbolic", Motif::Fullscreen, at(1.)),
    ("sidebar-show-symbolic", Motif::Sidebar, at(0.)),
    ("sidebar-show-right-symbolic", Motif::SidebarRight, at(0.)),
];

/// An icon as the desktop's theme has it: its key, which names the icon and its content, and its SVG.
type Symbol = (Arc<str>, Arc<[u8]>);

/// What `sign` is a state of, each with the theme's icon it has to look like.
fn states(sign: Sign, extent: Pixels, scale: f32) -> Vec<(Motif, State, Option<Symbol>)> {
    match sign {
        Sign::Progress(share) => {
            vec![(Motif::Download, [Some(1.), Some(share.clamp(0., 1.)), Some(0.), Some(0.)], None)]
        }
        Sign::Sidebar { right, shown } => {
            let motif = if right { Motif::SidebarRight } else { Motif::Sidebar };
            vec![(motif, at(if shown { 0. } else { 1. }), None)]
        }
        Sign::Icon(glyph) => {
            let Some(symbol) = glyph.symbol(extent, scale) else { return Vec::new() };
            let name = symbol.0.split('/').nth(1).unwrap_or_default();
            STATES
                .iter()
                .filter(|(icon, ..)| *icon == name)
                .map(|(_, motif, state)| (*motif, *state, Some(symbol.clone())))
                .collect()
        }
    }
}

/// The outlines `motif` takes from the icon theme, and what to add to its tiles' names for them.
fn outlines(motif: Motif, extent: Pixels, scale: f32) -> Option<(Vec<String>, String)> {
    let mut named = String::new();
    let paths = draw::sources(motif).iter().map(|name| {
        let (key, bytes) = Glyph::symbolic(Icon::Square, name).symbol(extent, scale)?;
        named.push_str(&key);
        let svg = std::str::from_utf8(&bytes).ok()?;
        // Where an icon is several paths, they are pieces of one drawing.
        let all: Vec<&str> = svg.split(" d=\"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
        Some(all.concat())
    });
    let paths = paths.collect::<Option<Vec<_>>>()?;
    Some((paths, named))
}

/// Whether `motif` in `state` looks like the theme's icon for it.
fn alike(motif: Motif, state: State, symbol: &Symbol, extent: Pixels, scale: f32, cx: &App) -> bool {
    type Known = HashMap<(Motif, Arc<str>), bool>;
    thread_local!(static KNOWN: RefCell<Known> = RefCell::default());
    let key = (motif, symbol.0.clone());
    if let Some(known) = KNOWN.with_borrow(|known| known.get(&key).copied()) {
        return known;
    }
    let same = difference(motif, state, symbol, extent, scale, cx).is_some_and(|apart| apart < 3.);
    KNOWN.with_borrow_mut(|known| known.insert(key, same));
    same
}

/// How far `motif` in `state` is from the theme's icon, as the mean difference of a pixel's cover
/// out of 255.
fn difference(motif: Motif, state: State, symbol: &Symbol, extent: Pixels, scale: f32, cx: &App) -> Option<f32> {
    let renderer = cx.svg_renderer();
    let side = DevicePixels(48);
    let cover = |svg: &[u8]| -> Option<Vec<u8>> {
        let image = renderer.render_parsed(&renderer.parse_svg(svg).ok()?, SvgSize::Fit(size(side, side))).ok()?;
        Some(image.as_bytes(0)?.as_chunks::<4>().0.iter().map(|p| p[3]).collect())
    };
    let (paths, _) = outlines(motif, extent, scale)?;
    let ours = cover(draw::svg(motif, state.map(Option::unwrap_or_default), &paths).as_bytes())?;
    let theirs = cover(&symbol.1)?;
    let sum: u32 = ours.iter().zip(&theirs).map(|(a, b)| u32::from(a.abs_diff(*b))).sum();
    (ours.len() == theirs.len()).then(|| sum as f32 / ours.len() as f32)
}

/// `STATES` that do not look like the icon of the theme in use, with the difference; for the tests.
#[doc(hidden)]
pub fn strangers(cx: &App) -> Vec<(&'static str, Motif, Option<f32>)> {
    let apart = |(name, motif, state): &(&'static str, Motif, State)| {
        let extent = gpui::px(16.);
        let symbol = Glyph::symbolic(Icon::Square, name).symbol(extent, 1.);
        let apart = symbol.and_then(|symbol| difference(*motif, *state, &symbol, extent, 1., cx));
        apart.is_none_or(|apart| apart >= 3.).then_some((*name, *motif, apart))
    };
    STATES.iter().filter_map(apart).collect()
}

/// An icon's way from one sign to the next.
struct Morph {
    sign: Sign,
    moving: Option<(Motif, [SpringMotion; 4])>,
    /// The icon it left at rest, and when. That moment shows the icon itself, not what the parts
    /// make of it.
    left: Option<(Sign, f64)>,
}

impl Morph {
    fn still(sign: Sign) -> Self {
        Self { sign, moving: None, left: None }
    }

    /// Sets out for `to`, from where the icon is and as fast as it is going.
    fn go(&mut self, to: Sign, now: f64, states: impl Fn(Sign) -> Vec<(Motif, State)>) {
        let there = states(to);
        let state = |motif: Motif, all: &[(Motif, State)]| all.iter().find(|(m, _)| *m == motif).map(|(_, s)| *s);
        self.moving = match &self.moving {
            Some((motif, axes)) => state(*motif, &there).map(|to| {
                let from = axes.map(|axis| axis.sample(now));
                (*motif, set_out(*motif, from, filled(to, axes.map(|axis| axis.target())), now))
            }),
            None => states(self.sign).into_iter().find_map(|(motif, from)| {
                let to = state(motif, &there)?;
                let (from, to) = (filled(from, filled(to, [0.; 4])), filled(to, filled(from, [0.; 4])));
                (from != to).then(|| (motif, set_out(motif, from.map(|x| (x, 0.)), to, now)))
            }),
        };
        self.sign = to;
    }

    /// The motif and its pose at `now`, or nothing once it is there.
    fn sample(&mut self, now: f64) -> Option<(Motif, Pose)> {
        self.moving.take_if(|(_, axes)| axes.iter().all(|axis| at_rest(axis, now)));
        self.moving.as_ref().map(|(motif, axes)| (*motif, axes.map(|axis| axis.sample(now).0 as f32)))
    }
}

/// `state` with `other`'s value for what it says nothing of.
fn filled(state: State, other: [f64; 4]) -> [f64; 4] {
    std::array::from_fn(|i| state[i].map_or(other[i], f64::from))
}

fn set_out(motif: Motif, from: [(f64, f64); 4], mut to: [f64; 4], now: f64) -> [SpringMotion; 4] {
    if motif == Motif::Chevron {
        to[0] = from[0].0 + shortest(from[0].0, to[0]);
    }
    std::array::from_fn(|i| TURN.start(from[i].0, to[i], from[i].1, now))
}

/// The quarter turns from `from` to `to`, by the shorter way round. Half a turn goes back the way it
/// came.
fn shortest(from: f64, to: f64) -> f64 {
    let way = (to - from).rem_euclid(4.);
    if (way - 2.).abs() < 0.01 {
        if to < from { -2. } else { 2. }
    } else if way > 2. {
        way - 4.
    } else {
        way
    }
}

fn paint(motif: Motif, pose: Pose, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window, cx: &App) {
    let steps = pose.map(|v| (v * STEPS).round());
    let Some((paths, named)) = outlines(motif, bounds.size.width, window.scale_factor()) else { return };
    let key = SharedString::from(format!("nd-morph/{motif:?}/{steps:?}/{named}"));
    let svg = draw::svg(motif, steps.map(|v| v / STEPS), &paths);
    let _ = window.paint_svg_with_fit(bounds, key, Some(svg.as_bytes()), TransformationMatrix::unit(), color, true, cx);
}

/// `sign` in a square of `extent`, which goes over into the next one drawn under `id` if the two are
/// states of one thing. `width` is the stroke of an icon that is not the theme's own. `time` is the
/// clock in seconds; `None` is for reduced motion, and changes the icon at once.
pub fn morph(
    id: impl Into<ElementId>,
    sign: impl Into<Sign>,
    extent: Pixels,
    color: Hsla,
    width: Pixels,
    time: Option<f64>,
) -> AnyElement {
    let (id, sign) = (id.into(), sign.into());
    canvas(
        move |_, window, cx| {
            let scale = window.scale_factor();
            window.with_global_id(id, |id, window| {
                window.with_element_state(id, |last: Option<Morph>, window| {
                    let mut morph = last.unwrap_or(Morph::still(sign));
                    let Some(now) = time else { return ((None, sign), Morph::still(sign)) };
                    if morph.sign != sign {
                        // Its last frame may be long ago, in a window that was hidden.
                        morph.sample(now);
                        morph.left = morph.moving.is_none().then_some((morph.sign, now));
                        morph.go(sign, now, |sign| {
                            states(sign, extent, scale)
                                .into_iter()
                                .filter(|(motif, state, symbol)| {
                                    symbol.as_ref().is_none_or(|s| alike(*motif, *state, s, extent, scale, cx))
                                })
                                .map(|(motif, state, _)| (motif, state))
                                .collect()
                        });
                    }
                    let shown = morph.sample(now);
                    if shown.is_some() {
                        window.request_animation_frame();
                        if let Some((last, _)) = morph.left.filter(|(_, when)| *when == now) {
                            return ((None, last), morph);
                        }
                    }
                    ((shown, sign), morph)
                })
            })
        },
        move |bounds, shown, window, cx| match shown {
            (Some((motif, pose)), _) => paint(motif, pose, bounds, color, window, cx),
            (None, Sign::Icon(glyph)) => paint_glyph(glyph, bounds, color, width, 0., window, cx),
            (None, sign) => {
                for (motif, state, _) in states(sign, extent, window.scale_factor()) {
                    paint(motif, state.map(Option::unwrap_or_default), bounds, color, window, cx);
                }
            }
        },
    )
    .size(extent)
    .flex_none()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(sign: Sign) -> Vec<(Motif, State)> {
        let Sign::Icon(glyph) = sign else {
            return states(sign, gpui::px(16.), 1.).into_iter().map(|(m, s, _)| (m, s)).collect();
        };
        let name = match glyph.icon() {
            Icon::Play => "media-playback-start-symbolic",
            Icon::Pause => "media-playback-pause-symbolic",
            Icon::Volume2 => "audio-volume-high-symbolic",
            Icon::Volume => "audio-volume-low-symbolic",
            Icon::VolumeX => "audio-volume-muted-symbolic",
            Icon::ChevronDown => "pan-down-symbolic",
            Icon::ChevronUp => "pan-up-symbolic",
            Icon::ChevronRight => "pan-end-symbolic",
            Icon::Download => "folder-download-symbolic",
            Icon::Check => "object-select-symbolic",
            Icon::Plus => "list-add-symbolic",
            Icon::X => "window-close-symbolic",
            _ => "",
        };
        STATES.iter().filter(|(n, ..)| *n == name).map(|(_, m, s)| (*m, *s)).collect()
    }

    fn start(icon: Icon) -> Morph {
        Morph::still(Glyph::of(icon).into())
    }

    impl Morph {
        fn to(&mut self, icon: Icon, now: f64) {
            self.go(Glyph::of(icon).into(), now, known);
        }
    }

    #[test]
    fn it_turns_back_from_where_it_is_without_a_jump() {
        let mut morph = start(Icon::Play);
        morph.to(Icon::Pause, 0.);
        let before = morph.moving.unwrap().1[0].sample(0.05);
        assert!(before.0 > 0.1 && before.0 < 0.9 && before.1 > 1., "{before:?}");
        morph.to(Icon::Play, 0.05);
        assert_eq!(morph.moving.unwrap().1[0].sample(0.05), before);
        assert!(morph.sample(0.5).is_none(), "still moving at rest");
    }

    #[test]
    fn it_is_there_soon_and_then_at_rest() {
        let mut morph = start(Icon::Play);
        morph.to(Icon::Pause, 0.);
        assert!(morph.sample(0.1).is_some());
        assert!(morph.sample(0.4).is_none());
    }

    #[test]
    fn icons_of_different_things_change_at_once() {
        let mut morph = start(Icon::Play);
        morph.to(Icon::Plus, 0.);
        assert!(morph.sample(0.).is_none());
        // On its way to the cross, and the cross is no state of a speaker.
        morph.to(Icon::X, 1.);
        assert!(morph.sample(1.05).is_some());
        morph.to(Icon::VolumeX, 1.05);
        assert!(morph.sample(1.05).is_none());
    }

    #[test]
    fn a_muted_speaker_keeps_its_level() {
        let mut morph = start(Icon::Volume);
        morph.to(Icon::VolumeX, 0.);
        assert_eq!(morph.sample(0.05).unwrap().1[0], 1.);
        // Seen first muted, it does not run up from silence.
        let mut morph = start(Icon::VolumeX);
        morph.to(Icon::Volume2, 0.);
        assert_eq!(morph.sample(0.).unwrap().1, [3., 1., 0., 0.]);
    }

    #[test]
    fn a_chevron_turns_the_short_way_and_back_the_way_it_came() {
        let quarter = |from, to| {
            let mut morph = start(from);
            morph.to(to, 0.);
            let turn = morph.moving.unwrap().1[0];
            turn.target() - turn.sample(0.).0
        };
        assert_eq!(quarter(Icon::ChevronRight, Icon::ChevronDown), 1.);
        assert_eq!(quarter(Icon::ChevronRight, Icon::ChevronUp), -1.);
        assert_eq!(quarter(Icon::ChevronDown, Icon::ChevronUp), 2.);
        assert_eq!(quarter(Icon::ChevronUp, Icon::ChevronDown), -2.);
    }

    #[test]
    fn a_download_goes_through_its_ring_only_if_it_had_one() {
        let mut morph = start(Icon::Download);
        morph.to(Icon::Check, 0.);
        assert_eq!(morph.sample(0.05).unwrap().1[0], 0.);
        let mut morph = start(Icon::Download);
        morph.go(Sign::Progress(0.5), 0., known);
        assert!(morph.sample(1.).is_none());
        morph.to(Icon::Check, 1.);
        let (motif, pose) = morph.sample(1.05).unwrap();
        assert_eq!((motif, pose[0], pose[1]), (Motif::Download, 1., 0.5));
    }

    /// Whatever the pose, also one a quick reversal ends up in, it is an SVG the renderer reads.
    #[test]
    fn every_pose_can_be_drawn() {
        let renderer = nd_gpui::gpui::SvgRenderer::new(Arc::new(()));
        for (_, motif, state) in STATES {
            for a in 0..=6 {
                for b in 0..=6 {
                    let mut pose = state.map(Option::unwrap_or_default);
                    pose[0] = (a as f32 / 6.) * pose[0].max(1.);
                    if *motif != Motif::Chevron {
                        (pose[1], pose[2]) = (b as f32 / 6., b as f32 / 6.);
                    }
                    let svg = draw::svg(*motif, pose, &["M2 2H14V14Z".into(), "M2 2H14V14Z".into()]);
                    assert!(!svg.contains("NaN") && !svg.contains("inf"), "{motif:?} {pose:?}: {svg}");
                    renderer.parse_svg(svg.as_bytes()).unwrap();
                }
            }
        }
    }
}
