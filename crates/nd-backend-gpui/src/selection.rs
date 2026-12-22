//! The selection spring, sampled in the container's coordinates.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nd_gesture::{Spring, SpringMotion};
use nd_gpui::gpui::{self, Bounds, IntoElement, ParentElement, Pixels, Styled, point, px, size};

// Unit mass, stiffness 2500 and damping 100.
const PILL: Spring = Spring { response: 0.1257, damping: 1. };

pub(crate) fn at_rest(m: &SpringMotion, now: f64) -> bool {
    let (x, v) = m.sample(now);
    (x - m.target()).abs() < 0.002 && v.abs() < 0.02
}

#[derive(Default)]
pub(crate) struct Slide {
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

/// A group with a single moving background. The first child paints beneath the items,
/// after prepaint has measured every item at its actual width.
pub(crate) fn track(selected: Option<usize>, shape: gpui::Div, time: Option<f64>) -> gpui::Div {
    let Some(index) = selected else { return gpui::div() };
    track_at(index, shape, time, move |items| items.get(index).copied())
}

pub(crate) fn track_at<K: Copy + Eq + 'static>(
    key: K,
    shape: gpui::Div,
    time: Option<f64>,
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
            let Some(b) = selected(items) else { return };
            let origin = anchor.origin;
            let target = Bounds::new(b.origin - origin, b.size);
            let bounds = window.with_global_id("nd-selection".into(), |id, window| {
                window.with_element_state(id, |last: Option<(K, Slide)>, window| {
                    let (previous, mut slide) = last.unwrap_or_else(|| (key, Slide::default()));
                    let now = time.unwrap_or_default();
                    let bounds = slide.sample(target, now, time.is_none(), previous != key);
                    if slide.moving(now) {
                        window.request_animation_frame();
                    }
                    (bounds, (key, slide))
                })
            });
            let Some(shape) = shape.borrow_mut().take() else { return };
            let mut item = shape.w(bounds.size.width).h(bounds.size.height).into_any_element();
            item.prepaint_as_root(position.get() + bounds.origin, gpui::AvailableSpace::min_size(), window, cx);
            layer.replace(Some(item));
        })
}

pub(crate) fn underline(color: gpui::Hsla, bottom: Pixels) -> gpui::Div {
    gpui::div()
        .flex()
        .items_end()
        .justify_center()
        .pb(bottom)
        .child(gpui::div().w(px(16.)).h(px(3.)).rounded_full().bg(color))
}

impl crate::render::Build<'_> {
    pub(crate) fn selection_time(&self) -> Option<f64> {
        (self.backend.platform_reduce_motion() != Some(true)).then_some(self.time)
    }
}
