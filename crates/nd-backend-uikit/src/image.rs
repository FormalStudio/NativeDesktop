//! `image()` on UIKit: a `UIImageView` showing the frames the shared pipeline decodes off the
//! main thread at the view's size (ARCHITECTURE.md 3.7), filled with the placeholder colour
//! until the first arrive. Animated images step through their frames on a main-thread timer
//! unless reduce motion is on. [`ImageSlot`] is the loader the canvas's picture ops reuse.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use nd_components::media::{
    DecodeRequest, Decoded, ImageFailed, ImageFit, ImageLoaded, ImagePipeline, ImageProps, ImageSource,
};
use nd_core::Size;
use nd_core::time::Instant;
use nd_theme::Theme;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
    CGColorSpace, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{MainThreadMarker, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};
use objc2_ui_kit::{NSObjectUIAccessibility, UIImage, UIImageOrientation, UIImageView, UIView, UIViewContentMode};

use crate::custom::{CustomCx, CustomNative, CustomPaint, CustomWidget};
use crate::look::Color;
use nd_ui::prelude::Hsla;

/// Straight RGBA to a premultiplied sRGB `CGImage`.
fn cg_image(width: u32, height: u32, rgba: &[u8]) -> Option<CFRetained<CGImage>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let space = CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceSRGB }))
        .or_else(CGColorSpace::new_device_rgb)?;
    let info = CGImageAlphaInfo::PremultipliedLast.0;
    let ctx = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, 0, Some(&space), info) }?;
    let data = CGBitmapContextGetData(Some(&ctx)).cast::<u8>();
    let stride = CGBitmapContextGetBytesPerRow(Some(&ctx));
    if data.is_null() {
        return None;
    }
    for y in 0..h {
        // SAFETY: the context owns `stride * h` bytes and nothing else touches them yet.
        let row = unsafe { std::slice::from_raw_parts_mut(data.add(y * stride), w * 4) };
        let src = &rgba[y * w * 4..(y + 1) * w * 4];
        for (d, s) in row.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
            let a = u16::from(s[3]);
            d[0] = ((u16::from(s[0]) * a + 127) / 255) as u8;
            d[1] = ((u16::from(s[1]) * a + 127) / 255) as u8;
            d[2] = ((u16::from(s[2]) * a + 127) / 255) as u8;
            d[3] = s[3];
        }
    }
    CGBitmapContextCreateImage(Some(&ctx))
}

thread_local! {
    static SLOTS: RefCell<HashMap<u64, Weak<SlotState>>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// What happened to a slot's load, for the widget to report.
pub(crate) enum Loaded {
    Ready(Arc<Decoded>),
    Failed(String),
}

type OnLoad = Box<dyn Fn(&Loaded)>;

/// Loads one source into one image view at the view's size, through the shared pipeline.
pub(crate) struct SlotState {
    id: u64,
    pub view: Retained<UIImageView>,
    source: RefCell<Option<ImageSource>>,
    fit: Cell<ImageFit>,
    tint: Cell<Option<Hsla>>,
    /// The blur's sigma in decoded pixels.
    blur: Cell<f32>,
    animate: Cell<bool>,
    request: RefCell<Option<DecodeRequest>>,
    decoded: RefCell<Option<Arc<Decoded>>>,
    frames: RefCell<Vec<Option<Retained<UIImage>>>>,
    shown: Cell<Option<usize>>,
    started: Cell<Instant>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    on_load: RefCell<Option<OnLoad>>,
    placeholder: Cell<Option<Hsla>>,
}

#[derive(Clone)]
pub(crate) struct ImageSlot(pub Rc<SlotState>);

impl ImageSlot {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let id = NEXT.with(|n| n.replace(n.get() + 1));
        let view = UIImageView::new(mtm);
        view.setClipsToBounds(true);
        view.setUserInteractionEnabled(false);
        let state = Rc::new(SlotState {
            id,
            view,
            source: RefCell::new(None),
            fit: Cell::new(ImageFit::Cover),
            tint: Cell::new(None),
            blur: Cell::new(0.),
            animate: Cell::new(true),
            request: RefCell::new(None),
            decoded: RefCell::new(None),
            frames: RefCell::new(Vec::new()),
            shown: Cell::new(None),
            started: Cell::new(Instant::now()),
            timer: RefCell::new(None),
            on_load: RefCell::new(None),
            placeholder: Cell::new(None),
        });
        SLOTS.with(|s| s.borrow_mut().insert(id, Rc::downgrade(&state)));
        Self(state)
    }

    /// Draws the picture in `tint`, keeping its alpha; takes effect with the next request.
    pub fn set_tint(&self, tint: Option<Hsla>) {
        if self.0.tint.replace(tint) != tint {
            *self.0.request.borrow_mut() = None;
        }
    }

    /// Blurs the picture by `sigma` decoded pixels; takes effect with the next request.
    pub fn set_blur(&self, sigma: f32) {
        if self.0.blur.replace(sigma) != sigma {
            *self.0.request.borrow_mut() = None;
        }
    }

    pub fn on_load(&self, f: impl Fn(&Loaded) + 'static) {
        *self.0.on_load.borrow_mut() = Some(Box::new(f));
    }

    pub fn set_placeholder(&self, color: Hsla) {
        self.0.placeholder.set(Some(color));
        if self.0.shown.get().is_none() {
            self.0.view.setBackgroundColor(Some(&Color::from(color).ui_color()));
        }
    }

    pub fn set_source(&self, source: Option<ImageSource>, fit: ImageFit, animate: bool) {
        let s = &self.0;
        s.fit.set(fit);
        s.view.setContentMode(match fit {
            ImageFit::Cover => UIViewContentMode::ScaleAspectFill,
            ImageFit::Contain => UIViewContentMode::ScaleAspectFit,
        });
        s.animate.set(animate);
        if *s.source.borrow() != source {
            // A new source keeps the old picture up until its own decode lands, so a stream of
            // frames (motion artwork) never flashes the placeholder.
            let keep = source.is_some() && s.shown.get().is_some();
            *s.source.borrow_mut() = source;
            *s.request.borrow_mut() = None;
            s.replace();
            if !keep {
                s.view.setImage(None);
                if let Some(color) = s.placeholder.get() {
                    s.view.setBackgroundColor(Some(&Color::from(color).ui_color()));
                }
            }
        }
    }

    /// Lays the view out at `frame` (in its superview) and loads at that size, `scale` decoded
    /// pixels a point.
    pub fn place(&self, frame: CGRect, scale: f32) {
        let s = &self.0;
        if s.view.frame() != frame {
            s.view.setFrame(frame);
        }
        let Some(source) = s.source.borrow().clone() else { return };
        let (w, h) = (frame.size.width as f32, frame.size.height as f32);
        if w <= 0. || h <= 0. {
            return;
        }
        let request = DecodeRequest::at(source, w, h, scale, s.fit.get()).tinted(s.tint.get()).blurred(s.blur.get());
        if s.request.borrow().as_ref() == Some(&request) {
            return;
        }
        *s.request.borrow_mut() = Some(request.clone());
        let pipeline = ImagePipeline::global();
        if let Some(decoded) = pipeline.get(&request) {
            s.show(&request, Ok(decoded));
            return;
        }
        let id = s.id;
        let req = request.clone();
        pipeline.load(request, move |result| {
            DispatchQueue::main().exec_async(move || {
                let Some(slot) = SLOTS.with(|s| s.borrow().get(&id).and_then(Weak::upgrade)) else { return };
                slot.show(&req, result);
            });
        });
    }
}

impl SlotState {
    /// Drops the old source's frames and clock but leaves its picture in the view.
    fn replace(&self) {
        *self.decoded.borrow_mut() = None;
        self.frames.borrow_mut().clear();
        self.shown.set(None);
        self.stop();
    }

    fn show(self: &Rc<Self>, request: &DecodeRequest, result: Result<Arc<Decoded>, String>) {
        // A result for a size or source the slot moved on from.
        if self.request.borrow().as_ref() != Some(request) {
            return;
        }
        let loaded = match result {
            Ok(decoded) => {
                let same = self.decoded.borrow().as_ref().is_some_and(|d| Arc::ptr_eq(d, &decoded));
                if !same {
                    *self.frames.borrow_mut() = vec![None; decoded.frames.len()];
                    *self.decoded.borrow_mut() = Some(decoded.clone());
                    self.shown.set(None);
                    self.started.set(Instant::now());
                }
                self.show_frame(0);
                self.view.setBackgroundColor(None);
                self.animate_if_needed();
                Loaded::Ready(decoded)
            }
            Err(e) => Loaded::Failed(e),
        };
        if let Some(on_load) = self.on_load.borrow().as_ref() {
            on_load(&loaded);
        }
    }

    fn show_frame(&self, index: usize) {
        if self.shown.get() == Some(index) {
            return;
        }
        let Some(decoded) = self.decoded.borrow().clone() else { return };
        let Some(frame) = decoded.frames.get(index) else { return };
        let mut frames = self.frames.borrow_mut();
        if frames[index].is_none() {
            let scale = self.view.contentScaleFactor();
            frames[index] = cg_image(decoded.width, decoded.height, &frame.rgba)
                .map(|cg| UIImage::imageWithCGImage_scale_orientation(&cg, scale, UIImageOrientation::Up));
        }
        self.view.setImage(frames[index].as_deref());
        self.shown.set(Some(index));
    }

    fn stop(&self) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    fn animate_if_needed(self: &Rc<Self>) {
        let animated = self.decoded.borrow().as_ref().is_some_and(|d| d.is_animated());
        if !animated || !self.animate.get() || crate::system_colors::reduce_motion() {
            self.stop();
            return;
        }
        if self.timer.borrow().is_some() {
            return;
        }
        let me = Rc::downgrade(self);
        let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(me) = me.upgrade() else {
                // SAFETY: NSTimer hands its block the live timer.
                unsafe { timer.as_ref() }.invalidate();
                return;
            };
            let Some(decoded) = me.decoded.borrow().clone() else { return };
            me.show_frame(decoded.frame_at(me.started.get().elapsed()));
            if let Some(request) = me.request.borrow().as_ref() {
                ImagePipeline::global().touch(request);
            }
        });
        // SAFETY: the timer runs on the main run loop it is added to, the thread `block` came from.
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(1. / 60., true, &block) };
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
        *self.timer.borrow_mut() = Some(timer);
    }
}

impl Drop for SlotState {
    fn drop(&mut self) {
        self.stop();
        let id = self.id;
        let _ = SLOTS.try_with(|s| s.borrow_mut().remove(&id));
    }
}

pub(crate) struct ImageWidget;

impl CustomWidget for ImageWidget {
    fn create(&self, cx: &CustomCx<'_>) -> Box<dyn CustomNative> {
        let slot = ImageSlot::new(cx.mtm());
        let inner = Rc::new(ImageInner {
            slot: slot.clone(),
            props: RefCell::new(props(cx).clone()),
            theme: RefCell::new(cx.theme().clone()),
            reported: Cell::new(false),
        });
        let (emit, wake) = (cx.emitter(), cx.waker());
        let me = Rc::downgrade(&inner);
        slot.on_load(move |loaded| {
            let Some(me) = me.upgrade() else { return };
            if me.reported.replace(true) {
                return;
            }
            match loaded {
                Loaded::Ready(d) => {
                    emit.emit(ImageLoaded { width: d.source_width, height: d.source_height, animated: d.is_animated() })
                }
                Loaded::Failed(error) => emit.emit(ImageFailed { error: error.clone() }),
            }
            wake.wake();
        });
        inner.apply();
        Box::new(ImageNative { inner })
    }
}

fn props<'a>(cx: &'a CustomCx<'_>) -> &'a ImageProps {
    cx.props().downcast_ref::<ImageProps>().expect("image node needs ImageProps")
}

struct ImageInner {
    slot: ImageSlot,
    props: RefCell<ImageProps>,
    theme: RefCell<Theme>,
    /// One `ImageLoaded` or `ImageFailed` per source the node shows.
    reported: Cell<bool>,
}

impl ImageInner {
    fn view(&self) -> &UIImageView {
        &self.slot.0.view
    }

    fn apply(&self) {
        let props = self.props.borrow();
        self.slot.set_placeholder(self.theme.borrow().surface.raised);
        let before = self.slot.0.source.borrow().clone();
        self.slot.set_tint(props.tint);
        self.slot.set_source(props.source.clone(), props.fit, props.animate);
        if before != props.source {
            self.reported.set(false);
        }
        let view = self.view();
        let label = props.alt.as_deref().map(NSString::from_str);
        view.setIsAccessibilityElement(label.is_some(), view.mtm());
        view.setAccessibilityLabel(label.as_deref(), view.mtm());
    }

    /// Loads at the size the backend laid the view out at.
    fn layout(&self) {
        let view = self.view();
        let frame = view.frame();
        let props = self.props.borrow();
        let r = props.style.corner_radii.top_left.map(crate::look::length).unwrap_or(0.);
        let radius = f64::from(r).min(frame.size.width.min(frame.size.height) / 2.).max(0.);
        view.layer().setCornerRadius(radius);
        let screen = view.contentScaleFactor() as f32;
        self.slot.set_blur(props.blur_sigma(screen));
        self.slot.place(frame, props.decode_scale(screen));
    }
}

struct ImageNative {
    inner: Rc<ImageInner>,
}

impl CustomNative for ImageNative {
    fn view(&self) -> &UIView {
        self.inner.view()
    }

    fn update(&mut self, cx: &CustomCx<'_>) {
        *self.inner.props.borrow_mut() = props(cx).clone();
        self.inner.apply();
        self.inner.layout();
    }

    fn set_theme(&mut self, theme: &Theme) {
        *self.inner.theme.borrow_mut() = theme.clone();
        self.inner.apply();
    }

    fn measure(&self, width: Option<f32>) -> Size {
        self.inner.props.borrow().natural_size(width, ImagePipeline::global())
    }

    fn committed(&mut self) {
        self.inner.layout();
    }

    fn paints(&self) -> Vec<CustomPaint> {
        if self.inner.slot.0.shown.get().is_some() {
            return Vec::new();
        }
        let fill = self.inner.theme.borrow().surface.raised;
        vec![CustomPaint { label: "image placeholder".into(), color: fill, under: Vec::new(), text: None }]
    }
}
