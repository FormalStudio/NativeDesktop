//! `image_view`: a picture that zooms and pans. [`ImageZoom`] holds the geometry and the node's
//! scroller in the gesture router the offset, so momentum and the pull past an edge are those of
//! any scroll view. Both are read when the node is laid out, and the picture is painted where
//! they put it in that same frame.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use nd_components::{
    DecodeRequest, ImageFit, ImagePipeline, ImageSource, ImageViewProps, ImageZoom, ImageZoomed, decode_box,
};
use nd_core::{NodeId, Point, Rect, Size, WindowId};
use nd_gesture::{Axes, GestureEvent, GesturePhase, GestureSet};
use nd_gpui::gpui::{
    self, AnyElement, Bounds, CursorStyle, ElementId, InteractiveElement, IntoElement, ParentElement, RenderImage,
    StatefulInteractiveElement, Styled, div, point, px, size,
};

use super::image::Picture;
use crate::backend::GpuiBackend;
use crate::forms::with_style;
use crate::render::Build;

/// What the node listens for in the router.
pub(crate) static GESTURES: GestureSet = GestureSet {
    tap: false,
    double_tap: true,
    long_press: false,
    drag: Some(None),
    pinch: true,
    rotate: false,
    swipe_page: false,
    force_click: false,
    smart_magnify: true,
    scroll_zoom: true,
    row_swipe: None,
    scroll: Axes::BOTH,
    external_scroll: None,
    middle_click: false,
    navigate: false,
};

struct View {
    zoom: ImageZoom,
    picture: Rc<RefCell<Picture>>,
    source: Option<ImageSource>,
    window: WindowId,
    /// The app's last zoom request that was carried out.
    asked: Option<u64>,
    /// How far a drag under way has moved the picture.
    dragged: Option<Point>,
    reported: Option<(i32, bool, bool)>,
    reduce_motion: bool,
}

/// The picture's own pixels, once they are known. No file is read for them here, on the UI's
/// thread.
fn intrinsic(source: &ImageSource, picture: &Picture) -> Option<(u32, u32)> {
    let known = ImagePipeline::global().known_size(source).or_else(|| picture.source_size());
    known.filter(|(w, h)| *w > 0 && *h > 0)
}

impl GpuiBackend {
    fn image_view_state(&self, node: NodeId) -> Option<Rc<RefCell<View>>> {
        let state = self.form_drawn.try_borrow().ok()?.get(&node)?.state.clone();
        state.downcast::<RefCell<View>>().ok()
    }

    /// Takes a gesture on an image view, which the app does not hear of. `false` for any other
    /// node.
    pub(crate) fn image_view_gesture(&self, node: NodeId, event: &GestureEvent) -> bool {
        let Some(state) = self.image_view_state(node) else { return false };
        let mut v = state.borrow_mut();
        let window = v.window;
        let now = (!v.reduce_motion).then(|| self.gestures.now());
        let offset = self.gestures.scroll_metrics(window, node).map_or(Point::default(), |(offset, _)| offset);
        let origin = self.bounds(node).map_or(Point::default(), |b| b.origin);
        let local = |at: Point| Point { x: at.x - origin.x, y: at.y - origin.y };
        let to = match *event {
            GestureEvent::Pinch(e) if matches!(e.phase, GesturePhase::Ended | GesturePhase::Cancelled) => {
                v.zoom.release(local(e.position), offset, now)
            }
            GestureEvent::Pinch(e) => v.zoom.pinch(e.scale, local(e.position), offset),
            GestureEvent::ScrollZoom(e) => v.zoom.wheel(e.steps, local(e.position), offset, now),
            GestureEvent::Tap(e) if e.count == 2 => v.zoom.toggle(local(e.position), offset, now),
            GestureEvent::SmartMagnify(e) => v.zoom.toggle(local(e.position), offset, now),
            GestureEvent::Drag(e) => {
                let done = matches!(e.phase, GesturePhase::Ended | GesturePhase::Cancelled);
                if v.zoom.can_pan() && !v.zoom.is_moving() {
                    let last = v.dragged.unwrap_or_default();
                    let by = Point { x: last.x - e.translation.x, y: last.y - e.translation.y };
                    self.gestures.pan(window, node, v.dragged.is_none(), by, done);
                }
                v.dragged = (!done).then_some(e.translation);
                return true;
            }
            _ => return true,
        };
        self.gestures.place(window, node, &GESTURES, v.zoom.view(), v.zoom.content(), Some(to));
        true
    }

    /// Where an image view's picture is drawn, in window coordinates; `None` for any other node.
    pub(crate) fn image_view_rect(&self, node: NodeId) -> Option<Rect> {
        let state = self.image_view_state(node)?;
        let v = state.try_borrow().ok()?;
        let origin = self.bounds(node)?.origin;
        let offset = self.gestures.scroll_metrics(v.window, node).map_or(Point::default(), |(offset, _)| offset);
        let r = v.zoom.rect(offset);
        Some(Rect::new(origin.x + r.origin.x, origin.y + r.origin.y, r.size.width, r.size.height))
    }

    /// An image view's zoom, as its semantic value.
    pub(super) fn image_view_value(&self, node: NodeId) -> Option<String> {
        let state = self.image_view_state(node)?;
        let v = state.try_borrow().ok()?;
        v.source.as_ref()?;
        Some(format!("{}%", (v.zoom.zoom() * 100.).round()))
    }
}

impl View {
    /// Asks for the pixels the zoom shows. While the zoom moves, only once those on screen are
    /// too few by half, and never while a decode is under way.
    fn decode(&self, image: (u32, u32), source: &ImageSource, window: &mut gpui::Window, cx: &mut gpui::App) {
        let shown = self.picture.borrow().shown_width();
        if self.picture.borrow().is_loading() {
            return;
        }
        let zoom = if self.zoom.is_moving() { self.zoom.zoom() } else { self.zoom.target() };
        let (width, height) = decode_box(image, zoom, source.is_vector());
        if self.zoom.is_moving() && shown.is_some_and(|w| w * 2 >= width) {
            return;
        }
        let request =
            DecodeRequest { source: source.clone(), width, height, fit: ImageFit::Contain, tint: None, blur: 0 };
        Picture::want(&self.picture, Some(request), window, cx);
    }
}

pub(super) fn image_view(
    b: &Build,
    id: NodeId,
    p: &ImageViewProps,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> AnyElement {
    let (ctl, state) = b.ctl(id, false, window, cx, || View {
        zoom: ImageZoom::default(),
        picture: Rc::default(),
        source: None,
        window: b.window_id,
        asked: p.zoom.map(|(request, _)| request),
        dragged: None,
        reported: None,
        reduce_motion: false,
    });
    let gestures = b.backend.gestures.clone();
    let win = b.window_id;
    let mut held = state.borrow_mut();
    let v = &mut *held;
    (v.window, v.reduce_motion) = (win, cx.reduce_motion());
    v.picture.borrow_mut().attach(Some(ctl.sink.clone()), b.backend.state.borrow().app.clone());
    if v.source.as_ref() != Some(&p.source) {
        v.source = Some(p.source.clone());
        (v.zoom, v.dragged, v.reported) = (ImageZoom::default(), None, None);
        // The last picture would show in this one's shape.
        Picture::want(&v.picture, None, window, cx);
        if let Some(decoded) = ImagePipeline::global().best(&p.source) {
            Picture::stand_in(&v.picture, &p.source, decoded, window, cx);
        }
        gestures.place(win, id, &GESTURES, Size::default(), Size::default(), Some(Point::default()));
    }

    let now = gestures.now();
    let offset = || gestures.scroll_metrics(win, id).map_or(Point::default(), |(offset, _)| offset);
    let asked = p.zoom.filter(|(request, _)| v.asked != Some(*request));
    if let Some((request, to)) = asked {
        v.asked = Some(request);
        let to = v.zoom.ask(to, offset(), (!v.reduce_motion).then_some(now));
        gestures.place(win, id, &GESTURES, v.zoom.view(), v.zoom.content(), Some(to));
    }
    if let Some(to) = v.zoom.step(now) {
        gestures.place(win, id, &GESTURES, v.zoom.view(), v.zoom.content(), Some(to));
        window.request_animation_frame();
    }

    let image = intrinsic(&p.source, &v.picture.borrow());
    let laid = b.backend.bounds(id).map(|r| r.size).filter(|s| s.width > 0. && s.height > 0.);
    let scale = window.scale_factor();
    match (image, laid) {
        (Some(image), Some(view)) => {
            let to = v.zoom.layout(image, view, scale, offset());
            gestures.place(win, id, &GESTURES, view, v.zoom.content(), (to != offset()).then_some(to));
            v.decode(image, &p.source, window, cx);
        }
        // The size is not known before the first layout, and a picture with no header to read
        // (one still to be fetched) not before it decodes.
        (None, Some(view)) => {
            let request = DecodeRequest::at(p.source.clone(), view.width, view.height, scale, ImageFit::Contain);
            Picture::want(&v.picture, Some(request), window, cx);
        }
        (_, None) => window.request_animation_frame(),
    }
    let shown = Picture::current(&v.picture, true, None, window, cx);
    let cursor = match (v.zoom.can_pan(), v.dragged) {
        (true, Some(_)) => Some(CursorStyle::ClosedHand),
        (true, None) => Some(CursorStyle::OpenHand),
        _ => None,
    };
    drop(held);

    let paint = gpui::canvas(
        move |bounds, _, cx| {
            let image = image?;
            let mut v = state.borrow_mut();
            let offset = gestures.scroll_metrics(win, id).map_or(Point::default(), |(offset, _)| offset);
            let view = Size { width: bounds.size.width.as_f32(), height: bounds.size.height.as_f32() };
            let to = v.zoom.layout(image, view, scale, offset);
            let offset = gestures.place(win, id, &GESTURES, view, v.zoom.content(), (to != offset).then_some(to));
            let report = ((v.zoom.zoom() * 1000.).round() as i32, v.zoom.is_fitted(), v.zoom.can_pan());
            if v.reported.replace(report) != Some(report) {
                ctl.sink.send(ImageZoomed { zoom: v.zoom.zoom(), fitted: report.1, can_pan: report.2 }, cx);
            }
            Some(v.zoom.rect(offset))
        },
        move |bounds, rect, window, _| {
            if let (Some(rect), Some(image)) = (rect, shown) {
                draw(image, rect, bounds, window);
            }
        },
    );
    let mut root = div()
        .id(ElementId::Integer(id.0))
        .role(gpui::Role::Image)
        .aria_label(p.alt.clone().unwrap_or_default())
        .relative()
        .overflow_hidden();
    if let Some(cursor) = cursor {
        root = root.cursor(cursor);
    }
    let root = with_style(root, &p.style).child(paint.absolute().top_0().left_0().size_full());
    #[cfg(target_os = "linux")]
    let root = root.children(b.overshoot(id, &p.style, window));
    root.into_any_element()
}

fn draw(image: Arc<RenderImage>, rect: Rect, clip: Bounds<gpui::Pixels>, window: &mut gpui::Window) {
    let at = Bounds::new(
        clip.origin + point(px(rect.origin.x), px(rect.origin.y)),
        size(px(rect.size.width), px(rect.size.height)),
    );
    let _ = window.paint_image(clip, at, Default::default(), image, 0, false);
}
