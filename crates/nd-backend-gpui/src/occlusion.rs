//! What the overlay layer covers in each window this frame, for native surfaces that the display
//! server stacks above everything GPUI draws (a Chrome-style page's X11 child window). Such a
//! surface cuts its shape around what [`occluders`] reports and stops taking input while an
//! overlay blocks the window, so overlays stay above it and nothing leaks through.
//!
//! Overlays record themselves while they prepaint, which GPUI does for the deferred layer after
//! the rest of the window and before anything paints: a surface reads the current frame's list
//! from its own paint. A surface also says from its paint that it was drawn ([`shown`]), and is
//! told once a frame goes by without it, since an element that is no longer drawn hears nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use nd_core::NodeId;
use nd_gpui::gpui::{
    self, AnyElement, App, Bounds, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels,
    Styled,
};
use nd_ui::backend::DropTarget;

/// One overlay surface in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Occluder {
    pub bounds: Bounds<Pixels>,
    /// It draws there: a surface under it must not show through.
    pub draws: bool,
    /// It takes the pointer there (a backdrop that blocks the whole window takes it everywhere).
    pub blocks_input: bool,
    /// It takes the keyboard from what is under it: a menu or dialog does, window chrome does not.
    pub takes_keys: bool,
    /// It casts a shadow past its bounds, which a surface under it must not cover either.
    pub shadow: bool,
    /// Only a 1 px line along its top and left edges, rounded between them by this radius: a pane's
    /// stroke, which a surface filling the pane leaves uncovered.
    pub hairline: Option<Pixels>,
}

type Hide = Box<dyn FnOnce()>;

thread_local! {
    static FRAME: RefCell<HashMap<gpui::WindowId, Vec<Occluder>>> = RefCell::default();
    /// Surfaces drawn this frame, and those drawn the frame before.
    static SHOWN: RefCell<HashMap<gpui::WindowId, HashMap<u64, Hide>>> = RefCell::default();
    static LIVE: RefCell<HashMap<gpui::WindowId, HashMap<u64, Hide>>> = RefCell::default();
    /// The overlay whose content is painting, as its index in the frame's list.
    static PAINTING: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Windows with a side pane sliding this frame, and that pane's ground.
    static SLIDING: RefCell<HashMap<gpui::WindowId, gpui::Hsla>> = RefCell::default();
}

/// A side pane on `ground` slides in `window` this frame, moving the content beside it.
pub(crate) fn slide(window: &gpui::Window, ground: gpui::Hsla) {
    SLIDING.with(|s| s.borrow_mut().insert(window.window_handle().window_id(), ground));
}

/// The ground of the side pane sliding in `window` this frame. A native surface moved with it
/// shows at once, frames ahead of what GPUI draws around it (its frames queue in the
/// swapchain), so what the surface draws under itself shows beside it meanwhile: drawn in this,
/// it reads as the pane.
pub fn sliding(window: &gpui::Window) -> Option<gpui::Hsla> {
    SLIDING.with(|s| s.borrow().get(&window.window_handle().window_id()).copied())
}

/// A surface over the content of its window, as painted.
struct Cover {
    order: u64,
    bounds: Bounds<Pixels>,
    /// A popover, a menu or a dialog, and not a pane of the window floating over the others.
    layer: bool,
    /// The pane it is and what that lies in: a drop on the pane is a drop on those too.
    within: Vec<NodeId>,
}

/// What covers what in a window, for a drag to drop on what the pointer sees. It is written while
/// the window paints and stands until its next paint: between them nd may look for a target while a
/// frame is being built.
#[derive(Default)]
struct Painted {
    draw: u64,
    covers: Vec<Cover>,
    /// What takes drops, in the order painted. It outlives what leaves the tree before the next paint.
    targets: Vec<(Spot, Rc<DropTarget>)>,
}

/// Where an element was last painted.
#[derive(Clone, Copy)]
pub(crate) struct Spot {
    node: NodeId,
    window: gpui::WindowId,
    draw: u64,
    order: u64,
    /// What its ancestors leave of it.
    clipped: Bounds<Pixels>,
}

thread_local! {
    /// The number of each window's draw, counted as it starts.
    static DRAWS: RefCell<HashMap<gpui::WindowId, u64>> = RefCell::default();
    static PAINTED: RefCell<HashMap<gpui::WindowId, Painted>> = RefCell::default();
    static ORDER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// `window` closed.
pub(crate) fn forget(window: gpui::WindowId) {
    DRAWS.with(|d| d.borrow_mut().remove(&window));
    PAINTED.with(|p| p.borrow_mut().remove(&window));
}

/// How many drop targets the last paints of all windows hold.
pub(crate) fn targets_held() -> usize {
    PAINTED.with(|p| p.borrow().values().map(|p| p.targets.len()).sum())
}

/// The number of `window`'s last draw.
pub(crate) fn draw_of(window: gpui::WindowId) -> u64 {
    DRAWS.with(|d| d.borrow().get(&window).copied().unwrap_or_default())
}

/// Counts up through everything drawn on this thread.
pub(crate) fn next_order() -> u64 {
    ORDER.with(|o| {
        o.set(o.get() + 1);
        o.get()
    })
}

fn painting<R>(window: &gpui::Window, f: impl FnOnce(&mut Painted) -> R) -> R {
    let id = window.window_handle().window_id();
    PAINTED.with(|p| {
        let mut painted = p.borrow_mut();
        let painted = painted.entry(id).or_default();
        let draw = draw_of(id);
        if painted.draw != draw {
            *painted = Painted { draw, ..Painted::default() };
        }
        f(painted)
    })
}

/// `node` is about to paint at `bounds`, before what is in it.
pub(crate) fn spot(node: NodeId, window: &gpui::Window, bounds: Bounds<Pixels>) -> Spot {
    let clipped = bounds.intersect(&window.content_mask().bounds);
    let window_id = window.window_handle().window_id();
    painting(window, |painted| Spot { node, window: window_id, draw: painted.draw, order: next_order(), clipped })
}

impl Spot {
    /// Its place among what is painted at `at`: none where it is clipped away, under a surface that
    /// covers it, or not in its window's last paint.
    pub(crate) fn reached(&self, at: gpui::Point<Pixels>) -> Option<u64> {
        (self.shows(at) && !self.covered(at)).then_some(self.order)
    }

    /// Whether its window's last paint had it at `at`, not clipped away there.
    pub(crate) fn shows(&self, at: gpui::Point<Pixels>) -> bool {
        self.clipped.contains(&at)
            && PAINTED.with(|p| p.borrow().get(&self.window).is_some_and(|p| p.draw == self.draw))
    }

    /// Whether a surface painted after it, and not a pane in it, is at `at`.
    pub(crate) fn covered(&self, at: gpui::Point<Pixels>) -> bool {
        PAINTED.with(|p| {
            let painted = p.borrow();
            let hides = |c: &Cover| c.order > self.order && c.bounds.contains(&at) && !c.within.contains(&self.node);
            painted.get(&self.window).is_some_and(|p| p.covers.iter().any(hides))
        })
    }

    /// Whether a popover, a menu or a dialog of its window is at `at`.
    pub(crate) fn under_layer(&self, at: gpui::Point<Pixels>) -> bool {
        PAINTED.with(|p| {
            let painted = p.borrow();
            painted.get(&self.window).is_some_and(|p| p.covers.iter().any(|c| c.layer && c.bounds.contains(&at)))
        })
    }
}

/// `spot` was painted as a target of drops.
pub(crate) fn paint_target(window: &gpui::Window, spot: Spot, target: Rc<DropTarget>) {
    painting(window, |painted| painted.targets.push((spot, target)));
}

/// The targets that `window`'s last paint has at `at`, topmost first.
pub(crate) fn targets_at(window: gpui::WindowId, at: gpui::Point<Pixels>) -> Vec<(NodeId, Rc<DropTarget>)> {
    PAINTED.with(|p| {
        let painted = p.borrow();
        let targets = painted.get(&window).into_iter().flat_map(|p| p.targets.iter().rev());
        targets.filter(|(spot, _)| spot.reached(at).is_some()).map(|(spot, t)| (spot.node, t.clone())).collect()
    })
}

/// `node` as a target in `window`'s last paint.
pub(crate) fn target_shown(window: gpui::WindowId, node: NodeId) -> Option<Rc<DropTarget>> {
    PAINTED.with(|p| {
        let painted = p.borrow();
        painted.get(&window)?.targets.iter().find(|(spot, _)| spot.node == node).map(|(_, target)| target.clone())
    })
}

fn cover_at(window: &gpui::Window, bounds: Bounds<Pixels>, layer: bool, within: Vec<NodeId>) {
    let bounds = bounds.intersect(&window.content_mask().bounds);
    painting(window, |painted| painted.covers.push(Cover { order: next_order(), bounds, layer, within }));
}

/// The first child of an opaque surface that is no [`Occluding`]: what is under the surface takes no
/// drop there. For a popover, whose drops are not the window's either.
pub(crate) fn cover() -> impl IntoElement {
    cover_canvas(true, Vec::new())
}

/// [`cover`] for a pane floating over the others, `within` being the pane and all it lies in.
pub(crate) fn pane_cover(within: Vec<NodeId>) -> impl IntoElement {
    cover_canvas(false, within)
}

fn cover_canvas(layer: bool, within: Vec<NodeId>) -> impl IntoElement {
    gpui::canvas(|_, _, _| (), move |bounds, (), window, _| cover_at(window, bounds, layer, within))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

/// Set as a window's list starts afresh.
struct FrameStart;

impl gpui::Global for FrameStart {}

/// Has the view being rendered built again whenever its window's list starts afresh. For a view
/// of its own that holds an [`Occluding`]: gpui-fast draws a view nothing changed for from the
/// last frame, which records no occluder.
pub(crate) fn follow_frames(cx: &App) {
    cx.try_global::<FrameStart>();
}

/// A window's frame starts: its overlays record themselves afresh, and once it is drawn the
/// surfaces it no longer drew hide.
pub(crate) fn begin_frame(window: &gpui::Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    DRAWS.with(|d| *d.borrow_mut().entry(id).or_default() += 1);
    FRAME.with(|f| f.borrow_mut().remove(&id));
    cx.set_global(FrameStart);
    SHOWN.with(|s| s.borrow_mut().remove(&id));
    SLIDING.with(|s| s.borrow_mut().remove(&id));
    cx.defer(move |_| end_frame(id));
}

fn end_frame(id: gpui::WindowId) {
    let shown = SHOWN.with(|s| s.borrow_mut().remove(&id)).unwrap_or_default();
    let mut before = LIVE.with(|l| l.borrow_mut().remove(&id)).unwrap_or_default();
    before.retain(|key, _| !shown.contains_key(key));
    if !shown.is_empty() {
        LIVE.with(|l| l.borrow_mut().insert(id, shown));
    }
    for (_, hide) in before {
        hide();
    }
}

/// A native surface `key` was drawn in `window` this frame; `hide` runs after the first frame
/// that does not draw it.
pub fn shown(window: &gpui::Window, key: u64, hide: impl FnOnce() + 'static) {
    let id = window.window_handle().window_id();
    SHOWN.with(|s| s.borrow_mut().entry(id).or_default().insert(key, Box::new(hide)));
}

/// What the overlay layer covers in `window` this frame, above what is painting: a surface
/// inside an overlay (a page in a popover) is covered only by the overlays over that one.
pub fn occluders(window: &gpui::Window) -> Vec<Occluder> {
    let above = PAINTING.with(|p| p.get()).map_or(0, |i| i + 1);
    FRAME.with(|f| {
        f.borrow()
            .get(&window.window_handle().window_id())
            .map(|o| o[above.min(o.len())..].to_vec())
            .unwrap_or_default()
    })
}

fn record(window: &gpui::Window, occluder: Occluder) -> usize {
    FRAME.with(|f| {
        let mut f = f.borrow_mut();
        let list = f.entry(window.window_handle().window_id()).or_default();
        list.push(occluder);
        list.len() - 1
    })
}

/// Records the line drawn along the top and left of `bounds`, from its prepaint.
pub(crate) fn hairline(window: &gpui::Window, bounds: Bounds<Pixels>, radius: Pixels) {
    let hairline = Some(radius);
    record(window, Occluder { bounds, draws: false, blocks_input: false, takes_keys: false, shadow: false, hairline });
}

/// Records its child's bounds as an occluder of its window.
pub struct Occluding {
    inner: AnyElement,
    draws: bool,
    blocks_input: bool,
    takes_keys: bool,
    shadow: bool,
    /// What it lies in and does not cover, when it covers without both drawing and taking the pointer.
    covers: Option<Vec<NodeId>>,
}

impl Occluding {
    /// Content that draws over what is under it and takes the pointer there.
    pub fn surface(inner: impl IntoElement) -> Self {
        Self {
            inner: inner.into_any_element(),
            draws: true,
            blocks_input: true,
            takes_keys: true,
            shadow: true,
            covers: None,
        }
    }

    /// Window chrome over the content (Windows' caption buttons): it draws and takes the
    /// pointer, casts no shadow, and the keyboard stays with the page under it.
    pub fn chrome(inner: impl IntoElement) -> Self {
        Self {
            inner: inner.into_any_element(),
            draws: true,
            blocks_input: true,
            takes_keys: false,
            shadow: false,
            covers: None,
        }
    }

    /// A transparent backdrop that takes the pointer and draws nothing.
    pub(crate) fn backdrop(inner: impl IntoElement) -> Self {
        Self {
            inner: inner.into_any_element(),
            draws: false,
            blocks_input: true,
            takes_keys: true,
            shadow: false,
            covers: None,
        }
    }

    /// Nothing under it takes a drop but what it lies `within`: a backdrop that a press outside does not
    /// dismiss, or a toast.
    pub(crate) fn covers(mut self, within: Vec<NodeId>) -> Self {
        self.covers = Some(within);
        self
    }

    /// A strip that takes the pointer and draws nothing, with the keyboard left where it is (a
    /// pane's or a split's resize grab, which lies over the content beside it).
    pub(crate) fn grab(inner: impl IntoElement) -> Self {
        Self {
            inner: inner.into_any_element(),
            draws: false,
            blocks_input: true,
            takes_keys: false,
            shadow: false,
            covers: None,
        }
    }

    /// Content that draws and takes no input (a tooltip, a toast's shadow).
    pub(crate) fn passive(inner: impl IntoElement) -> Self {
        Self {
            inner: inner.into_any_element(),
            draws: true,
            blocks_input: false,
            takes_keys: false,
            shadow: true,
            covers: None,
        }
    }
}

impl IntoElement for Occluding {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Occluding {
    type RequestLayoutState = ();
    /// The occluder's index in the frame's list, which is the order overlays paint in.
    type PrepaintState = usize;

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
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> usize {
        let occluder = Occluder {
            bounds,
            draws: self.draws,
            blocks_input: self.blocks_input,
            takes_keys: self.takes_keys,
            shadow: self.shadow,
            hairline: None,
        };
        let index = record(window, occluder);
        self.inner.prepaint(window, cx);
        index
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        index: &mut usize,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let within = self.covers.take().or_else(|| (self.draws && self.blocks_input).then(Vec::new));
        if let Some(within) = within {
            cover_at(window, bounds, self.takes_keys, within);
        }
        let outer = PAINTING.with(|p| p.replace(Some(*index)));
        self.inner.paint(window, cx);
        PAINTING.with(|p| p.set(outer));
    }
}
