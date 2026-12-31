//! `image_view(source)`: a picture to look at closely, as in GNOME's Image Viewer or Quick Look.
//! It opens whole, fitted in its box at up to 400%. Actual size is one image pixel to one
//! screen pixel. A pinch and the secondary key with the wheel zoom about the pointer, a double
//! click goes between the fit and 100%, and two fingers or a drag move a picture larger than the
//! box, carrying past an edge as the platform's scroll views do. The app's own buttons and keys
//! ask for a zoom with [`ImageView::zoom`].
//!
//! It draws no background, and what it already decoded of the picture (its thumbnail) stands in
//! until the size it needs is ready. [`ImageZoom`] holds the geometry both backends draw by.
//!
//! On AppKit it is a magnifying `NSScrollView`; on GPUI backends it is drawn.

use std::panic::Location;

use nd_core::{Point, Rect, Size};
use nd_ui::prelude::*;
use nd_ui::semantics::{Semantics, WidgetSemantics};
use nd_ui::{Key, Role, StyleRefinement};

use super::image::{ImageFailed, ImageLoaded};
use super::pipeline::ImageSource;
use crate::forms::leaf;

/// The largest zoom: this many screen pixels to an image pixel, along each side.
pub const MAX_ZOOM: f32 = 20.;
/// What one step of zooming in multiplies by: a key, a button or a wheel notch.
pub const ZOOM_STEP: f32 = 1.25;
/// Seconds a step or a double click takes.
const TRAVEL: f64 = 0.2;
/// How much of a pinch past the smallest or largest zoom shows, as a power of its scale.
const STRETCH: f32 = 0.35;
/// A decode's longest side and most pixels. Graphics drivers take textures of 8192 on a side
/// everywhere nd runs, and 32 million pixels are 128 MB.
const MAX_EDGE: f32 = 8192.;
const MAX_PIXELS: f32 = 32e6;

/// A zoom the app asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomTo {
    /// The whole picture, at up to 400%.
    Fit,
    /// 100%: one image pixel to one screen pixel.
    Actual,
    In,
    Out,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageViewProps {
    pub source: ImageSource,
    pub alt: Option<SharedString>,
    /// A zoom request, under a number the app bumps for each new one, so asking for the same
    /// zoom twice still zooms.
    pub zoom: Option<(u64, ZoomTo)>,
    pub enabled: bool,
    pub tooltip: Option<SharedString>,
    pub style: StyleRefinement,
}

/// The zoom changed, or the picture came to be shown at one: `zoom` is 1 at 100%.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageZoomed {
    pub zoom: f32,
    pub fitted: bool,
    pub can_pan: bool,
}

/// Widget kind of `image_view`.
pub struct ImageViewKind;

impl WidgetSemantics for ImageViewProps {
    fn semantics(&self) -> Semantics {
        Semantics::new(Role::Image, self.alt.clone().unwrap_or_default().to_string()).enabled(self.enabled)
    }
}

pub struct ImageView(NativeElement<ImageViewProps>);

/// A zoomable picture. Size it with the style; it fills no box of its own accord.
#[track_caller]
pub fn image_view(source: impl Into<ImageSource>) -> ImageView {
    let props = ImageViewProps {
        source: source.into(),
        alt: None,
        zoom: None,
        enabled: true,
        tooltip: None,
        style: StyleRefinement::default(),
    };
    ImageView(NativeElement::described::<ImageViewKind>(Key::Site(Location::caller()), props))
}

impl ImageView {
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        *self.0.key_mut() = Key::Id(id.into());
        self
    }

    pub fn alt(mut self, alt: impl Into<SharedString>) -> Self {
        self.0.props_mut().alt = Some(alt.into());
        self
    }

    /// Asks for a zoom. `request` is a number the app bumps each time; the one the view mounts
    /// with has already happened.
    pub fn zoom(mut self, request: u64, to: ZoomTo) -> Self {
        self.0.props_mut().zoom = Some((request, to));
        self
    }

    pub fn on_load(self, f: impl Fn(&ImageLoaded, &mut Window, &mut App) + 'static) -> Self {
        ImageView(self.0.on(f))
    }

    pub fn on_error(self, f: impl Fn(&ImageFailed, &mut Window, &mut App) + 'static) -> Self {
        ImageView(self.0.on(f))
    }

    pub fn on_zoom(self, f: impl Fn(&ImageZoomed, &mut Window, &mut App) + 'static) -> Self {
        ImageView(self.0.on(f))
    }
}

leaf!(ImageView, ImageViewProps);

const MAX_FIT: f32 = 4.;

/// The zoom that shows a picture of `image` pixels whole in `view` points at `pixel` screen pixels
/// to the point, up to 400%.
pub fn fit_zoom(image: (u32, u32), view: Size, pixel: f32) -> f32 {
    let (w, h) = (image.0.max(1) as f32, image.1.max(1) as f32);
    (view.width * pixel / w).min(view.height * pixel / h).clamp(f32::MIN_POSITIVE, MAX_FIT)
}

/// The box to decode a picture of `image` pixels in for showing it at `zoom`: at least as many
/// pixels as show, in steps of the square root of two, so that a zoom under way asks for few. A
/// vector picture (`vector`) has more to show above 100%, any other does not.
pub fn decode_box(image: (u32, u32), zoom: f32, vector: bool) -> (u32, u32) {
    let (w, h) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let zoom = if vector { zoom } else { zoom.min(1.) };
    let step = ((zoom.max(1e-4).log2() * 2. - 1e-3).ceil() / 2.).exp2();
    let scale = step.min(MAX_EDGE / w.max(h)).min((MAX_PIXELS / (w * h)).sqrt());
    (((w * scale).ceil() as u32).max(1), ((h * scale).ceil() as u32).max(1))
}

/// A zoom on its way to `to`.
#[derive(Clone, Copy, Debug)]
struct Travel {
    from: f32,
    to: f32,
    start: f64,
    anchor: Anchor,
}

/// The point of the picture that stays put while it zooms, as fractions of its sides, and where
/// in the view that is.
#[derive(Clone, Copy, Debug)]
struct Anchor {
    of: Point,
    at: Point,
}

/// How a picture sits in its view: the zoom, and what an input does to the zoom and to the scroll
/// offset. The offset itself is the scroll view's, in points from the picture's top left corner,
/// and each call that moves the picture returns the new one.
#[derive(Clone, Debug)]
pub struct ImageZoom {
    image: (u32, u32),
    view: Size,
    pixel: f32,
    zoom: f32,
    fitted: bool,
    /// The zoom a pinch under way asks for, limits aside.
    pinch: Option<f32>,
    travel: Option<Travel>,
}

impl Default for ImageZoom {
    fn default() -> Self {
        Self { image: (0, 0), view: Size::default(), pixel: 1., zoom: 1., fitted: true, pinch: None, travel: None }
    }
}

impl ImageZoom {
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn view(&self) -> Size {
        self.view
    }

    /// The zoom it is at, or on its way to.
    pub fn target(&self) -> f32 {
        self.travel.map_or(self.zoom, |t| t.to)
    }

    /// Showing the whole picture, or on the way there. It stays whole when the view is resized.
    pub fn is_fitted(&self) -> bool {
        self.fitted
    }

    /// A pinch or a travel is changing the zoom.
    pub fn is_moving(&self) -> bool {
        self.pinch.is_some() || self.travel.is_some()
    }

    pub fn is_travelling(&self) -> bool {
        self.travel.is_some()
    }

    pub fn fit(&self) -> f32 {
        fit_zoom(self.image, self.view, self.pixel)
    }

    fn size_at(&self, zoom: f32) -> Size {
        let k = zoom / self.pixel;
        Size { width: self.image.0 as f32 * k, height: self.image.1 as f32 * k }
    }

    /// The picture's size in points.
    pub fn size(&self) -> Size {
        self.size_at(self.zoom)
    }

    /// The extent to scroll over: the picture, or the view where that is larger.
    pub fn content(&self) -> Size {
        let size = self.size();
        // A fit is only as exact as floats are, and a view that fits has nothing to scroll.
        let side = |picture: f32, view: f32| if picture > view + 0.5 { picture } else { view };
        Size { width: side(size.width, self.view.width), height: side(size.height, self.view.height) }
    }

    pub fn can_pan(&self) -> bool {
        let content = self.content();
        content.width > self.view.width || content.height > self.view.height
    }

    /// Where the picture is drawn in the view: centred along a side it is shorter on, and moved
    /// by the scroll offset along the others.
    pub fn rect(&self, offset: Point) -> Rect {
        let size = self.size();
        let content = self.content();
        let start = |picture: f32, content: f32, offset: f32| (content - picture) / 2. - offset;
        Rect::new(
            start(size.width, content.width, offset.x),
            start(size.height, content.height, offset.y),
            size.width,
            size.height,
        )
    }

    /// Takes the picture's and the view's size as they are now. A fitted picture fits the new
    /// view; a zoomed one keeps what was in the middle there.
    pub fn layout(&mut self, image: (u32, u32), view: Size, pixel: f32, offset: Point) -> Point {
        if (image, view, pixel) == (self.image, self.view, self.pixel) {
            return offset;
        }
        let middle = |s: Size| Point { x: s.width / 2., y: s.height / 2. };
        let of = self.anchor(middle(self.view), offset).of;
        if image != self.image {
            (self.pinch, self.travel, self.fitted) = (None, None, true);
        }
        (self.image, self.view, self.pixel) = (image, view, pixel);
        let fit = self.fit();
        if self.fitted && self.travel.is_none() && self.pinch.is_none() || self.zoom < fit.min(1.) {
            (self.zoom, self.fitted, self.travel) = (fit, true, None);
            return Point::default();
        }
        if let Some(travel) = self.travel.as_mut().filter(|_| self.fitted) {
            travel.to = fit;
        }
        self.offset_for(Anchor { of, at: middle(view) })
    }

    fn anchor(&self, at: Point, offset: Point) -> Anchor {
        let r = self.rect(offset);
        let part = |at: f32, start: f32, length: f32| ((at - start) / length.max(1e-3)).clamp(0., 1.);
        Anchor { of: Point { x: part(at.x, r.origin.x, r.size.width), y: part(at.y, r.origin.y, r.size.height) }, at }
    }

    /// The offset that puts the anchor's part of the picture where it belongs, inside the edges.
    fn offset_for(&self, anchor: Anchor) -> Point {
        let (size, content) = (self.size(), self.content());
        let along = |of: f32, at: f32, size: f32, content: f32, view: f32| {
            if content > view { (of * size - at).clamp(0., content - view) } else { 0. }
        };
        Point {
            x: along(anchor.of.x, anchor.at.x, size.width, content.width, self.view.width),
            y: along(anchor.of.y, anchor.at.y, size.height, content.height, self.view.height),
        }
    }

    fn limit(&self, zoom: f32) -> f32 {
        zoom.clamp(self.fit().min(1.), MAX_ZOOM)
    }

    /// Zooms to `to` about `at`, over [`TRAVEL`] from `now`, or at once without `now`.
    pub fn go(&mut self, to: f32, at: Point, offset: Point, now: Option<f64>) -> Point {
        let to = self.limit(to);
        let anchor = self.anchor(at, offset);
        self.pinch = None;
        self.fitted = (to / self.fit() - 1.).abs() <= 0.001;
        match now.filter(|_| (to / self.zoom - 1.).abs() > 1e-3) {
            Some(start) => {
                self.travel = Some(Travel { from: self.zoom, to, start, anchor });
                offset
            }
            None => {
                (self.zoom, self.travel) = (to, None);
                self.offset_for(anchor)
            }
        }
    }

    /// What the app asked for, about the middle of the view.
    pub fn ask(&mut self, to: ZoomTo, offset: Point, now: Option<f64>) -> Point {
        let zoom = match to {
            ZoomTo::Fit => self.fit(),
            ZoomTo::Actual => 1.,
            ZoomTo::In => self.target() * ZOOM_STEP,
            ZoomTo::Out => self.target() / ZOOM_STEP,
        };
        self.go(zoom, Point { x: self.view.width / 2., y: self.view.height / 2. }, offset, now)
    }

    /// `steps` wheel notches about `at`, in for positive ones. A whole notch travels; the
    /// fractions a trackpad sends follow the fingers.
    pub fn wheel(&mut self, steps: f32, at: Point, offset: Point, now: Option<f64>) -> Point {
        let to = self.target() * ZOOM_STEP.powf(steps);
        self.go(to, at, offset, now.filter(|_| steps.abs() >= 1.))
    }

    /// A double click at `at`: to 100%, and back to the whole picture from anywhere else. A
    /// picture fitted at 100% goes to 200%.
    pub fn toggle(&mut self, at: Point, offset: Point, now: Option<f64>) -> Point {
        let fit = self.fit();
        let to = match (self.fitted, (fit - 1.).abs() > 0.01) {
            (false, _) => fit,
            (true, true) => 1.,
            (true, false) => 2.,
        };
        self.go(to, at, offset, now)
    }

    /// A pinch multiplies the zoom by `scale` about `at`. Past the limits it gives way less and
    /// less, and [`Self::release`] takes it back.
    pub fn pinch(&mut self, scale: f32, at: Point, offset: Point) -> Point {
        let anchor = self.anchor(at, offset);
        self.travel = None;
        let asked = (self.pinch.unwrap_or(self.zoom) * scale).clamp(1e-4, 1e4);
        let limit = self.limit(asked);
        self.pinch = Some(asked);
        self.fitted = (limit / self.fit() - 1.).abs() <= 0.001;
        self.zoom = limit * (asked / limit).powf(STRETCH);
        self.offset_for(anchor)
    }

    /// The fingers of a pinch lifted at `at`.
    pub fn release(&mut self, at: Point, offset: Point, now: Option<f64>) -> Point {
        if self.pinch.is_none() { offset } else { self.go(self.zoom, at, offset, now) }
    }

    /// Moves a travel on to `now`; `None` when nothing is on its way.
    pub fn step(&mut self, now: f64) -> Option<Point> {
        let travel = self.travel?;
        let t = ((now - travel.start) / TRAVEL).clamp(0., 1.) as f32;
        let eased = 1. - (1. - t).powi(3);
        self.zoom = if t >= 1. { travel.to } else { travel.from * (travel.to / travel.from).powf(eased) };
        if t >= 1. {
            self.travel = None;
        }
        Some(self.offset_for(travel.anchor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Size = Size { width: 1000., height: 700. };
    const ZERO: Point = Point { x: 0., y: 0. };

    fn zoomed(image: (u32, u32), pixel: f32) -> ImageZoom {
        let mut z = ImageZoom::default();
        assert_eq!(z.layout(image, VIEW, pixel, ZERO), ZERO);
        z
    }

    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 0.05, "{a} is not {b}");
    }

    /// The part of the picture under `at`, in fractions.
    fn under(z: &ImageZoom, at: Point, offset: Point) -> (f32, f32) {
        let r = z.rect(offset);
        ((at.x - r.origin.x) / r.size.width, (at.y - r.origin.y) / r.size.height)
    }

    #[test]
    fn every_shape_opens_whole_centred_and_in_proportion() {
        for pixel in [1., 1.25, 2.] {
            for image in [(4032, 3024), (3024, 4032), (1170, 5200), (5200, 900), (48, 32), (12000, 9000), (1, 9000)] {
                let z = zoomed(image, pixel);
                let r = z.rect(ZERO);
                assert!(z.is_fitted() && z.zoom() <= MAX_FIT && !z.can_pan(), "{image:?}");
                assert!(r.origin.x >= -0.01 && r.origin.y >= -0.01, "{image:?} starts inside: {r:?}");
                assert!(r.size.width <= VIEW.width + 0.01 && r.size.height <= VIEW.height + 0.01, "{image:?}: {r:?}");
                close(r.size.width * image.1 as f32 / image.0 as f32 / r.size.height, 1.);
                close(r.origin.x * 2. + r.size.width, VIEW.width);
                close(r.origin.y * 2. + r.size.height, VIEW.height);
                let fills = r.size.width > VIEW.width - 0.1 || r.size.height > VIEW.height - 0.1;
                assert!(fills || z.zoom() == MAX_FIT, "{image:?} is as large as it can be");
            }
        }
    }

    #[test]
    fn a_small_screenshot_opens_enlarged_and_actual_size_survives_resize() {
        let mut z = zoomed((239, 37), 2.);
        assert_eq!(z.rect(ZERO).size, Size { width: 478., height: 74. });
        z.ask(ZoomTo::Actual, ZERO, None);
        z.layout((239, 37), VIEW, 1., ZERO);
        assert_eq!(z.zoom(), 1.);
        z.ask(ZoomTo::Fit, ZERO, None);
        assert_eq!(z.zoom(), MAX_FIT);
    }

    #[test]
    fn a_zoom_keeps_what_is_under_the_pointer() {
        let mut z = zoomed((4000, 2800), 1.);
        let at = Point { x: 700., y: 200. };
        let before = under(&z, at, ZERO);
        let offset = z.go(1., at, ZERO, None);
        assert_eq!(z.zoom(), 1.);
        let after = under(&z, at, offset);
        close(before.0, after.0);
        close(before.1, after.1);
        let offset = z.pinch(1.7, at, offset);
        close(under(&z, at, offset).0, before.0);
        assert!(z.can_pan());
    }

    #[test]
    fn a_zoom_never_leaves_a_gap_at_an_edge() {
        let mut z = zoomed((4000, 1000), 1.);
        let mut offset = z.go(1., Point { x: 999., y: 699. }, ZERO, None);
        for steps in [-1.5, 3., -2.5, -0.5] {
            offset = z.wheel(steps, Point { x: 3., y: 350. }, offset, None);
            let r = z.rect(offset);
            for (start, length, view) in
                [(r.origin.x, r.size.width, VIEW.width), (r.origin.y, r.size.height, VIEW.height)]
            {
                if length > view + 0.5 {
                    assert!(start <= 0.01 && start + length >= view - 0.01, "{r:?}");
                } else {
                    close(start * 2. + length, view);
                }
            }
        }
    }

    #[test]
    fn zoom_stops_at_the_fit_and_at_the_most() {
        let mut z = zoomed((4000, 2800), 1.);
        for _ in 0..60 {
            z.ask(ZoomTo::In, ZERO, None);
        }
        assert_eq!(z.zoom(), MAX_ZOOM);
        for _ in 0..90 {
            z.ask(ZoomTo::Out, ZERO, None);
        }
        assert_eq!(z.zoom(), 0.25);
        assert!(z.is_fitted());
    }

    #[test]
    fn a_pinch_gives_past_the_limits_and_springs_back() {
        let mut z = zoomed((4000, 2800), 1.);
        let at = Point { x: 500., y: 350. };
        z.pinch(0.25, at, ZERO);
        assert!(z.zoom() < 0.25 && z.zoom() > 0.25 * 0.25, "{}", z.zoom());
        z.release(at, ZERO, Some(5.));
        assert!(z.is_travelling());
        z.step(5.1);
        assert!(z.zoom() < 0.25);
        z.step(5.3);
        assert_eq!(z.zoom(), 0.25);
        assert!(z.is_fitted() && !z.is_moving());
    }

    #[test]
    fn a_double_click_goes_between_the_fit_and_every_pixel() {
        let at = Point { x: 500., y: 350. };
        let mut z = zoomed((4000, 2800), 2.);
        z.toggle(at, ZERO, None);
        assert_eq!(z.zoom(), 1.);
        z.toggle(at, ZERO, None);
        assert!(z.is_fitted());
        let mut tiny = zoomed((48, 32), 1.);
        tiny.toggle(at, ZERO, None);
        assert_eq!(tiny.zoom(), 1.);
        tiny.toggle(at, ZERO, None);
        assert_eq!(tiny.zoom(), MAX_FIT);
    }

    #[test]
    fn steps_in_a_row_add_up_while_the_first_still_travels() {
        let mut z = zoomed((4000, 2800), 1.);
        z.ask(ZoomTo::In, ZERO, Some(0.));
        z.step(0.05);
        z.ask(ZoomTo::In, ZERO, Some(0.05));
        z.step(1.);
        close(z.zoom(), 0.25 * ZOOM_STEP * ZOOM_STEP);
    }

    #[test]
    fn a_resize_refits_a_whole_picture_and_keeps_the_middle_of_a_zoomed_one() {
        let half = Size { width: 500., height: 350. };
        let mut z = zoomed((4000, 2800), 1.);
        z.layout((4000, 2800), half, 1., ZERO);
        assert_eq!(z.zoom(), 0.125);
        let offset = z.go(1., Point { x: 400., y: 100. }, ZERO, None);
        let middle = under(&z, Point { x: 250., y: 175. }, offset);
        let offset = z.layout((4000, 2800), VIEW, 1., offset);
        let after = under(&z, Point { x: 500., y: 350. }, offset);
        assert_eq!(z.zoom(), 1.);
        close(middle.0, after.0);
        close(middle.1, after.1);
        // Another picture starts whole.
        assert_eq!(z.layout((100, 9000), VIEW, 1., offset), ZERO);
        assert!(z.is_fitted());
    }

    #[test]
    fn a_decode_has_the_pixels_that_show_and_not_many_more() {
        for zoom in [0.03, 0.1, 0.25, 0.3, 0.7, 0.71, 1.] {
            let (w, h) = decode_box((4032, 3024), zoom, false);
            let shown = 4032. * zoom;
            assert!(w as f32 >= shown - 3. && w as f32 <= shown * 1.45 + 2., "{zoom}: {w}");
            close(w as f32 / h as f32, 4. / 3.);
        }
        assert_eq!(decode_box((4032, 3024), 8., false), (4032, 3024));
        assert_eq!(decode_box((400, 300), 2., true), (800, 600));
        let (w, h) = decode_box((12000, 9000), 1., false);
        assert!(w as f32 <= MAX_EDGE && w as f32 * h as f32 <= MAX_PIXELS + 20000., "{w}x{h}");
        assert!(decode_box((600, 40000), 1., false).1 <= 8192);
    }
}
