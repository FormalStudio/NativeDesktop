//! Tier 2: the drawn media kinds on the GPUI backend inside GPUI's headless app. Pointer and key
//! input go through the window's own input path (`App::synthesize`), wheels through GPUI's
//! dispatch; checks read the events the app heard and what the backend probes. Goldens compare
//! one board in light and dark with `tests/goldens/<os>/media-{light,dark}.png` (`ND_UPDATE_GOLDENS=1`
//! records them; a mismatch writes `<golden>.actual.png`). Image content is PNG bytes made here
//! and every clock is paused, so the board is the same on every run.

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::GpuiHost;
use nd_components::forms::{PastedImage, TextChanged, TextSubmitted, text_area};
use nd_components::{
    Attachment, BubbleSide, ChatMessage, ComposerEvent, Draft, Icon, ImageFailed, ImageFit, ImageLoaded, ImageSource,
    ImageZoomed, LyricClicked, LyricLine, Lyrics, LyricsFollowChanged, NowPlaying, Person, PlaybackClock, Reaction,
    RunPosition, SeekPhase, Seeked, ShelfArrows, ShelfHandle, ShelfScrolled, TransportLayout, ZoomTo, avatar,
    avatar_group, chat_bubble, chat_row, composer, icon_button, image, image_placeholder, image_view, lyrics_view,
    player_bar, seek_bar, shelf,
};
use nd_gpui::gpui::{HeadlessAppContext, Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};
use nd_gpui::gpui::{WindowAppearance, point as gpoint, px as gpx};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{ActionError, MouseButton, PointerPhase, SemanticAction, SyntheticInput};
use nd_ui::{Keystroke, NodeId, Point, SemanticNode, WindowId};

type Log = Rc<RefCell<Vec<String>>>;

/// A PNG of `w` x `h` with a two-colour gradient, so goldens show orientation and fit.
fn png(w: u32, h: u32, a: [u8; 3], b: [u8; 3]) -> Arc<[u8]> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        let t = (x + y) as f32 / (w + h) as f32;
        let mix = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
        image::Rgba([mix(0), mix(1), mix(2), 255])
    });
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).expect("png");
    out.into()
}

fn picture(key: &str, a: [u8; 3], b: [u8; 3]) -> ImageSource {
    ImageSource::bytes(key.to_owned(), png(96, 64, a, b))
}

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

fn song() -> Lyrics {
    Lyrics::synced([
        LyricLine::new(secs(4.), "Under the paper moon"),
        LyricLine::new(secs(8.), "We kept the lights down low"),
        LyricLine::new(secs(12.), "Every word a little slow").words([
            (secs(12.), "Every"),
            (secs(12.6), "word"),
            (secs(13.2), "a"),
            (secs(13.5), "little"),
            (secs(14.4), "slow"),
        ]),
        LyricLine::new(secs(16.), "And the city sang along"),
        LyricLine::new(secs(20.), "Until the morning came"),
        LyricLine::new(secs(24.), "Under the paper moon"),
    ])
}

struct Board {
    log: Log,
    seek: PlaybackClock,
    area: SharedString,
    shelf: ShelfHandle,
    draft: Draft,
}

impl Board {
    fn new(log: Log) -> Self {
        let mut draft = Draft::default();
        draft.text = "Two photos from today".into();
        for (i, (a, b)) in [([210, 120, 60], [250, 200, 90]), ([40, 110, 190], [120, 200, 230])].into_iter().enumerate()
        {
            let pasted = PastedImage { bytes: png(64, 64, a, b), mime: "image/png".into() };
            draft.attachments.push(Attachment::image(format!("att-{i}"), &pasted));
        }
        Self { log, seek: PlaybackClock::paused(Duration::ZERO), area: "".into(), shelf: ShelfHandle::new(), draft }
    }
}

macro_rules! on {
    ($cx:ident, $ev:ty, |$this:ident, $e:ident| $value:expr $(, $apply:expr)?) => {
        $cx.listener(move |$this: &mut Board, $e: &$ev, _window, cx| {
            let shown = $value;
            $this.log.borrow_mut().push(shown);
            $($apply;)?
            cx.notify();
        })
    };
}

impl Render for Board {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let alice = Person::new("Alice Moreno").image(picture("alice", [200, 90, 120], [240, 180, 140]));
        let bob = Person::new("Bob Stone");
        let now = NowPlaying::new("Paper Moon")
            .subtitle("The Night Shift")
            .artwork(picture("art", [60, 40, 140], [200, 80, 160]))
            .clock(PlaybackClock::paused(secs(72.)))
            .duration(secs(214.))
            .buffered(secs(130.))
            .volume(0.6, false);
        let card = |i: usize| {
            v_flex()
                .gap(px(4.))
                .flex_none()
                .child(image_placeholder().id(format!("card-{i}")).w(px(120.)).h(px(80.)).rounded_md())
                .child(text(format!("Album {i}")))
        };
        let left = v_flex()
            .w(px(420.))
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_center()
                    .child(
                        image(picture("photo", [30, 140, 120], [230, 220, 120]))
                            .id("img-test")
                            .size_hint(200, 100)
                            .w(px(160.))
                            .rounded_lg()
                            .on_load(on!(cx, ImageLoaded, |this, e| format!("loaded:{}x{}", e.width, e.height))),
                    )
                    .child(
                        image(picture("face", [90, 60, 200], [250, 160, 80])).id("circle").size(px(64.)).rounded_full(),
                    )
                    .child(image_placeholder().id("placeholder").w(px(96.)).h(px(64.)).rounded_lg()),
            )
            .child(
                seek_bar("seek", self.seek).duration(Some(secs(100.))).buffered(Some(secs(70.))).show_times().on_seek(
                    on!(
                        cx,
                        Seeked,
                        |this, e| format!("seek:{:?}:{:.0}", e.phase, e.position.as_secs_f64()),
                        if e.phase == SeekPhase::Committed {
                            this.seek = PlaybackClock::paused(e.position)
                        }
                    ),
                ),
            )
            .child(player_bar("player", now.clone()))
            .child(player_bar("mini", now).compact().w(px(300.)))
            .child(
                lyrics_view("lyrics", song(), PlaybackClock::paused(secs(13.3)))
                    .duration(Some(secs(30.)))
                    .w_full()
                    .h(px(240.))
                    .on_follow_change(on!(cx, LyricsFollowChanged, |this, e| format!("follow:{}", e.following)))
                    .on_line_click(on!(cx, LyricClicked, |this, e| format!("line:{:?}", e.line))),
            );
        let right = v_flex()
            .w(px(420.))
            .gap(px(8.))
            .child(
                shelf("shelf", &self.shelf)
                    .arrows(ShelfArrows::Always)
                    .gap(px(12.))
                    .children((0..6).map(card))
                    .on_scroll(on!(cx, ShelfScrolled, |this, e| format!(
                        "shelf:back={}:forward={}",
                        e.can_page_back, e.can_page_forward
                    ))),
            )
            .child(chat_row(
                "m1",
                ChatMessage::received("Are you coming tonight?").position(RunPosition::First).sender(alice.clone()),
            ))
            .child(chat_row(
                "m2",
                ChatMessage::received("The show starts at nine").position(RunPosition::Last).sender(alice.clone()),
            ))
            .child(chat_row("m3", ChatMessage::sent("Wouldn't miss it").position(RunPosition::First)))
            .child(chat_row(
                "m4",
                ChatMessage::sent("Saving you a seat")
                    .position(RunPosition::Last)
                    .reactions([
                        Reaction { glyph: "\u{2764}\u{fe0f}".into(), count: 2, mine: false },
                        Reaction { glyph: "\u{1f44d}".into(), count: 1, mine: true },
                    ])
                    .receipt("Read 8:14 PM"),
            ))
            .child(
                h_flex().w_full().justify_end().child(chat_bubble("\u{1f389}\u{1f389}", BubbleSide::Sent).id("emoji")),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(avatar(alice.clone(), 40.).id("avatar"))
                    .child(avatar(bob.clone(), 40.).id("monogram"))
                    .child(avatar(Person::new("+1 555 0100"), 40.).id("number"))
                    .child(avatar_group([alice, bob, Person::new("Cleo Park")], 40.).id("group")),
            )
            .child(composer("composer", &self.draft).on_event(on!(
                cx,
                ComposerEvent,
                |this, e| format!("composer:{e:?}"),
                this.draft.apply(e)
            )))
            .child(
                text_area("area")
                    .text(self.area.clone())
                    .placeholder("Message")
                    .min_lines(1)
                    .max_lines(4)
                    .submit_on_return()
                    .w(px(300.))
                    .rounded_xl()
                    .on_change(on!(cx, TextChanged, |this, e| format!("area:{}", e.text), this.area = e.text.clone()))
                    .on_submit(on!(cx, TextSubmitted, |this, e| format!("submit:{}", e.text))),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(button("off", "Disabled").disabled(true).on_click(cx.listener(
                        |this: &mut Board, _: &ClickEvent, _, _| this.log.borrow_mut().push("off:click".into()),
                    )))
                    .child(button("on", "Enabled").on_click(cx.listener(|this: &mut Board, _: &ClickEvent, _, _| {
                        this.log.borrow_mut().push("on:click".into())
                    }))),
            );
        h_flex().size_full().p(px(16.)).gap(px(24.)).items_start().child(left).child(right)
    }
}

/// A 400x100 photo, black at both ends, red then green between, in two 200 pt boxes over blue
/// as a file manager's preview lays one out.
struct Fits {
    log: Log,
    path: PathBuf,
}

impl Render for Fits {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let boxed = |id: &'static str, fit: ImageFit| {
            let log = self.log.clone();
            div().size(px(200.)).flex().items_center().justify_center().bg(rgb(0x0000ff)).child(
                image(ImageSource::path(&self.path))
                    .id(id)
                    .fit(fit)
                    .rounded(px(6.))
                    .w_full()
                    .h(px(200.))
                    .on_load(move |_: &ImageLoaded, _, _| log.borrow_mut().push(id.into())),
            )
        };
        h_flex()
            .gap(px(20.))
            .p(px(10.))
            .child(boxed("contain", ImageFit::Contain))
            .child(boxed("cover", ImageFit::Cover))
    }
}

/// A picture with a red edge and a green middle in a box a share of the window's size, over
/// blue: letterboxed by `image`, or in an `image_view`.
struct Whole {
    log: Log,
    path: PathBuf,
    zooms: bool,
    zoom: (u64, ZoomTo),
}

impl Render for Whole {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        let picture = if self.zooms {
            let zoomed = self.log.clone();
            image_view(ImageSource::path(&self.path))
                .id("whole")
                .size_full()
                .zoom(self.zoom.0, self.zoom.1)
                .on_load(move |_: &ImageLoaded, _, _| log.borrow_mut().push("loaded".into()))
                .on_zoom(move |e: &ImageZoomed, _, _| zoomed.borrow_mut().push(format!("fitted:{}", e.fitted)))
                .into_any_element()
        } else {
            image(ImageSource::path(&self.path))
                .id("whole")
                .contain()
                .size_full()
                .on_load(move |_: &ImageLoaded, _, _| log.borrow_mut().push("loaded".into()))
                .into_any_element()
        };
        let layer = div().absolute().top_0().left_0().size_full().flex().items_center().justify_center();
        v_flex().size_full().bg(rgb(0x0000ff)).child(div().h(px(20.)).flex_none()).child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .child(div().flex_1().h_full().min_w_0().relative().child(layer.child(picture))),
        )
    }
}

/// A picture that may not be there yet.
struct Late {
    log: Log,
    source: ImageSource,
    on_screen: bool,
    /// The sides of the places beside it that show the same picture and stay.
    stay: Vec<f32>,
}

impl Render for Late {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let place = |side: f32, of: &str| {
            let (loaded, failed) = (self.log.clone(), self.log.clone());
            let (yes, no) = (format!("{of}loaded"), format!("{of}failed"));
            image(self.source.clone())
                .size(px(side))
                .on_load(move |_: &ImageLoaded, _, _| loaded.borrow_mut().push(yes.clone()))
                .on_error(move |_: &ImageFailed, _, _| failed.borrow_mut().push(no.clone()))
        };
        let stay = self.stay.iter().map(|side| place(*side, &format!("{side} ")));
        div().size_full().children(stay).children(self.on_screen.then(|| place(64., "")))
    }
}

/// Opens [`Late`], once its picture has failed in every place.
fn open_late(source: ImageSource, stay: Vec<f32>) -> (Rig, nd_ui::Entity<Late>) {
    let mut cx = headless();
    let log: Log = Rc::default();
    let places = stay.len() + 1;
    let late = Late { log: log.clone(), source, on_screen: true, stay };
    let (mut window, mut view) = (None, None);
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("late").size(size(px(300.), px(400.)));
            let handle = app.open_window(options, |_, cx| {
                let entity = cx.new(|_| late);
                view = Some(entity.clone());
                entity
            });
            window = Some(handle.id());
        })
    });
    let mut rig = Rig { cx, host, window: window.expect("window"), log, view: Rc::default() };
    rig.settle_until("the failure", |r| r.log.borrow().len() == places);
    (rig, view.expect("view"))
}

/// Opens [`Whole`] in a 400 by 220 window with a picture of `w` by `h`, once it is on screen.
fn open_whole(name: &str, w: u32, h: u32, zooms: bool) -> (Rig, nd_ui::Entity<Whole>) {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("whole-{name}.png"));
    let (ex, ey) = ((w / 8).max(1), (h / 8).max(1));
    image::RgbImage::from_fn(w, h, |x, y| {
        let edge = x < ex || y < ey || x >= w - ex || y >= h - ey;
        if edge { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 255, 0]) }
    })
    .save(&path)
    .expect("png");
    let mut cx = headless();
    let log: Log = Rc::default();
    let (l, mut window, mut view) = (log.clone(), None, None);
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(WindowOptions::main("whole").size(size(px(400.), px(220.))), |_, cx| {
                let entity = cx.new(|_| Whole { log: l, path, zooms, zoom: (0, ZoomTo::Fit) });
                view = Some(entity.clone());
                entity
            });
            window = Some(handle.id());
        })
    });
    let mut rig = Rig { cx, host, window: window.expect("window"), log, view: Rc::default() };
    rig.settle_until("the picture", |r| r.log.borrow().iter().any(|l| l == "loaded"));
    rig.frames(5);
    (rig, view.expect("view"))
}

/// The first and last points with a colour other than the blue behind, down and across the
/// middle of the area under the 20 point bar, and whether each end is the picture's red edge.
fn picture_at(rig: &mut Rig) -> ([f32; 4], bool) {
    let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
    let shot = image::load_from_memory(&capture.png).expect("png").to_rgba8();
    let scale = shot.width() as f32 / 400.;
    let blue = |p: &image::Rgba<u8>| p[2] > 128 && p[0] < 128 && p[1] < 128;
    let red = |p: &image::Rgba<u8>| p[0] > 128 && p[1] < 128 && p[2] < 128;
    let (cx, cy) = ((200. * scale) as u32, (120. * scale) as u32);
    let down: Vec<u32> = (0..shot.height()).filter(|y| !blue(shot.get_pixel(cx, *y))).collect();
    let across: Vec<u32> = (0..shot.width()).filter(|x| !blue(shot.get_pixel(*x, cy))).collect();
    let (top, bottom) = (down[0], down[down.len() - 1]);
    let (left, right) = (across[0], across[across.len() - 1]);
    let whole = red(shot.get_pixel(cx, top + 1))
        && red(shot.get_pixel(cx, bottom - 1))
        && red(shot.get_pixel(left + 1, cy))
        && red(shot.get_pixel(right - 1, cy));
    ([left, top, right + 1, bottom + 1].map(|v| v as f32 / scale), whole)
}

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn settle(cx: &mut HeadlessAppContext, host: &GpuiHost) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
    }
    cx.run_until_parked();
}

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    log: Log,
    view: Rc<RefCell<Option<nd_ui::Entity<Board>>>>,
}

const SIZE: (f32, f32) = (900., 690.);

fn open_with(appearance: WindowAppearance) -> Rig {
    open_in(Preset::current(), appearance)
}

fn open_in(preset: Preset, appearance: WindowAppearance) -> Rig {
    let mut cx = headless();
    let log: Log = Rc::default();
    let view = Rc::new(RefCell::new(None));
    let (l, v) = (log.clone(), view.clone());
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(
                WindowOptions::main("media").title("Media").size(size(px(SIZE.0), px(SIZE.1))),
                |_, cx| {
                    let entity = cx.new(|_| Board::new(l));
                    *v.borrow_mut() = Some(entity.clone());
                    entity
                },
            );
            window = Some(handle.id());
        })
    });
    let mut registry = ThemeRegistry::new(preset);
    let scheme = if matches!(appearance, WindowAppearance::Dark) { Scheme::Dark } else { Scheme::Light };
    registry.set_os(OsTheme { scheme: Some(scheme), ..registry.os().clone() });
    host.backend().set_theme(registry);
    settle(&mut cx, &host);
    Rig { cx, host, window: window.expect("window"), log, view }
}

/// Player bars below the width that keeps their extra controls, in each layout that takes them.
struct NarrowBars;

/// Bar widths in points under the 440 where a full bar drops its trailing controls. The pill
/// drops them under 400, so at 420 it keeps them and loses only its volume slider; the centred
/// and toolbar bars drop them under 560.
const NARROW: [f32; 2] = [360., 420.];

impl Render for NarrowBars {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = NowPlaying::new("A song title long enough to truncate in a narrow bar")
            .subtitle("The Night Shift")
            .artwork(picture("art", [60, 40, 140], [200, 80, 160]))
            .clock(PlaybackClock::paused(secs(72.)))
            .duration(secs(214.))
            .volume(0.6, false);
        let layouts = [
            ("full", TransportLayout::Full),
            ("pill", TransportLayout::Pill),
            ("centered", TransportLayout::Centered),
            ("toolbar", TransportLayout::Toolbar),
        ];
        v_flex().p(px(16.)).gap(px(16.)).children(layouts.into_iter().flat_map(|(name, layout)| {
            let now = now.clone();
            NARROW.into_iter().map(move |w| {
                let id = format!("{name}-{w}");
                player_bar(id.clone(), now.clone())
                    .layout(layout)
                    .accessory(icon_button(format!("{id}.more"), Icon::Ellipsis))
                    .trailing(icon_button(format!("{id}.queue"), Icon::ListMusic))
                    .open_button(icon_button(format!("{id}.open"), Icon::ChevronUp))
                    .w(px(w))
            })
        }))
    }
}

fn open_narrow_bars() -> (HeadlessAppContext, GpuiHost, WindowId) {
    let mut cx = headless();
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app
                .open_window(WindowOptions::main("bars").title("Bars").size(size(px(480.), px(640.))), |_, cx| {
                    cx.new(|_| NarrowBars)
                });
            window = Some(handle.id());
        })
    });
    host.backend().set_theme(ThemeRegistry::new(Preset::current()));
    // A bar learns its width from its first layout and drops controls on the next frame.
    for _ in 0..3 {
        settle(&mut cx, &host);
    }
    (cx, host, window.expect("window"))
}

/// A music app's window with its player bar along the bottom, built as FormalMusic builds it:
/// rating and More beside the song, repeat, shuffle and the queue after the volume.
struct AppBar(TransportLayout);

impl Render for AppBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = NowPlaying::new("Paper Moon")
            .subtitle("The Night Shift")
            .artwork(picture("art", [60, 40, 140], [200, 80, 160]))
            .clock(PlaybackClock::paused(secs(72.)))
            .duration(secs(214.))
            .buffered(secs(130.))
            .volume(0.6, false);
        let bar = player_bar("bar", now)
            .layout(self.0)
            .accessory(icon_button("bar.like", Icon::ThumbsUp))
            .accessory(icon_button("bar.more", Icon::Ellipsis))
            .trailing(icon_button("bar.repeat", Icon::Repeat))
            .trailing(icon_button("bar.shuffle", Icon::Shuffle).checked(true))
            .trailing(icon_button("bar.queue", Icon::ListMusic))
            .open_button(icon_button("bar.open", Icon::ChevronUp))
            .w_full();
        v_flex().size_full().child(div().flex_1()).child(bar)
    }
}

/// The app bar in `layout`, drawn in `preset`, at `width` points.
fn open_app_bar(preset: Preset, appearance: WindowAppearance, layout: TransportLayout, width: f32) -> Rig {
    let mut cx = headless();
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app
                .open_window(WindowOptions::main("bar").title("Bar").size(size(px(width), px(160.))), |_, cx| {
                    cx.new(|_| AppBar(layout))
                });
            window = Some(handle.id());
        })
    });
    let mut registry = ThemeRegistry::new(preset);
    let scheme = if matches!(appearance, WindowAppearance::Dark) { Scheme::Dark } else { Scheme::Light };
    registry.set_os(OsTheme { scheme: Some(scheme), ..registry.os().clone() });
    host.backend().set_theme(registry);
    for _ in 0..3 {
        settle(&mut cx, &host);
    }
    Rig { cx, host, window: window.expect("window"), log: Rc::default(), view: Rc::default() }
}

fn open() -> Rig {
    open_with(WindowAppearance::Light)
}

fn find<'a>(node: &'a SemanticNode, f: &impl Fn(&SemanticNode) -> bool) -> Option<&'a SemanticNode> {
    if f(node) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, f))
}

impl Rig {
    fn node(&self, id: &str) -> SemanticNode {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            find(&tree.root, &|n| n.test_id.as_deref() == Some(id)).cloned().unwrap_or_else(|| panic!("no {id}"))
        })
    }

    fn id(&self, id: &str) -> NodeId {
        self.node(id).id
    }

    fn settle(&mut self) {
        settle(&mut self.cx, &self.host);
    }

    /// Settles until `done`, giving the image workers and wall-clock tweens real time.
    fn settle_until(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        for _ in 0..600 {
            self.settle();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn input(&mut self, inputs: Vec<SyntheticInput>) {
        let window = self.window;
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                for input in &inputs {
                    app.synthesize(window, input).expect("posted");
                }
            })
        });
        self.settle();
    }

    fn at(&self, id: &str, fx: f32, fy: f32) -> Point {
        let b = self.node(id).bounds.unwrap_or_else(|| panic!("{id} laid out"));
        Point { x: b.origin.x + b.size.width * fx, y: b.origin.y + b.size.height * fy }
    }

    /// `fraction` along the seek bar's track, on its bar row. WinUI and libadwaita draw the
    /// position as their slider, whose track stops half its 20 pt thumb in from each end.
    fn on_track(&self, id: &str, fraction: f32) -> Point {
        let inset = if matches!(Preset::current(), Preset::Fluent | Preset::Adwaita) { 10. } else { 0. };
        let b = self.node(id).bounds.unwrap_or_else(|| panic!("{id} laid out"));
        let x = b.origin.x + inset + (b.size.width - 2. * inset) * fraction;
        Point { x, y: b.origin.y + b.size.height * 0.25 }
    }

    fn pointer(&mut self, phase: PointerPhase, at: Point) {
        self.input(vec![SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 }]);
    }

    fn click_point(&mut self, at: Point) {
        let inputs = [PointerPhase::Down, PointerPhase::Up]
            .into_iter()
            .map(|phase| SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 })
            .collect();
        self.input(inputs);
    }

    fn keys(&mut self, keys: &[&'static str]) {
        let inputs = keys.iter().map(|k| SyntheticInput::Key(Keystroke::parse(k).expect("keystroke"))).collect();
        self.input(inputs);
    }

    /// The key repeats: it went down before this and has not been let go.
    fn hold(&mut self, name: &'static str) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        for _ in 0..3 {
            let keystroke = Keystroke::parse(name).expect("keystroke");
            let event = nd_gpui::gpui::KeyDownEvent { keystroke, is_held: true, prefer_character_input: false };
            self.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.dispatch_event(PlatformInput::KeyDown(event), cx);
                });
            });
            self.settle();
        }
    }

    fn wheel(&mut self, at: Point, dx: f32, dy: f32) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        let event = ScrollEvent {
            position: gpoint(gpx(at.x), gpx(at.y)),
            delta: ScrollDelta::Pixels(gpoint(gpx(dx), gpx(dy))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_event(PlatformInput::Scroll(event), cx);
            });
        });
        self.settle();
    }

    fn dispatch(&mut self, input: PlatformInput) {
        let handle = self.host.window_handle(self.window).expect("gpui window");
        self.cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_event(input, cx);
            });
        });
        self.settle();
    }

    /// Draws `n` frames in real time.
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            std::thread::sleep(Duration::from_millis(16));
            self.settle();
        }
    }

    fn perform(&mut self, id: &str, action: SemanticAction) -> Result<(), ActionError> {
        let node = self.id(id);
        let result = self.cx.update(|cx| self.host.update(cx, |app| app.perform(node, &action)));
        self.settle();
        result
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn read<R>(&mut self, f: impl FnOnce(&Board) -> R) -> R {
        let entity = self.view.borrow().clone().expect("view");
        self.host.read(|app| f(entity.read(app)))
    }
}

/// Settling again produces nothing: what the app fed back is no new report.
fn quiet(rig: &mut Rig) {
    rig.settle();
    assert_eq!(rig.take(), Vec::<String>::new(), "no echo after the app applied the value");
}

/// Drops the reports the board makes on its own while it loads (images, the shelf's arrows).
fn opened() -> Rig {
    let mut rig = open();
    rig.settle_until("the test image", |r| r.log.borrow().iter().any(|l| l.starts_with("loaded:")));
    rig.take();
    rig
}

mod media {
    use super::*;

    pub fn seek_bar_drag_scrubs_then_commits_once() {
        let mut rig = opened();
        let (from, to) = (rig.on_track("seek", 0.1), rig.on_track("seek", 0.5));
        rig.pointer(PointerPhase::Down, from);
        rig.pointer(PointerPhase::Move, to);
        assert_eq!(rig.node("seek").value.as_deref(), Some("0:50 of 1:40"), "the bar shows the drag");
        rig.pointer(PointerPhase::Up, to);
        assert_eq!(rig.take(), ["seek:Scrubbing:10", "seek:Scrubbing:50", "seek:Committed:50"]);
        assert_eq!(rig.read(|b| b.seek.position), secs(50.));
        quiet(&mut rig);
        rig.keys(&["right"]);
        assert_eq!(rig.take(), ["seek:Committed:55"], "an arrow key steps from what is shown");
        rig.keys(&["left", "left"]);
        assert_eq!(rig.take(), ["seek:Committed:50", "seek:Committed:45"]);
        quiet(&mut rig);
    }

    /// A wide picture in a square box: `Contain` shows all of it between bands of what is
    /// behind, `Cover` fills the box with its middle, neither one stretched.
    pub fn image_fit_letterboxes_and_crops() {
        if crate::common::no_captures() {
            return;
        }
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bands.jpg");
        image::RgbImage::from_fn(400, 100, |x, _| match x {
            0..100 | 300.. => image::Rgb([0, 0, 0]),
            100..200 => image::Rgb([255, 0, 0]),
            _ => image::Rgb([0, 255, 0]),
        })
        .save(&path)
        .expect("jpg");
        let mut cx = headless();
        let log: Log = Rc::default();
        let l = log.clone();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let handle = app.open_window(WindowOptions::main("fit").size(size(px(440.), px(220.))), |_, cx| {
                    cx.new(|_| Fits { log: l, path })
                });
                window = Some(handle.id());
            })
        });
        let window = window.expect("window");
        let mut rig = Rig { cx, host, window, log, view: Rc::default() };
        rig.settle_until("both pictures", |r| r.log.borrow().len() >= 2);
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(10));
            rig.settle();
        }
        let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
        let shot = image::load_from_memory(&capture.png).expect("png").to_rgba8();
        let scale = shot.width() as f32 / 440.;
        let at = |id: &str, fx: f32, fy: f32| {
            let b = rig.node(id).bounds.expect("laid out");
            let (x, y) = (b.origin.x + b.size.width * fx, b.origin.y + b.size.height * fy);
            let p = shot.get_pixel((x * scale) as u32, (y * scale) as u32);
            [p[0], p[1], p[2]]
        };
        let is = |p: [u8; 3], c: [u8; 3]| p.iter().zip(c).all(|(a, b)| (i16::from(*a) - i16::from(b)).abs() < 40);
        let (blue, red, green, black) = ([0, 0, 255], [255, 0, 0], [0, 255, 0], [0, 0, 0]);
        // Contain: the 4:1 picture is 50 tall in the 200 box, centred.
        assert!(is(at("contain", 0.5, 0.1), blue), "a band above the picture: {:?}", at("contain", 0.5, 0.1));
        assert!(is(at("contain", 0.5, 0.9), blue), "and below it: {:?}", at("contain", 0.5, 0.9));
        assert!(is(at("contain", 0.05, 0.5), black), "its whole width shows: {:?}", at("contain", 0.05, 0.5));
        assert!(is(at("contain", 0.4, 0.5), red) && is(at("contain", 0.6, 0.5), green), "in order");
        // Cover: the picture is 800 wide at the box's height, the box its middle 200.
        assert!(is(at("cover", 0.25, 0.1), red), "the middle's left half, edge to edge: {:?}", at("cover", 0.25, 0.1));
        assert!(is(at("cover", 0.75, 0.9), green), "and its right half: {:?}", at("cover", 0.75, 0.9));
        assert!(is(at("cover", 0.02, 0.5), red), "no black bars: the sides are cut: {:?}", at("cover", 0.02, 0.5));
    }

    /// A picture in a box that is a share of a flexible one shows whole, whatever its shape.
    pub fn a_contained_picture_is_whole_in_a_box_sized_in_shares() {
        if crate::common::no_captures() {
            return;
        }
        for (name, w, h) in [("tall", 300, 1200), ("wide", 1200, 200), ("photo", 800, 600)] {
            let (mut rig, _) = open_whole(name, w, h, false);
            let ([left, top, right, bottom], whole) = picture_at(&mut rig);
            assert!(whole, "{name} is cut: {left} {top} {right} {bottom}");
            let shown = (right - left) / (bottom - top);
            assert!((shown / (w as f32 / h as f32) - 1.).abs() < 0.06, "{name} keeps its shape: {shown}");
        }
    }

    pub fn an_image_view_opens_whole_and_never_enlarged() {
        if crate::common::no_captures() {
            return;
        }
        for (name, w, h) in [("tall", 300, 1200), ("wide", 1200, 200), ("photo", 800, 600), ("tiny", 40, 24)] {
            let (mut rig, _) = open_whole(name, w, h, true);
            let ([left, top, right, bottom], whole) = picture_at(&mut rig);
            assert!(whole, "{name} is cut: {left} {top} {right} {bottom}");
            let shown = (right - left) / (bottom - top);
            assert!((shown / (w as f32 / h as f32) - 1.).abs() < 0.06, "{name} keeps its shape: {shown}");
            assert!((left + right - 400.).abs() <= 2. && (top + bottom - 240.).abs() <= 2., "{name} is centred");
            assert!(right - left <= w as f32 && bottom - top <= h as f32, "{name} is not enlarged");
        }
    }

    pub fn an_image_view_zooms_about_the_pointer_and_pans() {
        let (mut rig, view) = open_whole("zoom", 1600, 800, true);
        let value = |rig: &Rig| rig.node("whole").value.unwrap_or_default();
        let percent = |rig: &Rig| value(rig).trim_end_matches('%').parse::<f32>().expect("a percentage");
        let fit = percent(&rig);
        let centre = rig.at("whole", 0.5, 0.5);
        let double = |rig: &mut Rig, at: Point| {
            let click =
                |phase, click_count| SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count };
            rig.input(vec![
                click(PointerPhase::Down, 1),
                click(PointerPhase::Up, 1),
                click(PointerPhase::Down, 2),
                click(PointerPhase::Up, 2),
            ]);
            rig.frames(20);
        };
        double(&mut rig, centre);
        assert_eq!(value(&rig), "100%");
        double(&mut rig, centre);
        assert_eq!(percent(&rig), fit, "and back to the whole picture");

        let pinch = |rig: &mut Rig, phase, delta| {
            let position = gpoint(gpx(centre.x), gpx(centre.y));
            rig.dispatch(PlatformInput::Pinch(nd_gpui::gpui::PinchEvent {
                position,
                delta,
                modifiers: Default::default(),
                phase,
            }));
        };
        pinch(&mut rig, TouchPhase::Started, 0.);
        pinch(&mut rig, TouchPhase::Moved, -0.5);
        assert!(percent(&rig) < fit, "it gives a little below the fit");
        pinch(&mut rig, TouchPhase::Ended, 0.);
        rig.frames(20);
        assert_eq!(percent(&rig), fit, "and springs back");
        pinch(&mut rig, TouchPhase::Started, 0.);
        pinch(&mut rig, TouchPhase::Moved, 1.);
        pinch(&mut rig, TouchPhase::Ended, 0.);
        assert!((percent(&rig) - fit * 2.).abs() <= 1.);

        // The app's own steps.
        for to in [ZoomTo::In, ZoomTo::Out, ZoomTo::Actual, ZoomTo::Fit, ZoomTo::Actual] {
            rig.host.job(|app| {
                view.update(app, |v, cx| {
                    v.zoom = (v.zoom.0 + 1, to);
                    cx.notify();
                })
            });
            rig.frames(20);
        }
        assert_eq!(value(&rig), "100%");

        if crate::common::no_captures() {
            return;
        }
        // In the middle there is no edge in sight; a drag to the right shows the left one.
        let ([left, ..], whole) = picture_at(&mut rig);
        assert!(!whole && left == 0., "the picture fills the view: {left}");
        let to = Point { x: centre.x + 190., y: centre.y };
        for _ in 0..12 {
            rig.input(vec![SyntheticInput::Drag { from: Point { x: 6., ..centre }, to, steps: 6 }]);
        }
        rig.frames(60);
        let ([left, ..], _) = picture_at(&mut rig);
        assert!(left == 0., "and stops at its edge: {left}");
        let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
        let shot = image::load_from_memory(&capture.png).expect("png").to_rgba8();
        assert!(shot.get_pixel(4, shot.height() / 2)[0] > 200, "the left edge is red");
        rig.wheel(centre, -4000., 0.);
        rig.frames(60);
        let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
        let shot = image::load_from_memory(&capture.png).expect("png").to_rgba8();
        assert!(shot.get_pixel(shot.width() - 5, shot.height() / 2)[0] > 200, "two fingers reach the right one");
        assert!(rig.take().iter().any(|l| l == "fitted:false"));
    }

    /// A picture whose load failed shows once it can be read, with nothing else changed on screen.
    pub fn a_picture_that_failed_is_asked_for_again() {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("late.png");
        let _ = std::fs::remove_file(&path);
        let (mut rig, _) = open_late(ImageSource::path(&path), Vec::new());
        std::fs::write(&path, png(8, 8, [0, 255, 0], [0, 255, 0])).expect("png");
        rig.settle_until("the picture", |r| {
            r.cx.advance_clock(Duration::from_millis(100));
            r.log.borrow().len() > 1
        });
        assert_eq!(*rig.log.borrow(), ["failed", "loaded"]);
    }

    /// The clock of the window runs ahead of the pipeline's, so the place asks before its wait is over.
    pub fn a_place_that_stays_does_not_cut_a_wait_short() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}/a.png", server.local_addr().expect("a port"));
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for line in server.incoming() {
                drop(line);
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        let (mut rig, _) = open_late(ImageSource::url(url), Vec::new());
        rig.settle_until("the second fetch", |r| {
            r.cx.advance_clock(Duration::from_millis(100));
            asked.load(Ordering::SeqCst) == 2
        });
        // The third one is four seconds away.
        let second = std::time::Instant::now();
        while second.elapsed() < Duration::from_millis(2500) {
            rig.cx.advance_clock(Duration::from_secs(1));
            rig.settle();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// Its server hangs up twice on each size, after which it is left alone for four seconds. The
    /// clock of the window stands still, so nothing but its return asks for it, and the places that
    /// stay on screen, one of its size and one larger, show it only if they hear of that.
    pub fn a_picture_that_was_not_answered_is_fetched_when_it_comes_back_on_screen() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        // The downloads of an earlier run stay in the cache.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("a time").as_nanos();
        let url = format!("http://{}/{now}.png", server.local_addr().expect("a port"));
        let asked = Arc::new(AtomicUsize::new(0));
        let is_up = Arc::new(AtomicBool::new(false));
        let (count, answers) = (asked.clone(), is_up.clone());
        std::thread::spawn(move || {
            for line in server.incoming() {
                let mut line = line.expect("a connection");
                let _ = line.read(&mut [0; 4096]);
                count.fetch_add(1, Ordering::SeqCst);
                if answers.load(Ordering::SeqCst) {
                    let _ = line.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                    let _ = line.write_all(&png(8, 8, [0, 255, 0], [0, 255, 0]));
                }
            }
        });
        let (mut rig, view) = open_late(ImageSource::url(url), vec![64., 200.]);
        rig.settle_until("the second fetch of both sizes", |r| {
            r.cx.advance_clock(Duration::from_millis(100));
            asked.load(Ordering::SeqCst) == 4
        });
        let show = |rig: &mut Rig, on_screen: bool| {
            rig.cx.update(|cx| {
                rig.host.update(cx, |app| {
                    view.update(app, |late, cx| {
                        late.on_screen = on_screen;
                        cx.notify();
                    })
                })
            });
            rig.settle();
        };
        show(&mut rig, false);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(asked.load(Ordering::SeqCst), 4);
        is_up.store(true, Ordering::SeqCst);
        show(&mut rig, true);
        for place in ["loaded", "64 loaded", "200 loaded"] {
            rig.settle_until(place, |r| r.log.borrow().iter().any(|l| l == place));
        }
    }

    pub fn image_placeholder_has_its_final_size_and_loads_once() {
        let mut rig = open();
        let b = rig.node("img-test").bounds.expect("laid out");
        assert_eq!((b.size.width, b.size.height), (160., 80.), "the size hint shapes the placeholder");
        rig.settle_until("the test image", |r| r.log.borrow().iter().any(|l| l.starts_with("loaded:")));
        let b = rig.node("img-test").bounds.expect("laid out");
        assert_eq!((b.size.width, b.size.height), (160., 80.), "the decoded image keeps the placeholder's box");
        for _ in 0..5 {
            rig.settle();
        }
        let loaded: Vec<String> = rig.take().into_iter().filter(|l| l.starts_with("loaded:")).collect();
        assert_eq!(loaded, ["loaded:96x64"], "one report per load");
        let p = rig.node("placeholder").bounds.expect("laid out");
        assert_eq!((p.size.width, p.size.height), (96., 64.));
    }

    pub fn lyrics_wheel_stops_following_and_resync_resumes() {
        let mut rig = opened();
        let centre = rig.at("lyrics", 0.5, 0.5);
        rig.wheel(centre, 0., -40.);
        rig.wheel(centre, 0., -40.);
        assert_eq!(rig.take(), ["follow:false"], "one report however far the user scrolls");
        let b = rig.node("lyrics").bounds.expect("laid out");
        let button = Point { x: b.origin.x + b.size.width - 12. - 22., y: b.origin.y + b.size.height - 12. - 16. };
        rig.click_point(button);
        assert_eq!(rig.take(), ["follow:true"]);
        quiet(&mut rig);
    }

    struct Doors {
        handle: ShelfHandle,
        pressed: Rc<std::cell::Cell<usize>>,
        per_view: Rc<std::cell::Cell<usize>>,
        auto: bool,
    }
    impl Render for Doors {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use nd_components::ButtonExt;
            let mut c = nd_components::carousel("doors", &self.handle).height(160.).per_view(self.per_view.get());
            if self.auto {
                c = c.auto_advance(Duration::from_secs(5));
            }
            c.children((0..6).map(|i| {
                let pressed = self.pressed.clone();
                div().size_full().child(
                    button(format!("open-{i}"), "")
                        .tooltip("Open picture")
                        .borderless()
                        .focusable()
                        .size_full()
                        .on_click(move |_: &ClickEvent, _, _| pressed.set(pressed.get() + 1)),
                )
            }))
        }
    }
    fn doors(
        per_view: usize,
        auto: bool,
    ) -> (Rig, ShelfHandle, Rc<std::cell::Cell<usize>>, Rc<std::cell::Cell<usize>>) {
        let mut cx = headless();
        let (handle, pressed) = (ShelfHandle::new(), Rc::new(std::cell::Cell::new(0)));
        let per_view = Rc::new(std::cell::Cell::new(per_view));
        let (h, p, v) = (handle.clone(), pressed.clone(), per_view.clone());
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("doors").size(size(px(900.), px(240.)));
                window = Some(
                    app.open_window(options, |_, cx| cx.new(|_| Doors { handle: h, pressed: p, per_view: v, auto }))
                        .id(),
                );
            })
        });
        let mut rig = Rig { cx, host, window: window.unwrap(), log: Rc::default(), view: Rc::default() };
        let win = rig.host.window_handle(rig.window).unwrap();
        rig.cx.update_window(win, |_, window, _| window.activate_window()).unwrap();
        rig.settle();
        (rig, handle, pressed, per_view)
    }
    fn focus_door(rig: &mut Rig, id: &str) {
        let window = rig.window;
        rig.cx.update(|cx| rig.host.update(cx, |app| assert!(app.focus_id(window, id))));
        rig.settle();
    }

    pub fn carousel_drag_does_not_press_the_slide() {
        let (mut rig, handle, pressed, _) = doors(1, false);
        rig.input(vec![SyntheticInput::Drag {
            from: Point { x: 800., y: 80. },
            to: Point { x: 200., y: 80. },
            steps: 6,
        }]);
        rig.settle_until("the drag pages", |_| handle.offset() >= 900. && handle.offset() % 900. == 0.);
        assert_eq!(pressed.get(), 0);
        rig.click_point(Point { x: 200., y: 80. });
        rig.settle();
        assert_eq!(pressed.get(), 1);
    }

    pub fn carousel_stops_at_both_ends() {
        let (mut rig, handle, _, _) = doors(1, false);
        focus_door(&mut rig, "doors");
        for (key, x) in [("left", 0.), ("end", 4500.), ("right", 4500.), ("home", 0.)] {
            rig.keys(&[key]);
            rig.settle_until(key, |_| handle.offset() == x);
            std::thread::sleep(Duration::from_millis(220));
            rig.settle();
            assert_eq!(handle.offset(), x);
        }
    }

    pub fn carousel_follows_the_focus_into_a_slide() {
        let (mut rig, handle, _, _) = doors(1, false);
        focus_door(&mut rig, "open-0");
        rig.keys(&["tab"]);
        rig.settle_until("the second slide shows", |_| handle.current_page() == 1);
        for page in [2, 3] {
            rig.keys(&["right"]);
            rig.settle();
            assert_eq!(rig.host.read(|app| app.focused(rig.window)), Some(rig.id("doors")));
            rig.settle_until("the carousel keeps keyboard focus", |_| handle.current_page() == page);
        }
    }

    pub fn carousel_waits_while_a_dot_has_the_focus() {
        let (mut rig, handle, _, _) = doors(1, true);
        rig.cx.advance_clock(Duration::from_millis(5500));
        rig.settle_until("it advances", |_| handle.offset() == 900.);
        focus_door(&mut rig, "doors-page-1");
        rig.cx.advance_clock(Duration::from_millis(5500));
        rig.settle();
        std::thread::sleep(Duration::from_millis(300));
        rig.settle();
        assert_eq!(handle.current_page(), 1);
    }

    pub fn carousel_keeps_its_page_when_per_view_changes() {
        let (mut rig, handle, _, per_view) = doors(2, false);
        handle.scroll_to_item(1);
        rig.cx.update(|cx| rig.host.update(cx, |app| app.refresh_window(rig.window)));
        rig.settle_until("page 1 of two per view", |_| handle.offset() == 450.);
        per_view.set(3);
        rig.cx.update(|cx| rig.host.update(cx, |app| app.refresh_window(rig.window)));
        rig.settle_until("page 1 of three per view", |_| handle.offset() == 300.);
    }

    enum Part {
        Button,
        Checkbox,
        Slider,
    }
    struct Parts {
        handle: ShelfHandle,
        hits: Rc<std::cell::Cell<usize>>,
        part: Part,
        width: Rc<std::cell::Cell<f32>>,
        hidden: Rc<std::cell::Cell<bool>>,
        auto: bool,
    }
    impl Render for Parts {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut c = nd_components::carousel("parts", &self.handle).height(160.);
            if self.auto {
                c = c.auto_advance(Duration::from_secs(5));
            }
            let slides: Vec<AnyElement> = (0..4)
                .map(|i| {
                    let hits = self.hits.clone();
                    let hit = move || hits.set(hits.get() + 1);
                    let part = match self.part {
                        Part::Button => button(format!("part-{i}"), "Open")
                            .size_full()
                            .on_click(move |_: &ClickEvent, _, _| hit())
                            .into_any_element(),
                        Part::Checkbox => nd_components::checkbox(format!("part-{i}"), "Keep")
                            .on_toggle(move |_, _, _| hit())
                            .into_any_element(),
                        Part::Slider => nd_components::slider(format!("part-{i}"), 0.5)
                            .w(px(300.))
                            .on_change(move |_, _, _| hit())
                            .into_any_element(),
                    };
                    div().size_full().child(part).into_any_element()
                })
                .collect();
            let mut root = div().w(px(self.width.get()));
            if self.hidden.get() {
                root = root.hidden();
            }
            root.child(c.children(slides))
        }
    }
    struct Opened {
        rig: Rig,
        handle: ShelfHandle,
        hits: Rc<std::cell::Cell<usize>>,
        width: Rc<std::cell::Cell<f32>>,
        hidden: Rc<std::cell::Cell<bool>>,
    }
    fn parts(part: Part, auto: bool) -> Opened {
        let mut cx = headless();
        let handle = ShelfHandle::new();
        let hits = Rc::new(std::cell::Cell::new(0));
        let width = Rc::new(std::cell::Cell::new(900.));
        let hidden = Rc::new(std::cell::Cell::new(false));
        let view = Parts {
            handle: handle.clone(),
            hits: hits.clone(),
            part,
            width: width.clone(),
            hidden: hidden.clone(),
            auto,
        };
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("parts").size(size(px(900.), px(240.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| view)).id());
            })
        });
        let mut rig = Rig { cx, host, window: window.unwrap(), log: Rc::default(), view: Rc::default() };
        let win = rig.host.window_handle(rig.window).unwrap();
        rig.cx.update_window(win, |_, window, _| window.activate_window()).unwrap();
        rig.settle();
        Opened { rig, handle, hits, width, hidden }
    }
    fn redraw(rig: &mut Rig) {
        rig.cx.update(|cx| rig.host.update(cx, |app| app.refresh_window(rig.window)));
    }
    fn wobble(rig: &mut Rig, from: Point) {
        rig.input(vec![SyntheticInput::Drag { from, to: Point { x: from.x + 1., y: from.y }, steps: 1 }]);
        rig.settle();
    }

    pub fn a_finger_tap_presses_a_slide_button() {
        use nd_gpui::gpui::{TouchEvent, TouchId};
        let mut o = parts(Part::Button, false);
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            o.rig.dispatch(PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: gpoint(gpx(200.), gpx(80.)),
                ..Default::default()
            }));
        }
        assert_eq!(o.hits.get(), 1);
    }

    pub fn r2_a_click_that_moves_one_pixel_presses_the_slide() {
        let mut o = parts(Part::Button, false);
        wobble(&mut o.rig, Point { x: 200., y: 80. });
        assert_eq!(o.hits.get(), 1, "the button under a click that moved 1 px");
    }
    pub fn r2_a_click_that_moves_one_pixel_presses_a_dot() {
        let mut o = parts(Part::Button, false);
        let at = o.rig.at("parts-page-2", 0.5, 0.5);
        wobble(&mut o.rig, at);
        std::thread::sleep(Duration::from_millis(300));
        o.rig.settle();
        assert_eq!(o.handle.current_page(), 2, "the dot under a click that moved 1 px");
    }
    pub fn r2_a_drag_does_not_toggle_the_checkbox_it_starts_on() {
        let mut o = parts(Part::Checkbox, false);
        let from = o.rig.at("part-0", 0.5, 0.5);
        o.rig.input(vec![SyntheticInput::Drag { from, to: Point { x: from.x - 12., y: from.y }, steps: 3 }]);
        o.rig.settle();
        assert_eq!(o.hits.get(), 0, "the checkbox under a drag, at offset {}", o.handle.offset());
    }
    pub fn r2_a_slider_in_a_slide_does_not_drag_the_carousel() {
        let mut o = parts(Part::Slider, false);
        let (from, to) = (o.rig.at("part-0", 0.9, 0.5), o.rig.at("part-0", 0.1, 0.5));
        o.rig.input(vec![SyntheticInput::Drag { from, to, steps: 6 }]);
        std::thread::sleep(Duration::from_millis(300));
        o.rig.settle();
        println!("slider: {} changes, page {}, offset {}", o.hits.get(), o.handle.current_page(), o.handle.offset());
        assert!(o.hits.get() > 0);
        assert_eq!(o.handle.offset(), 0., "a slider drag moved the carousel");
    }
    pub fn r2_a_resize_during_the_glide_keeps_the_page_asked_for() {
        let mut o = parts(Part::Button, false);
        o.handle.page(1);
        redraw(&mut o.rig);
        o.rig.cx.update(|cx| {
            o.rig.host.pump(cx);
            o.rig.host.draw(cx);
        });
        println!("glide: offset {} page {}", o.handle.offset(), o.handle.current_page());
        o.width.set(600.);
        redraw(&mut o.rig);
        for _ in 0..60 {
            o.rig.settle();
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("after: offset {} page {}", o.handle.offset(), o.handle.current_page());
        assert_eq!(o.handle.offset() % 600., 0.);
        assert_eq!(o.handle.current_page(), 1);
    }
    pub fn r2_a_resize_during_a_drag_ends_on_a_page() {
        let mut o = parts(Part::Button, false);
        let handle = o.rig.host.window_handle(o.rig.window).unwrap();
        let send = |rig: &mut Rig, events: Vec<PlatformInput>| {
            rig.cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    for e in events {
                        window.dispatch_event(e, cx);
                    }
                });
            });
            rig.settle();
        };
        use nd_gpui::gpui::{MouseButton as B, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
        let to = |x: f32| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position: gpoint(gpx(x), gpx(80.)),
                pressed_button: Some(B::Left),
                modifiers: Modifiers::default(),
            })
        };
        send(
            &mut o.rig,
            vec![
                PlatformInput::MouseDown(MouseDownEvent {
                    button: B::Left,
                    position: gpoint(gpx(500.), gpx(80.)),
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                to(450.),
                to(400.),
            ],
        );
        o.width.set(600.);
        redraw(&mut o.rig);
        o.rig.settle();
        send(&mut o.rig, vec![to(300.), to(100.)]);
        send(
            &mut o.rig,
            vec![PlatformInput::MouseUp(MouseUpEvent {
                button: B::Left,
                position: gpoint(gpx(100.), gpx(80.)),
                modifiers: Modifiers::default(),
                click_count: 1,
            })],
        );
        std::thread::sleep(Duration::from_millis(300));
        o.rig.settle();
        println!("drag: offset {} page {}", o.handle.offset(), o.handle.current_page());
        assert_eq!(o.handle.offset() % 600., 0.);
        assert_eq!(o.hits.get(), 0);
    }
    pub fn r2_a_hidden_carousel_does_not_advance() {
        let mut o = parts(Part::Button, true);
        o.hidden.set(true);
        redraw(&mut o.rig);
        o.rig.settle();
        o.rig.cx.advance_clock(Duration::from_millis(5500));
        for _ in 0..40 {
            o.rig.settle();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(o.handle.current_page(), 0, "it advanced while hidden");
    }

    pub fn carousel_keys_dots_and_drag() {
        struct Photos(ShelfHandle);
        impl Render for Photos {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                v_flex().w_full().px(px(24.)).child(
                    nd_components::carousel("photos", &self.0)
                        .bleed(24.)
                        .height(160.)
                        .peek(0.1)
                        .looping(true)
                        .children((0..4).map(|i| div().id(format!("slide-{i}")).size_full())),
                )
            }
        }
        let mut cx = headless();
        let handle = ShelfHandle::new();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("photos").size(size(px(448.), px(240.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| Photos(handle.clone()))).id());
            })
        });
        let window = window.unwrap();
        let mut rig = Rig { cx, host, window, log: Rc::default(), view: Rc::default() };
        rig.settle();
        assert_eq!(rig.node("photos").bounds.unwrap().size.width, 448.);
        assert_eq!(rig.node("slide-0").bounds.unwrap().origin.x, 44.);
        assert_eq!(rig.node("slide-0").bounds.unwrap().size.width, 360.);
        let dot = rig.node("photos-page-1").bounds.unwrap();
        rig.click_point(Point { x: dot.origin.x + 12., y: dot.origin.y + 12. });
        rig.settle_until("second picture", |_| handle.offset() == 360.);
        rig.keys(&["end"]);
        rig.settle_until("last picture", |_| handle.offset() == 1080.);
        let last_stop = |rig: &Rig, width: f32| {
            let track = rig.node("photos").bounds.unwrap();
            let slide = rig.node("slide-3").bounds.unwrap();
            assert_eq!((track.origin.x, track.size.width), (0., width));
            assert_eq!(slide.origin.x + slide.size.width / 2., width / 2.);
            assert_eq!(handle.current_page(), 3);
        };
        last_stop(&rig, 448.);
        let win = rig.host.window_handle(window).unwrap();
        for width in [348., 648., 448.] {
            rig.cx
                .update_window(win, |_, window, cx| {
                    window.resize(nd_gpui::gpui::size(gpx(width), gpx(240.)));
                    window.bounds_changed(cx);
                })
                .unwrap();
            rig.settle();
            last_stop(&rig, width);
        }
        for (key, x) in [("right", 0.), ("left", 1080.), ("home", 0.)] {
            rig.keys(&[key]);
            rig.settle_until(key, |_| handle.offset() == x);
        }
        rig.input(vec![SyntheticInput::Drag {
            from: Point { x: 440., y: 80. },
            to: Point { x: 100., y: 80. },
            steps: 6,
        }]);
        rig.settle_until("drag past halfway", |_| [360., 720., 1080.].contains(&handle.offset()));
    }

    pub fn shelf_arrow_pages() {
        let mut rig = opened();
        let handle = rig.read(|b| b.shelf.clone());
        assert_eq!(handle.offset(), 0.);
        assert!(handle.can_page_forward(), "six cards overflow the shelf");
        let b = rig.node("shelf").bounds.expect("laid out");
        let forward = Point { x: b.origin.x + b.size.width - 8. - 16., y: b.origin.y + b.size.height / 2. };
        rig.click_point(forward);
        let glide = handle.clone();
        rig.settle_until("the page glide", move |_| glide.offset() == 264.);
        assert!(handle.can_page_back());
        assert_eq!(handle.offset(), 264., "a page is the viewport less one card, snapped to a card edge");
        assert_eq!(rig.take(), ["shelf:back=true:forward=true"], "reported once, when it could page back");
    }

    pub fn text_area_return_submits_and_shift_return_breaks() {
        let mut rig = opened();
        rig.click_point(rig.at("area", 0.5, 0.5));
        rig.keys(&["h", "i"]);
        assert_eq!(rig.take(), ["area:h", "area:hi"]);
        let before = rig.node("area").bounds.expect("laid out").size.height;
        rig.keys(&["enter"]);
        assert_eq!(rig.take(), ["submit:hi"], "Return sends and inserts nothing");
        rig.keys(&["shift-enter", "x"]);
        assert_eq!(rig.take(), ["area:hi\n", "area:hi\nx"]);
        rig.settle();
        let after = rig.node("area").bounds.expect("laid out").size.height;
        assert!(after > before, "the area grew with its second line ({before} -> {after})");
        quiet(&mut rig);
    }

    /// On macOS the send button sits inside the field at its trailing bottom corner, as the
    /// composer lays it out (a button's own position and inset reach GPUI). WinUI and libadwaita
    /// send from a button after the emoji button, on the field's bottom line.
    pub fn composer_send_sits_where_the_preset_puts_it() {
        let rig = opened();
        let field = rig.node("composer.field").bounds.expect("field laid out");
        let send = rig.node("composer.send").bounds.expect("send laid out");
        let (fr, fb) = (field.origin.x + field.size.width, field.origin.y + field.size.height);
        let (sr, sb) = (send.origin.x + send.size.width, send.origin.y + send.size.height);
        if Preset::current() == Preset::MacOs {
            assert!(send.origin.x > field.origin.x && sr <= fr + 0.5, "send {send:?} inside field {field:?} across");
            assert!(
                send.origin.y >= field.origin.y - 0.5 && sb <= fb + 0.5,
                "send {send:?} inside field {field:?} down"
            );
            assert!(fr - sr < 8., "send hugs the trailing edge ({} px in)", fr - sr);
        } else {
            let emoji = rig.node("composer.emoji").bounds.expect("emoji laid out");
            let er = emoji.origin.x + emoji.size.width;
            assert!(
                emoji.origin.x >= fr && send.origin.x >= er,
                "field {field:?}, emoji {emoji:?}, then send {send:?}"
            );
            assert!((sb - fb).abs() <= 0.5, "send {send:?} on the field's bottom line {field:?}");
            assert!(send.origin.x - er <= 10., "send follows the emoji button ({} px after)", send.origin.x - er);
        }
    }

    /// Where the platform has no emoji picker (Linux), the composer's button opens nd's at the
    /// caret: typing searches without reaching the field, Return inserts the top hit at the
    /// caret, the pick is kept as recent, and Escape closes it so keys reach the field again.
    pub fn emoji_picker_searches_and_inserts_at_the_caret() {
        if !cfg!(target_os = "linux") {
            println!("skipped: the platform's own picker opens here");
            return;
        }
        let state = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("emoji-state");
        let _ = std::fs::remove_dir_all(&state);
        // SAFETY: the harness runs tests one after another on this thread, before any picker
        // reads the variable.
        unsafe { std::env::set_var("XDG_STATE_HOME", &state) };
        let edited = |rig: &Rig| {
            rig.log.borrow().iter().rev().find(|l| l.starts_with("composer:Edited")).cloned().unwrap_or_default()
        };
        for preset in [Preset::Adwaita, Preset::Fluent] {
            let mut rig = open_in(preset, WindowAppearance::Light);
            rig.settle_until("the board's images", |r| r.log.borrow().iter().any(|l| l.starts_with("loaded:")));
            rig.click_point(rig.at("composer.field", 0.5, 0.5));
            rig.keys(&["end", "space"]);
            rig.click_point(rig.at("composer.emoji", 0.5, 0.5));
            assert!(rig.log.borrow().iter().any(|l| l == "composer:EmojiPicker"), "the button asked for the picker");
            rig.keys(&["c", "a", "t"]);
            assert_eq!(edited(&rig), "composer:Edited(\"Two photos from today \")", "the search took the keys");
            if !crate::common::no_captures() {
                let png = rig.host.job(|app| app.capture(rig.window)).expect("capture").png;
                let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("emoji-picker-{preset:?}.png"));
                std::fs::write(&out, png).expect("write capture");
                println!("picker capture: {}", out.display());
            }
            let sent = |rig: &Rig| rig.log.borrow().iter().filter(|l| l.starts_with("composer:Sen")).count();
            let before = sent(&rig);
            rig.hold("enter");
            assert_eq!(edited(&rig), "composer:Edited(\"Two photos from today \")", "a held Return picks nothing");
            rig.keys(&["enter"]);
            rig.hold("enter");
            assert_eq!(sent(&rig), before, "held after the pick, it sends nothing");
            assert_eq!(
                edited(&rig),
                "composer:Edited(\"Two photos from today \u{1f408}\")",
                "the cat went in at the caret"
            );
            rig.keys(&["x"]);
            assert_eq!(
                edited(&rig),
                "composer:Edited(\"Two photos from today \u{1f408}x\")",
                "closed: keys reach the field"
            );
            let saved = std::fs::read_to_string(state.join("nd/emoji-recents")).expect("recents saved");
            assert!(saved.lines().any(|l| l == "\u{1f408}"), "{saved}");
            rig.click_point(rig.at("composer.emoji", 0.5, 0.5));
            rig.keys(&["escape", "y"]);
            assert_eq!(edited(&rig), "composer:Edited(\"Two photos from today \u{1f408}xy\")", "escape closed it");
            let before = sent(&rig);
            rig.keys(&["enter"]);
            rig.hold("enter");
            assert_eq!(sent(&rig), before + 1, "{preset:?}: Return held down sends once");
        }
    }

    /// The composer's button opens nd's picker above itself, not at the caret: a press just over
    /// the button lands in the picker, which stays open and takes the keys.
    pub fn emoji_picker_opens_above_its_button() {
        if !cfg!(target_os = "linux") {
            println!("skipped: the platform's own picker opens here");
            return;
        }
        let edited = |rig: &Rig| {
            rig.log.borrow().iter().rev().find(|l| l.starts_with("composer:Edited")).cloned().unwrap_or_default()
        };
        let mut rig = open();
        rig.click_point(rig.at("composer.field", 0.5, 0.5));
        rig.keys(&["ctrl-home"]);
        let field = rig.node("composer.field").bounds.expect("field laid out");
        let emoji = rig.node("composer.emoji").bounds.expect("emoji laid out");
        let over = Point { x: emoji.origin.x + emoji.size.width - 4., y: emoji.origin.y - 8. };
        // The picker is eight 36 pt columns and its inset, under 320 pt; at the caret its left
        // edge is inside the field.
        assert!(over.x - field.origin.x > 320., "a picker at the caret would not reach {over:?} from {field:?}");
        rig.click_point(rig.at("composer.emoji", 0.5, 0.5));
        let before = edited(&rig);
        rig.click_point(over);
        rig.keys(&["c", "a", "t"]);
        assert_eq!(edited(&rig), before, "the press landed in the picker, which took the keys");
        rig.keys(&["escape", "escape", "y"]);
        assert_ne!(edited(&rig), before, "escape cleared the search, then closed it");
    }

    /// A press on content no control takes ends editing in the focused field; a press on a
    /// button leaves the field focused.
    pub fn a_press_beside_the_field_ends_editing() {
        let mut rig = open();
        let window = rig.window;
        let area = rig.node("area").id;
        rig.click_point(rig.at("area", 0.5, 0.5));
        rig.keys(&["a"]);
        assert!(rig.take().iter().any(|l| l.starts_with("area:") && l.ends_with('a')), "the field took the key");
        rig.click_point(rig.at("on", 0.5, 0.5));
        rig.keys(&["b"]);
        let log = rig.take();
        assert!(log.iter().any(|l| l == "on:click"), "{log:?}");
        assert!(
            log.iter().any(|l| l.starts_with("area:") && l.ends_with("ab")),
            "a button keeps the field focused: {log:?}"
        );
        rig.click_point(rig.at("circle", 0.5, 0.5));
        rig.keys(&["c"]);
        assert_eq!(rig.take(), Vec::<String>::new(), "the key reached no field");
        assert_ne!(rig.host.read(|app| app.focused(window)), Some(area), "nd focus left the field");
    }

    pub fn disabled_button_takes_no_click() {
        let mut rig = opened();
        rig.click_point(rig.at("off", 0.5, 0.5));
        assert_eq!(rig.take(), Vec::<String>::new());
        assert!(rig.perform("off", SemanticAction::Click).is_err(), "and automation is refused");
        assert!(!rig.node("off").enabled);
        rig.click_point(rig.at("on", 0.5, 0.5));
        assert_eq!(rig.take(), ["on:click"]);
    }

    /// Props set back from a handler with an equal value report nothing more.
    pub fn echo() {
        let mut rig = opened();
        rig.perform("seek", SemanticAction::SetValue("0:30".into())).expect("set");
        assert_eq!(rig.take(), ["seek:Committed:30"]);
        let entity = rig.view.borrow().clone().expect("view");
        rig.cx.update(|cx| {
            rig.host.update(cx, |app| {
                entity.update(app, |b, cx| {
                    b.seek = PlaybackClock::paused(secs(30.));
                    cx.notify();
                })
            })
        });
        quiet(&mut rig);
        assert_eq!(rig.node("seek").value.as_deref(), Some("0:30 of 1:40"));
    }

    /// Handlers that change their widget's props (the seek bar's clock, the area's text) do
    /// not make it report again or loop.
    pub fn reentrancy() {
        let mut rig = opened();
        let (from, to) = (rig.on_track("seek", 0.2), rig.on_track("seek", 0.8));
        rig.input(vec![SyntheticInput::Drag { from, to, steps: 6 }]);
        let log = rig.take();
        assert_eq!(log.iter().filter(|l| l.starts_with("seek:Committed")).count(), 1, "{log:?}");
        assert_eq!(log.last().map(String::as_str), Some("seek:Committed:80"));
        quiet(&mut rig);
        rig.click_point(rig.at("area", 0.5, 0.5));
        rig.keys(&["a", "b"]);
        assert_eq!(rig.take(), ["area:a", "area:ab"]);
        quiet(&mut rig);
    }

    pub fn a_narrow_bar_keeps_its_open_button_and_stays_inside_its_width() {
        let (_cx, host, window) = open_narrow_bars();
        let tree = host.read(|app| app.semantic_window(window).expect("window"));
        let node = |id: &str| find(&tree.root, &|n| n.test_id.as_deref() == Some(id));
        for (name, cut) in [("full", 440.), ("pill", 400.), ("centered", 560.), ("toolbar", 560.)] {
            for w in NARROW {
                let id = format!("{name}-{w}");
                let bar = node(&id).and_then(|n| n.bounds).unwrap_or_else(|| panic!("{id} laid out"));
                assert_eq!(bar.size.width, w, "{id}: the bar takes the width it was given");
                let open = node(&format!("{id}.open")).unwrap_or_else(|| panic!("{id}: the open button stays"));
                assert!(open.visible, "{id}: the open button is on screen");
                let narrow = w < cut;
                assert_eq!(
                    node(&format!("{id}.queue")).is_none(),
                    narrow,
                    "{id}: the trailing controls go under {cut}"
                );
                assert_eq!(
                    node(&format!("{id}.more")).is_none(),
                    narrow,
                    "{id}: the song's own buttons go under {cut}"
                );
                let right = bar.origin.x + bar.size.width;
                for n in node(&id).expect("bar").iter() {
                    let Some(b) = n.bounds.filter(|b| b.size.width > 0.) else { continue };
                    let label = n.test_id.as_deref().unwrap_or(&n.name);
                    assert!(
                        b.origin.x >= bar.origin.x - 0.5 && b.origin.x + b.size.width <= right + 0.5,
                        "{id}: {label} spans {}..{}, outside the bar's {}..{right}",
                        b.origin.x,
                        b.origin.x + b.size.width,
                        bar.origin.x,
                    );
                }
            }
        }
        // `ND_SHOT=<dir>` keeps a picture of the bars for review.
        if let Some(dir) = std::env::var_os("ND_SHOT")
            && !crate::common::no_captures()
        {
            let capture = host.job(|app| app.capture(window)).expect("capture");
            let path = PathBuf::from(dir).join("narrow-bars.png");
            std::fs::create_dir_all(path.parent().expect("dir")).expect("shot dir");
            std::fs::write(&path, &capture.png).expect("write shot");
        }
    }

    /// FormalMusic's bar as each drawn platform lays it out, in light and dark, against
    /// `media-bar-<preset>-<scheme>.png`.
    pub fn app_bar_goldens() {
        if crate::common::no_captures() {
            return;
        }
        let looks = [
            ("fluent", Preset::Fluent, TransportLayout::Centered),
            ("adwaita", Preset::Adwaita, TransportLayout::Toolbar),
        ];
        for (name, preset, layout) in looks {
            for (scheme, appearance) in [("light", WindowAppearance::Light), ("dark", WindowAppearance::Dark)] {
                let mut rig = open_app_bar(preset, appearance, layout, 1000.);
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_millis(10));
                    rig.settle();
                }
                let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
                compare(&format!("bar-{name}-{scheme}"), &capture.png);
            }
        }
    }

    pub fn goldens() {
        // GPUI renders headless only on macOS (Metal) and Linux (wgpu); Windows captures arrive
        // with the Fluent goldens (M3).
        if crate::common::no_captures() {
            return;
        }
        for (scheme, appearance) in [("light", WindowAppearance::Light), ("dark", WindowAppearance::Dark)] {
            let mut rig = open_with(appearance);
            rig.settle_until("the board's images", |r| r.log.borrow().iter().any(|l| l.starts_with("loaded:")));
            // The other pictures decode on the same workers; give them frames to land.
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(10));
                rig.settle();
            }
            let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
            compare(scheme, &capture.png);
        }
    }

    /// Per channel, out of 255: antialiasing drifts by a few levels.
    const CHANNEL_TOLERANCE: i16 = 24;
    /// Share of pixels allowed past the channel tolerance.
    const PIXEL_TOLERANCE: f64 = 0.004;

    fn golden(scheme: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/goldens/{}/media-{scheme}.png", std::env::consts::OS))
    }

    fn compare(scheme: &str, png: &[u8]) {
        let path = golden(scheme);
        if std::env::var_os("ND_UPDATE_GOLDENS").is_some_and(|v| v == "1") {
            std::fs::create_dir_all(path.parent().expect("dir")).expect("goldens dir");
            std::fs::write(&path, png).expect("write golden");
            println!("recorded {}", path.display());
            return;
        }
        let expected = image::open(&path)
            .unwrap_or_else(|e| panic!("{}: {e} (record with ND_UPDATE_GOLDENS=1)", path.display()))
            .to_rgba8();
        let actual = image::load_from_memory(png).expect("png").to_rgba8();
        let fail = |why: String| {
            let out = path.with_extension("actual.png");
            std::fs::write(&out, png).expect("write actual");
            panic!("{scheme}: {why}; wrote {}", out.display());
        };
        if expected.dimensions() != actual.dimensions() {
            fail(format!("size {:?} != golden {:?}", actual.dimensions(), expected.dimensions()));
        }
        let off = expected
            .pixels()
            .zip(actual.pixels())
            .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| (*x as i16 - *y as i16).abs() > CHANNEL_TOLERANCE))
            .count();
        let share = off as f64 / f64::from(expected.width() * expected.height());
        if share > PIXEL_TOLERANCE {
            fail(format!("{:.2}% of pixels differ", share * 100.));
        }
    }
}

mod r3 {
    use super::*;
    use nd_gpui::gpui::{TouchEvent, TouchId};
    use std::cell::Cell;

    type Build = Rc<dyn Fn(&ShelfHandle, &Rc<Cell<usize>>) -> AnyElement>;
    struct Page {
        handle: ShelfHandle,
        hits: Rc<Cell<usize>>,
        build: Build,
    }
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            (self.build)(&self.handle, &self.hits)
        }
    }
    fn page(
        width: f32,
        build: impl Fn(&ShelfHandle, &Rc<Cell<usize>>) -> AnyElement + 'static,
    ) -> (Rig, ShelfHandle, Rc<Cell<usize>>) {
        let mut cx = headless();
        let (handle, hits) = (ShelfHandle::new(), Rc::new(Cell::new(0)));
        let view = Page { handle: handle.clone(), hits: hits.clone(), build: Rc::new(build) };
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("page").size(size(px(width), px(300.)));
                window = Some(app.open_window(options, |_, cx| cx.new(|_| view)).id());
            })
        });
        let mut rig = Rig { cx, host, window: window.unwrap(), log: Rc::default(), view: Rc::default() };
        let win = rig.host.window_handle(rig.window).unwrap();
        rig.cx.update_window(win, |_, window, _| window.activate_window()).unwrap();
        rig.settle();
        (rig, handle, hits)
    }
    fn rest(rig: &mut Rig) {
        for _ in 0..40 {
            rig.settle();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn tap(rig: &mut Rig, at: Point) {
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            let event =
                TouchEvent { id: TouchId(1), phase, position: gpoint(gpx(at.x), gpx(at.y)), ..Default::default() };
            rig.dispatch(PlatformInput::Touch(event));
            rig.settle();
        }
    }
    fn count(hits: &Rc<Cell<usize>>) -> impl Fn() + 'static {
        let hits = hits.clone();
        move || hits.set(hits.get() + 1)
    }

    pub fn a_touch_tap_presses_a_button() {
        let (mut rig, _, hits) = page(400., |_, hits| {
            let hit = count(hits);
            div()
                .size_full()
                .child(button("plain", "Save").on_click(move |_: &ClickEvent, _, _| hit()))
                .into_any_element()
        });
        let at = rig.at("plain", 0.5, 0.5);
        rig.click_point(at);
        assert_eq!(hits.get(), 1, "a mouse click");
        tap(&mut rig, at);
        assert_eq!(hits.get(), 2, "a touch tap");
    }
    pub fn a_touch_tap_toggles_a_checkbox() {
        let (mut rig, _, hits) = page(400., |_, hits| {
            let hit = count(hits);
            div()
                .size_full()
                .child(nd_components::checkbox("keep", "Keep").on_toggle(move |_, _, _| hit()))
                .into_any_element()
        });
        let at = rig.at("keep", 0.5, 0.5);
        tap(&mut rig, at);
        assert_eq!(hits.get(), 1, "a touch tap");
    }
    pub fn a_touch_tap_presses_a_dot() {
        let (mut rig, handle, _) = page(400., |h, _| {
            div()
                .w_full()
                .child(nd_components::carousel("c", h).height(120.).children((0..4).map(|_| div().size_full())))
                .into_any_element()
        });
        let at = rig.at("c-page-2", 0.5, 0.5);
        tap(&mut rig, at);
        rest(&mut rig);
        assert_eq!(handle.current_page(), 2, "a touch tap on a dot");
    }

    fn fields(multiline: bool) -> (Rig, ShelfHandle) {
        let (rig, handle, _) = page(600., move |h, _| {
            div()
                .w_full()
                .child(nd_components::carousel("c", h).height(120.).children((0..4).map(move |i| {
                    let id = format!("f-{i}");
                    let words = "some words that are long enough to select by dragging";
                    let field = if multiline {
                        text_area(id).text(words).w(px(400.)).into_any_element()
                    } else {
                        nd_components::forms::text_field(id).text(words).w(px(400.)).into_any_element()
                    };
                    div().size_full().child(field)
                })))
                .into_any_element()
        });
        (rig, handle)
    }
    pub fn selecting_text_in_a_slide_does_not_drag_the_carousel() {
        for multiline in [false, true] {
            let (mut rig, handle) = fields(multiline);
            let (from, to) = (rig.at("f-0", 0.9, 0.5), rig.at("f-0", 0.05, 0.5));
            rig.input(vec![SyntheticInput::Drag { from, to, steps: 8 }]);
            rest(&mut rig);
            assert_eq!(handle.offset(), 0., "selecting text moved the carousel, multiline={multiline}");
        }
    }
    pub fn arrow_keys_in_a_field_stay_in_the_field() {
        let (mut rig, handle) = fields(false);
        let window = rig.window;
        rig.cx.update(|cx| rig.host.update(cx, |app| assert!(app.focus_id(window, "f-0"))));
        rig.settle();
        for key in ["right", "end", "home", "left"] {
            rig.keys(&[key]);
            rest(&mut rig);
            let focused = rig.host.read(|app| app.focused(window));
            assert_eq!((focused, handle.current_page()), (Some(rig.id("f-0")), 0), "after {key}");
        }
    }

    pub fn how_far_a_click_may_move() {
        let mut seen = Vec::new();
        for (dx, dy) in [(3., 0.), (4., 0.), (5., 0.), (7., 0.), (9., 0.), (0., 7.), (0., 30.)] {
            let (mut rig, handle, hits) = page(600., |h, hits| {
                let hits = hits.clone();
                div()
                    .w_full()
                    .child(nd_components::carousel("c", h).height(120.).children((0..4).map(move |i| {
                        let hit = count(&hits);
                        div().size_full().child(
                            button(format!("b-{i}"), "Open").size_full().on_click(move |_: &ClickEvent, _, _| hit()),
                        )
                    })))
                    .into_any_element()
            });
            let from = Point { x: 300., y: 50. };
            rig.input(vec![SyntheticInput::Drag { from, to: Point { x: from.x + dx, y: from.y + dy }, steps: 1 }]);
            rest(&mut rig);
            seen.push(((dx, dy), hits.get(), handle.offset()));
        }
        assert_eq!(seen.iter().map(|s| s.1).collect::<Vec<_>>(), [1, 1, 0, 0, 0, 1, 1]);
    }
    pub fn a_press_that_leaves_a_plain_button_and_returns_still_clicks() {
        let (mut rig, _, hits) = page(400., |_, hits| {
            let hit = count(hits);
            div()
                .size_full()
                .child(button("plain", "Save").on_click(move |_: &ClickEvent, _, _| hit()))
                .into_any_element()
        });
        let at = rig.at("plain", 0.5, 0.5);
        rig.pointer(PointerPhase::Down, at);
        rig.pointer(PointerPhase::Move, Point { x: at.x + 150., y: at.y + 100. });
        rig.pointer(PointerPhase::Move, at);
        rig.pointer(PointerPhase::Up, at);
        assert_eq!(hits.get(), 1);
    }

    fn bleeding(cards: usize, per_view: usize, row: bool) -> (Rig, ShelfHandle) {
        let (rig, handle, _) = page(600., move |h, _| {
            let c = nd_components::carousel("c", h)
                .bleed(24.)
                .per_view(per_view)
                .height(120.)
                .children((0..cards).map(|i| div().id(format!("s-{i}")).size_full()));
            let parent = if row { h_flex() } else { v_flex() };
            parent.w_full().px(px(24.)).child(c).into_any_element()
        });
        (rig, handle)
    }
    fn edges(rig: &Rig, id: &str) -> (f32, f32) {
        let b = rig.node(id).bounds.unwrap();
        (b.origin.x, b.origin.x + b.size.width)
    }
    pub fn bleed_with_one_page_or_few_cards_keeps_the_margin() {
        for (cards, per_view) in [(1, 1), (2, 3), (3, 3)] {
            let (rig, _) = bleeding(cards, per_view, false);
            let (first, last) = (edges(&rig, "s-0"), edges(&rig, &format!("s-{}", cards - 1)));
            assert_eq!(first.0, 24.);
            assert!((last.1 - 576.).abs() < 0.6, "last card ends at {}", last.1);
        }
    }
    pub fn bleed_in_a_row_keeps_the_margin() {
        let (rig, _) = bleeding(4, 1, true);
        assert_eq!((edges(&rig, "c"), edges(&rig, "s-0")), ((0., 600.), (24., 576.)));
    }
    pub fn bleed_dots_stay_inside_the_margins() {
        let (rig, _) = bleeding(30, 1, false);
        let all: Vec<_> = (0..30).map(|i| edges(&rig, &format!("c-page-{i}"))).collect();
        assert!(all.iter().all(|(a, b)| *a >= 24. && *b <= 576.));
    }
    pub fn bleed_focus_brings_a_half_visible_card_in() {
        let (mut rig, _, _) = page(600., |h, _| {
            v_flex()
                .w_full()
                .px(px(24.))
                .child(nd_components::carousel("c", h).bleed(24.).peek(0.2).height(120.).children((0..4).map(|i| {
                    div()
                        .id(format!("s-{i}"))
                        .size_full()
                        .child(button(format!("b-{i}"), "Open").focusable().size_full())
                })))
                .into_any_element()
        });
        let window = rig.window;
        for i in [1, 2, 3, 0] {
            rig.cx.update(|cx| rig.host.update(cx, |app| assert!(app.focus_id(window, &format!("b-{i}")))));
            rest(&mut rig);
            let (a, b) = edges(&rig, &format!("s-{i}"));
            assert!(a >= 23.9 && b <= 576.1, "card {i} at {a}..{b}");
        }
    }
    fn reduced(rig: &mut Rig) {
        reduced_theme(rig, Preset::Adwaita);
    }

    fn reduced_theme(rig: &mut Rig, preset: Preset) {
        let mut theme = ThemeRegistry::new(preset);
        let mut os = OsTheme { scheme: Some(Scheme::Light), ..theme.os().clone() };
        os.metrics.reduce_motion = Some(true);
        theme.set_os(os);
        rig.host.backend().set_theme(theme);
        rig.settle();
    }

    fn shot(rig: &mut Rig) -> image::RgbaImage {
        let win = rig.host.window_handle(rig.window).unwrap();
        rig.cx.capture_screenshot(win).unwrap()
    }

    #[cfg(target_os = "linux")]
    pub fn release_starts_settling_at_the_lift() {
        for (share, phase, pause, expected) in [
            (0.36, TouchPhase::Ended, false, 1),
            (0.36, TouchPhase::Ended, true, 0),
            (0.36, TouchPhase::Cancelled, false, 0),
            (0.54, TouchPhase::Ended, false, 1),
            (0.82, TouchPhase::Ended, false, 1),
        ] {
            let (mut rig, handle) = bleeding(4, 1, false);
            rig.host.backend().set_theme(ThemeRegistry::new(Preset::Adwaita));
            rig.settle();
            let scroll = |phase, dx| {
                PlatformInput::Scroll(ScrollEvent {
                    position: gpoint(gpx(230.), gpx(60.)),
                    delta: ScrollDelta::Pixels(gpoint(gpx(dx), gpx(0.))),
                    source: ScrollSource::Pointer,
                    touch_phase: phase,
                    modifiers: Modifiers::default(),
                })
            };
            rig.dispatch(scroll(TouchPhase::Started, 0.));
            for _ in 0..3 {
                rig.dispatch(scroll(TouchPhase::Moved, -552. * share / 3.));
            }
            let at = handle.offset();
            assert!((at - 552. * share).abs() < 1., "{at} during swipe {share}");
            if pause {
                rig.frames(4);
            }
            rig.dispatch(scroll(phase, 0.));
            let x = handle.offset();
            assert!(if expected == 0 { x < at } else { x > at }, "stalled at {x} on release from {at}");
            rig.settle_until("the nearest page", |_| handle.offset() == expected as f32 * 552.);
            assert_eq!(handle.current_page(), expected);
        }
    }

    fn check_rings(rig: &mut Rig, ids: &[&str]) {
        let w = rig.window;
        let stops = rig.host.read(|app| app.focus_order(w));
        assert_eq!(stops, ids.iter().map(|id| rig.id(id)).collect::<Vec<_>>());
        for &id in ids {
            rig.keys(&["tab"]);
            assert!(rig.node(id).focused, "Tab missed {id}");
            assert!(rig.host.read(|app| app.focus_visible(w)), "Tab has no focus marker on {id}");
            let keyed = shot(rig);
            rig.cx.update(|cx| rig.host.update(cx, |app| app.pointer_down(w)));
            rig.settle();
            assert!(rig.node(id).focused, "focus lost on {id}");
            assert!(!rig.host.read(|app| app.focus_visible(w)), "pointer left a marker on {id}");
            let quiet = shot(rig);
            if let Some(dir) = std::env::var_os("ND_SHOTS") {
                keyed.save(std::path::Path::new(&dir).join(format!("{id}-tab.png"))).unwrap();
                quiet.save(std::path::Path::new(&dir).join(format!("{id}-quiet.png"))).unwrap();
            }
            let b = rig.node(id).bounds.unwrap();
            let scale = quiet.width() as f32 / 600.;
            let changed = keyed
                .enumerate_pixels()
                .filter(|(x, y, px)| {
                    let (u, v) = (*x as f32 / scale - b.origin.x, *y as f32 / scale - b.origin.y);
                    u >= -5.
                        && u <= b.size.width + 5.
                        && v >= -5.
                        && v <= b.size.height + 5.
                        && quiet.get_pixel(*x, *y) != *px
                })
                .count();
            assert!(changed > 10, "no visible keyboard ring on {id}");
            rig.cx.update(|cx| rig.host.update(cx, |app| app.window_activated(w)));
            rig.settle();
            assert!(!rig.host.read(|app| app.focus_visible(w)));
        }
    }

    pub fn tab_marks_ranges_choices_and_pickers() {
        if crate::common::no_captures() {
            return;
        }
        for preset in [Preset::Adwaita, Preset::Fluent] {
            let (mut rig, _, _) = page(600., |_, _| {
                v_flex()
                    .p(px(12.))
                    .gap(px(8.))
                    .items_start()
                    .child(nd_components::slider("slider", 0.5).w(px(180.)).focusable())
                    .child(seek_bar("seek", PlaybackClock::paused(secs(10.))).duration(Some(secs(20.))).focusable())
                    .child(nd_components::radio_group("radio", ["Yes", "No"]).focusable())
                    .child(nd_components::segmented("seg", ["Day", "Week"]).focusable())
                    .child(nd_components::stepper("step", 1.).focusable())
                    .child(nd_components::color_well("tint", rgb(0x3584e4).into()).focusable())
                    .into_any_element()
            });
            reduced_theme(&mut rig, preset);
            check_rings(&mut rig, &["slider", "seek", "radio", "seg", "step", "tint"]);
        }
    }

    pub fn tab_marks_adwaita_editors() {
        if crate::common::no_captures() {
            return;
        }
        let (mut rig, _, _) = page(600., |_, _| {
            v_flex()
                .p(px(12.))
                .gap(px(12.))
                .child(text_area("notes").h(px(64.)))
                .child(nd_components::combo_box("combo", ["one", "two"]))
                .child(nd_components::date_picker("date", nd_components::CivilDateTime::date(2026, 10, 13)).focusable())
                .into_any_element()
        });
        reduced(&mut rig);
        check_rings(&mut rig, &["notes", "combo", "date"]);
    }

    pub fn tab_marks_each_control_and_a_quiet_focus_preserves_accessibility() {
        if crate::common::no_captures() {
            return;
        }
        let (mut rig, _, _) = page(600., |_, _| {
            v_flex()
                .p(px(20.))
                .gap(px(16.))
                .items_start()
                .child(nd_components::label("Passive").focusable())
                .child(button("button", "Save").focusable())
                .child(nd_components::checkbox("check", "Check").focusable())
                .child(nd_components::select("select", ["Expressive", "Classic"]).focusable())
                .child(nd_components::switch("toggle").focusable())
                .child(nd_components::link("link", "Details").focusable())
                .child(nd_components::forms::text_field("text").w(px(160.)))
                .into_any_element()
        });
        reduced(&mut rig);
        let w = rig.window;
        let ids = ["button", "check", "select", "toggle", "link", "text"];
        check_rings(&mut rig, &ids);
        rig.keys(&["tab"]);
        let active = shot(&mut rig);
        rig.cx.update(|cx| rig.host.update(cx, |app| app.window_activated(w)));
        rig.settle();
        let quiet = shot(&mut rig);
        assert!(active != quiet);
        rig.keys(&["shift-tab", "tab"]);
        rig.click_point(rig.at("button", 0.5, 0.5));
        rig.pointer(PointerPhase::Move, Point { x: 550., y: 250. });
        rig.settle();
        assert!(quiet == shot(&mut rig), "a pointer press left the keyboard ring");
        rig.click_point(rig.at("select", 0.5, 0.5));
        rig.keys(&["escape"]);
        rig.pointer(PointerPhase::Move, Point { x: 550., y: 250. });
        rig.settle();
        assert!(quiet == shot(&mut rig), "closing a clicked select added an outline");
    }

    pub fn a_picture_button_keeps_its_name_without_a_hover_fill() {
        if crate::common::no_captures() {
            return;
        }
        use nd_components::ButtonExt;
        let (mut rig, _, hits) = page(600., |h, hits| {
            let hit = count(hits);
            nd_components::carousel("gallery", h)
                .height(160.)
                .child(
                    button("picture", "")
                        .borderless()
                        .tooltip("Enlarge picture 1")
                        .focusable()
                        .size_full()
                        .on_click(move |_: &ClickEvent, _, _| hit()),
                )
                .into_any_element()
        });
        reduced(&mut rig);
        assert_eq!(rig.node("picture").name, "Enlarge picture 1");
        let before = shot(&mut rig);
        let at = rig.at("picture", 0.5, 0.5);
        rig.pointer(PointerPhase::Move, at);
        rig.cx.advance_clock(Duration::from_secs(2));
        rig.settle();
        assert!(before == shot(&mut rig), "hover changed the picture");
        rig.keys(&["tab", "space"]);
        assert_eq!(hits.get(), 1);
    }

    pub fn pointer_paging_never_outlines_the_carousel() {
        if crate::common::no_captures() {
            return;
        }
        let (mut rig, handle) = bleeding(2, 1, false);
        reduced(&mut rig);
        let quiet = shot(&mut rig);
        let check = |rig: &mut Rig| {
            let frame = shot(rig);
            let scale = frame.width() as f32 / 600.;
            for x in 0..6 {
                for y in [10, 110] {
                    let (u, v) = ((x as f32 * scale) as u32, (y as f32 * scale) as u32);
                    assert_eq!(quiet.get_pixel(u, v), frame.get_pixel(u, v));
                }
            }
            assert!(!rig.host.read(|app| app.focus_visible(rig.window)));
        };
        rig.click_point(rig.at("c-page-1", 0.5, 0.5));
        rig.settle_until("second page", |_| handle.current_page() == 1);
        check(&mut rig);
        rig.keys(&["home"]);
        rig.settle_until("first page", |_| handle.current_page() == 0);
        let arrow = Point { x: 576., y: 60. };
        rig.pointer(PointerPhase::Move, arrow);
        rig.click_point(arrow);
        rig.settle_until("last page", |_| handle.current_page() == 1);
        check(&mut rig);
        rig.click_point(arrow);
        check(&mut rig);
    }

    pub fn activating_a_dot_by_keyboard_keeps_its_ring() {
        let (mut rig, handle) = bleeding(2, 1, false);
        rig.keys(&["tab", "tab", "tab"]);
        assert!(rig.node("c-page-1").focused);
        rig.keys(&["space"]);
        rig.settle_until("second page", |_| handle.current_page() == 1);
        assert!(rig.node("c-page-1").focused);
        assert!(rig.host.read(|app| app.focus_visible(rig.window)));
    }

    pub fn combo_selection_keeps_the_page() {
        let (mut rig, handle, _) = page(600., |h, _| {
            nd_components::carousel("c", h)
                .height(120.)
                .children((0..3).map(|i| {
                    nd_components::forms::combo_box(format!("combo-{i}"), ["one", "two"])
                        .text("some words long enough to select by dragging")
                        .w(px(450.))
                }))
                .into_any_element()
        });
        let (from, to) = (rig.at("combo-0", 0.8, 0.5), rig.at("combo-0", 0.02, 0.5));
        rig.input(vec![SyntheticInput::Drag { from, to, steps: 8 }]);
        rest(&mut rig);
        assert_eq!(handle.offset(), 0.);
    }

    pub fn modified_keys_leave_the_carousel_alone() {
        let (mut rig, handle) = bleeding(4, 1, false);
        rig.click_point(rig.at("c-page-1", 0.5, 0.5));
        rest(&mut rig);
        for key in ["ctrl-right", "alt-left", "shift-end", "ctrl-home"] {
            rig.keys(&[key]);
            assert_eq!(handle.destination_page(), 1, "{key}");
        }
    }

    pub fn visible_neighbours_take_clicks_and_drags() {
        for cards in [1, 3] {
            let (mut rig, handle, hits) = page(800., move |h, hits| {
                let hits = hits.clone();
                let slides = (0..6).map(move |i| {
                    let hits = hits.clone();
                    div().size_full().on_tap(move |_, _, _| hits.set(i))
                });
                v_flex()
                    .w_full()
                    .px(px(200.))
                    .child(
                        v_flex().w_full().child(
                            nd_components::carousel("c", h)
                                .bleed(200.)
                                .per_view(cards)
                                .peek(0.1)
                                .height(120.)
                                .children(slides),
                        ),
                    )
                    .into_any_element()
            });
            let from = Point { x: 640., y: 30. };
            rig.click_point(from);
            assert_eq!(hits.get(), cards);
            rig.input(vec![SyntheticInput::Drag { from, to: Point { x: 350., y: 30. }, steps: 8 }]);
            rest(&mut rig);
            assert!(handle.current_page() > 0);
        }
    }

    pub fn a_shelf_card_beyond_the_column_still_opens() {
        let (mut rig, _, hits) = page(800., |h, hits| {
            let hits = hits.clone();
            v_flex()
                .w_full()
                .px(px(200.))
                .child(v_flex().w_full().child(shelf("apps", h).bleed(200.).h(px(120.)).children((0..6).map(
                    move |i| {
                        let hits = hits.clone();
                        div().w(px(150.)).h_full().flex_none().on_tap(move |_, _, _| hits.set(i))
                    },
                ))))
                .into_any_element()
        });
        rig.click_point(Point { x: 680., y: 30. });
        assert_eq!(hits.get(), 3);
    }

    pub fn a_one_line_caption_uses_its_natural_width() {
        if crate::common::no_captures() {
            return;
        }
        let title = "File management in Dolphin";
        let (mut rig, _, _) = page(600., move |h, _| {
            v_flex()
                .w_full()
                .items_center()
                .child(nd_components::carousel("gallery", h).height(120.).child(div().size_full()))
                .child(nd_components::label(title).secondary().lines(1).id("caption"))
                .child(nd_components::label(title).secondary().id("plain"))
                .into_any_element()
        });
        let caption = rig.node("caption").bounds.unwrap();
        let plain = rig.node("plain").bounds.unwrap();
        assert_eq!(caption.size, plain.size);
        let image = shot(&mut rig);
        let scale = image.width() as f32 / 600.;
        let row = |top: f32| {
            image::imageops::crop_imm(
                &image,
                0,
                (top * scale) as u32,
                image.width(),
                (plain.size.height * scale) as u32,
            )
            .to_image()
        };
        assert!(row(caption.origin.y) == row(plain.origin.y));
    }

    pub fn first_and_last_pictures_align_with_the_dots() {
        let (mut rig, _, _) = page(600., |h, _| {
            v_flex()
                .w_full()
                .px(px(100.))
                .child(
                    nd_components::carousel("c", h)
                        .bleed(100.)
                        .height(120.)
                        .peek(0.2)
                        .children((0..3).map(|i| div().id(format!("s-{i}")).size_full())),
                )
                .into_any_element()
        });
        let centre = rig.at("c-page-1", 0.5, 0.5).x;
        assert_eq!(rig.at("s-0", 0.5, 0.5).x, centre);
        rig.click_point(rig.at("c-page-2", 0.5, 0.5));
        rest(&mut rig);
        assert_eq!(rig.at("s-2", 0.5, 0.5).x, centre);
    }

    fn notch(rig: &mut Rig, x: f32, y: f32, shift: bool) {
        let lines = if cfg!(target_os = "linux") || cfg!(windows) { 3. } else { 1. };
        rig.dispatch(PlatformInput::Scroll(ScrollEvent {
            position: gpoint(gpx(230.), gpx(60.)),
            delta: ScrollDelta::Lines(gpoint(x * lines, y * lines)),
            source: ScrollSource::Pointer,
            touch_phase: TouchPhase::Moved,
            modifiers: Modifiers { shift, ..Modifiers::default() },
        }));
    }

    pub fn a_sideways_wheel_pages_but_a_vertical_wheel_does_not() {
        let (mut rig, handle) = bleeding(4, 1, false);
        for (dx, dy, page) in [(0., -1., 0), (-1., 0., 1), (1., 0., 0)] {
            notch(&mut rig, dx, dy, false);
            assert_eq!(handle.destination_page(), page);
            rest(&mut rig);
            assert_eq!(handle.current_page(), page);
        }
    }

    pub fn fractional_wheel_notches_add_up() {
        let (mut rig, handle) = bleeding(6, 1, false);
        for n in 1..=16 {
            notch(&mut rig, -0.125, 0., false);
            assert_eq!(handle.destination_page(), n / 8, "fraction {n}");
        }
        notch(&mut rig, -2., 0., false);
        assert_eq!(handle.destination_page(), 4);
        notch(&mut rig, 1., 0., false);
        rest(&mut rig);
        assert_eq!(handle.current_page(), 3);
    }

    pub fn a_turned_wheel_starts_a_new_notch() {
        let (mut rig, handle) = bleeding(4, 1, false);
        notch(&mut rig, -1., 0., false);
        notch(&mut rig, -0.5, 0., false);
        notch(&mut rig, 1., 0., false);
        assert_eq!(handle.destination_page(), 0);
    }

    pub fn shift_wheel_turns_one_page() {
        let (mut rig, handle) = bleeding(4, 1, false);
        reduced(&mut rig);
        notch(&mut rig, -1., 0., true);
        assert_eq!(handle.current_page(), 1);
        notch(&mut rig, 0., 1., true);
        assert_eq!(handle.current_page(), 0);
    }

    pub fn shift_wheel_counts_notches_on_a_snapping_shelf() {
        let (mut rig, handle, _) = page(600., |h, _| {
            shelf("s", h)
                .h(px(120.))
                .children((0..12).map(|_| div().w(px(150.)).h_full().flex_none()))
                .into_any_element()
        });
        reduced(&mut rig);
        notch(&mut rig, -0.5, 0., true);
        assert_eq!(handle.offset(), 0.);
        notch(&mut rig, -0.5, 0., true);
        assert_eq!(handle.offset(), 450.);
    }

    pub fn outlined_arrow_takes_space_and_return() {
        for key in ["enter", "space"] {
            let (mut rig, handle, hits) = page(600., |h, hits| {
                let click = count(hits);
                v_flex()
                    .child(nd_components::carousel("c", h).height(120.).children((0..3).map(|_| div().size_full())))
                    .child(
                        button("save", "Save")
                            .variant(nd_ui::ButtonVariant::Primary)
                            .on_click(move |_: &ClickEvent, _, _| click()),
                    )
                    .into_any_element()
            });
            reduced(&mut rig);
            rig.keys(&["tab"]);
            for page in [1, 2, 1] {
                assert!(rig.node("c").focused);
                assert!(rig.host.read(|app| app.focus_visible(rig.window)));
                rig.keys(&[key]);
                assert_eq!(hits.get(), 0, "{key} ran the default button");
                assert_eq!(handle.current_page(), page, "{key}");
            }
        }
    }

    pub fn editing_a_clicked_field_never_starts_keyboard_navigation() {
        let (mut rig, _, _) = page(600., |_, _| {
            v_flex()
                .child(nd_components::text_field("search").search())
                .child(text_area("notes").h(px(60.)))
                .child(nd_components::stepper("number", 3.).with_field(0).w(px(200.)))
                .child(nd_components::date_picker("date", nd_components::CivilDateTime::date(2026, 10, 13)))
                .child(nd_components::combo_box("combo", ["one", "two"]))
                .into_any_element()
        });
        for id in ["search", "notes", "number", "date", "combo"] {
            rig.click_point(rig.at(id, 0.1, 0.5));
            assert!(rig.node(id).focused, "{id} at {:?}", rig.node(id).bounds);
            for key in ["f", "o", "o", "space", "b", "left", "right", "home", "end", "shift-left", "enter"] {
                rig.keys(&[key]);
                assert!(!rig.host.read(|app| app.keyboard_navigation(rig.window)), "{id}: {key}");
            }
        }
        rig.keys(&["escape", "tab"]);
        assert!(rig.host.read(|app| app.focus_visible(rig.window)));
    }

    pub fn resizing_during_a_drag_preserves_the_offset() {
        let (mut rig, handle) = bleeding(4, 1, false);
        rig.pointer(PointerPhase::Down, Point { x: 470., y: 60. });
        let drag = |rig: &mut Rig, x| {
            rig.dispatch(PlatformInput::MouseMove(nd_gpui::gpui::MouseMoveEvent {
                position: gpoint(gpx(x), gpx(60.)),
                pressed_button: Some(nd_gpui::gpui::MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        };
        drag(&mut rig, 350.);
        assert_eq!(handle.offset(), 120.);
        let win = rig.host.window_handle(rig.window).unwrap();
        rig.cx
            .update_window(win, |_, window, cx| {
                window.resize(nd_gpui::gpui::size(gpx(520.), gpx(300.)));
                window.bounds_changed(cx);
            })
            .unwrap();
        rig.settle();
        assert_eq!(handle.offset(), 120.);
        drag(&mut rig, 340.);
        assert_eq!(handle.offset(), 130.);
        drag(&mut rig, -40.);
        rig.pointer(PointerPhase::Up, Point { x: -40., y: 60. });
        rest(&mut rig);
        assert!(handle.offset() > 0.);
        assert_eq!(handle.offset() % 472., 0.);
    }

    pub fn a_single_picture_has_no_page_controls() {
        let (mut rig, handle) = bleeding(1, 1, false);
        assert!(rig.host.read(|app| app.focus_order(rig.window)).is_empty());
        assert!(!rig.host.read(|app| app.node_with_id(rig.window, "c-page-0").is_some()));
        assert!(!handle.can_page_back() && !handle.can_page_forward());
        notch(&mut rig, -1., 0., false);
        assert_eq!(handle.offset(), 0.);
    }

    pub fn keyboard_focus_marks_the_arrow_without_framing_the_track() {
        if crate::common::no_captures() {
            return;
        }
        for bleed in [0., 24.] {
            let (mut rig, _, _) = page(600., move |h, _| {
                let c = nd_components::carousel("c", h).height(120.).children((0..4).map(|_| div().size_full()));
                v_flex().w_full().p(px(24.)).child(if bleed > 0. { c.bleed(bleed) } else { c }).into_any_element()
            });
            let handle = rig.host.window_handle(rig.window).unwrap();
            let window = rig.window;
            rig.cx.update(|cx| rig.host.update(cx, |app| assert!(app.focus_id(window, "c"))));
            rest(&mut rig);
            let before = rig.cx.capture_screenshot(handle).unwrap();
            rig.keys(&["home"]);
            rest(&mut rig);
            let after = rig.cx.capture_screenshot(handle).unwrap();
            let scale = after.width() as f32 / 600.;
            if let Some(dir) = std::env::var_os("ND_SHOTS") {
                after.save(std::path::Path::new(&dir).join(format!("ring-{bleed}.png"))).unwrap();
            }
            let right = 576. + bleed;
            let changed = |x: f32, y: f32| {
                let (x, y) = ((x * scale) as u32, (y * scale) as u32);
                before.get_pixel(x, y) != after.get_pixel(x, y)
            };
            assert!((1..48).any(|x| changed(right - x as f32, 84.)), "no ring at the arrow");
            assert!(!(16..34).any(|y| changed(300., y as f32)), "ring around track");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        ("media::seek_bar_drag_scrubs_then_commits_once", media::seek_bar_drag_scrubs_then_commits_once),
        ("media::image_fit_letterboxes_and_crops", media::image_fit_letterboxes_and_crops),
        (
            "media::a_contained_picture_is_whole_in_a_box_sized_in_shares",
            media::a_contained_picture_is_whole_in_a_box_sized_in_shares,
        ),
        ("media::an_image_view_opens_whole_and_never_enlarged", media::an_image_view_opens_whole_and_never_enlarged),
        (
            "media::an_image_view_zooms_about_the_pointer_and_pans",
            media::an_image_view_zooms_about_the_pointer_and_pans,
        ),
        ("media::a_picture_that_failed_is_asked_for_again", media::a_picture_that_failed_is_asked_for_again),
        ("media::a_place_that_stays_does_not_cut_a_wait_short", media::a_place_that_stays_does_not_cut_a_wait_short),
        (
            "media::a_picture_that_was_not_answered_is_fetched_when_it_comes_back_on_screen",
            media::a_picture_that_was_not_answered_is_fetched_when_it_comes_back_on_screen,
        ),
        (
            "media::image_placeholder_has_its_final_size_and_loads_once",
            media::image_placeholder_has_its_final_size_and_loads_once,
        ),
        (
            "media::lyrics_wheel_stops_following_and_resync_resumes",
            media::lyrics_wheel_stops_following_and_resync_resumes,
        ),
        ("media::a_finger_tap_presses_a_slide_button", media::a_finger_tap_presses_a_slide_button),
        ("media::carousel_stops_at_both_ends", media::carousel_stops_at_both_ends),
        ("media::carousel_drag_does_not_press_the_slide", media::carousel_drag_does_not_press_the_slide),
        ("media::carousel_follows_the_focus_into_a_slide", media::carousel_follows_the_focus_into_a_slide),
        ("media::carousel_waits_while_a_dot_has_the_focus", media::carousel_waits_while_a_dot_has_the_focus),
        ("media::carousel_keeps_its_page_when_per_view_changes", media::carousel_keeps_its_page_when_per_view_changes),
        (
            "media::r2_a_click_that_moves_one_pixel_presses_the_slide",
            media::r2_a_click_that_moves_one_pixel_presses_the_slide,
        ),
        ("media::r2_a_click_that_moves_one_pixel_presses_a_dot", media::r2_a_click_that_moves_one_pixel_presses_a_dot),
        (
            "media::r2_a_drag_does_not_toggle_the_checkbox_it_starts_on",
            media::r2_a_drag_does_not_toggle_the_checkbox_it_starts_on,
        ),
        (
            "media::r2_a_slider_in_a_slide_does_not_drag_the_carousel",
            media::r2_a_slider_in_a_slide_does_not_drag_the_carousel,
        ),
        (
            "media::r2_a_resize_during_the_glide_keeps_the_page_asked_for",
            media::r2_a_resize_during_the_glide_keeps_the_page_asked_for,
        ),
        ("media::r2_a_resize_during_a_drag_ends_on_a_page", media::r2_a_resize_during_a_drag_ends_on_a_page),
        ("media::r2_a_hidden_carousel_does_not_advance", media::r2_a_hidden_carousel_does_not_advance),
        ("media::carousel_keys_dots_and_drag", media::carousel_keys_dots_and_drag),
        ("media::shelf_arrow_pages", media::shelf_arrow_pages),
        (
            "media::text_area_return_submits_and_shift_return_breaks",
            media::text_area_return_submits_and_shift_return_breaks,
        ),
        ("media::composer_send_sits_where_the_preset_puts_it", media::composer_send_sits_where_the_preset_puts_it),
        (
            "media::emoji_picker_searches_and_inserts_at_the_caret",
            media::emoji_picker_searches_and_inserts_at_the_caret,
        ),
        ("media::emoji_picker_opens_above_its_button", media::emoji_picker_opens_above_its_button),
        ("media::a_press_beside_the_field_ends_editing", media::a_press_beside_the_field_ends_editing),
        ("media::disabled_button_takes_no_click", media::disabled_button_takes_no_click),
        ("media::echo", media::echo),
        ("media::reentrancy", media::reentrancy),
        (
            "media::a_narrow_bar_keeps_its_open_button_and_stays_inside_its_width",
            media::a_narrow_bar_keeps_its_open_button_and_stays_inside_its_width,
        ),
        ("r3::a_touch_tap_presses_a_button", r3::a_touch_tap_presses_a_button),
        ("r3::a_touch_tap_toggles_a_checkbox", r3::a_touch_tap_toggles_a_checkbox),
        ("r3::a_touch_tap_presses_a_dot", r3::a_touch_tap_presses_a_dot),
        (
            "r3::selecting_text_in_a_slide_does_not_drag_the_carousel",
            r3::selecting_text_in_a_slide_does_not_drag_the_carousel,
        ),
        ("r3::arrow_keys_in_a_field_stay_in_the_field", r3::arrow_keys_in_a_field_stay_in_the_field),
        ("r3::how_far_a_click_may_move", r3::how_far_a_click_may_move),
        (
            "r3::a_press_that_leaves_a_plain_button_and_returns_still_clicks",
            r3::a_press_that_leaves_a_plain_button_and_returns_still_clicks,
        ),
        (
            "r3::bleed_with_one_page_or_few_cards_keeps_the_margin",
            r3::bleed_with_one_page_or_few_cards_keeps_the_margin,
        ),
        ("r3::bleed_in_a_row_keeps_the_margin", r3::bleed_in_a_row_keeps_the_margin),
        ("r3::bleed_dots_stay_inside_the_margins", r3::bleed_dots_stay_inside_the_margins),
        ("r3::bleed_focus_brings_a_half_visible_card_in", r3::bleed_focus_brings_a_half_visible_card_in),
        #[cfg(target_os = "linux")]
        ("r3::release_starts_settling_at_the_lift", r3::release_starts_settling_at_the_lift),
        (
            "r3::tab_marks_each_control_and_a_quiet_focus_preserves_accessibility",
            r3::tab_marks_each_control_and_a_quiet_focus_preserves_accessibility,
        ),
        (
            "r3::a_picture_button_keeps_its_name_without_a_hover_fill",
            r3::a_picture_button_keeps_its_name_without_a_hover_fill,
        ),
        ("r3::pointer_paging_never_outlines_the_carousel", r3::pointer_paging_never_outlines_the_carousel),
        ("r3::a_shelf_card_beyond_the_column_still_opens", r3::a_shelf_card_beyond_the_column_still_opens),
        ("r3::a_one_line_caption_uses_its_natural_width", r3::a_one_line_caption_uses_its_natural_width),
        ("r3::activating_a_dot_by_keyboard_keeps_its_ring", r3::activating_a_dot_by_keyboard_keeps_its_ring),
        ("r3::combo_selection_keeps_the_page", r3::combo_selection_keeps_the_page),
        ("r3::modified_keys_leave_the_carousel_alone", r3::modified_keys_leave_the_carousel_alone),
        ("r3::visible_neighbours_take_clicks_and_drags", r3::visible_neighbours_take_clicks_and_drags),
        ("r3::first_and_last_pictures_align_with_the_dots", r3::first_and_last_pictures_align_with_the_dots),
        ("r3::tab_marks_ranges_choices_and_pickers", r3::tab_marks_ranges_choices_and_pickers),
        ("r3::tab_marks_adwaita_editors", r3::tab_marks_adwaita_editors),
        ("r3::a_single_picture_has_no_page_controls", r3::a_single_picture_has_no_page_controls),
        ("r3::resizing_during_a_drag_preserves_the_offset", r3::resizing_during_a_drag_preserves_the_offset),
        (
            "r3::editing_a_clicked_field_never_starts_keyboard_navigation",
            r3::editing_a_clicked_field_never_starts_keyboard_navigation,
        ),
        ("r3::outlined_arrow_takes_space_and_return", r3::outlined_arrow_takes_space_and_return),
        ("r3::shift_wheel_counts_notches_on_a_snapping_shelf", r3::shift_wheel_counts_notches_on_a_snapping_shelf),
        ("r3::shift_wheel_turns_one_page", r3::shift_wheel_turns_one_page),
        ("r3::fractional_wheel_notches_add_up", r3::fractional_wheel_notches_add_up),
        ("r3::a_turned_wheel_starts_a_new_notch", r3::a_turned_wheel_starts_a_new_notch),
        (
            "r3::a_sideways_wheel_pages_but_a_vertical_wheel_does_not",
            r3::a_sideways_wheel_pages_but_a_vertical_wheel_does_not,
        ),
        (
            "r3::keyboard_focus_marks_the_arrow_without_framing_the_track",
            r3::keyboard_focus_marks_the_arrow_without_framing_the_track,
        ),
        ("media::goldens", media::goldens),
        ("media::app_bar_goldens", media::app_bar_goldens),
    ];
    harness(&args, &tests);
}

/// The libtest command line, enough for `cargo test` and nextest (as `headless.rs`).
fn harness(args: &[String], tests: &[(&str, fn())]) {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in tests {
                println!("{name}: test");
            }
        }
        return;
    }
    if has("--ignored") {
        return;
    }
    let exact = has("--exact");
    let mut skip = false;
    let filters: Vec<&String> = args
        .iter()
        .filter(|a| {
            if std::mem::take(&mut skip) {
                return false;
            }
            if matches!(a.as_str(), "--format" | "--test-threads" | "--color" | "--skip" | "-Z") {
                skip = true;
            }
            !a.starts_with('-')
        })
        .collect();
    let mut failed = 0;
    for (name, test) in tests {
        let selected =
            filters.is_empty() || filters.iter().any(|f| if exact { *f == name } else { name.contains(f.as_str()) });
        if !selected {
            continue;
        }
        match std::panic::catch_unwind(*test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        std::process::exit(101);
    }
}
