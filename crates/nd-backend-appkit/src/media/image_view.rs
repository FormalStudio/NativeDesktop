//! `image_view()` on AppKit: a magnifying `NSScrollView` over a document that measures the
//! picture at 100%, so its magnification is the zoom and pinch, momentum and rubber band are the
//! OS's. A clip view keeps a picture smaller than the view in the middle.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use nd_components::media::{
    ImageFailed, ImageFit, ImageLoaded, ImagePipeline, ImageSource, ImageViewProps, ImageZoomed, MAX_ZOOM, ZOOM_STEP,
    ZoomTo, decode_box, fit_zoom,
};
use nd_core::Size;
use nd_theme::Theme;
use nd_ui::events::Emit;
use nd_ui::semantics::Probe;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSClipView, NSCursor, NSEvent, NSEventModifierFlags,
    NSResponder, NSScrollView, NSView, NSViewBoundsDidChangeNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObject, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::CATransaction;

use super::image::{ImageSlot, Loaded};
use super::{Input, NdMediaView, reduce_motion, scale_of};
use crate::custom::{CustomCx, CustomNative, CustomWidget, Waker};

/// Points of precise scrolling that make one wheel notch.
const NOTCH: f64 = 40.;

define_class!(
    // SAFETY: NSClipView has no subclassing requirements beyond calling super, and this type
    // does not implement Drop.
    #[unsafe(super(NSClipView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct NdCenteringClipView;

    impl NdCenteringClipView {
        #[unsafe(method(constrainBoundsRect:))]
        fn constrain_bounds_rect(&self, proposed: NSRect) -> NSRect {
            let mut bounds: NSRect = unsafe { msg_send![super(self), constrainBoundsRect: proposed] };
            if let Some(document) = self.documentView() {
                let size = document.frame().size;
                if size.width < bounds.size.width {
                    bounds.origin.x = (size.width - bounds.size.width) / 2.;
                }
                if size.height < bounds.size.height {
                    bounds.origin.y = (size.height - bounds.size.height) / 2.;
                }
            }
            bounds
        }
    }
);

pub struct ZoomScrollIvars {
    owner: RefCell<Weak<Inner>>,
}

define_class!(
    // SAFETY: NSScrollView has no subclassing requirements beyond calling super, and this type
    // does not implement Drop.
    #[unsafe(super(NSScrollView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ZoomScrollIvars]
    pub struct NdZoomScrollView;

    impl NdZoomScrollView {
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let owner = self.ivars().owner.borrow().upgrade();
            match owner.filter(|_| event.modifierFlags().contains(NSEventModifierFlags::Command)) {
                Some(owner) => {
                    let notch = if event.hasPreciseScrollingDeltas() { NOTCH } else { 1. };
                    let steps = event.scrollingDeltaY() / notch;
                    let at = self.contentView().convertPoint_fromView(event.locationInWindow(), None);
                    owner.go(self.magnification() * f64::from(ZOOM_STEP).powf(steps), at, false);
                }
                None => {
                    let _: () = unsafe { msg_send![super(self), scrollWheel: event] };
                }
            }
        }

        #[unsafe(method(smartMagnifyWithEvent:))]
        fn smart_magnify(&self, event: &NSEvent) {
            if let Some(owner) = self.ivars().owner.borrow().upgrade() {
                owner.toggle(self.contentView().convertPoint_fromView(event.locationInWindow(), None));
            }
        }
    }
);

pub(crate) struct ImageViewWidget;

impl CustomWidget for ImageViewWidget {
    fn create(&self, cx: &CustomCx<'_>) -> Box<dyn CustomNative> {
        let mtm = cx.mtm();
        let props = props(cx).clone();
        let view = NdMediaView::new(mtm);
        let scroll = NdZoomScrollView::alloc(mtm).set_ivars(ZoomScrollIvars { owner: RefCell::new(Weak::new()) });
        let scroll: Retained<NdZoomScrollView> = unsafe { msg_send![super(scroll), init] };
        let clip: Retained<NdCenteringClipView> =
            unsafe { msg_send![NdCenteringClipView::alloc(mtm), initWithFrame: NSRect::ZERO] };
        clip.setDrawsBackground(false);
        clip.setPostsBoundsChangedNotifications(true);
        scroll.setContentView(&clip);
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(true);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setAllowsMagnification(true);
        let document = NdMediaView::new(mtm);
        scroll.setDocumentView(Some(&document));
        view.addSubview(&scroll);
        let slot = ImageSlot::new();
        document.layer().expect("layer-backed").addSublayer(&slot.0.layer);

        let inner = Rc::new(Inner {
            view,
            scroll,
            document,
            slot,
            asked: Cell::new(props.zoom.map(|(request, _)| request)),
            props: RefCell::new(props),
            image: Cell::new(None),
            fitted: Cell::new(true),
            fresh: Cell::new(true),
            settling: Cell::new(false),
            dragged: Cell::new(None),
            zoomed: Cell::new(None),
            observer: RefCell::new(None),
            emit: cx.emitter(),
            wake: cx.waker(),
        });
        *inner.scroll.ivars().owner.borrow_mut() = Rc::downgrade(&inner);
        inner.view.set_input(Rc::downgrade(&inner) as Weak<dyn Input>);
        inner.document.set_input(Rc::downgrade(&inner) as Weak<dyn Input>);
        let me = Rc::downgrade(&inner);
        inner.slot.on_load(move |loaded| {
            if let Some(me) = me.upgrade() {
                me.loaded(loaded);
            }
        });
        inner.observe();
        let source = inner.props.borrow().source.clone();
        inner.show(source);
        inner.describe();
        Box::new(ImageViewNative { inner })
    }
}

fn props<'a>(cx: &'a CustomCx<'_>) -> &'a ImageViewProps {
    cx.props().downcast_ref::<ImageViewProps>().expect("image view node needs ImageViewProps")
}

struct Inner {
    view: Retained<NdMediaView>,
    scroll: Retained<NdZoomScrollView>,
    document: Retained<NdMediaView>,
    slot: ImageSlot,
    props: RefCell<ImageViewProps>,
    /// The last zoom request carried out.
    asked: Cell<Option<u64>>,
    /// The picture's own pixels, once known.
    image: Cell<Option<(u32, u32)>>,
    fitted: Cell<bool>,
    /// The source has reported neither a load nor a failure.
    fresh: Cell<bool>,
    /// The view is laying the picture out: the bounds changes are not the user's.
    settling: Cell<bool>,
    /// Where in the window a drag that pans was last.
    dragged: Cell<Option<NSPoint>>,
    zoomed: Cell<Option<(i32, bool, bool)>>,
    observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
    emit: Emit,
    wake: Waker,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(o) = self.observer.get_mut().take() {
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
        if self.dragged.get().is_some() {
            NSCursor::pop_class();
        }
    }
}

impl Inner {
    fn observe(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        let moved = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(me) = me.upgrade() {
                me.moved();
            }
        });
        let clip = self.scroll.contentView();
        let clip: &AnyObject = &clip;
        // SAFETY: the block runs on the main thread, where the clip view posts.
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(clip),
                None,
                &moved,
            )
        };
        *self.observer.borrow_mut() = Some(observer);
    }

    fn describe(&self) {
        let tooltip = self.props.borrow().tooltip.as_deref().map(NSString::from_str);
        self.view.setToolTip(tooltip.as_deref());
    }

    fn show(&self, source: ImageSource) {
        self.fresh.set(true);
        self.fitted.set(true);
        // A picture on screen keeps its size until the next one's is known.
        if let Some(known) = ImagePipeline::global().best(&source) {
            self.image.set(Some((known.source_width, known.source_height)));
        }
        self.slot.set_source(Some(source), ImageFit::Contain, true);
        self.fit_in();
    }

    fn loaded(&self, loaded: &Loaded) {
        if let Loaded::Ready(d) = loaded {
            let size = (d.source_width, d.source_height);
            if self.image.replace(Some(size)) != Some(size) {
                self.fit_in();
            }
        }
        if !self.fresh.replace(false) {
            return;
        }
        match loaded {
            Loaded::Ready(d) => {
                self.emit.emit(ImageLoaded {
                    width: d.source_width,
                    height: d.source_height,
                    animated: d.is_animated(),
                });
            }
            Loaded::Failed(error) => self.emit.emit(ImageFailed { error: error.clone() }),
        }
        self.wake.wake();
    }

    fn fit(&self) -> f64 {
        let Some(image) = self.image.get() else { return 1. };
        let size = self.view.bounds().size;
        let view = Size { width: size.width as f32, height: size.height as f32 };
        f64::from(fit_zoom(image, view, scale_of(&self.view) as f32))
    }

    /// Sizes the document to the picture and the zoom to the view. A fitted picture stays
    /// fitted; a zoomed one keeps its zoom and what is in the middle.
    fn fit_in(&self) {
        let size = self.view.bounds().size;
        if size.width <= 0. || size.height <= 0. {
            return;
        }
        self.settling.set(true);
        let middle = self.middle();
        if self.scroll.frame().size != size {
            self.scroll.setFrame(NSRect::new(NSPoint::ZERO, size));
        }
        let scale = scale_of(&self.view);
        let document = match self.image.get() {
            Some((w, h)) => NSSize::new(f64::from(w) / scale, f64::from(h) / scale),
            None => size,
        };
        if self.document.frame().size != document {
            self.document.setFrameSize(document);
        }
        let fit = self.fit();
        self.scroll.setMinMagnification(fit.min(1.));
        self.scroll.setMaxMagnification(f64::from(MAX_ZOOM).max(fit));
        let zoom = if self.fitted.get() { fit } else { self.scroll.magnification().max(fit.min(1.)) };
        self.scroll.setMagnification_centeredAtPoint(zoom, middle);
        self.settling.set(false);
        self.moved();
    }

    fn middle(&self) -> NSPoint {
        let b = self.scroll.contentView().bounds();
        NSPoint::new(b.origin.x + b.size.width / 2., b.origin.y + b.size.height / 2.)
    }

    /// The zoom or the place changed: decode what now shows and report a new zoom.
    fn moved(&self) {
        if self.settling.get() {
            return;
        }
        let zoom = self.scroll.magnification();
        self.fitted.set((zoom / self.fit() - 1.).abs() <= 0.001);
        self.place(zoom);
        self.scroll.setDocumentCursor(self.can_pan().then(NSCursor::openHandCursor).as_deref());
        if self.image.get().is_none() {
            return;
        }
        let report = ((zoom * 1000.).round() as i32, self.fitted.get(), self.can_pan());
        if self.zoomed.replace(Some(report)) != Some(report) {
            self.emit.emit(ImageZoomed { zoom: zoom as f32, fitted: report.1, can_pan: report.2 });
            self.wake.wake();
        }
    }

    fn place(&self, zoom: f64) {
        let size = self.document.frame().size;
        if size.width <= 0. {
            return;
        }
        let scale = match self.image.get() {
            Some(image) => {
                let (w, _) = decode_box(image, zoom as f32, self.props.borrow().source.is_vector());
                f64::from(w) / size.width
            }
            None => scale_of(&self.view),
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.slot.place(NSRect::new(NSPoint::ZERO, size), scale);
        CATransaction::commit();
    }

    fn can_pan(&self) -> bool {
        let (document, shown) = (self.document.frame().size, self.scroll.contentView().bounds().size);
        document.width > shown.width + 0.5 || document.height > shown.height + 0.5
    }

    /// Zooms to `to` about `at`, a point of the document.
    fn go(&self, to: f64, at: NSPoint, animated: bool) {
        let to = to.clamp(self.scroll.minMagnification(), self.scroll.maxMagnification());
        if animated && !reduce_motion() {
            NSAnimationContext::beginGrouping();
            NSAnimationContext::currentContext().setDuration(0.2);
            self.scroll.animator().setMagnification_centeredAtPoint(to, at);
            NSAnimationContext::endGrouping();
        } else {
            self.scroll.setMagnification_centeredAtPoint(to, at);
        }
    }

    fn toggle(&self, at: NSPoint) {
        let fit = self.fit();
        let to = match (self.fitted.get(), (fit - 1.).abs() > 0.01) {
            (false, _) => fit,
            (true, true) => 1.,
            (true, false) => 2.,
        };
        self.go(to, at, true);
    }

    fn ask(&self, to: ZoomTo) {
        let now = self.scroll.magnification();
        let to = match to {
            ZoomTo::Fit => self.fit(),
            ZoomTo::Actual => 1.,
            ZoomTo::In => now * f64::from(ZOOM_STEP),
            ZoomTo::Out => now / f64::from(ZOOM_STEP),
        };
        self.go(to, self.middle(), true);
    }
}

impl Input for Inner {
    fn layout(&self) {
        if self.scroll.frame().size != self.view.bounds().size {
            self.fit_in();
        }
    }

    fn takes_mouse(&self) -> bool {
        self.image.get().is_some()
    }

    fn mouse_down(&self, _at: NSPoint, event: &NSEvent) {
        if event.clickCount() == 2 {
            self.toggle(self.scroll.contentView().convertPoint_fromView(event.locationInWindow(), None));
        } else if self.can_pan() && self.dragged.replace(Some(event.locationInWindow())).is_none() {
            NSCursor::closedHandCursor().push();
        }
    }

    fn mouse_dragged(&self, _at: NSPoint, event: &NSEvent) {
        let Some(last) = self.dragged.get() else { return };
        let now = event.locationInWindow();
        self.dragged.set(Some(now));
        let zoom = self.scroll.magnification();
        let clip = self.scroll.contentView();
        let mut bounds = clip.bounds();
        // The window's y goes up and the document's down.
        bounds.origin.x -= (now.x - last.x) / zoom;
        bounds.origin.y += (now.y - last.y) / zoom;
        clip.scrollToPoint(clip.constrainBoundsRect(bounds).origin);
        self.scroll.reflectScrolledClipView(&clip);
    }

    fn mouse_up(&self, _at: NSPoint, _event: &NSEvent) {
        if self.dragged.take().is_some() {
            NSCursor::pop_class();
        }
    }
}

struct ImageViewNative {
    inner: Rc<Inner>,
}

impl CustomNative for ImageViewNative {
    fn view(&self) -> &NSView {
        &self.inner.view
    }

    fn update(&mut self, cx: &CustomCx<'_>) {
        let next = props(cx).clone();
        let before = self.inner.props.replace(next.clone());
        self.inner.describe();
        if before.source != next.source {
            self.inner.show(next.source);
        }
        if let Some((request, to)) = next.zoom
            && self.inner.asked.replace(Some(request)) != Some(request)
        {
            self.inner.ask(to);
        }
    }

    fn set_theme(&mut self, _theme: &Theme) {}

    fn probe(&self, probe: &mut Probe) {
        if self.inner.image.get().is_some() {
            probe.value = Some(format!("{}%", (self.inner.scroll.magnification() * 100.).round()));
        }
    }
}
