//! Tier 2: what the messages port needed after the port gaps. A label clamps to a number of
//! lines; `icon` shows a symbol on its own; the composer's send button takes another icon and
//! fill; a video reports where it is and seeks; an image cuts a bubble tail out of its picture;
//! a panel fades in and out; a reaction landing on a shown bubble fades in; a transcript runs
//! up under the toolbar and rests clear of it; a press on an avatar or a picture reaches
//! the tap and double tap of the element around it, and a double click on a bubble's text is its
//! row's double tap, not a word selection; a context menu that shows its icons keeps them on
//! macOS 27, which hides menu images by default; an icon-only toolbar button that changes its
//! icon or tooltip shows the change on its toolbar item. Prints
//! `ND_MSG_GAPS_OK`.

mod harness;

fn main() {
    #[cfg(target_os = "macos")]
    harness::main("msg_gaps::appkit_mapping", || gaps::run());
    #[cfg(not(target_os = "macos"))]
    harness::main("msg_gaps::appkit_mapping", || {});
}

#[cfg(target_os = "macos")]
#[path = "forms"]
mod gaps {
    mod rig;

    use std::time::{Duration, Instant};

    use nd_backend_appkit::objc2::rc::Retained;
    use nd_backend_appkit::objc2::{ClassType, DowncastTarget};
    use nd_backend_appkit::objc2_app_kit::{NSButton, NSImageView, NSView, NSWorkspace};
    use nd_backend_appkit::objc2_foundation::NSString;
    use nd_components::forms::label;
    use nd_components::media::{
        BubbleSide, Draft, ImageLoaded, ImageSource, Person, Reaction, VideoProgress, VideoReady, avatar, chat_bubble,
        composer, image, video,
    };
    use nd_components::{ButtonExt, Icon, icon};
    use nd_ui::panel;
    use nd_ui::prelude::*;

    pub use rig::{Checks, Rig};

    const LONG: &str = "A preview long enough to need more than two lines at this width, so the clamp has \
                        something to cut, and then some more words after that for good measure.";

    pub fn run() -> ! {
        let rig = Rig::new();
        let mut c = Checks(0);
        lines_and_icons(&rig, &mut c);
        send_button(&rig, &mut c);
        video_progress(&rig, &mut c);
        tails(&rig, &mut c);
        panel_fade(&rig, &mut c);
        reaction_fade(&rig, &mut c);
        titlebar(&rig, &mut c);
        glass_shapes(&rig, &mut c);
        under_toolbar(&rig, &mut c);
        toolbar_icon_patch(&rig, &mut c);
        presses_through_media(&rig, &mut c);
        menu_icons(&mut c);
        menu_button_row(&mut c);
        row_swipes(&rig, &mut c);
        if c.0 == 0 {
            println!("ND_MSG_GAPS_OK");
            std::process::exit(0);
        }
        println!("ND_MSG_GAPS_FAILED {} check(s)", c.0);
        std::process::exit(1);
    }

    fn reduce_motion() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }

    fn until(rig: &Rig, limit: Duration, done: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            rig.pump();
            if done() {
                return true;
            }
        }
        done()
    }

    fn find<T: ClassType + DowncastTarget>(view: &NSView) -> Option<Retained<T>> {
        if let Some(t) = view.downcast_ref::<T>() {
            return Some(nd_backend_appkit::objc2::Message::retain(t));
        }
        view.subviews().iter().find_map(|v| find::<T>(&v))
    }

    struct Lines;

    impl Render for Lines {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p(px(12.))
                .gap(px(8.))
                .items_start()
                .child(label("One line").id("one").w(px(160.)))
                .child(label(LONG).lines(2).id("two").w(px(160.)))
                .child(label(LONG).wraps().id("all").w(px(160.)))
                .child(icon(Icon::Moon, 12.).id("moon"))
                .child(nd_components::icon_button("round", Icon::Plus).bezel(nd_ui::Bezel::Circle).size(px(28.)))
        }
    }

    fn lines_and_icons(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("lines", |_| Lines);
        let win = opened.id();
        rig.pump();
        let height = |id: &str| rig.view(win, id).frame().size.height;
        let (one, two, all) = (height("one"), height("two"), height("all"));
        c.check(two > one * 1.5 && two < one * 2.5, &format!("lines: two lines tall ({two} against {one})"));
        c.check(all > two, &format!("lines: the unclamped label is taller ({all} > {two})"));
        let moon = rig.view(win, "moon");
        c.check(moon.frame().size.width == 12. && moon.frame().size.height == 12., "icon: sized by its square");
        let image_view = find::<NSImageView>(&moon);
        c.check(image_view.is_some_and(|v| v.image().is_some()), "icon: shows its symbol");
        let round = find::<NSButton>(&rig.view(win, "round")).expect("round button");
        let glass = nd_backend_appkit::objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some();
        let want = if glass {
            nd_backend_appkit::objc2_app_kit::NSBezelStyle::Glass
        } else {
            nd_backend_appkit::objc2_app_kit::NSBezelStyle::Circular
        };
        c.check(round.bezelStyle() == want, &format!("circle: the system's round button ({:?})", round.bezelStyle()));
        if glass {
            let shape: isize = unsafe { nd_backend_appkit::objc2::msg_send![&*round, borderShape] };
            c.check(shape == 3, &format!("circle: a glass circle ({shape})"));
        }
        rig.close(opened);
    }

    struct Send {
        editing: bool,
    }

    impl Render for Send {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let green = nd_ui::prelude::hsla(0.36, 0.6, 0.42, 1.);
            let mut draft = Draft::default();
            draft.text = "hi".into();
            v_flex().p(px(12.)).w(px(400.)).child(
                composer("c", &draft).when(self.editing, |c| c.send_icon(Icon::Check, "Save Edit").send_fill(green)),
            )
        }
    }

    fn send_button(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("send", |_| Send { editing: false });
        let win = opened.id();
        rig.pump();
        let button = || find::<NSButton>(&rig.view(win, "c.send")).expect("send button");
        let tip = |b: &NSButton| b.toolTip().map(|t| t.to_string());
        c.check(tip(&button()).as_deref() == Some("Send"), "send: the default tooltip");
        let before = button().bezelColor();
        rig.update(&opened, |s, cx| {
            s.editing = true;
            cx.notify();
        });
        rig.pump();
        c.check(tip(&button()).as_deref() == Some("Save Edit"), "send: the edit tooltip");
        let after = button().bezelColor();
        c.check(after.is_some() && after != before, "send: the fill replaces the accent");
        rig.close(opened);
    }

    #[derive(Default)]
    struct Clip {
        source: String,
        ready: bool,
        seek: Option<(u64, f64)>,
        progress: Vec<VideoProgress>,
    }

    impl Render for Clip {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut v = video(self.source.clone())
                .id("clip")
                .muted(true)
                .w(px(160.))
                .h(px(90.))
                .on_ready(cx.listener(|this, _: &VideoReady, _, cx| {
                    this.ready = true;
                    cx.notify();
                }))
                .on_progress(cx.listener(|this, e: &VideoProgress, _, cx| {
                    this.progress.push(*e);
                    cx.notify();
                }));
            if let Some((request, at)) = self.seek {
                v = v.seek(request, at);
            }
            v_flex().p(px(12.)).child(v)
        }
    }

    fn video_progress(rig: &Rig, c: &mut Checks) {
        let clip = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/clip.mp4");
        let opened = rig.open("clip", |_| Clip { source: clip.into(), ..Clip::default() });
        let ready = until(rig, Duration::from_secs(10), || rig.read(&opened, |s| s.ready));
        c.check(ready, "video: the clip opens");
        let reported = until(rig, Duration::from_secs(5), || rig.read(&opened, |s| !s.progress.is_empty()));
        c.check(reported, "video: reports where it is once ready");
        rig.update(&opened, |s, cx| {
            s.progress.clear();
            s.seek = Some((1, 0.25));
            cx.notify();
        });
        let sought = until(rig, Duration::from_secs(5), || {
            rig.read(&opened, |s| s.progress.iter().any(|p| (p.position - 0.25).abs() < 0.05))
        });
        let got = rig.read(&opened, |s| s.progress.clone());
        c.check(sought, &format!("video: a seek moves it and is reported ({got:?})"));
        rig.close(opened);
    }

    struct Tails {
        loaded: usize,
    }

    impl Render for Tails {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let svg = "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'><rect width='40' height='30' fill='blue'/></svg>";
            let loaded = |this: &mut Self, _: &ImageLoaded, _: &mut Window, cx: &mut Context<Self>| {
                this.loaded += 1;
                cx.notify();
            };
            v_flex()
                .p(px(12.))
                .gap(px(8.))
                .child(
                    image(ImageSource::from(svg))
                        .id("tailed")
                        .bubble_tail(BubbleSide::Sent)
                        .w(px(126.))
                        .h(px(90.))
                        .rounded_lg()
                        .on_load(cx.listener(loaded)),
                )
                .child(
                    image(ImageSource::from(svg))
                        .id("plain")
                        .w(px(120.))
                        .h(px(90.))
                        .rounded_lg()
                        .on_load(cx.listener(loaded)),
                )
        }
    }

    fn tails(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("tails", |_| Tails { loaded: 0 });
        let win = opened.id();
        until(rig, Duration::from_secs(5), || rig.read(&opened, |s| s.loaded == 2));
        let mask = |id: &str| {
            let view = rig.view(win, id);
            let layer = view.layer().and_then(|l| unsafe { l.sublayers() }).and_then(|s| s.firstObject());
            layer.is_some_and(|l| l.mask().is_some())
        };
        c.check(mask("tailed"), "tail: the picture is cut to a bubble with its tail");
        c.check(!mask("plain"), "tail: a picture without one keeps its rounded corners");
        rig.close(opened);
    }

    struct Panel {
        open: bool,
    }

    impl Render for Panel {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().p(px(12.)).child(div().id("anchor").w(px(40.)).h(px(20.))).when(self.open, |col| {
                col.child(panel("p").w(px(200.)).h(px(100.)).child(div().id("inside").w(px(40.)).h(px(20.))))
            })
        }
    }

    fn panel_fade(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("panel", |_| Panel { open: false });
        let win = opened.id();
        rig.pump();
        rig.update(&opened, |s, cx| {
            s.open = true;
            cx.notify();
        });
        let window = || rig.view(win, "inside").window();
        let start = window().map(|w| w.alphaValue());
        if !reduce_motion() {
            c.check(start.is_some_and(|a| a < 1.), &format!("panel: opens transparent and fades in ({start:?})"));
        }
        let shown = until(rig, Duration::from_secs(2), || window().is_some_and(|w| w.alphaValue() >= 1.));
        c.check(shown, "panel: fully shown after the fade");
        let panel = window().expect("the panel window");
        rig.update(&opened, |s, cx| {
            s.open = false;
            cx.notify();
        });
        rig.pump();
        let gone = until(rig, Duration::from_secs(2), || !panel.isVisible());
        c.check(gone, "panel: ordered out once it has faded");
        rig.close(opened);
    }

    struct Bubble {
        reactions: Vec<Reaction>,
    }

    impl Render for Bubble {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p(px(24.))
                .child(chat_bubble("Hello", BubbleSide::Received).id("b").reactions(self.reactions.clone()))
        }
    }

    fn reaction_fade(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("bubble", |_| Bubble { reactions: Vec::new() });
        let win = opened.id();
        rig.pump();
        rig.update(&opened, |s, cx| {
            s.reactions = vec![Reaction { glyph: "\u{2764}\u{fe0f}".into(), count: 1, mine: false }];
            cx.notify();
        });
        let view = rig.view(win, "b");
        let layers = view.layer().and_then(|l| unsafe { l.sublayers() }).expect("bubble layers");
        let pill = layers.lastObject().expect("a reaction pill");
        let fading = unsafe { pill.animationForKey(&NSString::from_str("nd-enter")) }.is_some();
        if !reduce_motion() {
            c.check(fading, "reaction: one that lands on a shown bubble fades in");
        }
        rig.close(opened);
    }

    fn titlebar(rig: &Rig, c: &mut Checks) {
        let window = rig.platform.open_window("titlebar", 480., 320.);
        let room = |w: &nd_backend_appkit::NdWindow| {
            use nd_backend_appkit::objc2_app_kit::NSUserInterfaceItemIdentification;
            w.titlebarAccessoryViewControllers()
                .iter()
                .filter(|a| a.view().identifier().is_some_and(|i| i.to_string() == "nd.toolbar.room"))
                .map(|a| a.view().frame().size.height)
                .sum::<f64>()
        };
        // AppKit gives a bottom accessory at least a standard bar's height (36 pt), so a small
        // overflow grows the band by that much.
        nd_backend_appkit::titlebar_room(&window, 46.);
        let first = room(&window);
        c.check(first >= 8., &format!("titlebar: a 46 pt item grows the band ({first})"));
        nd_backend_appkit::titlebar_room(&window, 30.);
        c.check(room(&window) == first, "titlebar: a shorter item leaves it");
        nd_backend_appkit::titlebar_room(&window, 100.);
        c.check(room(&window) == 62., &format!("titlebar: a taller one grows the same accessory ({})", room(&window)));
        window.close();
    }

    struct Glasses;

    impl Render for Glasses {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p(px(12.))
                .gap(px(8.))
                .child(nd_components::glass().id("pill").w(px(120.)).h(px(36.)))
                .child(nd_components::glass().id("dot").w(px(36.)).h(px(36.)))
                .child(nd_components::glass().id("panel").w(px(200.)).h(px(200.)))
                .child(div().id("ring").size(px(60.)).rounded_full().border_2().child(div().id("inside").size(px(20.))))
        }
    }

    /// The HIG's shapes for Liquid Glass: a control-sized element is a capsule or a circle, a
    /// large surface square unless the app rounds it.
    fn glass_shapes(rig: &Rig, c: &mut Checks) {
        let glass = nd_backend_appkit::objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some();
        if !glass {
            return;
        }
        let opened = rig.open("glass", |_| Glasses);
        let win = opened.id();
        rig.pump();
        let radius =
            |id: &str| -> f64 { unsafe { nd_backend_appkit::objc2::msg_send![&*rig.view(win, id), cornerRadius] } };
        c.check(radius("pill") == 18., &format!("glass: a control-sized one is a capsule ({})", radius("pill")));
        c.check(radius("dot") == 18., &format!("glass: a square one is a circle ({})", radius("dot")));
        c.check(radius("panel") == 0., &format!("glass: a large surface stays square ({})", radius("panel")));
        let ring = rig.view(win, "ring").layer().map(|l| l.cornerRadius());
        c.check(ring == Some(30.), &format!("rounded_full(): the radius is half the size, not unbounded ({ring:?})"));
        rig.close(opened);
    }

    struct Busy {
        working: bool,
    }

    impl Render for Busy {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            use nd_components::{scaffold, toolbar};
            let (glyph, tip) = if self.working { (Icon::RotateCw, "Working") } else { (Icon::Inbox, "Idle") };
            scaffold()
                .toolbar(toolbar().item(nd_components::icon_button("activity", glyph).tooltip(tip)))
                .content(div().size_full())
        }
    }

    /// A Mail-style activity button: an icon-only toolbar button that swaps its icon while work
    /// runs. AppKit shows it as the toolbar item's own image, so the swap has to reach the item.
    fn toolbar_icon_patch(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("busy", |_| Busy { working: false });
        rig.pump();
        let item = |opened: &rig::Opened<Busy>| {
            let toolbar = opened.window.toolbar().expect("a toolbar");
            toolbar.items().iter().find_map(|i| {
                let tip = i.toolTip()?.to_string();
                (tip == "Idle" || tip == "Working").then(|| (tip, i.image()))
            })
        };
        let before = item(&opened);
        c.check(
            before.as_ref().is_some_and(|(tip, image)| tip == "Idle" && image.is_some()),
            "toolbar patch: the icon button shows as its item's image",
        );
        rig.update(&opened, |busy, cx| {
            busy.working = true;
            cx.notify();
        });
        rig.pump();
        let after = item(&opened);
        c.check(
            after.as_ref().is_some_and(|(tip, _)| tip == "Working"),
            &format!("toolbar patch: a new tooltip reaches the item ({:?})", after.as_ref().map(|a| &a.0)),
        );
        let swapped = match (&before, &after) {
            (Some((_, Some(old))), Some((_, Some(new)))) => !std::ptr::eq(&**old, &**new),
            _ => false,
        };
        c.check(swapped, "toolbar patch: a new icon reaches the item");
        rig.close(opened);
    }

    struct Transcript {
        rows: nd_virtual::ListState<u64>,
    }

    impl Render for Transcript {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            use nd_components::{scaffold, sidebar, toolbar};
            scaffold()
                .toolbar(toolbar().hide_title().navigation(icon(Icon::SquarePen, 16.)))
                .sidebar(sidebar().child(div().size_full()))
                .content_under_toolbar()
                .toolbar_extension(28.)
                .content_edge_on_hover()
                .content(
                    div()
                        .size_full()
                        .child(nd_virtual::list("transcript", &self.rows, |_key: u64, _, _| div().w_full().h(px(44.)))),
                )
        }
    }

    /// Messages' transcript: the list runs up under the toolbar, which blurs what scrolls under
    /// it, and its first row rests below the bar. The title stays in the toolbar, empty, and the
    /// compose button leads the content's part of it.
    fn under_toolbar(rig: &Rig, c: &mut Checks) {
        use nd_backend_appkit::objc2_app_kit::{NSScrollView, NSWindowTitleVisibility};
        let opened = rig.open("transcript", |cx| {
            let mut rows = nd_virtual::ListState::new(cx).estimated_row_height(px(44.));
            rows.set_items(0..60, cx);
            Transcript { rows }
        });
        rig.pump();
        rig.pump();
        let window = &opened.window;
        let content = window.contentView().expect("content view");
        let mut lists = Vec::new();
        fn walk(v: &NSView, out: &mut Vec<Retained<NSScrollView>>) {
            if let Some(s) = v.downcast_ref::<NSScrollView>() {
                out.push(Retained::from(s));
            }
            for sub in v.subviews().iter() {
                walk(&sub, out);
            }
        }
        walk(&content, &mut lists);
        let list = lists.iter().max_by(|a, b| a.frame().size.height.total_cmp(&b.frame().size.height)).expect("a list");
        let bars = list.safeAreaInsets().top;
        let in_window = list.convertRect_toView(list.bounds(), None);
        let top = in_window.origin.y + in_window.size.height;
        let height = content.frame().size.height;
        c.check(bars > 20., &format!("under toolbar: the list sits under the bars ({bars})"));
        c.check(
            (top - height).abs() < 1.,
            &format!("under toolbar: the list reaches the window's top ({top} of {height})"),
        );
        let inset = list.contentInsets().top;
        c.check((inset - bars).abs() < 1., &format!("under toolbar: the list is inset by the bars ({inset})"));
        c.check(
            (bars - 80.).abs() < 1.,
            &format!("under toolbar: toolbar_extension(28) adds to the 52 pt bars ({bars})"),
        );
        let pockets: Vec<f64> = list
            .subviews()
            .iter()
            .filter(|v| v.class().name().to_string_lossy().ends_with("NSScrollPocket"))
            .map(|v| v.alphaValue())
            .collect();
        c.check(
            pockets.iter().all(|a| *a == 0.),
            &format!("under toolbar: at rest the edge effect is off ({pockets:?})"),
        );
        let rest = list.contentView().bounds().origin.y;
        c.check((rest + bars).abs() < 1., &format!("under toolbar: the first row rests below the bar ({rest})"));
        if nd_backend_appkit::objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some() {
            c.check(
                window.titleVisibility() == NSWindowTitleVisibility::Visible && window.title().to_string().is_empty(),
                "under toolbar: a hidden title stays in the toolbar with no text",
            );
            use nd_backend_appkit::objc2_app_kit::NSAccessibility;
            let name = window.accessibilityTitle().map(|t| t.to_string());
            c.check(
                name.as_deref() == Some("transcript"),
                &format!("under toolbar: the window keeps its name ({name:?})"),
            );
        }
        let toolbar = window.toolbar().expect("toolbar");
        c.check(
            toolbar.items().iter().any(|i| i.isNavigational()),
            "under toolbar: navigation() is a navigational item",
        );
        rig.close(opened);
    }

    struct Presses {
        log: Vec<&'static str>,
    }

    impl Render for Presses {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p(px(12.))
                .gap(px(8.))
                .child(
                    v_flex()
                        .id("tile")
                        .p(px(6.))
                        .on_tap(record::<TapEvent>("tile", cx))
                        .child(avatar(Person::new("Ana Ruiz"), 60.).id("tile.avatar"))
                        .child(label("Ana")),
                )
                .child(
                    v_flex().id("row").on_double_tap(record::<DoubleTapEvent>("row double", cx)).child(
                        div()
                            .id("picture")
                            .on_tap(record::<TapEvent>("picture tap", cx))
                            .on_double_tap(record::<DoubleTapEvent>("picture double", cx))
                            .child(
                                image(ImageSource::path("/nonexistent/picture.png"))
                                    .id("picture.image")
                                    .w(px(120.))
                                    .h(px(80.)),
                            ),
                    ),
                )
                .child(
                    v_flex()
                        .id("message")
                        .on_double_tap(record::<DoubleTapEvent>("message double", cx))
                        .child(chat_bubble("Double click on these words", BubbleSide::Received).id("bubble")),
                )
                .child(div().id("plain").size(px(60.)).bg(hsla(0.6, 0.5, 0.5, 1.)).on_double_tap(record::<
                    DoubleTapEvent,
                >(
                    "plain double", cx
                )))
        }
    }

    fn record<E: 'static>(
        what: &'static str,
        cx: &mut Context<Presses>,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        cx.listener(move |this: &mut Presses, _: &E, _, cx| {
            this.log.push(what);
            cx.notify();
        })
    }

    /// Posts a click at the middle of `test_id` the way AppKit delivers one: to the view the
    /// window's hit test finds, with the click count and the time of a real press.
    fn click(rig: &Rig, opened: &rig::Opened<Presses>, test_id: &str, count: isize) -> String {
        use nd_backend_appkit::objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
        use nd_backend_appkit::objc2_foundation::{NSPoint, NSProcessInfo};
        let target = rig.view(opened.id(), test_id);
        let b = target.bounds();
        let in_window = target.convertPoint_toView(NSPoint::new(b.size.width / 2., b.size.height / 2.), None);
        let content = opened.window.contentView().expect("content view");
        // SAFETY: main thread, a view in a live window.
        let at = unsafe { content.superview() }.map_or(in_window, |s| s.convertPoint_fromView(in_window, None));
        let Some(hit) = content.hitTest(at) else { return "nothing".into() };
        let hit_class = hit.class().name().to_string_lossy().into_owned();
        let event = |kind| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind,
                in_window,
                NSEventModifierFlags::empty(),
                NSProcessInfo::processInfo().systemUptime(),
                opened.window.windowNumber(),
                None,
                0,
                count,
                1.,
            )
            .expect("mouse event")
        };
        hit.mouseDown(&event(NSEventType::LeftMouseDown));
        hit.mouseUp(&event(NSEventType::LeftMouseUp));
        hit_class
    }

    use nd_gpui::gpui;
    gpui::actions!(msg_gaps, [Photos]);

    fn menu_icons(c: &mut Checks) {
        use nd_backend_appkit::objc2::{msg_send, sel};
        use nd_backend_appkit::objc2_foundation::NSObjectProtocol;
        use nd_components::{ContextMenu, MenuItem};
        let mtm = nd_backend_appkit::objc2_foundation::MainThreadMarker::new().expect("main thread");
        let menu = |shown: bool| {
            let menu = ContextMenu::default().entry(MenuItem::action("Photos", Photos).icon(Icon::Image));
            let menu = if shown { menu.show_icons() } else { menu };
            nd_backend_appkit::context_menu(mtm, menu, &[])
        };
        let (shown, plain) = (menu(true), menu(false));
        let (shown, plain) = (shown.itemAtIndex(0).expect("a row"), plain.itemAtIndex(0).expect("a row"));
        c.check(shown.image().is_some() && plain.image().is_some(), "menu icons: both rows carry their symbol");
        if shown.respondsToSelector(sel!(preferredImageVisibility)) {
            let visibility = |i: &nd_backend_appkit::objc2_app_kit::NSMenuItem| -> isize {
                unsafe { msg_send![i, preferredImageVisibility] }
            };
            c.check(
                visibility(&shown) == 1 && visibility(&plain) == 0,
                &format!(
                    "menu icons: shown asks for visible, plain stays automatic ({}, {})",
                    visibility(&shown),
                    visibility(&plain)
                ),
            );
        }
    }

    fn menu_button_row(c: &mut Checks) {
        use nd_components::{ContextMenu, MenuButton};
        let mtm = nd_backend_appkit::objc2_foundation::MainThreadMarker::new().expect("main thread");
        let menu = ContextMenu::default().buttons(
            "Add Reaction",
            [
                MenuButton::emoji("Heart", "\u{2764}", Photos).selected(true),
                MenuButton::icon("More Reactions", Icon::Ellipsis, Photos).enabled(false),
            ],
        );
        let menu = nd_backend_appkit::context_menu(mtm, menu, &[]);
        let row = menu.itemAtIndex(0).expect("a row");
        let sub = row.submenu().expect("the buttons are a submenu");
        let (heart, more) = (sub.itemAtIndex(0).expect("heart"), sub.itemAtIndex(1).expect("more"));
        c.check(row.title().to_string() == "Add Reaction", "menu buttons: the submenu has the row's name");
        c.check(
            heart.title().to_string() == "\u{2764} Heart" && heart.state() == 1,
            "menu buttons: an emoji leads its name, the selected one is checked",
        );
        c.check(more.image().is_some() && !more.isEnabled(), "menu buttons: an icon button has its symbol");
    }

    #[derive(Default)]
    struct Swiped(std::rc::Rc<std::cell::RefCell<Vec<u32>>>, Option<nd_virtual::ListState<u32>>);

    impl Render for Swiped {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let state = self.1.get_or_insert_with(|| {
                let mut state = nd_virtual::ListState::new(cx);
                state.set_items((0..10).collect::<Vec<u32>>(), cx);
                state
            });
            let log = self.0.clone();
            nd_virtual::list("rows", state, |row: u32, _, _| {
                div().w_full().h(px(48.)).child(text(format!("Row {row}")))
            })
            .row_actions(move |row: u32, _| {
                let log = log.clone();
                nd_virtual::RowActions::new().swipe_to_act(px(64.)).leading(
                    nd_virtual::row_action("Reply").icon("reply").on_invoke(move |_, _| log.borrow_mut().push(row)),
                )
            })
            .size_full()
        }
    }

    fn row_swipes(rig: &Rig, c: &mut Checks) {
        use nd_backend_appkit::objc2::msg_send;
        use nd_backend_appkit::objc2_app_kit::{NSEvent, NSScreen, NSTableView};
        use nd_backend_appkit::objc2_foundation::{MainThreadMarker, NSPoint};
        use objc2_core_foundation::CGPoint;
        use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
        const BEGAN: i64 = 1;
        const CHANGED: i64 = 2;
        const ENDED: i64 = 4;
        const CANCELLED: i64 = 8;

        let log = std::rc::Rc::<std::cell::RefCell<Vec<u32>>>::default();
        let seen = log.clone();
        let opened = rig.open("row swipes", |_| Swiped(seen, None));
        rig.pump();
        let table = find::<NSTableView>(&opened.window.contentView().expect("content")).expect("a table");
        let mtm = MainThreadMarker::new().expect("main thread");
        let top = NSScreen::screens(mtm).firstObject().expect("a screen").frame().size.height;
        let send = |row: isize, dx: i32, phase: i64| {
            let cell = table.rectOfRow(row);
            let middle = NSPoint::new(cell.origin.x + cell.size.width / 2., cell.origin.y + cell.size.height / 2.);
            // An event of no window reports its screen position as the one in the window.
            let at = table.convertPoint_toView(middle, None);
            let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, 0, dx, 0).expect("event");
            CGEvent::set_location(Some(&event), CGPoint { x: at.x, y: top - at.y });
            CGEvent::set_integer_value_field(Some(&event), CGEventField::ScrollWheelEventIsContinuous, 1);
            CGEvent::set_integer_value_field(Some(&event), CGEventField::ScrollWheelEventScrollPhase, phase);
            let event = NSEvent::eventWithCGEvent(&event).expect("NSEvent");
            let right = event.scrollingDeltaX() * if event.isDirectionInvertedFromDevice() { 1. } else { -1. };
            let _: () = unsafe { msg_send![&*table, scrollWheel: &*event] };
            right
        };
        // The user's scroll direction setting decides which delta goes to the right.
        let right = if send(0, 1, BEGAN) > 0. { 1 } else { -1 };
        send(0, 0, CANCELLED);
        until(rig, Duration::from_secs(1), || false);
        let swipe = |row: isize, dx: i32, end: i64| {
            send(row, dx * right, BEGAN);
            (0..8).for_each(|_| {
                send(row, dx * right, CHANGED);
            });
            send(row, 0, end);
            rig.pump();
        };
        swipe(1, 12, CANCELLED);
        c.check(log.borrow().is_empty(), "row swipes: a cancelled swipe runs nothing");
        until(rig, Duration::from_secs(1), || false);
        swipe(1, -12, ENDED);
        c.check(log.borrow().is_empty(), "row swipes: a direction without an action runs nothing");
        swipe(1, 12, ENDED);
        swipe(2, 12, ENDED);
        c.check(*log.borrow() == [1, 2], &format!("row swipes: a second row while the first springs back ({log:?})"));
        rig.close(opened);
    }

    /// Posts a click at the middle of `test_id` through the window's `sendEvent:`, which is where
    /// a press on text decides between selection and a double tap. The release is queued first:
    /// the field editor tracks the press until it dequeues one.
    fn through_window(rig: &Rig, opened: &rig::Opened<Presses>, test_id: &str, count: isize) {
        use nd_backend_appkit::objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
        use nd_backend_appkit::objc2_foundation::{NSPoint, NSProcessInfo};
        let target = rig.view(opened.id(), test_id);
        let b = target.bounds();
        let in_window = target.convertPoint_toView(NSPoint::new(b.size.width / 2., b.size.height / 2.), None);
        let event = |kind| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind,
                in_window,
                NSEventModifierFlags::empty(),
                NSProcessInfo::processInfo().systemUptime(),
                opened.window.windowNumber(),
                None,
                0,
                count,
                1.,
            )
            .expect("mouse event")
        };
        opened.window.postEvent_atStart(&event(NSEventType::LeftMouseUp), false);
        opened.window.sendEvent(&event(NSEventType::LeftMouseDown));
        rig.pump();
    }

    /// A press on a media view (an avatar, a picture) is the element's around it: a
    /// pinned tile's picture selects it, a double click on a photo opens it. A double click on
    /// a plain element fires its double tap too.
    fn presses_through_media(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("presses", |_| Presses { log: Vec::new() });
        rig.pump();
        rig.pump();
        let settle = |rig: &Rig| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(700) {
                rig.pump();
            }
        };
        let log = |rig: &Rig| rig.read(&opened, |p| p.log.clone());

        let hit = click(rig, &opened, "tile.avatar", 1);
        settle(rig);
        c.check(
            log(rig) == ["tile"],
            &format!("press: a click on the avatar taps its tile (hit {hit}, {:?})", log(rig)),
        );
        rig.update(&opened, |p, _| p.log.clear());

        click(rig, &opened, "picture.image", 1);
        click(rig, &opened, "picture.image", 2);
        settle(rig);
        c.check(
            log(rig) == ["picture double"],
            &format!("press: a double click on a picture is its element's double tap, not a tap ({:?})", log(rig)),
        );
        rig.update(&opened, |p, _| p.log.clear());

        click(rig, &opened, "picture.image", 1);
        settle(rig);
        c.check(log(rig) == ["picture tap"], &format!("press: one click on a picture is one tap ({:?})", log(rig)));
        rig.update(&opened, |p, _| p.log.clear());

        click(rig, &opened, "plain", 1);
        click(rig, &opened, "plain", 2);
        settle(rig);
        c.check(log(rig) == ["plain double"], &format!("press: a double click on a plain element ({:?})", log(rig)));
        rig.update(&opened, |p, _| p.log.clear());

        through_window(rig, &opened, "bubble", 1);
        through_window(rig, &opened, "bubble", 2);
        settle(rig);
        let selected = opened.window.firstResponder().and_then(|r| {
            r.downcast::<nd_backend_appkit::objc2_app_kit::NSTextView>().ok().map(|t| t.selectedRange().length)
        });
        c.check(
            log(rig) == ["message double"] && selected.unwrap_or(0) == 0,
            &format!(
                "press: a double click on a bubble's text is its row's double tap and selects nothing ({:?}, {selected:?})",
                log(rig)
            ),
        );
        rig.close(opened);
    }
}
