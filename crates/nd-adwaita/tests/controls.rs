//! Every control in every state, drawn off screen in dark and light at the four scales a GNOME
//! desktop offers, and measured: rings as thick on the diagonal as at the top, no fill outside its
//! outline, equal space on both sides, lines on whole pixels, nothing that moves between two
//! states, and text and state that read in any palette.
//!
//! The pictures are kept for Linux, in `tests/goldens` (`ND_UPDATE_GOLDENS=1` records them; a
//! mismatch writes `<golden>.actual.png`). `ND_SHOTS=<dir>` also writes every picture there.

#[path = "../../nd-backend-gpui/tests/common/golden.rs"]
mod shots;
#[path = "../examples/gallery/specimens.rs"]
mod specimens;

use std::rc::Rc;
use std::sync::Arc;

use image::RgbaImage;
use nd_adwaita::check::{Mark, check, radio, switch};
use nd_adwaita::shell::Shell;
use nd_adwaita::{Glyph, Grid, Look, Pointer, State, group, list, menu, range, ring, scroll, surface};
use nd_gpui::gpui::{
    self, AnyElement, AnyWindowHandle, AppContext as _, Bounds, Context, HeadlessAppContext, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, Styled, TestAppContext, Window, black, div, hsla, px, size, white,
};
use nd_theme::{Scheme, Theme};
use specimens::{HARD, Places, Reads, Specimen, theme};

const SCALES: [f32; 4] = [1., 1.25, 1.5, 2.];
const SCHEMES: [Scheme; 2] = [Scheme::Light, Scheme::Dark];

type Draw = Box<dyn Fn(Grid) -> AnyElement>;

struct Stage(Draw);

impl Render for Stage {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        (self.0)(Grid::of(window))
    }
}

/// One window that draws whatever it is given.
struct Studio {
    cx: HeadlessAppContext,
    test: TestAppContext,
    window: AnyWindowHandle,
    stage: gpui::Entity<Stage>,
    scale: f32,
}

impl Studio {
    fn new(width: f32, height: f32) -> Self {
        let text = nd_gpui::gpui_platform::current_platform(true).text_system();
        let mut cx =
            HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer);
        let mut stage = None;
        let window = cx
            .open_window(size(px(width), px(height)), |_, cx| {
                let view = cx.new(|_| Stage(Box::new(|_| div().into_any_element())));
                stage = Some(view.clone());
                view
            })
            .expect("window")
            .into();
        let mut test = TestAppContext::single();
        test.app = cx.app.clone();
        Self { cx, test, window, stage: stage.expect("stage"), scale: 0. }
    }

    fn shot(&mut self, scale: f32, draw: impl Fn(Grid) -> AnyElement + 'static) -> Picture {
        if self.scale != scale {
            self.test.simulate_window_scale_factor_change(self.window, scale);
            self.scale = scale;
        }
        self.cx.update(|cx| {
            self.stage.update(cx, |stage, cx| {
                stage.0 = Box::new(draw);
                cx.notify();
            })
        });
        self.cx.run_until_parked();
        self.cx.update_window(self.window, |_, window, cx| window.draw(cx).clear(cx)).expect("draw");
        Picture { image: self.cx.capture_screenshot(self.window).expect("picture"), scale }
    }

    /// `part` alone, `at` points into a `ground` coloured window.
    fn alone(
        &mut self,
        scale: f32,
        at: (f32, f32),
        ground: Hsla,
        part: impl Fn(Grid) -> AnyElement + 'static,
    ) -> Picture {
        self.shot(scale, move |grid| {
            let part = div().absolute().left(px(at.0)).top(px(at.1)).child(part(grid));
            div().relative().size_full().bg(ground).child(part).into_any_element()
        })
    }
}

struct Picture {
    image: RgbaImage,
    scale: f32,
}

type Rgb = [f32; 3];

fn rgb(color: Hsla) -> Rgb {
    let c = gpui::Rgba::from(color);
    [c.r * 255., c.g * 255., c.b * 255.]
}

fn apart(a: Rgb, b: Rgb) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).abs()).fold(0., f32::max)
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let color = |c: Rgb| Hsla::from(gpui::Rgba { r: c[0] / 255., g: c[1] / 255., b: c[2] / 255., a: 1. });
    nd_theme::color::contrast(color(a), color(b))
}

impl Picture {
    fn at(&self, x: u32, y: u32) -> Rgb {
        let p = self.image.get_pixel(x.min(self.image.width() - 1), y.min(self.image.height() - 1)).0;
        [p[0] as f32, p[1] as f32, p[2] as f32]
    }

    /// How much of `ink` each pixel has over `ground`, by the channel the two differ most in.
    fn cover(&self, ground: Hsla, ink: Hsla) -> Cover {
        let (ground, ink) = (rgb(ground), rgb(ink));
        let channel =
            (0..3).max_by(|&a, &b| (ink[a] - ground[a]).abs().total_cmp(&(ink[b] - ground[b]).abs())).unwrap();
        let (from, to) = (ground[channel], ink[channel]);
        let (width, height) = self.image.dimensions();
        let at = |i: u32| (self.at(i % width, i / width)[channel] - from) / (to - from);
        Cover { width: width as usize, at: (0..width * height).map(at).collect() }
    }

    /// The share of pixels unlike `ground`, as a mask.
    fn marks(&self, ground: Hsla) -> Cover {
        let ground = rgb(ground);
        let (width, height) = self.image.dimensions();
        let at = |i: u32| if apart(self.at(i % width, i / width), ground) > 2. { 1. } else { 0. };
        Cover { width: width as usize, at: (0..width * height).map(at).collect() }
    }

    fn pixels(&self, b: Bounds<Pixels>) -> impl Iterator<Item = Rgb> + '_ {
        let edge = |v: Pixels| (v.as_f32() * self.scale).round().max(0.) as u32;
        let (left, right) = (edge(b.left()), edge(b.right()).min(self.image.width()));
        let (top, bottom) = (edge(b.top()), edge(b.bottom()).min(self.image.height()));
        (top..bottom).flat_map(move |y| (left..right).map(move |x| self.at(x, y)))
    }
}

/// How much of one colour each pixel has, 0 to 1.
struct Cover {
    width: usize,
    at: Vec<f32>,
}

impl Cover {
    fn each(&self) -> impl Iterator<Item = (usize, usize, f32)> + '_ {
        self.at.iter().enumerate().map(|(i, c)| (i % self.width, i / self.width, *c))
    }

    fn centre(&self) -> (f32, f32) {
        let (mut sum, mut x, mut y) = (0., 0., 0.);
        for (px, py, c) in self.each().filter(|(_, _, c)| *c > 0.02) {
            sum += c;
            x += c * (px as f32 + 0.5);
            y += c * (py as f32 + 0.5);
        }
        assert!(sum > 0., "nothing drawn");
        (x / sum, y / sum)
    }

    /// Left, top, right and bottom of what it covers, a part of a pixel counting as that part.
    fn edges(&self) -> [f32; 4] {
        let height = self.at.len() / self.width;
        let columns: Vec<f32> =
            (0..self.width).map(|x| (0..height).map(|y| self.at[y * self.width + x]).fold(0., f32::max)).collect();
        let rows: Vec<f32> =
            (0..height).map(|y| self.at[y * self.width..][..self.width].iter().copied().fold(0., f32::max)).collect();
        let span = |line: &[f32]| {
            let first = line.iter().position(|c| *c > 0.02).expect("nothing drawn");
            let last = line.iter().rposition(|c| *c > 0.02).expect("nothing drawn");
            (first as f32 + 1. - line[first].min(1.), last as f32 + line[last].min(1.))
        };
        let ((left, right), (top, bottom)) = (span(&columns), span(&rows));
        [left, top, right, bottom]
    }

    /// The thickness of a ring round `centre` in each of `parts` sectors, in pixels: the area it
    /// covers there over the arc's length at its own middle.
    fn thickness(&self, centre: (f32, f32), parts: usize) -> Vec<f32> {
        const FINE: usize = 8;
        let (mut area, mut moment) = (vec![0f64; parts], vec![0f64; parts]);
        for (x, y, c) in self.each().filter(|(_, _, c)| *c > 0.004) {
            for i in 0..FINE * FINE {
                let part = |n: usize| (n as f32 + 0.5) / FINE as f32;
                let (dx, dy) = (x as f32 + part(i % FINE) - centre.0, y as f32 + part(i / FINE) - centre.1);
                let turn = (dy.atan2(dx) / std::f32::consts::TAU + 1. + 0.5 / parts as f32).fract();
                let sector = ((turn * parts as f32) as usize).min(parts - 1);
                let share = f64::from(c) / (FINE * FINE) as f64;
                area[sector] += share;
                moment[sector] += share * f64::from(dx.hypot(dy));
            }
        }
        let angle = std::f64::consts::TAU / parts as f64;
        area.iter().zip(&moment).map(|(a, m)| if *a > 0. { (a / (angle * m / a)) as f32 } else { 0. }).collect()
    }
}

/// A look whose parts are told apart by one channel each: what is on is red, knobs and marks
/// green, tracks and rings blue, on black.
fn bare(grid: Grid) -> Look {
    let (red, green, blue) = (hsla(0., 1., 0.5, 1.), hsla(1. / 3., 1., 0.5, 1.), hsla(2. / 3., 1., 0.5, 1.));
    let look = Look::of(&theme(Scheme::Dark, None));
    Look {
        accent: red,
        accent_hover: red,
        accent_active: red,
        on_accent: green,
        knob: green,
        knob_hover: green,
        knob_on: green,
        knob_shadow: None,
        shadow: gpui::transparent_black(),
        raised: green,
        fill: blue,
        track: blue,
        track_hover: blue,
        track_active: blue,
        check_stroke: blue,
        focus_ring: blue,
        ..look
    }
    .on_grid(grid)
}

const RED: Hsla = Hsla { h: 0., s: 1., l: 0.5, a: 1. };
const GREEN: Hsla = Hsla { h: 1. / 3., s: 1., l: 0.5, a: 1. };
const BLUE: Hsla = Hsla { h: 2. / 3., s: 1., l: 0.5, a: 1. };

/// Where a control can land: on a pixel, and between two.
const SPOTS: [(f32, f32); 3] = [(20., 20.), (20.4, 21.3), (21.7, 20.6)];

type Problems = Vec<String>;

fn rings(studio: &mut Studio, problems: &mut Problems) {
    let round = |side: f32, offset: f32| {
        move |grid: Grid| {
            let look = bare(grid);
            let ring = ring::focus(grid, look.focus_ring, px(side / 2.), px(offset), false);
            div().relative().size(grid.snap(px(side))).child(ring).into_any_element()
        }
    };
    type Ring = (&'static str, Rc<dyn Fn(Grid) -> AnyElement>);
    let all: Vec<Ring> = vec![
        ("radio", Rc::new(|grid| radio(&bare(grid), false, &Pointer::REST).into_any_element())),
        ("circular progress", Rc::new(|grid| range::circular(&bare(grid), Some(0.), 0., true).into_any_element())),
        ("focus ring of a 34 px button", Rc::new(round(34., 0.))),
        ("focus ring of a 28 px button", Rc::new(round(28., 1.))),
        ("focus ring of a 20 px knob", Rc::new(round(20., 1.))),
    ];
    for scale in SCALES {
        for (name, ring) in &all {
            for spot in SPOTS {
                let ring = ring.clone();
                let cover = studio.alone(scale, spot, black(), move |grid| ring(grid)).cover(black(), BLUE);
                let around = cover.thickness(cover.centre(), 16);
                let mean = around.iter().sum::<f32>() / around.len() as f32;
                let off = around.iter().map(|t| (t / mean - 1.).abs()).fold(0., f32::max);
                if off > 0.05 {
                    problems.push(format!("{name} at {scale}, {spot:?}: {:.0}% off its mean {mean:.2} px", off * 100.));
                }
            }
        }
    }
}

/// A translucent line has one strength: no pixel of it is painted by two strips of one outline.
fn no_pixel_twice(studio: &mut Studio, problems: &mut Problems) {
    type Line = Rc<dyn Fn(Grid) -> AnyElement>;
    let half = hsla(0., 0., 1., 0.5);
    let outline = |radius: f32| -> Line {
        Rc::new(move |grid| {
            let line = ring::outline(grid, half, px(radius), px(0.), px(1.));
            div().relative().size(px(50.)).child(line).into_any_element()
        })
    };
    let all: Vec<(&str, Line)> = vec![
        (
            "check",
            Rc::new(move |grid| {
                check(&Look { check_stroke: half, ..bare(grid) }, Mark::Off, &Pointer::REST).into_any_element()
            }),
        ),
        (
            "popover",
            Rc::new(move |grid| {
                let look = Look { popover: black(), popover_stroke: half, shadow: black(), ..bare(grid) };
                surface::popover(&look, div().w(px(50.)).h(px(60.))).into_any_element()
            }),
        ),
        ("outline at 5 px corners", outline(5.)),
        ("outline at 9 px corners", outline(9.)),
        ("outline at 12 px corners", outline(12.)),
        ("outline at 15 px corners", outline(15.)),
    ];
    // Whether two strips meet on one row of pixels hangs on where that row is, so a page of them.
    for scale in SCALES {
        for (name, line) in &all {
            let line = line.clone();
            let picture = studio.shot(scale, move |grid| {
                let all = (0..240).map(|i| {
                    let at = |step: usize, gap: f32| px(step as f32 * gap + (i % 7) as f32 * 0.8 + 1.);
                    div().absolute().left(at(i % 20, 85.)).top(at(i / 20, 85.)).child(line(grid))
                });
                div().relative().size_full().bg(black()).children(all).into_any_element()
            });
            let twice = picture.image.pixels().filter(|p| p[0] > 130).count();
            if twice > 0 {
                problems.push(format!("{name} at {scale}: {twice} pixels brighter than the line"));
            }
        }
    }
}

/// What lies in a shape never colours a pixel the shape alone leaves untouched.
fn no_fill_outside(studio: &mut Studio, problems: &mut Problems) {
    type Part = Rc<dyn Fn(Grid) -> AnyElement>;
    let part = |f: fn(&Look) -> AnyElement| -> Part { Rc::new(move |grid| f(&bare(grid))) };
    let bar = |value: f32| -> Part {
        Rc::new(move |grid| range::progress_bar(&bare(grid), Some(value), 0.).w(px(60.)).into_any_element())
    };
    let empty = bar(0.);
    let all: Vec<(&str, Part, Part)> = vec![
        ("progress at 2%", empty.clone(), bar(0.02)),
        ("progress at 10%", empty.clone(), bar(0.1)),
        ("progress at 50%", empty.clone(), bar(0.5)),
        ("progress at 99%", empty.clone(), bar(0.99)),
        ("progress, full", empty, bar(1.)),
        (
            "circular progress",
            part(|look| range::circular(look, Some(0.), 0., true).into_any_element()),
            part(|look| range::circular(look, Some(0.7), 0., true).into_any_element()),
        ),
        (
            "check",
            part(|look| check(look, Mark::Off, &Pointer::At(State::Pressed)).into_any_element()),
            part(|look| check(look, Mark::On, &Pointer::REST).into_any_element()),
        ),
        (
            "radio",
            part(|look| radio(look, false, &Pointer::At(State::Pressed)).into_any_element()),
            part(|look| radio(look, true, &Pointer::REST).into_any_element()),
        ),
        (
            "switch",
            part(|look| switch(look, 0., false, &Pointer::REST).into_any_element()),
            part(|look| switch(look, 1., true, &Pointer::REST).into_any_element()),
        ),
    ];
    for scale in SCALES {
        for (name, outline, filled) in &all {
            for spot in SPOTS {
                let (a, b) = (outline.clone(), filled.clone());
                let outline = studio.alone(scale, spot, black(), move |grid| a(grid)).marks(black());
                let filled = studio.alone(scale, spot, black(), move |grid| b(grid)).marks(black());
                let out = outline.at.iter().zip(&filled.at).filter(|(a, b)| **a == 0. && **b > 0.).count();
                if out > 0 {
                    problems.push(format!("{name} at {scale}, {spot:?}: {out} pixels of fill outside"));
                }
            }
        }
    }
}

fn equal_space(studio: &mut Studio, problems: &mut Problems) {
    for scale in SCALES {
        for spot in SPOTS {
            let mut note = |what: &str, a: f32, b: f32| {
                if (a - b).abs() > 0.1 {
                    problems.push(format!("{what} at {scale}, {spot:?}: {a:.2} px on one side, {b:.2} on the other"));
                }
            };
            let mut ends = Vec::new();
            for (name, at, on) in [("switch", 0., false), ("switch, on", 1., true)] {
                let picture = studio.alone(scale, spot, black(), move |grid| {
                    switch(&bare(grid), at, on, &Pointer::REST).into_any_element()
                });
                let track = picture.marks(black()).edges();
                let knob = picture.cover(black(), GREEN).edges();
                note(name, knob[1] - track[1], track[3] - knob[3]);
                ends.push(if on { track[2] - knob[2] } else { knob[0] - track[0] });
                note(&format!("{name}, end against top"), ends[ends.len() - 1], knob[1] - track[1]);
            }
            note("switch, the two ends", ends[0], ends[1]);
            let picture =
                studio.alone(scale, spot, black(), |grid| radio(&bare(grid), true, &Pointer::REST).into_any_element());
            let (disc, dot) = (picture.marks(black()).edges(), picture.cover(black(), GREEN).edges());
            note("radio dot, across", dot[0] - disc[0], disc[2] - dot[2]);
            note("radio dot, down", dot[1] - disc[1], disc[3] - dot[3]);
            let picture = studio.alone(scale, spot, black(), |grid| {
                let look = bare(grid);
                let active = group::active(&look).absolute().inset_0();
                let toggle = group::toggle(&look, div().relative()).child(active);
                group::track(&look, div().relative().p(group::inset(&look)).w(px(60.))).child(toggle).into_any_element()
            });
            let (track, active) = (picture.marks(black()).edges(), picture.cover(black(), GREEN).edges());
            note("active toggle, across", active[0] - track[0], track[2] - active[2]);
            note("active toggle, down", active[1] - track[1], track[3] - active[3]);
        }
    }
}

/// A line one pixel wide is one pixel of its own colour, wherever it lands.
fn whole_lines(studio: &mut Studio, problems: &mut Problems) {
    type Line = Rc<dyn Fn(Grid) -> AnyElement>;
    let all: [(&str, Line); 4] = [
        ("hairline", Rc::new(|grid| div().w(px(40.)).child(list::hairline(grid, white(), false)).into_any_element())),
        (
            "menu separator",
            Rc::new(|_| div().w(px(40.)).child(menu::separator(gpui::hsla(0., 0., 1., 1.))).into_any_element()),
        ),
        (
            "toggle divider",
            Rc::new(|grid| {
                div()
                    .flex()
                    .h(px(34.))
                    .child(group::divider(&Look { text: white(), ..bare(grid) }, true))
                    .into_any_element()
            }),
        ),
        (
            "vertical hairline",
            Rc::new(|grid| div().h(px(40.)).child(list::hairline(grid, white(), true)).into_any_element()),
        ),
    ];
    for scale in SCALES {
        for (name, line) in &all {
            for spot in SPOTS {
                let line = line.clone();
                let picture = studio.alone(scale, spot, black(), move |grid| line(grid));
                let mut tones: Vec<i32> = picture
                    .marks(black())
                    .each()
                    .filter(|(_, _, c)| *c > 0.)
                    .map(|(x, y, _)| picture.at(x as u32, y as u32)[0] as i32)
                    .collect();
                tones.sort_unstable();
                tones.dedup();
                let [left, top, right, bottom] = picture.marks(black()).edges();
                let thick = (right - left).min(bottom - top);
                let most = scale.max(1.).round();
                if tones.len() != 1 || thick > most {
                    problems.push(format!("{name} at {scale}, {spot:?}: {thick} px thick in {} tones", tones.len()));
                }
            }
        }
    }
}

fn page(theme: &Theme, shell: bool, places: &Places) -> impl Fn(Grid) -> AnyElement + 'static {
    let (theme, places) = (theme.clone(), places.clone());
    move |grid| {
        let (all, ground): (Vec<Specimen>, Hsla) = if shell {
            (specimens::shell(&theme, grid), Shell::of(&theme).surface)
        } else {
            (specimens::window(&theme, grid), theme.surface.base)
        };
        specimens::sheet(all, ground, &theme, &places).into_any_element()
    }
}

/// The pages of every scale and scheme, and that a state never changes where a control is.
fn pictures(studio: &mut Studio, problems: &mut Problems) {
    let places = Places::default();
    let shots = std::env::var_os("ND_SHOTS").map(std::path::PathBuf::from);
    for scheme in SCHEMES {
        let theme = theme(scheme, None);
        for (dialect, shell) in [("window", false), ("shell", true)] {
            for scale in SCALES {
                let picture = studio.shot(scale, page(&theme, shell, &places));
                let name = format!("{dialect}-{}-{}", scheme.name(), (scale * 100.) as u32);
                if let Some(dir) = &shots {
                    std::fs::create_dir_all(dir).expect("pictures' directory");
                    picture.image.save(dir.join(format!("{name}.png"))).expect("picture");
                    let line = |(row, state, _, b): &(&str, &str, Reads, Bounds<Pixels>)| {
                        let (at, size) = (b.origin, b.size);
                        format!(
                            "{row}\t{state}\t{}\t{}\t{}\t{}\n",
                            at.x.as_f32(),
                            at.y.as_f32(),
                            size.width.as_f32(),
                            size.height.as_f32()
                        )
                    };
                    let all: String = places.borrow().iter().map(line).collect();
                    std::fs::write(dir.join(format!("{name}.tsv")), all).expect("places");
                }
                if cfg!(target_os = "linux")
                    && let Err(e) = shots::golden(&picture.image, &name)
                {
                    problems.push(e);
                }
                let places = places.borrow();
                for (row, state, _, bounds) in places.iter().filter(|p| matches!(p.1, "hovered" | "pressed")) {
                    let rest = places.iter().find(|p| p.0 == *row && p.1 == "rest").expect("a row at rest");
                    let device = |b: &Bounds<Pixels>| (b.size.width.as_f32() * scale, b.size.height.as_f32() * scale);
                    let ((w, h), (rw, rh)) = (device(bounds), device(&rest.3));
                    if (w - rw).abs() > 0.01 || (h - rh).abs() > 0.01 || bounds.origin.y != rest.3.origin.y {
                        problems.push(format!("{row}, {state} at {scale}: {w}x{h}, at rest {rw}x{rh}"));
                    }
                }
            }
        }
    }
}

/// The moving selection under rows of every height, in each case that could throw it off: where it
/// is, read off the picture.
fn selected(studio: &mut Studio, problems: &mut Problems) {
    use nd_adwaita::selection::{Kept, track_in};
    // A row's name and height; a heading and a separator have none.
    type Rows = &'static [(&'static str, f32)];
    const MENU: Rows = &[("a", 12.), ("b", 12.), ("", 5.), ("c", 24.), ("d", 12.)];
    let kept = Kept::<&'static str>::default();
    let mut top = |rows: Rows, on: &'static str, time: Option<f64>, across: bool| -> Option<(f32, f32)> {
        let kept = kept.clone();
        let picture = studio.shot(1., move |_| {
            let at = rows.iter().position(|(name, _)| *name == on);
            let list = track_in((on, at.unwrap_or(usize::MAX)), div().bg(RED), time, None, Some(kept.clone()), {
                move |items| items.get(at?).copied()
            });
            let list = if across { list.flex().flex_row_reverse() } else { list.flex().flex_col() };
            let rows = rows.iter().map(|(_, long)| {
                let row = div().flex_none();
                if across { row.w(px(*long)).h(px(20.)) } else { row.h(px(*long)).w(px(40.)) }
            });
            div().size_full().bg(black()).child(list.w(px(100.)).children(rows)).into_any_element()
        });
        let cover = picture.cover(black(), RED);
        cover.at.iter().any(|c| *c > 0.02).then(|| {
            let [left, top, right, bottom] = cover.edges();
            if across { (left, right - left) } else { (top, bottom - top) }
        })
    };
    let mut expect = |what: &str, now: Option<(f32, f32)>, wanted: Option<(f32, f32)>| {
        if now != wanted {
            problems.push(format!("{what}: at {now:?}, not {wanted:?}"));
        }
    };
    expect("on a page that opens", top(MENU, "a", Some(1.), false), Some((0., 12.)));
    top(MENU, "c", Some(2.), false);
    let (at, high) = top(MENU, "c", Some(2.03), false).expect("a highlight");
    expect(
        "on its way past a separator",
        Some((0., 0.)),
        (at > 1. && at < 28. && high > 12. && high < 24.).then_some((0., 0.)),
    );
    expect("turned back", top(MENU, "a", Some(2.03), false), Some((at, high)));
    expect("back", top(MENU, "a", Some(3.), false), Some((0., 12.)));
    expect("turned to a higher row", top(MENU, "c", Some(4.), false), Some((0., 12.)));
    expect("on the higher row", top(MENU, "c", Some(5.), false), Some((29., 24.)));
    const INSERTED: Rows = &[("new", 30.), ("a", 12.), ("b", 12.), ("", 5.), ("c", 24.), ("d", 12.)];
    expect("with a row added above", top(INSERTED, "c", Some(5.02), false), Some((59., 24.)));
    const SORTED: Rows = &[("c", 24.), ("d", 12.), ("b", 12.), ("a", 12.)];
    expect("with the rows sorted", top(SORTED, "c", Some(5.04), false), Some((0., 24.)));
    const GROWN: Rows = &[("c", 40.), ("d", 12.)];
    expect("with its row grown", top(GROWN, "c", Some(5.06), false), Some((0., 40.)));
    const FILTERED: Rows = &[("a", 12.), ("b", 12.)];
    expect("with its row filtered out", top(FILTERED, "c", Some(5.08), false), None);
    expect("on another row after that", top(MENU, "d", Some(5.1), false), Some((53., 12.)));
    // A held key: a row every 30 ms, and it is there as soon as after a single press.
    for i in 0..20 {
        top(MENU, ["a", "b", "c", "d"][i % 4], Some(6. + i as f64 * 0.03), false);
    }
    expect("after a held key", top(MENU, "d", Some(6.57 + 0.25), false), Some((53., 12.)));
    expect("with reduced motion", top(MENU, "a", None, false), Some((0., 12.)));
    expect("right to left", top(MENU, "a", None, true), Some((88., 12.)));
    top(MENU, "b", Some(8.), true);
    top(MENU, "c", Some(9.), true);
    let (left, _) = top(MENU, "c", Some(9.03), true).expect("a highlight");
    expect("right to left, on its way", Some((0., 0.)), (left < 76. && left > 47.).then_some((0., 0.)));
    expect("right to left, there", top(MENU, "c", Some(10.), true), Some((47., 24.)));
}

/// The quick settings hold 364 px in 402, and their shadow is a quarter as strong in light.
fn panel(studio: &mut Studio, problems: &mut Problems) {
    for (scheme, share) in [(Scheme::Light, 0.05), (Scheme::Dark, 0.2)] {
        let theme = theme(scheme, None);
        let shell = Shell::of(&theme);
        let ground = hsla(0., 0., 0.5, 1.);
        let picture = studio.alone(1., (20., 20.), ground, move |grid| {
            let held = div().w(px(364.)).h(px(40.)).bg(RED);
            shell.on_grid(grid).quick_settings().child(held).into_any_element()
        });
        let row = |ink: fn(Rgb) -> bool| (0..picture.image.width()).filter(|&x| ink(picture.at(x, 58))).count();
        let held = row(|c| c[0] > 200. && c[1] < 60.);
        let whole = row(|c| (c[0] - 127.5).abs() > 14.);
        if (held, whole) != (364, 402) {
            problems.push(format!("{scheme:?}: {held} px in {whole}, not 364 in 402"));
        }
        let shadow = Shell::of(&theme).panel_shadow;
        if (shadow.a - share).abs() > 1e-4 || shadow.l > 0.02 {
            problems.push(format!("{scheme:?}: the shadow is {shadow:?}"));
        }
    }
}

/// A popover whose page goes on past both ends: the fades over them stay inside its corners.
fn scrolled(studio: &mut Studio, problems: &mut Problems) {
    const RADIUS: Pixels = px(15.);
    let popover = |theme: &Theme, fades: bool| {
        let (surface, text) = (theme.surface.overlay, theme.text.primary);
        move |_: Grid| {
            let rows = (0..9).map(|_| div().flex_none().w(px(60.)).h(px(6.)).bg(text));
            let page = div().absolute().left(px(10.)).top(px(-9.)).flex().flex_col().gap(px(5.)).children(rows);
            let fade = |hidden: f32, top| {
                fades.then(|| scroll::page_fade(surface, RADIUS, px(70.), px(hidden), top)).flatten()
            };
            let clip = div().absolute().size_full().overflow_hidden().child(page);
            let clip = clip.children(fade(40., true)).children(fade(8., false));
            let popover = div().relative().w(px(80.)).h(px(70.)).rounded(RADIUS).bg(surface);
            popover.child(clip).into_any_element()
        }
    };
    let ground = hsla(0.6, 0.6, 0.5, 1.);
    for scheme in SCHEMES {
        let theme = theme(scheme, None);
        for scale in SCALES {
            let plain = studio.alone(scale, (15., 10.), ground, popover(&theme, false));
            let faded = studio.alone(scale, (15., 10.), ground, popover(&theme, true));
            let outside = plain.image.enumerate_pixels().filter(|(x, y, _)| apart(plain.at(*x, *y), rgb(ground)) < 1.);
            let out = outside.filter(|(x, y, _)| apart(faded.at(*x, *y), rgb(ground)) >= 1.).count();
            if out > 0 {
                problems.push(format!("{scheme:?} at {scale}: {out} pixels of a fade outside the popover"));
            }
            let name = format!("popover-scrolled-{}-{}", scheme.name(), (scale * 100.) as u32);
            if cfg!(target_os = "linux")
                && let Err(e) = shots::golden(&faded.image, &name)
            {
                problems.push(e);
            }
        }
    }
}

/// Every pair of icons that change into each other, a frame of a 60 Hz screen each,
/// and at rest. The strips begin
/// and end on the still icons themselves, whatever the parts of a morph make of them.
fn morphs(studio: &mut Studio, problems: &mut Problems) {
    const FRAMES: u32 = 16;
    // Without the icon theme nothing changes but at once.
    if !cfg!(target_os = "linux") {
        return;
    }
    #[cfg(target_os = "linux")]
    nd_icons::set_desktop_theme("Adwaita");
    nd_adwaita::icon::use_symbolic(true);
    let strangers = studio.cx.update(|cx| nd_adwaita::morph::strangers(cx));
    problems.extend(strangers.iter().map(|(name, motif, apart)| format!("{motif:?} is not {name}: {apart:?}")));
    let mut clock = 0.;
    for scale in [1., 2.] {
        let mut frame = |second: bool, time: Option<f64>| {
            let page = move |_: Grid| {
                div().size_full().bg(white()).child(specimens::changing(second, black(), time)).into_any_element()
            };
            studio.shot(scale, page).image
        };
        let still = [false, true].map(|second| frame(second, None));
        clock += 10.;
        frame(false, Some(clock));
        let (width, height) = still[0].dimensions();
        let mut strip = RgbaImage::new(width * FRAMES, height);
        for i in 0..FRAMES {
            let passed = if i == FRAMES - 1 { 1. } else { f64::from(i) / 60. };
            let now = frame(true, Some(clock + 1. + passed));
            for (at, name, still) in [(0, "first", &still[0]), (FRAMES - 1, "last", &still[1])] {
                if i == at && now != *still {
                    problems.push(format!("the {name} frame at {scale} is not the still icon"));
                }
            }
            image::imageops::replace(&mut strip, &now, i64::from(i * width), 0);
        }
        let name = format!("morphs-{}", (scale * 100.) as u32);
        if let Some(dir) = std::env::var_os("ND_SHOTS").map(std::path::PathBuf::from) {
            std::fs::create_dir_all(&dir).expect("pictures' directory");
            strip.save(dir.join(format!("{name}.png"))).expect("picture");
        }
        if let Err(e) = shots::golden(&strip, &name) {
            problems.push(e);
        }
    }
    nd_adwaita::icon::use_symbolic(false);
}

/// What a control draws in one state sits where it sits in another: the marks of its text do not
/// move by a pixel.
fn nothing_jumps(studio: &mut Studio, problems: &mut Problems) {
    use nd_adwaita::button::{self, Face};
    for scale in SCALES {
        for spot in SPOTS {
            let mut ink = |state: State, focused: bool| {
                let picture = studio.alone(scale, spot, black(), move |grid| {
                    let look = bare(grid);
                    let fills = nd_adwaita::ButtonFills { rest: BLUE, hover: BLUE, active: BLUE, ink: GREEN };
                    let button = button::filled(div().id("b").rounded(look.radius), fills, &Pointer::At(state));
                    let button = button::face(button, Face::Leading(Glyph::Plus, "Open".into()), GREEN, px(34.), None);
                    let ring = focused.then(|| ring::focus(grid, RED, look.radius, px(0.), false));
                    div().relative().child(button).children(ring).into_any_element()
                });
                picture.cover(black(), GREEN).centre()
            };
            let rest = ink(State::Rest, false);
            for (name, state, focused) in
                [("hovered", State::Hovered, false), ("pressed", State::Pressed, false), ("focused", State::Rest, true)]
            {
                let now = ink(state, focused);
                if (now.0 - rest.0).abs().max((now.1 - rest.1).abs()) > 0.01 {
                    problems
                        .push(format!("button at {scale}, {spot:?}: {name} its label is at {now:?}, at rest {rest:?}"));
                }
            }
        }
    }
}

/// Reads each specimen off the picture: its most common colour is its fill, the colour that stands
/// out most from it is its text.
fn legible(studio: &mut Studio, problems: &mut Problems) {
    let places = Places::default();
    let shots = std::env::var_os("ND_SHOTS").map(std::path::PathBuf::from);
    for (palette, json) in std::iter::once(("GNOME", None)).chain(HARD.map(|(name, json)| (name, Some(json)))) {
        for scheme in SCHEMES {
            let theme = theme(scheme, json);
            for shell in [false, true] {
                let picture = studio.shot(2., page(&theme, shell, &places));
                if let Some(dir) = &shots {
                    let name = format!("palette-{}-{}-{shell}.png", palette.replace(' ', "-"), scheme.name());
                    picture.image.save(dir.join(name)).expect("picture");
                }
                for (row, state, reads, bounds) in places.borrow().iter() {
                    let inside = |b: &Bounds<Pixels>| {
                        let mut tally = std::collections::HashMap::<[u8; 3], usize>::new();
                        for p in picture.pixels(*b) {
                            *tally.entry(p.map(|c| c as u8)).or_default() += 1;
                        }
                        tally
                    };
                    let spot = |x: Pixels, y: Pixels| {
                        picture.at((x.as_f32() * 2.).round() as u32, (y.as_f32() * 2.).round() as u32)
                    };
                    let (found, need) = match reads {
                        Reads::Free => continue,
                        Reads::Part(x, y) => {
                            let at =
                                spot(bounds.left() + bounds.size.width * *x, bounds.top() + bounds.size.height * *y);
                            (contrast(at, spot(bounds.left() - px(5.), bounds.center().y)), 3.)
                        }
                        Reads::Text | Reads::Mark => {
                            let tally = inside(bounds);
                            let fill = tally.iter().max_by_key(|(_, n)| **n).expect("pixels").0.map(f32::from);
                            let best = tally
                                .iter()
                                .filter(|(_, n)| **n >= 4)
                                .map(|(c, _)| contrast(c.map(f32::from), fill))
                                .fold(1., f32::max);
                            (best, if *reads == Reads::Text { 4.5 } else { 3. })
                        }
                    };
                    // Eight bits a channel round a ratio by up to 0.05.
                    if found < need - 0.05 {
                        problems.push(format!(
                            "{palette}, {}: {row}, {state} is {found:.2}:1, needs {need}:1",
                            scheme.name()
                        ));
                    }
                }
            }
        }
    }
}

type Check = fn(&mut Studio, &mut Problems);

fn main() {
    let filter = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    let checks: [(&str, Check); 12] = [
        ("rings", rings),
        ("no_pixel_twice", no_pixel_twice),
        ("no_fill_outside", no_fill_outside),
        ("equal_space", equal_space),
        ("whole_lines", whole_lines),
        ("nothing_jumps", nothing_jumps),
        ("pictures", pictures),
        ("morphs", morphs),
        ("panel", panel),
        ("scrolled", scrolled),
        ("selected", selected),
        ("legible", legible),
    ];
    if std::env::args().any(|a| a == "--list") {
        // nextest asks twice, once for the ignored ones.
        if !std::env::args().any(|a| a == "--ignored") {
            checks.iter().for_each(|(name, _)| println!("{name}: test"));
        }
        return;
    }
    // Windows has no renderer to draw a frame with off screen.
    if nd_gpui::gpui_platform::current_headless_renderer().expect("headless renderer").is_none() {
        return;
    }
    let mut failed = false;
    // The controls are drawn with nd's own icons, whatever icon theme the host has.
    nd_adwaita::icon::use_symbolic(false);
    for (name, check) in checks.into_iter().filter(|(name, _)| filter.as_deref().is_none_or(|f| name.contains(f))) {
        let began = std::time::Instant::now();
        // The pages need room, and what is measured alone is quicker to read in a small window.
        let room = match name {
            "pictures" | "legible" | "no_pixel_twice" => (1720., 1040.),
            "panel" => (450., 130.),
            "morphs" => (specimens::LARGE + 32., specimens::ROW * specimens::pairs().len() as f32),
            _ => (110., 90.),
        };
        let mut problems = Vec::new();
        check(&mut Studio::new(room.0, room.1), &mut problems);
        println!("{} {name} ({:.1?})", if problems.is_empty() { "ok  " } else { "FAIL" }, began.elapsed());
        problems.iter().for_each(|p| println!("     {p}"));
        failed |= !problems.is_empty();
    }
    std::process::exit(failed.into());
}
