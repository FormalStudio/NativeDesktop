//! `shelf` on AppKit: an `NSScrollView` that scrolls sideways only, its document holding the
//! node's children at the frames nd lays them out at, with circular system buttons over the
//! edges to page it. A scroll that settles off a card's edge glides to the nearest one, once the
//! fingers and their momentum are done.
//!
//! A shelf sits in a page that scrolls the other way. AppKit latches a trackpad gesture to the
//! scroll view under the pointer when it starts, and a sideways-only scroll view keeps a vertical
//! gesture, so the page stalls and stutters whenever a shelf passes under the pointer. A gesture
//! that starts mostly vertical goes to the enclosing scroll view whole, momentum included.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use nd_components::media::{ShelfArrows, ShelfProps, ShelfScroll, ShelfScrolled, scroll_target, snap_offset};
use nd_core::Rect;
use nd_theme::Theme;
use nd_ui::events::Emit;
use nd_ui::semantics::{ActionError, SemanticAction};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSBezelStyle, NSButton, NSEvent, NSEventModifierFlags,
    NSEventPhase, NSResponder, NSScrollElasticity, NSScrollView, NSScrollViewDidEndLiveScrollNotification,
    NSScrollViewWillStartLiveScrollNotification, NSView, NSViewBoundsDidChangeNotification,
};
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSTimer,
};

use super::{Input, NdMediaView, reduce_motion};
use crate::custom::{CustomCx, CustomNative, CustomWidget, Waker};

/// How long a mouse wheel scroll must be still before it snaps. A trackpad scroll snaps when its
/// live scroll ends.
const SETTLE: f64 = 0.18;

#[derive(Default)]
pub struct ShelfScrollIvars {
    /// The gesture under way started vertical and belongs to the page.
    passing: Cell<bool>,
}

define_class!(
    // SAFETY: NSScrollView has no subclassing requirements beyond calling super, and this type
    // does not implement Drop.
    #[unsafe(super(NSScrollView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ShelfScrollIvars]
    pub struct NdShelfScrollView;

    impl NdShelfScrollView {
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.passes(event) {
                if let Some(next) = unsafe { self.nextResponder() } {
                    let _: () = unsafe { msg_send![&*next, scrollWheel: event] };
                }
            } else {
                let _: () = unsafe { msg_send![super(self), scrollWheel: event] };
            }
        }
    }
);

impl NdShelfScrollView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ShelfScrollIvars::default());
        unsafe { msg_send![super(this), init] }
    }

    /// Whether `event` belongs to the page: every event of a gesture that began mostly vertical,
    /// through its momentum, and a mouse wheel turned without a sideways component.
    fn passes(&self, event: &NSEvent) -> bool {
        let passing = &self.ivars().passing;
        let (phase, momentum) = (event.phase(), event.momentumPhase());
        let (dx, dy) = (event.scrollingDeltaX().abs(), event.scrollingDeltaY().abs());
        if phase.contains(NSEventPhase::MayBegin) || phase.contains(NSEventPhase::Began) {
            passing.set(dy > dx);
            if phase.contains(NSEventPhase::MayBegin) && dx == 0. && dy == 0. {
                // Fingers resting, direction unknown: the first moving event decides.
                passing.set(false);
                return false;
            }
            return passing.get();
        }
        if phase.is_empty() && momentum.is_empty() {
            return dx == 0. && dy > 0.;
        }
        let pass = passing.get();
        if momentum.contains(NSEventPhase::Ended) || momentum.contains(NSEventPhase::Cancelled) {
            passing.set(false);
        }
        pass
    }
}

pub(crate) struct ShelfWidget;

impl CustomWidget for ShelfWidget {
    fn create(&self, cx: &CustomCx<'_>) -> Box<dyn CustomNative> {
        let mtm = cx.mtm();
        let props = props(cx).clone();
        let view = NdMediaView::new(mtm);
        let scroll = Retained::into_super(NdShelfScrollView::new(mtm));
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(true);
        scroll.setHasVerticalScroller(false);
        scroll.setAutohidesScrollers(true);
        scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        scroll.setHorizontalScrollElasticity(NSScrollElasticity::Automatic);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        let document = NdMediaView::new(mtm);
        scroll.setDocumentView(Some(&document));
        view.addSubview(&scroll);
        let arrow = |icon: &str, tip: &str| {
            let b = NSButton::new(mtm);
            b.setBezelStyle(NSBezelStyle::Circular);
            b.setImage(crate::icons::symbol(icon).as_deref());
            b.setToolTip(Some(&objc2_foundation::NSString::from_str(tip)));
            b.setHidden(true);
            view.addSubview(&b);
            b
        };
        let back = arrow("chevron-left", "Back");
        let forward = arrow("chevron-right", "Forward");
        let inner = Rc::new_cyclic(|weak| ShelfInner {
            weak: weak.clone(),
            advance: RefCell::new(None),
            focused: Cell::new(false),
            view,
            scroll,
            document,
            back,
            forward,
            props: RefCell::new(props),
            hovered: Cell::new(false),
            destination: Cell::new(None),
            fitting: Cell::new(false),
            geometry: Cell::new(None),
            flags: Cell::new(None),
            settle: RefCell::new(None),
            live: Cell::new(false),
            observer: RefCell::new(Vec::new()),
            targets: RefCell::new(Vec::new()),
            emit: cx.emitter(),
            wake: cx.waker(),
        });
        inner.view.set_input(Rc::downgrade(&inner) as Weak<dyn Input>);
        inner.wire(cx);
        Box::new(ShelfNative { inner })
    }
}

fn props<'a>(cx: &'a CustomCx<'_>) -> &'a ShelfProps {
    cx.props().downcast_ref::<ShelfProps>().expect("shelf node needs ShelfProps")
}

struct ShelfInner {
    weak: Weak<Self>,
    advance: RefCell<Option<Retained<NSTimer>>>,
    focused: Cell<bool>,
    view: Retained<NdMediaView>,
    scroll: Retained<NSScrollView>,
    document: Retained<NdMediaView>,
    back: Retained<NSButton>,
    forward: Retained<NSButton>,
    props: RefCell<ShelfProps>,
    hovered: Cell<bool>,
    destination: Cell<Option<f64>>,
    fitting: Cell<bool>,
    geometry: Cell<Option<(f32, f32, usize)>>,
    /// The paging flags last reported, so `ShelfScrolled` fires only when they change.
    flags: Cell<Option<(bool, bool)>>,
    settle: RefCell<Option<Retained<NSTimer>>>,
    /// The user's fingers or their momentum are moving the shelf.
    live: Cell<bool>,
    observer: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
    targets: RefCell<Vec<Retained<crate::forms::NdControlTarget>>>,
    emit: Emit,
    wake: Waker,
}

impl Drop for ShelfInner {
    fn drop(&mut self) {
        if let Some(t) = self.advance.get_mut().take() {
            t.invalidate();
        }
        for o in self.observer.get_mut().drain(..) {
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
        if let Some(t) = self.settle.get_mut().take() {
            t.invalidate();
        }
    }
}

impl ShelfInner {
    fn wire(self: &Rc<Self>, cx: &CustomCx<'_>) {
        let clip = self.scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let me = Rc::downgrade(self);
        let moved = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(me) = me.upgrade() {
                me.moved();
            }
        });
        let clip_obj: &AnyObject = &clip;
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(clip_obj),
                None,
                &moved,
            )
        };
        let scroll_obj: &AnyObject = &self.scroll;
        let me = Rc::downgrade(self);
        let started = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(me) = me.upgrade() {
                me.live.set(true);
                me.destination.set(None);
                me.props.borrow().handle.set_destination(None);
                me.schedule();
                if let Some(t) = me.settle.borrow_mut().take() {
                    t.invalidate();
                }
            }
        });
        let me = Rc::downgrade(self);
        let ended = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(me) = me.upgrade() {
                me.live.set(false);
                me.schedule();
                if me.props.borrow().snap {
                    me.snap();
                }
            }
        });
        let center = NSNotificationCenter::defaultCenter();
        let live = unsafe {
            [
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSScrollViewWillStartLiveScrollNotification),
                    Some(scroll_obj),
                    None,
                    &started,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSScrollViewDidEndLiveScrollNotification),
                    Some(scroll_obj),
                    None,
                    &ended,
                ),
            ]
        };
        let mut observers = self.observer.borrow_mut();
        observers.push(observer);
        observers.extend(live);
        let mut targets = Vec::new();
        for (button, direction) in [(&self.back, -1), (&self.forward, 1)] {
            let me = Rc::downgrade(self);
            let target = crate::forms::NdControlTarget::new(cx.mtm(), move |_| {
                if let Some(me) = me.upgrade() {
                    me.page(direction);
                }
            });
            target.wire(button);
            targets.push(target);
        }
        *self.targets.borrow_mut() = targets;
    }

    fn schedule(&self) {
        let props = self.props.borrow();
        let Some(pages) = props.pages else { return };
        let pause = self.hovered.get()
            || self.focused.get()
            || self.live.get()
            || reduce_motion()
            || (!pages.looping && !props.handle.can_page_forward());
        if pause || pages.interval.is_none() {
            if let Some(timer) = self.advance.borrow_mut().take() {
                timer.invalidate();
            }
        } else if let Some(delay) = pages.interval
            && self.advance.borrow().is_none()
        {
            let weak = self.weak.clone();
            *self.advance.borrow_mut() = Some(crate::events::after(delay.as_secs_f64(), move || {
                if let Some(me) = weak.upgrade() {
                    me.advance.borrow_mut().take();
                    if !reduce_motion()
                        && !me.view.isHiddenOrHasHiddenAncestor()
                        && me.view.visibleRect().size.height > 0.
                        && me.view.visibleRect().size.width > 0.
                        && me.view.window().is_some_and(|win| win.isKeyWindow())
                    {
                        me.page(1);
                    }
                    me.schedule();
                }
            }));
        }
    }

    fn offset(&self) -> f64 {
        self.scroll.contentView().bounds().origin.x
    }

    fn max_offset(&self) -> f64 {
        (self.document.frame().size.width - self.scroll.contentSize().width).max(0.)
    }

    fn cards(&self) -> Vec<Rect> {
        let mut cards: Vec<Rect> = self
            .document
            .subviews()
            .iter()
            .map(|v| {
                let f = v.frame();
                Rect::new(f.origin.x as f32, f.origin.y as f32, f.size.width as f32, f.size.height as f32)
            })
            .collect();
        cards.sort_by(|a, b| a.origin.x.total_cmp(&b.origin.x));
        cards
    }

    fn inset(&self, cards: &[Rect]) -> f32 {
        cards.first().map_or(0., |c| c.origin.x)
    }

    /// The clip view moved: report it, show the arrows that can page, and snap once it settles.
    fn moved(self: &Rc<Self>) {
        if self.fitting.get() {
            return;
        }
        self.report();
        if self.destination.get().is_some() || self.live.get() || !self.props.borrow().snap {
            return;
        }
        if let Some(t) = self.settle.borrow_mut().take() {
            t.invalidate();
        }
        let me = Rc::downgrade(self);
        let timer = crate::events::after(SETTLE, move || {
            if let Some(me) = me.upgrade() {
                me.settle.borrow_mut().take();
                me.snap();
            }
        });
        *self.settle.borrow_mut() = Some(timer);
    }

    fn snap(&self) {
        let cards = self.cards();
        let max = self.max_offset() as f32;
        let target = snap_offset(self.offset() as f32, &cards, self.inset(&cards), max, 0);
        self.scroll_to(f64::from(target), true);
    }

    fn report(&self) {
        let (offset, max, viewport) = (self.offset(), self.max_offset(), self.scroll.contentSize().width);
        let props = self.props.borrow();
        let handle = &props.handle;
        let width = props.content_width(viewport as f32);
        handle.report(offset as f32, max as f32, width);
        let changed = props.report_page(offset as f32, width, max as f32);
        let wrap = props.pages.is_some_and(|p| p.looping);
        let flags = (wrap || handle.can_page_back(), wrap || handle.can_page_forward());
        if self.flags.replace(Some(flags)) != Some(flags) || changed {
            self.emit.emit(ShelfScrolled { offset: offset as f32, can_page_back: flags.0, can_page_forward: flags.1 });
            self.wake.wake();
        }
        self.arrows();
    }

    fn arrows(&self) {
        let props = self.props.borrow();
        let show = match props.arrows {
            ShelfArrows::Always => true,
            ShelfArrows::Hover => self.hovered.get() || self.focused.get(),
            ShelfArrows::Never => false,
        };
        let handle = &props.handle;
        let wrap = props.pages.is_some_and(|p| p.looping);
        self.back.setHidden(!(show && (wrap || handle.can_page_back())));
        self.forward.setHidden(!(show && (wrap || handle.can_page_forward())));
    }

    fn page(&self, direction: i32) {
        self.apply(nd_components::media::ShelfScroll::Page(direction));
    }

    fn apply(&self, request: nd_components::media::ShelfScroll) {
        let cards = self.cards();
        let props = self.props.borrow();
        let width = props.content_width(self.scroll.contentSize().width as f32);
        let from = match (props.pages, self.destination.get()) {
            (Some(pages), Some(x)) => pages.nearest(x as f32, width, self.max_offset() as f32),
            _ => props.handle.current_page(),
        };
        let request = props.request(request, from);
        let animate = props.pages.is_none() || !matches!(request, ShelfScroll::Offset(_));
        let target =
            scroll_target(request, self.offset() as f32, width, self.max_offset() as f32, &cards, self.inset(&cards));
        self.scroll_to(f64::from(target), animate);
    }

    fn scroll_to(&self, x: f64, animated: bool) {
        let clip = self.scroll.contentView();
        if self.destination.get().is_none() && (clip.bounds().origin.x - x).abs() < 0.5 {
            return;
        }
        let target = NSPoint::new(x, 0.);
        self.destination.set(Some(x));
        let props = self.props.borrow();
        let width = props.content_width(self.scroll.contentSize().width as f32);
        props.handle.set_destination(props.pages.map(|p| p.nearest(x as f32, width, self.max_offset() as f32)));
        if !animated || reduce_motion() {
            clip.setBoundsOrigin(target);
            self.scroll.reflectScrolledClipView(&clip);
            self.destination.set(None);
            props.handle.set_destination(None);
            self.report();
            return;
        }
        let scroll = self.scroll.clone();
        let duration = if self.props.borrow().pages.is_some() { 0.2 } else { 0.3 };
        let changes = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
            unsafe { ctx.as_ref() }.setDuration(duration);
            let clip = scroll.contentView();
            clip.animator().setBoundsOrigin(target);
            scroll.reflectScrolledClipView(&clip);
        });
        let weak = self.weak.clone();
        let done = RcBlock::new(move || {
            if let Some(me) = weak.upgrade()
                && me.destination.get() == Some(x)
            {
                me.destination.set(None);
                me.props.borrow().handle.set_destination(None);
            }
        });
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&done));
    }

    /// Sizes the document to the cards' extent plus the trailing padding the style gives.
    fn fit(&self) {
        if self.fitting.replace(true) {
            return;
        }
        self.fit_inner();
        let props = self.props.borrow();
        let width = props.content_width(self.scroll.contentSize().width as f32);
        let geometry = props.pages.map(|pages| (width, pages.fraction, pages.count));
        if let Some(pages) = props.pages
            && self.geometry.replace(geometry) != geometry
            && width > 0.
        {
            let cards = self.cards();
            let index = props.handle.destination_page().min(pages.last());
            let target = scroll_target(
                ShelfScroll::Item(index),
                self.offset() as f32,
                width,
                self.max_offset() as f32,
                &cards,
                self.inset(&cards),
            );
            self.scroll_to(f64::from(target), false);
        }
        self.fitting.set(false);
    }

    fn fit_inner(&self) {
        let b = self.view.bounds();
        if self.scroll.frame() != b {
            self.scroll.setFrame(b);
        }
        let trailing = self.props.borrow().style.padding.right.map_or(0., |p| match p {
            nd_ui::prelude::DefiniteLength::Absolute(a) => f64::from(crate::look::length(a)),
            nd_ui::prelude::DefiniteLength::Fraction(f) => b.size.width * f64::from(f),
        });
        let right =
            self.document.subviews().iter().map(|v| v.frame().origin.x + v.frame().size.width).fold(0., f64::max);
        let size = NSSize::new((right + trailing).max(b.size.width), b.size.height);
        if self.document.frame().size != size {
            self.document.setFrameSize(size);
        }
        // In a bleeding shelf the arrows sit centred in the margins, clear of the cards at rest.
        let bleed = f64::from(self.props.borrow().bleed);
        let side = |button: &NSButton, leading: bool| {
            let s = button.fittingSize();
            let inset = if bleed >= s.width + 8. { ((bleed - s.width) / 2.).round() } else { 8. };
            let x = if leading { inset } else { b.size.width - s.width - inset };
            button.setFrame(NSRect::new(NSPoint::new(x, ((b.size.height - s.height) / 2.).round()), s));
        };
        side(&self.back, true);
        side(&self.forward, false);
    }
}

impl Input for ShelfInner {
    fn takes_focus(&self) -> bool {
        self.props.borrow().pages.is_some_and(|p| p.count > 1)
    }

    fn focus_changed(&self, focused: bool) {
        self.focused.set(focused);
        self.arrows();
        self.schedule();
    }

    fn key_down(&self, event: &NSEvent) -> bool {
        if !self.takes_focus() {
            return false;
        }
        let code = event.keyCode();
        // Space, Return and the keypad's Enter press the arrow that is ahead.
        if matches!(code, 49 | 36 | 76) {
            let held = NSEventModifierFlags::Shift
                | NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Command;
            if event.modifierFlags().intersects(held) {
                return false;
            }
            let ahead = {
                let props = self.props.borrow();
                props.pages.is_some_and(|p| p.looping) || props.handle.can_page_forward()
            };
            self.page(if ahead { 1 } else { -1 });
            return true;
        }
        match code {
            123 => self.page(-1),
            124 => self.page(1),
            115 => self.apply(ShelfScroll::Item(0)),
            119 => self.apply(ShelfScroll::Item(usize::MAX)),
            _ => return false,
        }
        true
    }

    fn hover(&self, inside: bool, _at: NSPoint) {
        if self.hovered.replace(inside) != inside {
            self.arrows();
            self.schedule();
        }
    }

    fn layout(&self) {
        // The parent receives its new frame before the slides. Only committed() has all their new frames.
        if self.props.borrow().pages.is_none() {
            self.fit();
            self.report();
        }
    }
}

struct ShelfNative {
    inner: Rc<ShelfInner>,
}

impl CustomNative for ShelfNative {
    fn view(&self) -> &NSView {
        &self.inner.view
    }

    fn container(&self) -> Option<&NSView> {
        Some(&self.inner.document)
    }

    fn update(&mut self, cx: &CustomCx<'_>) {
        *self.inner.props.borrow_mut() = props(cx).clone();
        self.inner.arrows();
    }

    fn set_theme(&mut self, _theme: &Theme) {}

    fn committed(&mut self) {
        self.inner.fit();
        let handle = self.inner.props.borrow().handle.clone();
        if let Some((seq, request)) = handle.pending() {
            handle.applied(seq);
            self.inner.apply(request);
        }
        self.inner.report();
        let props = self.inner.props.borrow();
        if props.pages.is_some() {
            crate::forms::set_accessibility_label(&self.inner.scroll, Some(&props.label));
        }
        self.inner.schedule();
    }

    fn perform(&self, action: &SemanticAction) -> Option<Result<(), ActionError>> {
        let SemanticAction::Scroll { dx, .. } = action else { return None };
        let x = (self.inner.offset() + f64::from(*dx)).clamp(0., self.inner.max_offset());
        self.inner.scroll_to(x, false);
        Some(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_components::media::{Pages, ShelfHandle};
    use nd_core::{NodeId, WindowId};

    /// Views without a window: a shelf at page 1 of four, then wider, its frames set in the
    /// order given.
    fn offset_after_widening(parent_first: bool) -> f32 {
        let mtm = MainThreadMarker::new().expect("main thread");
        let handle = ShelfHandle::new();
        let pages = Pages { count: 4, fraction: 1., looping: false, interval: None };
        let props: nd_ui::backend::Props = Rc::new(ShelfProps {
            handle: handle.clone(),
            seq: 0,
            arrows: ShelfArrows::Never,
            pages: Some(pages),
            snap: true,
            label: "photos".into(),
            bleed: 0.,
            style: Default::default(),
        });
        let events = nd_ui::events::EventQueue::default();
        let cx = CustomCx {
            mtm,
            node: NodeId(1),
            window: WindowId(1),
            props: &props,
            emit: events.emitter(NodeId(1)),
            wake: Waker(Default::default()),
            theme: nd_theme::ThemeRegistry::default().resolve(&Default::default()),
        };
        let mut shelf = ShelfWidget.create(&cx);
        let slides: Vec<_> = (0..4).map(|_| NdMediaView::new(mtm)).collect();
        for slide in &slides {
            shelf.container().unwrap().addSubview(slide);
        }
        let frame = |shelf: &dyn CustomNative, width: f64| {
            let outer = || shelf.view().setFrame(NSRect::new(NSPoint::new(0., 0.), NSSize::new(width, 120.)));
            if parent_first {
                outer();
            }
            for (i, slide) in slides.iter().enumerate() {
                slide.setFrame(NSRect::new(NSPoint::new(i as f64 * width, 0.), NSSize::new(width, 120.)));
            }
            if !parent_first {
                outer();
            }
        };
        frame(&*shelf, 300.);
        shelf.committed();
        handle.scroll(ShelfScroll::Offset(300.));
        shelf.committed();
        assert_eq!((handle.offset(), handle.current_page()), (300., 1));
        frame(&*shelf, 400.);
        shelf.committed();
        println!("parent first {parent_first}: offset {} page {}", handle.offset(), handle.current_page());
        handle.offset()
    }

    static OFFSETS: std::sync::OnceLock<[f32; 2]> = std::sync::OnceLock::new();
    extern "C" fn measure() {
        let _ = OFFSETS.set([offset_after_widening(false), offset_after_widening(true)]);
    }
    // AppKit lays out on the main thread only, and libtest gives its tests another one. An
    // initialiser runs on the main thread, before libtest starts.
    #[used]
    #[unsafe(link_section = "__DATA,__mod_init_func")]
    static MEASURE: extern "C" fn() = measure;

    #[test]
    fn r2_page_1_stays_whole_children_framed_first() {
        assert_eq!(OFFSETS.get().unwrap()[0], 400.);
    }

    /// The order the backend uses: `Tree::layout` pushes a parent's frame before its children's.
    #[test]
    fn r2_page_1_stays_whole_parent_framed_first() {
        assert_eq!(OFFSETS.get().unwrap()[1], 400.);
    }

    /// (page, first card's left edge minus the margin, last card's right edge) after each width.
    fn bleeding() -> Vec<(usize, f32, f32, usize)> {
        let mtm = MainThreadMarker::new().expect("main thread");
        let mut out = Vec::new();
        for page in [1_usize, 3] {
            let handle = ShelfHandle::new();
            let mut style = nd_ui::StyleRefinement::default();
            style.padding.right = Some(nd_ui::prelude::px(24.).into());
            let props: nd_ui::backend::Props = Rc::new(ShelfProps {
                handle: handle.clone(),
                seq: 0,
                arrows: ShelfArrows::Never,
                pages: Some(Pages { count: 4, fraction: 1., looping: false, interval: None }),
                snap: true,
                label: "photos".into(),
                bleed: 24.,
                style,
            });
            let events = nd_ui::events::EventQueue::default();
            let cx = CustomCx {
                mtm,
                node: NodeId(1),
                window: WindowId(1),
                props: &props,
                emit: events.emitter(NodeId(1)),
                wake: Waker(Default::default()),
                theme: nd_theme::ThemeRegistry::default().resolve(&Default::default()),
            };
            let mut shelf = ShelfWidget.create(&cx);
            let slides: Vec<_> = (0..4).map(|_| NdMediaView::new(mtm)).collect();
            for slide in &slides {
                shelf.container().unwrap().addSubview(slide);
            }
            for (step, width) in [448., 348., 648., 448.].into_iter().enumerate() {
                shelf.view().setFrame(NSRect::new(NSPoint::new(0., 0.), NSSize::new(width, 120.)));
                let card = width - 48.;
                for (i, slide) in slides.iter().enumerate() {
                    slide.setFrame(NSRect::new(NSPoint::new(24. + i as f64 * card, 0.), NSSize::new(card, 120.)));
                }
                shelf.committed();
                if step == 0 {
                    handle.scroll(ShelfScroll::Offset((page as f64 * card) as f32));
                    shelf.committed();
                }
                let f = slides[page].frame();
                let left = f.origin.x as f32 - handle.offset();
                out.push((page, left, left + f.size.width as f32 - width as f32, handle.current_page()));
            }
        }
        out
    }
    static BLEED: std::sync::OnceLock<Vec<(usize, f32, f32, usize)>> = std::sync::OnceLock::new();
    extern "C" fn measure_bleed() {
        let _ = BLEED.set(bleeding());
    }
    #[used]
    #[unsafe(link_section = "__DATA,__mod_init_func")]
    static MEASURE_BLEED: extern "C" fn() = measure_bleed;

    #[test]
    fn r3_a_bleeding_page_keeps_both_margins_after_a_resize() {
        let got = BLEED.get().unwrap();
        println!("bleed: {got:?}");
        for (page, left, right, current) in got {
            assert_eq!((*left, *right, current), (24., -24., page));
        }
    }

    /// The page each key leads to, from page `from` of four.
    fn pages_after(from: usize, keys: &[(u16, NSEventModifierFlags)]) -> Vec<usize> {
        let mtm = MainThreadMarker::new().expect("main thread");
        keys.iter()
            .map(|(code, flags)| {
                let handle = ShelfHandle::new();
                let props: nd_ui::backend::Props = Rc::new(ShelfProps {
                    handle: handle.clone(),
                    seq: 0,
                    arrows: ShelfArrows::Never,
                    pages: Some(Pages { count: 4, fraction: 1., looping: false, interval: None }),
                    snap: true,
                    label: "photos".into(),
                    bleed: 0.,
                    style: Default::default(),
                });
                let events = nd_ui::events::EventQueue::default();
                let cx = CustomCx {
                    mtm,
                    node: NodeId(1),
                    window: WindowId(1),
                    props: &props,
                    emit: events.emitter(NodeId(1)),
                    wake: Waker(Default::default()),
                    theme: nd_theme::ThemeRegistry::default().resolve(&Default::default()),
                };
                let mut shelf = ShelfWidget.create(&cx);
                let (width, height) = (300., 120.);
                shelf.view().setFrame(NSRect::new(NSPoint::new(0., 0.), NSSize::new(width, height)));
                for i in 0..4 {
                    let slide = NdMediaView::new(mtm);
                    shelf.container().unwrap().addSubview(&slide);
                    slide.setFrame(NSRect::new(NSPoint::new(f64::from(i) * width, 0.), NSSize::new(width, height)));
                }
                shelf.committed();
                handle.scroll(ShelfScroll::Offset(from as f32 * 300.));
                shelf.committed();
                let none = objc2_foundation::NSString::from_str("");
                let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    objc2_app_kit::NSEventType::KeyDown,
                    NSPoint::new(0., 0.),
                    *flags,
                    0.,
                    0,
                    None,
                    &none,
                    &none,
                    false,
                    *code,
                )
                .expect("a key event");
                shelf.view().keyDown(&event);
                handle.destination_page()
            })
            .collect()
    }
    static KEYS: std::sync::OnceLock<[Vec<usize>; 2]> = std::sync::OnceLock::new();
    extern "C" fn measure_keys() {
        let plain = NSEventModifierFlags::empty();
        let _ = KEYS.set([
            pages_after(1, &[(49, plain), (36, plain), (76, plain), (36, NSEventModifierFlags::Command)]),
            pages_after(3, &[(49, plain), (36, plain), (76, plain)]),
        ]);
    }
    #[used]
    #[unsafe(link_section = "__DATA,__mod_init_func")]
    static MEASURE_KEYS: extern "C" fn() = measure_keys;

    #[test]
    fn space_and_return_press_the_arrow_ahead() {
        let [middle, end] = KEYS.get().unwrap();
        assert_eq!(middle, &[2, 2, 2, 1]);
        assert_eq!(end, &[2, 2, 2]);
    }
}
