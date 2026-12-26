//! Scrolling a node into view. A request waits for its window's next draw and resolves once GPUI
//! has laid that draw out and before anything is placed, so it sees nodes the same frame added and
//! the draw already shows them scrolled to. What lies in a list's rows, which GPUI lays out only
//! as it places the list, resolves right after and shows in the draw that follows.

use std::collections::HashMap;

use nd_core::{NodeId, Point, Rect, Size, WindowId};
use nd_gesture::GestureSet;
use nd_gpui::gpui::{
    self, AnyElement, App, Bounds, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels,
};

use crate::backend::GpuiBackend;

/// What scrolls a view around a node.
#[derive(Clone, Copy)]
pub(crate) enum Scroller {
    /// nd's gesture router.
    Gestures(GestureSet),
    /// GPUI, for a `form()`. The number is how much of each edge its content fades out over.
    Form(f32),
}

/// `inner`, a window's tree, with the scrolls asked for in it carried out as it is placed.
pub(crate) struct IntoView {
    pub window: WindowId,
    pub backend: GpuiBackend,
    pub inner: AnyElement,
}

fn rect(b: Bounds<Pixels>) -> Rect {
    Rect::new(b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(), b.size.height.as_f32())
}

impl IntoView {
    /// Moves the scroll views around `node` until it shows, the innermost first. `rects` holds
    /// nodes as drawn, or with `drawn` off as laid out, before any scroll view shifts them.
    /// Returns whether one moved.
    fn scroll(&self, node: NodeId, scrollers: &[(NodeId, Scroller)], rects: &Rects, drawn: bool) -> bool {
        let Some(target) = self.target(node, rects) else { return false };
        let listed = self.backend.in_list_row(node);
        let gestures = &self.backend.gestures;
        // How far the inner scroll views move the target from where `rects` has it.
        let (mut x, mut y) = (0., 0.);
        let mut moved = false;
        for (scroller, set) in scrollers {
            let Some(view) = rects.of(*scroller) else { continue };
            let set = match set {
                Scroller::Gestures(set) => set,
                Scroller::Form(fade) => {
                    let base = if drawn { None } else { Some(0.) };
                    let by =
                        self.scroll_form(*scroller, view, target.origin.y - y, target.size.height, *fade, base, rects);
                    moved |= by.0;
                    y += by.1;
                    continue;
                }
            };
            let children = self.backend.children(*scroller);
            let content = if drawn { gestures.content(*scroller) } else { rects.union(&children) };
            if let Some(c) = content {
                let width = c.origin.x + c.size.width - view.origin.x;
                let height = c.origin.y + c.size.height - view.origin.y;
                gestures.set_extent(self.window, *scroller, set, view.size, Size { width, height });
            }
            let Some((at, _)) = gestures.scroll_metrics(self.window, *scroller) else { continue };
            let base = if drawn { Point::default() } else { at };
            let mut to = at;
            if set.scroll.horizontal {
                let start = target.origin.x - x - base.x;
                to.x = reveal(at.x, start, target.size.width, view.origin.x, view.size.width);
            }
            if set.scroll.vertical && !listed {
                let start = target.origin.y - y - base.y;
                to.y = reveal(at.y, start, target.size.height, view.origin.y, view.size.height);
            }
            if to != at {
                gestures.scroll_to(self.window, *scroller, to);
            }
            let now = gestures.scroll_metrics(self.window, *scroller).map_or(at, |(now, _)| now);
            moved |= now != at;
            x += now.x - at.x + base.x;
            y += now.y - at.y + base.y;
        }
        moved
    }

    /// What to show for `node`: the nearest laid out thing it is in. An open expander's header
    /// shows with the first row under it.
    fn target(&self, node: NodeId, rects: &Rects) -> Option<Rect> {
        let target = self.backend.ancestors(node).into_iter().find_map(|n| rects.of(n))?;
        let first = self.backend.first_expanded(node).and_then(|row| rects.of(row));
        Some(first.map_or(target, |first| Rect {
            size: Size { height: first.origin.y + first.size.height - target.origin.y, ..target.size },
            ..target
        }))
    }

    /// Scrolls `form` so that `top..top + height` shows clear of its fades. Whether it moved, and
    /// how far up `rects` has yet to move with it. `base` is the scroll `rects` was read at, the
    /// form's own when `None`.
    #[allow(clippy::too_many_arguments)]
    fn scroll_form(
        &self,
        form: NodeId,
        view: Rect,
        top: f32,
        height: f32,
        fade: f32,
        base: Option<f32>,
        rects: &Rects,
    ) -> (bool, f32) {
        let handle = self.backend.scrollbars.handle(form);
        let at = -handle.offset().y.as_f32();
        let base = base.unwrap_or(at);
        // A pinned title takes the top of the form; the rows' own height is from the last draw.
        let shown = Some(handle.bounds().size.height.as_f32()).filter(|h| *h > 0.).unwrap_or(view.size.height);
        let start = view.origin.y + view.size.height - shown;
        let Some(content) = rects.union(&self.backend.children(form)) else { return (false, at - base) };
        let end = content.origin.y + content.size.height + base + self.backend.form_padding(self.window);
        let max = (end - start - shown).max(0.);
        let to = reveal(at, top + base - at, height, start + fade, (shown - 2. * fade).max(0.)).clamp(0., max);
        if to != at {
            handle.set_offset(gpui::point(gpui::px(0.), gpui::px(-to)));
        }
        (to != at, to - base)
    }
}

struct Rects(HashMap<NodeId, Rect>);

impl Rects {
    fn of(&self, node: NodeId) -> Option<Rect> {
        self.0.get(&node).copied()
    }

    fn union(&self, nodes: &[NodeId]) -> Option<Rect> {
        nodes.iter().filter_map(|n| self.of(*n)).reduce(|a, b| {
            let (x, y) = (a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y));
            let right = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
            let bottom = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
            Rect::new(x, y, right - x, bottom - y)
        })
    }
}

impl IntoElement for IntoView {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for IntoView {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let ids = self.backend.laid.borrow_mut().ids.take().unwrap_or_default();
        let laid = Rects(ids.into_iter().map(|(n, id)| (n, rect(window.layout_bounds(id)))).collect());
        let mut moved = false;
        let mut later = Vec::new();
        for node in self.backend.take_into_view(self.window) {
            let scrollers = self.backend.scrollers_around(node);
            if scrollers.iter().all(|(s, _)| laid.of(*s).is_some()) {
                moved |= self.scroll(node, &scrollers, &laid, false);
            } else {
                later.push((node, scrollers));
            }
        }
        self.inner.prepaint(window, cx);
        for (node, scrollers) in later {
            let drawn = Rects(self.backend.bounds.borrow().clone());
            moved |= self.scroll(node, &scrollers, &drawn, true);
        }
        // What was built from the old offsets, the scroll bars, draws again.
        if moved {
            window.request_animation_frame();
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        self.inner.paint(window, cx);
    }
}

/// The scroll offset along one axis that shows `start..start + len` inside the view at
/// `view_start..view_start + view_len`, moving as little as it can from `offset`; the span's
/// start where it is longer than the view. Positions are as drawn at `offset`.
fn reveal(offset: f32, start: f32, len: f32, view_start: f32, view_len: f32) -> f32 {
    let past_end = start + len - (view_start + view_len);
    let to = if past_end > 0. { offset + past_end } else { offset };
    let before_start = view_start - (start - (to - offset));
    if before_start > 0. { to - before_start } else { to }
}
