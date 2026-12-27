//! Tier 2: the media family on the real AppKit backend. Images land as layer contents and
//! report once; the seek bar scrubs and commits once per drag and takes keys; lyrics follow,
//! hand over to a user scroll and resync; a shelf pages through its handle and hands a vertical
//! trackpad gesture to the page around it; bubbles and avatars
//! draw; the composer's text area submits on Return and turns pasted images into events. Each
//! widget also gets the echo check (feeding its reported value back emits nothing) and the
//! reentrancy check (props set from inside its own handler neither loop nor emit twice).
//! Prints `ND_MEDIA_MAPPING_OK`.

mod harness;

fn main() {
    #[cfg(target_os = "macos")]
    harness::main("gate_m6::media_mapping", || media::run());
    #[cfg(not(target_os = "macos"))]
    harness::main("gate_m6::media_mapping", || {});
}

#[cfg(target_os = "macos")]
#[path = "forms"]
mod media {
    mod rig;

    use std::io::Cursor;
    use std::time::{Duration, Instant};

    use nd_backend_appkit::objc2::rc::Retained;
    use nd_backend_appkit::objc2::runtime::ProtocolObject;
    use nd_backend_appkit::objc2::{ClassType, Message, sel};
    use nd_backend_appkit::objc2_app_kit::{
        NSButton, NSControl, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSPasteboard, NSPasteboardItem,
        NSPasteboardNameDrag, NSPasteboardType, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSScrollView,
        NSTextField, NSTextView, NSView, NSWindow,
    };
    use nd_backend_appkit::objc2_foundation::{NSArray, NSData, NSPoint, NSString};
    use nd_components::forms::{
        FilesDropped, FilesPasted, FilesUnread, ImagesPasted, NotSubmitted, TextSubmitted, Unsent, text_area,
    };
    use nd_components::media::*;
    use nd_ui::prelude::*;
    use nd_ui::semantics::SemanticAction;

    pub use rig::{Checks, Rig};

    pub fn run() -> ! {
        let rig = Rig::new();
        let mut c = Checks(0);
        images(&rig, &mut c);
        seek(&rig, &mut c);
        lyrics(&rig, &mut c);
        shelves(&rig, &mut c);
        shelf_in_page(&rig, &mut c);
        chat(&rig, &mut c);
        composer_field(&rig, &mut c);
        crowded_composer(&rig, &mut c);
        if c.0 == 0 {
            println!("ND_MEDIA_MAPPING_OK");
            std::process::exit(0);
        }
        println!("ND_MEDIA_MAPPING_FAILED {} check(s)", c.0);
        std::process::exit(1);
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([20, 120, 220, 255]));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).expect("png");
        out
    }

    /// Pumps until `done` holds or `limit` passes.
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

    fn mouse(view: &NSView, kind: NSEventType, x: f64, y: f64) -> Retained<NSEvent> {
        let window = view.window().expect("in a window");
        let at = view.convertPoint_toView(NSPoint::new(x, y), None);
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags::empty(),
            0.,
            window.windowNumber(),
            None,
            0,
            1,
            1.,
        )
        .expect("mouse event")
    }

    fn key_down(
        window: &NSWindow,
        key: &str,
        code: u16,
        modifiers: NSEventModifierFlags,
        repeats: bool,
    ) -> Retained<NSEvent> {
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            modifiers,
            0.,
            window.windowNumber(),
            None,
            &NSString::from_str(key),
            &NSString::from_str(key),
            repeats,
            code,
        )
        .expect("key event")
    }

    /// Makes `event` the one AppKit handles now.
    fn begin(event: &NSEvent) {
        let mtm = nd_backend_appkit::objc2_foundation::MainThreadMarker::new().expect("main thread");
        let app = nd_backend_appkit::objc2_app_kit::NSApplication::sharedApplication(mtm);
        app.postEvent_atStart(event, true);
        // SAFETY: a framework constant.
        let mode = unsafe { nd_backend_appkit::objc2_foundation::NSDefaultRunLoopMode };
        app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::KeyDown, None, mode, true);
        assert!(app.currentEvent().is_some_and(|current| current.isARepeat() == event.isARepeat()));
    }

    fn fire(control: &NSControl) {
        let mtm = nd_backend_appkit::objc2_foundation::MainThreadMarker::new().expect("main thread");
        let action = control.action().expect("action");
        let sender: &nd_backend_appkit::objc2::runtime::AnyObject = control;
        unsafe {
            nd_backend_appkit::objc2_app_kit::NSApplication::sharedApplication(mtm).sendAction_to_from(
                action,
                control.target().as_deref(),
                Some(sender),
            );
        }
    }

    fn find<T: ClassType + nd_backend_appkit::objc2::DowncastTarget>(view: &NSView) -> Option<Retained<T>> {
        for v in view.subviews().iter() {
            if let Some(t) = v.downcast_ref::<T>() {
                return Some(nd_backend_appkit::objc2::Message::retain(t));
            }
            if let Some(t) = find::<T>(&v) {
                return Some(t);
            }
        }
        None
    }

    struct Pics {
        loads: u32,
        tip: bool,
    }

    impl Render for Pics {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tip = if self.tip { "a" } else { "b" };
            v_flex().p(px(12.)).child(
                image(ImageSource::bytes("tier2-blue", png(128, 64)))
                    .id("img")
                    .alt("Blue")
                    .tooltip(tip)
                    .size(px(64.))
                    .rounded_full()
                    .on_load(cx.listener(|this, _: &ImageLoaded, _, cx| {
                        this.loads += 1;
                        // Reentrancy: a prop change from inside the handler.
                        this.tip = !this.tip;
                        cx.notify();
                    })),
            )
        }
    }

    fn images(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("images", |_| Pics { loads: 0, tip: false });
        let win = opened.id();
        let loaded = until(rig, Duration::from_secs(5), || rig.read(&opened, |p| p.loads) >= 1);
        c.check(loaded, "image: decodes off the main thread and reports ImageLoaded");
        let view = rig.view(win, "img");
        let layer = view.layer().and_then(|l| unsafe { l.sublayers() }).and_then(|s| s.firstObject());
        let has = layer.as_ref().is_some_and(|l| unsafe { l.contents() }.is_some());
        c.check(has, "image: the picture is the layer's contents");
        let radius = layer.as_ref().map_or(0., |l| l.cornerRadius());
        c.check((radius - 32.).abs() < 0.5, &format!("image: rounded_full clips to a circle ({radius})"));
        for _ in 0..5 {
            rig.pump();
        }
        c.check(
            rig.read(&opened, |p| p.loads) == 1,
            "image: one ImageLoaded, the handler's own update sets nothing more",
        );
        let node = rig.node(win, "img").expect("img node");
        c.check(node.role == nd_ui::Role::Image && node.name == "Blue", "image: role and alt");
        rig.close(opened);
    }

    struct Scrub {
        clock: PlaybackClock,
        log: Vec<Seeked>,
    }

    impl Render for Scrub {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().p(px(12.)).child(
                seek_bar("seek", self.clock)
                    .duration(Some(Duration::from_secs(100)))
                    .buffered(Some(Duration::from_secs(60)))
                    .show_times()
                    .w(px(400.))
                    .on_seek(cx.listener(|this, e: &Seeked, _, cx| {
                        this.log.push(*e);
                        // Echo and reentrancy: the app applies a commit at once.
                        if e.phase == SeekPhase::Committed {
                            this.clock = PlaybackClock::paused(e.position);
                        }
                        cx.notify();
                    })),
            )
        }
    }

    fn seek(rig: &Rig, c: &mut Checks) {
        let opened =
            rig.open("seek", |_| Scrub { clock: PlaybackClock::paused(Duration::from_secs(10)), log: Vec::new() });
        let win = opened.id();
        let view = rig.view(win, "seek");
        let w = view.bounds().size.width;
        view.mouseDown(&mouse(&view, NSEventType::LeftMouseDown, w * 0.5, 8.));
        view.mouseDragged(&mouse(&view, NSEventType::LeftMouseDragged, w * 0.25, 8.));
        view.mouseUp(&mouse(&view, NSEventType::LeftMouseUp, w * 0.25, 8.));
        rig.pump();
        rig.pump();
        let log = rig.read(&opened, |s| s.log.clone());
        let commits: Vec<&Seeked> = log.iter().filter(|e| e.phase == SeekPhase::Committed).collect();
        c.check(log.first().is_some_and(|e| e.phase == SeekPhase::Scrubbing), "seek: a press scrubs");
        c.check(commits.len() == 1, &format!("seek: one commit per drag ({log:?})"));
        c.check(
            commits.first().is_some_and(|e| e.position.as_secs() == 25),
            "seek: the commit lands where it was released",
        );
        let before = rig.read(&opened, |s| s.log.len());
        for _ in 0..4 {
            rig.pump();
        }
        c.check(rig.read(&opened, |s| s.log.len()) == before, "seek: feeding the commit back emits nothing");
        let window = view.window().expect("window");
        window.makeFirstResponder(Some(&view));
        let key = key_down(&window, "\u{f703}", 124, NSEventModifierFlags::empty(), false);
        view.keyDown(&key);
        rig.pump();
        let last = rig.read(&opened, |s| s.log.last().copied());
        c.check(last.is_some_and(|e| e.position.as_secs() == 30), &format!("seek: Right steps 5 s ({last:?})"));
        c.check(rig.perform(win, "seek", SemanticAction::SetValue("1:00".into())).is_ok(), "seek: setValue");
        let last = rig.read(&opened, |s| s.log.last().copied());
        c.check(
            last.is_some_and(|e| e.position.as_secs() == 60 && e.phase == SeekPhase::Committed),
            "seek: setValue commits",
        );
        rig.close(opened);
    }

    struct Sing {
        lyrics: Lyrics,
        follow: Vec<bool>,
        clicks: u32,
    }

    impl Render for Sing {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().size_full().child(
                lyrics_view("lyrics", self.lyrics.clone(), PlaybackClock::paused(Duration::from_secs(40)))
                    .on_follow_change(cx.listener(|this, e: &LyricsFollowChanged, _, cx| {
                        this.follow.push(e.following);
                        cx.notify();
                    }))
                    .on_line_click(cx.listener(|this, _: &LyricClicked, _, cx| {
                        this.clicks += 1;
                        cx.notify();
                    }))
                    .size_full(),
            )
        }
    }

    fn song() -> Lyrics {
        Lyrics::synced((0..30).map(|i| {
            LyricLine::new(Duration::from_secs(2 * i + 1), format!("Line number {i} of the song"))
                .end(Duration::from_secs(2 * i + 2))
        }))
    }

    fn lyrics(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("lyrics", |_| Sing { lyrics: song(), follow: Vec::new(), clicks: 0 });
        let win = opened.id();
        let view = rig.view(win, "lyrics");
        let scroll = find::<NSScrollView>(&view).expect("lyrics scroll view");
        for _ in 0..4 {
            rig.pump();
        }
        let clip = scroll.contentView();
        let followed = clip.bounds().origin.y;
        c.check(followed > 100., &format!("lyrics: the view follows to the line at 40 s ({followed})"));
        clip.setBoundsOrigin(NSPoint::new(0., followed - 120.));
        rig.pump();
        clip.setBoundsOrigin(NSPoint::new(0., followed - 160.));
        rig.pump();
        c.check(rig.read(&opened, |s| s.follow.clone()) == [false], "lyrics: a user scroll stops following once");
        let resync = find::<NSButton>(&view).expect("resync button");
        c.check(!resync.isHidden(), "lyrics: the resync button shows");
        fire(&resync);
        let back = until(rig, Duration::from_secs(2), || (clip.bounds().origin.y - followed).abs() < 2.);
        c.check(rig.read(&opened, |s| s.follow.clone()) == [false, true] && back, "lyrics: resync follows again");
        c.check(resync.isHidden(), "lyrics: the resync button hides");
        rig.close(opened);
    }

    struct Shelves {
        handle: ShelfHandle,
        scrolled: Vec<ShelfScrolled>,
    }

    impl Render for Shelves {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().w_full().child(
                shelf("shelf", &self.handle)
                    .gap_4()
                    .px_4()
                    .h(px(140.))
                    .children((0..8).map(|i| div().id(format!("card{i}")).w(px(120.)).h(px(120.)).flex_none()))
                    .on_scroll(cx.listener(|this, e: &ShelfScrolled, _, cx| {
                        this.scrolled.push(*e);
                        cx.notify();
                    })),
            )
        }
    }

    fn shelves(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("shelf", |_| Shelves { handle: ShelfHandle::new(), scrolled: Vec::new() });
        rig.pump();
        let handle = rig.read(&opened, |s| s.handle.clone());
        c.check(!handle.can_page_back() && handle.can_page_forward(), "shelf: at the start it pages forward only");
        rig.update(&opened, |s, cx| {
            s.handle.page(1);
            cx.notify();
        });
        let last = std::cell::Cell::new(-1f32);
        let settled = until(rig, Duration::from_secs(3), || {
            let o = handle.offset();
            let still = (o - last.replace(o)).abs() < 0.1;
            o > 100. && still
        });
        let offset = handle.offset();
        c.check(settled, &format!("shelf: a page request scrolls ({offset})"));
        // Cards sit 136 apart after a 16 inset; a page of 480 less a card lands on the third edge.
        c.check((offset - 272.).abs() < 1., &format!("shelf: lands on a card edge ({offset})"));
        let events = rig.read(&opened, |s| s.scrolled.clone());
        c.check(events.last().is_some_and(|e| e.can_page_back), "shelf: ShelfScrolled reports it can page back");
        let count = events.len();
        rig.update(&opened, |_, cx| cx.notify());
        rig.pump();
        c.check(rig.read(&opened, |s| s.scrolled.len()) == count, "shelf: a re-render emits nothing");
        rig.close(opened);
    }

    struct Page;

    impl Render for Page {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .id("page")
                .w_full()
                .h(px(400.))
                .overflow_y_scroll()
                .child(div().w_full().h(px(40.)).flex_none())
                .child(
                    shelf("inner", &ShelfHandle::new())
                        .gap_4()
                        .px_4()
                        .h(px(140.))
                        .flex_none()
                        .children((0..8).map(|i| div().id(format!("pc{i}")).w(px(120.)).h(px(120.)).flex_none())),
                )
                .children((0..30).map(|i| div().id(format!("pr{i}")).w_full().h(px(60.)).flex_none()))
        }
    }

    fn scroll_views(view: &NSView, out: &mut Vec<Retained<NSScrollView>>) {
        if let Some(s) = view.downcast_ref::<NSScrollView>() {
            out.push(s.retain());
        }
        for child in view.subviews() {
            scroll_views(&child, out);
        }
    }

    /// One continuous scroll event with a finger phase or a momentum phase, as a trackpad sends.
    fn trackpad(dx: i32, dy: i32, phase: i64, momentum: i64) -> Retained<NSEvent> {
        use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
        let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, dy, dx, 0).expect("event");
        CGEvent::set_integer_value_field(Some(&event), CGEventField::ScrollWheelEventIsContinuous, 1);
        CGEvent::set_integer_value_field(Some(&event), CGEventField::ScrollWheelEventScrollPhase, phase);
        CGEvent::set_integer_value_field(Some(&event), CGEventField::ScrollWheelEventMomentumPhase, momentum);
        NSEvent::eventWithCGEvent(&event).expect("NSEvent")
    }

    /// A gesture as AppKit delivers it to the scroll view it latched: began, `steps` changes,
    /// ended, then momentum that decays.
    fn gesture(target: &NSScrollView, rig: &Rig, dx: i32, dy: i32, steps: u32) {
        let send = |e: Retained<NSEvent>| {
            let _: () = unsafe { objc2::msg_send![target, scrollWheel: &*e] };
        };
        send(trackpad(dx, dy, 1, 0));
        for _ in 0..steps {
            send(trackpad(dx, dy, 2, 0));
            rig.pump();
        }
        send(trackpad(0, 0, 4, 0));
        send(trackpad(dx, dy, 0, 1));
        for _ in 0..steps {
            send(trackpad(dx / 2, dy / 2, 0, 2));
        }
        send(trackpad(0, 0, 0, 3));
        rig.pump();
    }

    fn shelf_in_page(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("shelf in page", |_| Page);
        rig.pump();
        let mut found = Vec::new();
        scroll_views(&opened.window.contentView().expect("content"), &mut found);
        let page = found.iter().find(|s| (s.frame().size.height - 400.).abs() < 1.).cloned();
        let inner = found.iter().find(|s| (s.frame().size.height - 140.).abs() < 1.).cloned();
        let (Some(page), Some(inner)) = (page, inner) else {
            c.check(false, &format!("shelf in page: both scroll views exist ({} found)", found.len()));
            rig.close(opened);
            return;
        };
        let at = |s: &NSScrollView| s.contentView().bounds().origin;
        // Fingers up: the page scrolls down. Over the shelf, as AppKit latches it there. The page
        // starts at minus its top content inset, not at zero.
        let start = at(&page).y;
        gesture(&inner, rig, 0, -12, 10);
        let (moved, sideways) = (at(&page).y - start, at(&inner).x);
        c.check(moved > 100., &format!("shelf in page: a vertical gesture over a shelf scrolls the page ({moved})"));
        c.check(sideways.abs() < 0.5, &format!("shelf in page: and leaves the shelf alone ({sideways})"));
        let before = at(&page).y;
        // Fingers left: the shelf moves on.
        gesture(&inner, rig, -12, 1, 10);
        let sideways = at(&inner).x;
        c.check(sideways > 50., &format!("shelf in page: a sideways gesture scrolls the shelf ({sideways})"));
        c.check((at(&page).y - before).abs() < 0.5, "shelf in page: and leaves the page where it was");
        rig.close(opened);
    }

    struct Thread;

    impl Render for Thread {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .w_full()
                .p(px(12.))
                .child(chat_row(
                    "m1",
                    ChatMessage::received("Hello there, how are you doing today?").sender(Person::new("Ada Lovelace")),
                ))
                .child(chat_row("m2", ChatMessage::sent("Fine")))
                .child(avatar_group([Person::new("Ada L"), Person::new("Bo"), Person::new("Cy")], 40.).id("group"))
        }
    }

    fn chat(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("chat", |_| Thread);
        let win = opened.id();
        rig.pump();
        let bubble = rig.view(win, "m1");
        let label = find::<NSTextField>(&bubble).expect("bubble text");
        c.check(label.stringValue().to_string().starts_with("Hello"), "bubble: the text is a label");
        c.check(
            bubble.frame().size.width <= f64::from(BUBBLE.max_width + BUBBLE.tail_width) + 0.5,
            "bubble: capped width",
        );
        let short = rig.view(win, "m2");
        c.check(short.frame().size.width < 100., &format!("bubble: hugs short text ({})", short.frame().size.width));
        let sent_x = short.frame().origin.x + short.frame().size.width;
        c.check(sent_x > 400., &format!("bubble: sent sits trailing ({sent_x})"));
        let group = rig.view(win, "group");
        let discs = group
            .layer()
            .and_then(|l| unsafe { l.sublayers() })
            .and_then(|s| s.firstObject())
            .and_then(|g| unsafe { g.sublayers() });
        c.check(discs.is_some_and(|d| d.count() == 3), "avatar group: one disc per person");
        rig.close(opened);
    }

    struct Field {
        text: SharedString,
        submits: Vec<SharedString>,
        images: u32,
        files: Vec<Result<Vec<std::path::PathBuf>, FilesUnread>>,
        takes_files: bool,
        dropped: usize,
        disabled: bool,
        /// How many pastes went with each submit, and the submits that did not happen.
        pasted: Vec<usize>,
        unsent: Vec<Unsent>,
    }

    impl Render for Field {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().p(px(12.)).child(
                text_area("field")
                    .text(self.text.clone())
                    .min_lines(1)
                    .max_lines(8)
                    .submit_on_return()
                    .accepts_media()
                    .disabled(self.disabled)
                    .rounded_xl()
                    .w(px(300.))
                    .on_change(cx.listener(|this, e: &nd_components::forms::TextChanged, _, cx| {
                        this.text = e.text.clone();
                        cx.notify();
                    }))
                    .on_submit(cx.listener(|this, e: &TextSubmitted, _, cx| {
                        this.submits.push(e.text.clone());
                        this.pasted.push(e.pasted.len());
                        this.text = SharedString::default();
                        cx.notify();
                    }))
                    .on_images(cx.listener(|this, _: &ImagesPasted, _, cx| {
                        this.images += 1;
                        cx.notify();
                    }))
                    .on_files(cx.listener(|this, e: &FilesDropped, _, _| this.dropped += e.paths.len()))
                    .on_not_submitted(cx.listener(|this, e: &NotSubmitted, _, _| this.unsent.push(e.why)))
                    .when(self.takes_files, |field| {
                        field
                            .on_paste_files(cx.listener(|this, e: &FilesPasted, _, _| this.files.push(e.files.clone())))
                    }),
            )
        }
    }

    /// Text in through the input system, as a keyboard delivers it.
    fn type_into(tv: &NSTextView, text: &NSString) {
        let anywhere = nd_backend_appkit::objc2_foundation::NSRange::new(
            nd_backend_appkit::objc2_foundation::NSNotFound as usize,
            0,
        );
        unsafe { nd_backend_appkit::objc2_app_kit::NSTextInputClient::insertText_replacementRange(tv, text, anywhere) };
    }

    /// The input method shows `text` as composed.
    fn compose(tv: &NSTextView, text: &str) {
        use nd_backend_appkit::objc2_foundation::{NSNotFound, NSRange};
        let (caret, anywhere) = (NSRange::new(text.len(), 0), NSRange::new(NSNotFound as usize, 0));
        let text = NSString::from_str(text);
        // SAFETY: a string is what the call takes.
        unsafe {
            nd_backend_appkit::objc2_app_kit::NSTextInputClient::setMarkedText_selectedRange_replacementRange(
                tv, &text, caret, anywhere,
            )
        };
    }

    /// A chat 200 pt tall whose message has 100 files.
    struct Crowded(Draft);

    impl Render for Crowded {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let chat = v_flex().id("chat").w(px(320.)).h(px(200.));
            v_flex().child(chat.child(div().flex_1().min_h_0()).child(composer("composer", &self.0)))
        }
    }

    fn crowded_composer(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("crowded", |_| {
            let mut draft = Draft::default();
            draft.text = "hi".into();
            (0..100).for_each(|i| draft.attach(format!("/tmp/file-{i}.txt")));
            Crowded(draft)
        });
        rig.pump();
        rig.pump();
        let win = opened.id();
        let area = |id: &str| {
            let b = rig.node(win, id).and_then(|n| n.bounds).unwrap_or_else(|| panic!("{id} laid out"));
            (b.origin.y, b.origin.y + b.size.height)
        };
        let (chat, list) = (area("chat"), area("composer.attachments"));
        for id in ["composer.field", "composer.send"] {
            let (top, bottom) = area(id);
            c.check(top >= list.1 && bottom <= chat.1, &format!("crowded: {id} at {top} to {bottom} in {chat:?}"));
        }
        let scroll = rig.view(win, "composer.attachments").downcast::<NSScrollView>();
        let scroll = scroll.ok().or_else(|| find::<NSScrollView>(&rig.view(win, "composer")));
        let sizes = scroll.map(|s| (s.frame().size.height, s.documentView().map_or(0., |d| d.frame().size.height)));
        c.check(
            sizes.is_some_and(|(shown, whole)| shown <= f64::from(ATTACHMENTS_HEIGHT) && whole > 5. * shown),
            &format!("crowded: the attachments scroll, {sizes:?}"),
        );
        rig.close(opened);
    }

    fn composer_field(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("composer", |_| Field {
            text: "".into(),
            submits: vec![],
            images: 0,
            files: vec![],
            takes_files: true,
            dropped: 0,
            disabled: false,
            pasted: vec![],
            unsent: vec![],
        });
        let win = opened.id();
        let scroll = rig.view(win, "field").downcast::<NSScrollView>().expect("scroll view");
        let tv = scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()).expect("text view");
        let one_line = scroll.frame().size.height;
        let window = tv.window().expect("window");
        window.makeFirstResponder(Some(&tv));
        type_into(&tv, &NSString::from_str("hello"));
        rig.pump();
        c.check(rig.read(&opened, |f| f.text.to_string()) == "hello", "composer field: typing reaches the app");
        unsafe { nd_backend_appkit::objc2_app_kit::NSTextInputClient::doCommandBySelector(&*tv, sel!(insertNewline:)) };
        rig.pump();
        c.check(rig.read(&opened, |f| f.submits.clone()) == ["hello"], "composer field: Return submits");
        c.check(!tv.string().to_string().contains('\n'), "composer field: Return inserts no line break");
        c.check(tv.string().to_string().is_empty(), "composer field: the app's cleared text lands");
        type_into(&tv, &NSString::from_str("a\nb\nc\nd"));
        rig.pump();
        rig.pump();
        let grown = scroll.frame().size.height;
        c.check(grown > one_line * 2., &format!("composer field: grows with its lines ({one_line} to {grown})"));
        let pb = NSPasteboard::pasteboardWithUniqueName();
        pb.clearContents();
        let data = NSData::with_bytes(&png(4, 4));
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypePNG }]);
        unsafe { pb.declareTypes_owner(&types, None) };
        pb.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG });
        let took = tv.readSelectionFromPasteboard(&pb);
        rig.pump();
        c.check(took && rig.read(&opened, |f| f.images) == 1, "composer field: a pasted image becomes ImagesPasted");
        c.check(!tv.string().to_string().contains('\u{fffc}'), "composer field: no attachment glyph in the text");
        let (before, url) = (tv.string().to_string(), unsafe { NSPasteboardTypeFileURL });
        for address in ["file:///tmp/a%20b.txt", "https://example.org"] {
            pb.clearContents();
            unsafe { pb.declareTypes_owner(&NSArray::from_slice(&[url, NSPasteboardTypePNG]), None) };
            pb.setString_forType(&NSString::from_str(address), url);
            pb.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG });
            tv.readSelectionFromPasteboard(&pb);
            rig.pump();
        }
        let files = rig.read(&opened, |f| (f.files.clone(), f.images));
        c.check(
            files.0.first() == Some(&Ok(vec!["/tmp/a b.txt".into()])),
            &format!("composer field: files, {files:?}"),
        );
        c.check(files.0.get(1) == Some(&Err(FilesUnread)), "composer field: a file with no path here is unread");
        c.check(
            files.1 == 1 && tv.string().to_string() == before,
            "composer field: files bring no picture and no text",
        );
        let item = |kind: &NSPasteboardType, address: &str| {
            let item = NSPasteboardItem::new();
            item.setString_forType(&NSString::from_str(address), kind);
            ProtocolObject::from_retained(item)
        };
        pb.clearContents();
        pb.writeObjects(&NSArray::from_retained_slice(&[
            item(url, "file:///tmp/a"),
            item(url, "https://example.org"),
            item(url, "file:///tmp/b"),
        ]));
        tv.readSelectionFromPasteboard(&pb);
        rig.pump();
        let last = rig.read(&opened, |f| f.files.last().cloned());
        c.check(last == Some(Err(FilesUnread)), &format!("composer field: no shorter list, {last:?}"));

        pb.clearContents();
        pb.writeObjects(&NSArray::from_retained_slice(&[item(url, "file:///tmp/a")]));
        let before = rig.read(&opened, |f| f.files.len());
        for (repeats, count) in [(false, 1), (true, 1), (true, 1), (false, 2)] {
            begin(&key_down(&window, "v", 9, NSEventModifierFlags::Command, repeats));
            tv.readSelectionFromPasteboard(&pb);
            rig.pump();
            let pasted = rig.read(&opened, |f| f.files.len()) - before;
            c.check(pasted == count, &format!("composer field: Command-V held down pastes files once, {pasted}"));
        }

        rig.update(&opened, |f, cx| {
            (f.text, f.submits) = ("hi".into(), vec![]);
            cx.notify();
        });
        rig.pump();
        let submit = || {
            rig.app.borrow_mut().submit_id(win, "field");
            rig.pump();
            rig.pump();
        };
        submit();
        c.check(rig.read(&opened, |f| f.submits.clone()) == ["hi"], "composer field: the app's own submit");
        window.makeFirstResponder(Some(&tv));
        type_into(&tv, &NSString::from_str("hi"));
        compose(&tv, "k");
        rig.pump();
        submit();
        let (sent, text) = rig.read(&opened, |f| (f.submits.clone(), f.text.clone()));
        c.check(
            sent == ["hi", "hik"] && text.is_empty() && tv.string().to_string().is_empty(),
            &format!("composer field: a submit ends a composition, {sent:?} {text:?} {:?}", tv.string()),
        );
        let unsent = rig.read(&opened, |f| f.unsent.clone());
        c.check(unsent.is_empty(), &format!("composer field: a submit that happened has no other end, {unsent:?}"));

        // A message names the pastes in front of it.
        begin(&key_down(&window, "v", 9, NSEventModifierFlags::Command, false));
        tv.readSelectionFromPasteboard(&pb);
        submit();
        let pasted = rig.read(&opened, |f| f.pasted.clone());
        c.check(pasted.last().is_some_and(|count| *count > 0), &format!("composer field: files go along, {pasted:?}"));

        rig.update(&opened, |f, cx| {
            f.disabled = true;
            cx.notify();
        });
        rig.pump();
        let sent = rig.read(&opened, |f| f.submits.len());
        submit();
        let (after, unsent) = rig.read(&opened, |f| (f.submits.len(), f.unsent.clone()));
        c.check(
            after == sent && unsent == [Unsent::Disabled],
            &format!("composer field: a disabled one says that it sends nothing, {unsent:?}"),
        );

        // A field that takes no pasted files leaves them, with the picture beside them, to AppKit. Dropped ones
        // it takes.
        rig.update(&opened, |f, cx| {
            (f.disabled, f.takes_files) = (false, false);
            cx.notify();
        });
        rig.pump();
        let before = rig.read(&opened, |f| (f.files.len(), f.images));
        let drag = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
        for board in [&pb, &drag] {
            board.clearContents();
            unsafe { board.declareTypes_owner(&NSArray::from_slice(&[url, NSPasteboardTypePNG]), None) };
            board.setString_forType(&NSString::from_str("file:///tmp/a"), url);
            board.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG });
            tv.readSelectionFromPasteboard(board);
            rig.pump();
            let now = rig.read(&opened, |f| (f.files.len(), f.images));
            let dropped = rig.read(&opened, |f| f.dropped);
            c.check(
                now == before && dropped == usize::from(std::ptr::eq(board, &drag)),
                &format!("composer field: files it does not take, {before:?} {now:?}, dropped {dropped}"),
            );
        }
        rig.close(opened);
    }
}
