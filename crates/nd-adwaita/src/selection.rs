//! The moving selection: one shape under a group's items that slides from the old one to the new,
//! and text that changes colour where its edge passes. The spring is sampled in the container's
//! coordinates.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nd_gesture::{Spring, SpringMotion};
use nd_gpui::gpui::{self, Bounds, IntoElement, ParentElement, Pixels, Styled, point, px, size};

// Unit mass, stiffness 2500 and damping 100.
const PILL: Spring = Spring { response: 0.1257, damping: 1. };

pub fn at_rest(m: &SpringMotion, now: f64) -> bool {
    let (x, v) = m.sample(now);
    (x - m.target()).abs() < 0.002 && v.abs() < 0.02
}

#[derive(Default)]
pub struct Slide {
    target: Option<Bounds<Pixels>>,
    drawn: Bounds<Pixels>,
    offsets: [Option<SpringMotion>; 4],
}

impl Slide {
    pub fn scroll(&mut self, dy: Pixels, height: Pixels) {
        if let Some(target) = self.target.as_mut() {
            target.origin.y -= dy;
            self.drawn.origin.y = if target.bottom() <= px(0.) {
                -self.drawn.size.height
            } else if target.top() >= height {
                height
            } else {
                self.drawn.top() - dy
            };
        }
    }

    pub fn moving(&self, now: f64) -> bool {
        self.offsets.iter().flatten().any(|m| !at_rest(m, now))
    }

    /// The offsets travel with the content during a scroll or a drawer animation.
    pub fn sample(&mut self, to: Bounds<Pixels>, now: f64, reduce: bool, travel: bool) -> Bounds<Pixels> {
        if reduce {
            self.offsets = [None; 4];
        } else if travel && self.target.is_some_and(|last| last != to) {
            let from = self.drawn;
            let delta = [
                from.origin.x - to.origin.x,
                from.origin.y - to.origin.y,
                from.size.width - to.size.width,
                from.size.height - to.size.height,
            ];
            for (motion, d) in self.offsets.iter_mut().zip(delta) {
                let v = motion.map_or(0., |m| m.sample(now).1);
                *motion = (d != px(0.) || v != 0.).then(|| PILL.start(f64::from(d.as_f32()), 0., v, now));
            }
        }
        self.target = Some(to);
        let [dx, dy, dw, dh] = self.offsets.each_mut().map(|offset| {
            if offset.is_some_and(|m| at_rest(&m, now)) {
                *offset = None;
            }
            px(offset.map_or(0., |m| m.sample(now).0 as f32))
        });
        self.drawn = Bounds::new(
            to.origin + point(dx, dy),
            size((to.size.width + dw).max(px(0.)), (to.size.height + dh).max(px(0.))),
        );
        self.drawn
    }
}

#[derive(Clone, Default)]
pub struct Coverage(Rc<Cell<Option<Bounds<Pixels>>>>);

impl Coverage {
    pub fn set(&self, bounds: Bounds<Pixels>) {
        self.0.set(Some(bounds));
    }

    pub fn text(&self, text: gpui::SharedString, plain: gpui::Hsla, covered: gpui::Hsla) -> gpui::AnyElement {
        self.element(plain, covered, |_| text.clone().into_any_element())
    }

    pub fn element(
        &self,
        plain: gpui::Hsla,
        covered: gpui::Hsla,
        render: impl Fn(gpui::Hsla) -> gpui::AnyElement,
    ) -> gpui::AnyElement {
        SelectionInk {
            coverage: self.clone(),
            plain: render(plain),
            covered: render(covered),
            colors: [plain, covered],
        }
        .into_any_element()
    }
}

// GPUI shapes text with its colour during layout. Only paint knows which run the pill covers.
struct SelectionInk {
    coverage: Coverage,
    plain: gpui::AnyElement,
    covered: gpui::AnyElement,
    colors: [gpui::Hsla; 2],
}

impl IntoElement for SelectionInk {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for SelectionInk {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let style = gpui::TextStyleRefinement { color: Some(self.colors[0]), ..Default::default() };
        (window.with_text_style(Some(style), |w| self.plain.request_layout(w, cx)), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        self.plain.prepaint(window, cx);
        let style = gpui::TextStyleRefinement { color: Some(self.colors[1]), ..Default::default() };
        window.with_text_style(Some(style), |w| {
            self.covered.prepaint_as_root(bounds.origin, bounds.size.map(gpui::AvailableSpace::Definite), w, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let Some(fill) = self.coverage.0.get().filter(|b| b.intersects(&bounds)) else {
            self.plain.paint(window, cx);
            return;
        };
        if fill.intersect(&bounds) != bounds {
            self.plain.paint(window, cx);
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds: fill }), |w| self.covered.paint(w, cx));
    }
}

/// A group with a single moving background. The first child paints beneath the items,
/// after prepaint has measured every item at its actual width.
pub fn track(selected: Option<usize>, shape: gpui::Div, time: Option<f64>) -> gpui::Div {
    let Some(index) = selected else { return gpui::div() };
    track_at(index, shape, time, None, move |items| items.get(index).copied())
}

pub fn track_at<K: Clone + Eq + 'static>(
    key: K,
    shape: gpui::Div,
    time: Option<f64>,
    coverage: Option<Coverage>,
    selected: impl Fn(&[Bounds<Pixels>]) -> Option<Bounds<Pixels>> + 'static,
) -> gpui::Div {
    track_in((key, 0), shape, time, coverage, None, selected)
}

/// A slide with the item it goes to and that item's index in the group.
type Going<K> = ((K, usize), Slide);

/// A slide kept outside the element tree, for a group whose place in it changes.
pub type Kept<K> = Rc<RefCell<Option<Going<K>>>>;

/// [`track_at`] for a group whose items change places. The background is on an item that moved
/// at once: what is left of a slide to its old place would take it off the item.
pub fn track_in<K: Clone + Eq + 'static>(
    item: (K, usize),
    shape: gpui::Div,
    time: Option<f64>,
    coverage: Option<Coverage>,
    kept: Option<Kept<K>>,
    selected: impl Fn(&[Bounds<Pixels>]) -> Option<Bounds<Pixels>> + 'static,
) -> gpui::Div {
    let layer = Rc::new(RefCell::new(None::<gpui::AnyElement>));
    let painted = layer.clone();
    let position = Rc::new(Cell::new(gpui::Point::default()));
    let anchor = position.clone();
    let shape = RefCell::new(Some(shape));
    gpui::div()
        .relative()
        .child(
            gpui::canvas(
                move |b, _, _| anchor.set(b.origin),
                move |_, _, window, cx| {
                    if let Some(mut item) = painted.borrow_mut().take() {
                        item.paint(window, cx);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_0(),
        )
        .on_children_prepainted(move |children, window, cx| {
            let Some((anchor, items)) = children.split_first() else { return };
            let Some(b) = selected(items) else {
                // The next one is there at once: a slide from where this one was hidden means nothing.
                if let Some(kept) = &kept {
                    kept.take();
                }
                return;
            };
            let origin = anchor.origin;
            let target = Bounds::new(b.origin - origin, b.size);
            let step = |last: Option<Going<K>>, window: &mut gpui::Window| {
                let (previous, mut slide) = last.unwrap_or_else(|| (item.clone(), Slide::default()));
                let now = time.unwrap_or_default();
                let travel = previous.0 != item.0;
                let bounds = slide.sample(target, now, time.is_none() || (!travel && previous != item), travel);
                if slide.moving(now) {
                    window.request_animation_frame();
                }
                (bounds, (item.clone(), slide))
            };
            let bounds = if let Some(kept) = &kept {
                let (bounds, next) = step(kept.take(), window);
                kept.replace(Some(next));
                bounds
            } else {
                window.with_global_id("nd-selection".into(), |id, window| window.with_element_state(id, step))
            };
            if let Some(coverage) = &coverage {
                coverage.set(Bounds::new(position.get() + bounds.origin, bounds.size));
            }
            let Some(shape) = shape.borrow_mut().take() else { return };
            let mut face = shape.w(bounds.size.width).h(bounds.size.height).into_any_element();
            face.prepaint_as_root(position.get() + bounds.origin, gpui::AvailableSpace::min_size(), window, cx);
            layer.replace(Some(face));
        })
}

pub fn underline(color: gpui::Hsla, bottom: Pixels) -> gpui::Div {
    gpui::div()
        .flex()
        .items_end()
        .justify_center()
        .pb(bottom)
        .child(gpui::div().w(px(16.)).h(px(3.)).rounded_full().bg(color))
}
