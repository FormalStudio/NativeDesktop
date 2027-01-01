//! Gestures on GPUI backends (ARCHITECTURE.md 6.1). GPUI hands over raw pointer, scroll, pinch and
//! pressure events; `nd-gesture` recognizes them over nd's own hit path (the node bounds the last
//! paint recorded), arbitrates nested recognizers, and runs scroll momentum and rubber banding on
//! the frame clock, since GPUI never reads `momentumPhase` and Wayland sends no inertia
//! (zed#14473). Scroll views are drawn with their content shifted by the router's offset; GPUI's
//! own div scrolling is reserved for widgets like shelves that manage their own offset.

use nd_core::time::Instant;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use nd_core::{NodeId, Point, Rect, Size, WindowId};
use nd_gesture::{
    ForceClickEvent, GestureEvent, GesturePhase, GestureRouter, GestureSet, HitEntry, KeyModifiers, MomentumInference,
    Output, PinchEvent, PointerButton, PointerInput, PointerPhase, ScrollInput, ScrollPhase, WHEEL_LINE,
};
use nd_gpui::gpui::{
    self, AnyElement, App, Bounds, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels,
    PressureStage, ScrollDelta, TouchPhase, point, px,
};
use nd_ui::backend::NodeKind;
use nd_ui::events::emit_gesture;
use nd_ui::{DivProps, Modality, OverlayProps};

use crate::backend::{Node, is_button};

#[cfg(target_os = "linux")]
struct BoundScroll {
    set: GestureSet,
    apply: Box<dyn Fn(f32)>,
}

#[derive(Default)]
struct WindowGestures {
    router: GestureRouter,
    dragged: bool,
    #[cfg(target_os = "linux")]
    adwaita: bool,
    #[cfg(target_os = "linux")]
    horizontal: nd_gesture::VelocityTracker,
    #[cfg(target_os = "linux")]
    lift: Option<(NodeId, f32)>,
    momentum: MomentumInference,
    /// Last force-click stage, so a deep press fires once.
    force: bool,
}

/// How close to the end of a scroll view a drag scrolls it: GtkListBase's `SCROLL_EDGE_SIZE`. A
/// third of the way in from there is what it scrolls by in a sixtieth of a second.
const DRAG_EDGE: f32 = 30.;

/// Every window's gesture state, kept apart from the backend's seam state so input handlers and
/// paints never contend with a seam op.
#[derive(Clone)]
pub(crate) struct Gestures {
    windows: Rc<RefCell<HashMap<WindowId, WindowGestures>>>,
    /// Each scroll view's content extent as of the last paint: the union of its children's
    /// unshifted bounds.
    content: Rc<RefCell<HashMap<NodeId, Rect>>>,
    #[cfg(target_os = "linux")]
    bound: Rc<RefCell<HashMap<NodeId, BoundScroll>>>,
    origin: Instant,
    /// The OS's animations-off setting: a wheel notch then jumps instead of easing.
    reduce_motion: Rc<std::cell::Cell<bool>>,
    /// The OS's own say on easing a wheel notch, over the platform default.
    smooth_wheel: Rc<std::cell::Cell<Option<bool>>>,
}

impl Default for Gestures {
    fn default() -> Self {
        Self {
            windows: Rc::default(),
            content: Rc::default(),
            #[cfg(target_os = "linux")]
            bound: Rc::default(),
            origin: Instant::now(),
            reduce_motion: Rc::default(),
            smooth_wheel: Rc::default(),
        }
    }
}

/// `ND_DEBUG_GESTURES=1` prints where each press and scroll is routed (the nodes under the
/// pointer that take gestures, innermost first), to read a routing bug off a user's machine.
fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ND_DEBUG_GESTURES").is_some_and(|v| v == "1"))
}

fn gestures_of(node: &Node) -> Option<&GestureSet> {
    if let NodeKind::Widget(w) = node.kind
        && w.type_id == std::any::TypeId::of::<nd_virtual::ListWidget>()
    {
        return node.props.downcast_ref::<nd_virtual::ListProps>().map(|l| &l.gestures);
    }
    if node.props.downcast_ref::<nd_components::ImageViewProps>().is_some() {
        return Some(&crate::media::image_view::GESTURES);
    }
    #[cfg(target_os = "linux")]
    if let Some(shelf) = node.props.downcast_ref::<nd_components::ShelfProps>() {
        static SHELVES: std::sync::LazyLock<[[GestureSet; 2]; 2]> = std::sync::LazyLock::new(|| {
            [false, true].map(|back| {
                [false, true].map(|forward| GestureSet {
                    external_scroll: Some(nd_gesture::HorizontalRoom { back, forward }),
                    ..GestureSet::default()
                })
            })
        });
        return Some(&SHELVES[shelf.handle.can_page_back() as usize][shelf.handle.can_page_forward() as usize]);
    }
    if node.kind != NodeKind::View {
        return None;
    }
    node.props.downcast_ref::<DivProps>().map(|d| &d.gestures).filter(|g| !g.is_empty())
}

/// Whether nd moves what `node` scrolls: a scroll view or a list, not a widget with an offset of
/// its own.
pub(crate) fn scrolls_itself(node: &Node) -> bool {
    match node.kind {
        NodeKind::Widget(w) => w.type_id == std::any::TypeId::of::<nd_virtual::ListWidget>(),
        _ => gestures_of(node).is_some_and(|g| g.scroll.any()),
    }
}

/// A hidden view shows nothing, and an inert one (on its way out) still shows; nothing in either
/// is hit.
pub(crate) fn hidden(node: &Node) -> bool {
    node.shows.nothing() || node.props.downcast_ref::<DivProps>().is_some_and(|d| d.inert)
}

pub(crate) fn in_hidden(nodes: &HashMap<NodeId, Node>, mut at: NodeId) -> bool {
    while let Some(node) = nodes.get(&at) {
        if hidden(node) {
            return true;
        }
        let Some(parent) = node.parent else { return false };
        at = parent;
    }
    false
}

/// The root of the window `at` is in: `nodes` holds every window's tree.
fn window_root(nodes: &HashMap<NodeId, Node>, mut at: NodeId) -> NodeId {
    while let Some(parent) = nodes.get(&at).and_then(|n| n.parent) {
        at = parent;
    }
    at
}

fn contains(r: &Rect, p: Point) -> bool {
    p.x >= r.origin.x && p.y >= r.origin.y && p.x < r.origin.x + r.size.width && p.y < r.origin.y + r.size.height
}

/// A view drawn moved or scaled (`b` its layout bounds): the box it is drawn in, and `at` in the
/// space its children's bounds were recorded in, which the scale leaves unscaled. `None` untransformed.
fn scaled(node: &Node, b: &Rect, at: Point) -> Option<(Rect, Point)> {
    let props =
        node.props.downcast_ref::<DivProps>().filter(|d| d.transform.scale != 1. || d.transform.offset != (0., 0.))?;
    // GPUI's floor for a scale, below which nothing is drawn.
    let s = props.transform.scale.max(1e-4);
    let (x, y) = props.transform.offset;
    let (cx, cy) = (b.origin.x + b.size.width / 2. + x, b.origin.y + b.size.height / 2. + y);
    let (w, h) = (b.size.width * s, b.size.height * s);
    let drawn = Rect::new(cx - w / 2., cy - h / 2., w, h);
    Some((drawn, Point { x: cx + (at.x - cx) / s, y: cy + (at.y - cy) / s }))
}

/// Where a hit test starts. Overlays draw above all content (`crate::overlay`): a point inside
/// the topmost one starts there, and a point on an input-taking overlay's backdrop hits nothing,
/// so no gesture under an overlay ever fires. Scrolls pass a light-dismiss backdrop, as GPUI's
/// own scroll handlers do.
fn hit_start(nodes: &HashMap<NodeId, Node>, drawn: Drawn<'_>, root: NodeId, at: Point, scroll: bool) -> Option<NodeId> {
    let window = window_root(nodes, root);
    let mut overlays: Vec<(NodeId, Modality)> = nodes
        .iter()
        .filter_map(|(id, n)| n.props.downcast_ref::<OverlayProps>().map(|p| (*id, p.modality)))
        .filter(|(id, m)| *m != Modality::Passive && window_root(nodes, *id) == window && !in_hidden(nodes, *id))
        .collect();
    // Node ids grow with creation, and a nested overlay is created after the one holding it.
    overlays.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
    if let Some((inside, _)) = overlays.iter().find(|(o, _)| drawn(*o).is_some_and(|b| contains(&b, at))) {
        return Some(*inside);
    }
    let blocks = |m: &Modality| !scroll || *m == Modality::Modal;
    if overlays.iter().any(|(_, m)| blocks(m)) { None } else { Some(root) }
}

/// Nodes under `at`, innermost first: from the hit start, into the topmost child (the last
/// painted) whose bounds contain the point. `bound` names the nodes that take a gesture without
/// a [`GestureSet`] of their own.
fn hit_path(
    nodes: &HashMap<NodeId, Node>,
    drawn: Drawn<'_>,
    root: NodeId,
    at: Point,
    scroll: bool,
    bound: &dyn Fn(NodeId) -> bool,
) -> Vec<NodeId> {
    let Some(root) = hit_start(nodes, drawn, root, at, scroll) else { return Vec::new() };
    let takes = |n: &NodeId| bound(*n) || nodes.get(n).and_then(gestures_of).is_some();
    let mut path = descend(nodes, drawn, root, at, &takes);
    path.reverse();
    // A button shields its row from selection. An axis drag can still win the press.
    if !scroll && let Some(button) = path.iter().position(|n| nodes.get(n).is_some_and(|n| is_button(n.kind))) {
        let drag = path[button + 1..].iter().copied().find(|n| {
            nodes
                .get(n)
                .and_then(gestures_of)
                .is_some_and(|g| g.drag.flatten().is_some() && *g == GestureSet { drag: g.drag, ..Default::default() })
        });
        path.truncate(button + 1);
        path.extend(drag);
    }
    path
}

/// The path from `node` to the innermost node under `at`, outermost first. Of overlapping
/// children the topmost (last painted) wins, unless nothing in it takes a gesture and an earlier
/// one does: a layer drawn over the content that is empty where the pointer is (the scaffold's
/// overlay pane, a full-size toast host) lets the gesture through to what is under it, as GPUI
/// lets a click through an element with no hitbox.
///
/// A shelf can bleed through several columns. Only a clipping ancestor cuts off its children.
/// A zero-size toolbar paints its children in the header bars of the panes it spans.
fn descend(
    nodes: &HashMap<NodeId, Node>,
    drawn: Drawn<'_>,
    node: NodeId,
    at: Point,
    takes: &dyn Fn(&NodeId) -> bool,
) -> Vec<NodeId> {
    let mut first = None;
    if let Some(n) = nodes.get(&node) {
        for c in n.children.iter().rev() {
            let Some(child) = nodes.get(c).filter(|child| !hidden(child)) else { continue };
            let Some(b) = drawn(*c) else { continue };
            let (b, inside) = scaled(child, &b, at).unwrap_or((b, at));
            let hit = contains(&b, at);
            if !hit && b.size.width > 0. && b.size.height > 0. {
                let Some(div) = child.props.downcast_ref::<DivProps>() else { continue };
                let overflow = &div.style.overflow;
                if ((at.x < b.origin.x || at.x >= b.origin.x + b.size.width)
                    && overflow.x.unwrap_or_default() != gpui::Overflow::Visible)
                    || ((at.y < b.origin.y || at.y >= b.origin.y + b.size.height)
                        && overflow.y.unwrap_or_default() != gpui::Overflow::Visible)
                {
                    continue;
                }
            }
            if !hit && child.children.is_empty() {
                continue;
            }
            let path = descend(nodes, drawn, *c, inside, takes);
            if !hit && path.len() == 1 {
                continue;
            }
            if path.iter().any(takes) {
                return std::iter::once(node).chain(path).collect();
            }
            first.get_or_insert(path);
        }
    }
    std::iter::once(node).chain(first.unwrap_or_default()).collect()
}

/// A node's bounds if its window's last draw had it ([`crate::render::Layouts::drawn`]). A row scrolled
/// out of a list stays in the tree, and its old bounds lie over the rows that show there now.
pub(crate) type Drawn<'a> = &'a dyn Fn(NodeId) -> Option<Rect>;

/// A window's retained tree as the hit test reads it: nodes, bounds, root.
pub(crate) type Tree<'a> = (&'a HashMap<NodeId, Node>, Drawn<'a>, NodeId);

impl WindowGestures {
    fn scroll(&mut self, event: &gpui::ScrollEvent, at: Point, time: f64, hit: &[HitEntry<'_>]) -> Vec<Output> {
        let (delta, finger) = match event.delta {
            ScrollDelta::Pixels(d) => {
                let phase = match event.touch_phase {
                    TouchPhase::Started => ScrollPhase::Began,
                    TouchPhase::Moved => ScrollPhase::Changed,
                    TouchPhase::Ended => ScrollPhase::Ended,
                    TouchPhase::Cancelled => ScrollPhase::Cancelled,
                };
                (Point { x: -d.x.as_f32(), y: -d.y.as_f32() }, Some(phase))
            }
            ScrollDelta::Lines(d) => (Point { x: -d.x * WHEEL_LINE, y: -d.y * WHEEL_LINE }, None),
        };
        let (phase, momentum) = if cfg!(target_os = "linux") {
            (finger.unwrap_or(ScrollPhase::Wheel), nd_gesture::MomentumPhase::None)
        } else {
            self.momentum.classify(finger)
        };
        let modifiers = key_modifiers(&event.modifiers);
        let reports_lift = match event.source {
            gpui::ScrollSource::TrackpadWithLift => Some(true),
            gpui::ScrollSource::TrackpadWithoutLift => Some(false),
            _ => None,
        };
        let input = ScrollInput { position: at, delta, phase, momentum, time, modifiers, reports_lift };
        #[cfg(target_os = "linux")]
        if self.adwaita {
            // GDK surface units use MAGIC_SCROLL_FACTOR. Direct touch drags already measure pixels.
            let scale = if event.source == gpui::ScrollSource::Touch { 1. } else { 2.5 };
            for entry in hit {
                if let Some(s) = self.router.scroller_mut(entry.node) {
                    s.set_overshoot_scale(scale);
                }
            }
        }
        if debug() {
            let path: Vec<(NodeId, Rect)> = hit.iter().map(|h| (h.node, h.bounds)).collect();
            eprintln!("nd: scroll at {at:?} {:?} {:?} to {path:?}", input.phase, input.delta);
        }
        self.router.scroll(&input, hit)
    }
}

// Popovers occlude the host's scroll listener and have no node in its hit path.
#[cfg(target_os = "linux")]
#[derive(gpui::IntoElement)]
pub(crate) struct PopupList {
    pub dark: bool,
    pub reduce: bool,
    pub content: Box<dyn FnOnce(&gpui::ScrollHandle) -> AnyElement>,
    pub handle: Option<gpui::ScrollHandle>,
}

#[cfg(target_os = "linux")]
impl gpui::RenderOnce for PopupList {
    fn render(self, window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        use gpui::{ParentElement, Styled};
        let state = window.use_keyed_state("nd-popup-scroll", cx, |_, _| {
            let router = WindowGestures { adwaita: true, ..Default::default() };
            (Rc::new(RefCell::new(router)), gpui::ScrollHandle::new(), Instant::now())
        });
        let (router, default, origin) = state.read(cx).clone();
        let handle = self.handle.unwrap_or(default);
        let set = GestureSet { scroll: nd_gesture::Axes { horizontal: false, vertical: true }, ..Default::default() };
        let node = NodeId(0);
        let now = move || origin.elapsed().as_secs_f64();
        let apply = move |w: &WindowGestures, h: &gpui::ScrollHandle| {
            h.set_offset(point(px(0.), px(-w.router.scroll_offset(node).y)));
        };
        {
            let mut w = router.borrow_mut();
            w.router.set_reduce_motion(self.reduce);
            if !w.router.step(now()).is_empty() {
                apply(&w, &handle);
            }
            if w.router.needs_frame() {
                window.request_animation_frame();
            }
        }
        let list = (self.content)(&handle);
        gpui::div().relative().child(list).child(
            gpui::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let bounds = handle.bounds();
                    let mut w = router.borrow_mut();
                    let max = handle.max_offset().y.as_f32();
                    w.router.set_scroll_extent(node, &set, Size::default(), Size { width: 0., height: max });
                    let y = -handle.offset().y.as_f32();
                    if let Some(s) = w.router.scroller_mut(node)
                        && (s.offset().y - y).abs() > 0.5
                    {
                        s.scroll_to(Point { x: 0., y });
                    }
                    let pull = w.router.scroller(node).expect("popup scroller").overshoot();
                    drop(w);
                    crate::overshoot::paint(window, bounds, Default::default(), self.dark, pull);
                    window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                        if phase != gpui::DispatchPhase::Bubble {
                            return;
                        }
                        let mut w = router.borrow_mut();
                        let tracking = w.router.scroller(node).is_some_and(|s| s.is_tracking());
                        if !bounds.contains(&event.position) && (!tracking || event.touch_phase == TouchPhase::Started)
                        {
                            return;
                        }
                        let view = Rect::new(0., 0., bounds.size.width.as_f32(), bounds.size.height.as_f32());
                        let hit = [HitEntry { node, gestures: &set, bounds: view }];
                        w.scroll(event, Point::default(), now(), &hit);
                        apply(&w, &handle);
                        window.refresh();
                        cx.stop_propagation();
                    });
                },
            )
            .absolute()
            .size_0(),
        )
    }
}

impl Gestures {
    #[cfg(target_os = "linux")]
    pub fn set_adwaita(&self, window: WindowId, enabled: bool) {
        let mut windows = self.windows.borrow_mut();
        if !enabled && !windows.contains_key(&window) {
            return;
        }
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        if w.adwaita && !enabled {
            w.router.clear_overshoot();
            self.bound.borrow_mut().retain(|id, _| {
                if w.router.scroller(*id).is_none() {
                    return true;
                }
                w.router.forget(*id);
                false
            });
        }
        w.adwaita = enabled;
    }

    #[cfg(target_os = "linux")]
    pub fn overshoot(&self, window: WindowId, node: NodeId) -> Point {
        self.windows
            .borrow()
            .get(&window)
            .and_then(|w| w.router.scroller(node))
            .map_or(Point::default(), |s| s.overshoot())
    }

    /// Give a widget that owns its offset the same input arbitration as a scroll view.
    #[cfg(target_os = "linux")]
    pub fn bind_scroll(
        &self,
        window: WindowId,
        node: NodeId,
        horizontal: bool,
        offset: f32,
        max: f32,
        apply: impl Fn(f32) + 'static,
    ) {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        let set = GestureSet {
            scroll: nd_gesture::Axes { horizontal, vertical: !horizontal },
            external_scroll: horizontal
                .then_some(nd_gesture::HorizontalRoom { back: offset > 0., forward: offset < max }),
            ..Default::default()
        };
        let range = Size { width: if horizontal { max } else { 0. }, height: if horizontal { 0. } else { max } };
        w.router.set_scroll_extent(node, &set, Size::default(), range);
        if let Some(s) = w.router.scroller_mut(node) {
            let at = if horizontal { Point { x: offset, y: 0. } } else { Point { x: 0., y: offset } };
            if (s.offset().x - at.x).abs() > 0.5 || (s.offset().y - at.y).abs() > 0.5 {
                s.scroll_to(at);
            }
        }
        self.bound.borrow_mut().insert(node, BoundScroll { set, apply: Box::new(apply) });
    }

    pub(crate) fn set_reduce_motion(&self, reduce: bool) {
        if self.reduce_motion.replace(reduce) != reduce && cfg!(target_os = "linux") {
            for w in self.windows.borrow_mut().values_mut() {
                w.router.set_reduce_motion(reduce);
            }
        }
    }

    pub(crate) fn set_smooth_wheel(&self, smooth: Option<bool>) {
        self.smooth_wheel.set(smooth);
    }

    fn window_state(&self) -> WindowGestures {
        let mut config = nd_gesture::GestureConfig::default();
        if self.reduce_motion.get() || self.smooth_wheel.get() == Some(false) {
            config.wheel_glide = 0.;
        }
        let mut router = GestureRouter::new(config);
        router.set_reduce_motion(self.reduce_motion.get());
        WindowGestures { router, ..WindowGestures::default() }
    }

    pub fn needs_frame(&self, window: WindowId) -> bool {
        self.windows.borrow().get(&window).is_some_and(|w| w.router.needs_frame() || w.router.tracking_navigation())
    }

    pub fn navigation_offset(&self, window: WindowId, node: NodeId) -> f32 {
        self.windows.borrow().get(&window).map_or(0., |w| w.router.navigation_offset(node, self.now()))
    }

    pub fn now(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    fn with_hit<R>(
        &self,
        (nodes, drawn, root): Tree<'_>,
        at: Point,
        primary_press: bool,
        f: impl FnOnce(&[HitEntry<'_>]) -> R,
    ) -> R {
        let mut path = hit_path(nodes, drawn, root, at, false, &|_| false);
        if primary_press
            && let Some(control) = path.iter().position(|id| {
                nodes.get(id).is_some_and(|n| {
                    let p = &n.props;
                    p.downcast_ref::<nd_components::SliderProps>().is_some()
                        || p.downcast_ref::<nd_components::SeekBarProps>().is_some()
                        || p.downcast_ref::<nd_components::TextFieldProps>().is_some()
                        || p.downcast_ref::<nd_components::TextAreaProps>().is_some()
                        || p.downcast_ref::<nd_components::ComboBoxProps>().is_some()
                })
            })
        {
            path.truncate(control + 1);
        }
        let hit: Vec<HitEntry<'_>> = path
            .iter()
            .filter_map(|n| {
                let gestures = gestures_of(nodes.get(n)?)?;
                Some(HitEntry { node: *n, gestures, bounds: drawn(*n).unwrap_or_default() })
            })
            .collect();
        f(&hit)
    }

    pub fn pointer(
        &self,
        window: WindowId,
        phase: PointerPhase,
        at: Point,
        modifiers: KeyModifiers,
        tree: Tree<'_>,
    ) -> Vec<Output> {
        let input = PointerInput::new(phase, at, self.now()).with_modifiers(modifiers);
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        if phase == PointerPhase::Down {
            w.dragged = false;
            self.with_hit(tree, at, true, |hit| {
                if debug() {
                    let path: Vec<(NodeId, Rect)> = hit.iter().map(|h| (h.node, h.bounds)).collect();
                    eprintln!("nd: press at {at:?} to {path:?}");
                }
                w.router.pointer(&input, hit)
            })
        } else if w.router.pointer_active() {
            let outputs = w.router.pointer(&input, &[]);
            w.dragged |= outputs.iter().any(|out| matches!(out, Output::Event(_, GestureEvent::Drag(_))));
            outputs
        } else {
            Vec::new()
        }
    }

    pub fn take_dragged(&self, window: WindowId) -> bool {
        self.windows.borrow_mut().get_mut(&window).is_some_and(|w| std::mem::take(&mut w.dragged))
    }

    /// The nodes listening for the window's current press.
    pub fn pressed_nodes(&self, window: WindowId) -> Vec<NodeId> {
        self.windows.borrow().get(&window).map(|w| w.router.pressed_nodes()).unwrap_or_default()
    }

    /// The node whose drag won the window's current press.
    pub fn pointer_drag(&self, window: WindowId) -> Option<NodeId> {
        self.windows.borrow().get(&window)?.router.pointer_drag()
    }

    /// A middle or navigation button, pressed or released.
    pub fn button(
        &self,
        window: WindowId,
        button: PointerButton,
        phase: PointerPhase,
        at: Point,
        modifiers: KeyModifiers,
        tree: Tree<'_>,
    ) -> Vec<Output> {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        self.with_hit(tree, at, false, |hit| w.router.button(button, phase, at, modifiers, hit).into_iter().collect())
    }

    fn with_scroll_hit(
        &self,
        window: WindowId,
        tree: Tree<'_>,
        at: Point,
        f: impl FnOnce(&mut WindowGestures, &[HitEntry<'_>]) -> Vec<Output>,
    ) -> Vec<Output> {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        #[cfg(target_os = "linux")]
        let bound = self.bound.borrow();
        #[cfg(target_os = "linux")]
        let is_bound = |n| w.adwaita && bound.contains_key(&n);
        #[cfg(not(target_os = "linux"))]
        let is_bound = |_| false;
        let path = hit_path(tree.0, tree.1, tree.2, at, true, &is_bound);
        let hit: Vec<_> = path
            .iter()
            .filter_map(|n| {
                let gestures = gestures_of(tree.0.get(n)?);
                #[cfg(target_os = "linux")]
                let gestures = if w.adwaita { bound.get(n).map(|b| &b.set).or(gestures) } else { gestures };
                Some(HitEntry { node: *n, gestures: gestures?, bounds: tree.1(*n).unwrap_or_default() })
            })
            .collect();
        f(w, &hit)
    }

    pub fn scroll(&self, window: WindowId, event: &gpui::ScrollEvent, tree: Tree<'_>) -> Vec<Output> {
        let at = Point { x: event.position.x.as_f32(), y: event.position.y.as_f32() };
        self.with_scroll_hit(window, tree, at, |w, hit| {
            let now = self.now();
            #[cfg(target_os = "linux")]
            if let ScrollDelta::Pixels(delta) = event.delta {
                if event.touch_phase == TouchPhase::Started || w.router.scroll_target().is_none() {
                    w.horizontal.reset();
                    w.lift = None;
                }
                if matches!(event.touch_phase, TouchPhase::Started | TouchPhase::Moved) && delta.x != px(0.) {
                    // Both routed and external shelves get content motion in GPUI coordinates.
                    w.horizontal.shift(delta.x.as_f32());
                    w.horizontal.add(now, 0.);
                }
            }
            #[cfg(target_os = "linux")]
            if event.touch_phase == TouchPhase::Ended
                && let Some(target) = w.router.scroll_target()
                && tree
                    .0
                    .get(&target)
                    .and_then(|n| n.props.downcast_ref::<nd_components::ShelfProps>())
                    .is_some_and(|p| p.snap)
            {
                // A snapping shelf supplies its own release motion. End tracking without a fling.
                w.lift = Some((target, w.horizontal.velocity(now)));
                let mut lift = event.clone();
                lift.touch_phase = TouchPhase::Cancelled;
                return w.scroll(&lift, at, now, hit);
            }
            w.scroll(event, at, now, hit)
        })
    }

    #[cfg(target_os = "linux")]
    pub fn take_scroll_velocity(&self, window: WindowId, node: NodeId) -> f32 {
        self.windows
            .borrow_mut()
            .get_mut(&window)
            .and_then(|w| w.lift.take_if(|(target, _)| *target == node))
            .map_or(0., |(_, velocity)| velocity)
    }

    #[cfg(target_os = "linux")]
    pub fn tracking_scroll(&self, window: WindowId, node: NodeId) -> bool {
        self.windows.borrow().get(&window).and_then(|w| w.router.scroll_target()) == Some(node)
    }

    pub fn trackpad(&self, window: WindowId, event: &gpui::TrackpadEvent, tree: Tree<'_>) -> Vec<Output> {
        use nd_gesture::{TrackpadGesture, TrackpadInput};

        let position = Point { x: event.position.x.as_f32(), y: event.position.y.as_f32() };
        let gesture = match event.gesture {
            gpui::TrackpadGesture::Pinch { scale, rotation } => TrackpadGesture::Pinch { scale, degrees: -rotation },
            gpui::TrackpadGesture::Swipe { delta } => {
                TrackpadGesture::Swipe { delta: Point { x: delta.x.as_f32(), y: delta.y.as_f32() } }
            }
            gpui::TrackpadGesture::Hold => TrackpadGesture::Hold,
        };
        let input = TrackpadInput {
            gesture,
            fingers: event.fingers,
            phase: gesture_phase(event.phase),
            position,
            time: self.now(),
            modifiers: key_modifiers(&event.modifiers),
        };
        if debug() {
            eprintln!("nd: trackpad {input:?}");
        }
        if matches!(gesture, TrackpadGesture::Pinch { .. }) {
            let mut windows = self.windows.borrow_mut();
            let w = windows.entry(window).or_insert_with(|| self.window_state());
            self.with_hit(tree, position, false, |hit| w.router.trackpad(&input, hit))
        } else {
            self.with_scroll_hit(window, tree, position, |w, hit| w.router.trackpad(&input, hit))
        }
    }

    pub fn os_gesture(&self, window: WindowId, event: GestureEvent, at: Point, tree: Tree<'_>) -> Option<Output> {
        let windows = self.windows.borrow();
        let router = windows.get(&window).map(|w| &w.router);
        let fallback = GestureRouter::default();
        let router = router.unwrap_or(&fallback);
        self.with_hit(tree, at, false, |hit| router.route(event, hit))
    }

    /// A pressure event: the step into the force stage is a force click.
    pub fn pressure(&self, window: WindowId, stage: PressureStage) -> bool {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        let force = stage == PressureStage::Force;
        let fired = force && !w.force;
        w.force = force;
        fired
    }

    /// Advances flings, springs and timers to now. Returns what changed and whether another
    /// frame is needed.
    pub fn step(&self, window: WindowId) -> (Vec<Output>, bool) {
        let mut windows = self.windows.borrow_mut();
        let Some(w) = windows.get_mut(&window) else { return (Vec::new(), false) };
        let out = w.router.step(self.now());
        (out, w.router.needs_frame())
    }

    /// Registers the scroll view's extent from the last paint.
    pub fn register_scroll(&self, window: WindowId, node: NodeId, set: &GestureSet, viewport: Option<Rect>) {
        let content = self.content(node);
        if let (Some(viewport), Some(content)) = (viewport, content) {
            let extent = Size {
                width: content.origin.x + content.size.width - viewport.origin.x,
                height: content.origin.y + content.size.height - viewport.origin.y,
            };
            self.set_extent(window, node, set, viewport.size, extent);
        }
    }

    /// The scroll view's content as last painted, unshifted.
    pub fn content(&self, node: NodeId) -> Option<Rect> {
        self.content.borrow().get(&node).copied()
    }

    pub fn set_extent(&self, window: WindowId, node: NodeId, set: &GestureSet, viewport: Size, content: Size) {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        w.router.set_scroll_extent(node, set, viewport, content);
    }

    /// A scroll view's offset and furthest offset, for a drawn scroll bar.
    pub fn scroll_metrics(&self, window: WindowId, node: NodeId) -> Option<(Point, Point)> {
        let windows = self.windows.borrow();
        let s = windows.get(&window)?.router.scroller(node)?;
        Some((s.offset(), s.max_offset()))
    }

    /// Scrolls the first of `nodes` on each axis that scrolls on it and has `at` within
    /// [`DRAG_EDGE`] of an end with room past it: the closer to the end, the faster. Returns the
    /// frames of those that have.
    pub fn scroll_at_edges(&self, window: WindowId, nodes: &[(NodeId, Rect)], at: Point, seconds: f64) -> Vec<Rect> {
        let mut windows = self.windows.borrow_mut();
        let Some(router) = windows.get_mut(&window).map(|w| &mut w.router) else { return Vec::new() };
        let push = |at: f32, start: f32, length: f32| {
            let (before, after) = (at - start, start + length - at);
            let depth = DRAG_EDGE - before.min(after);
            if depth <= 0. { 0. } else { depth.copysign(before - after) / 3. * 60. }
        };
        let mut scrolls = Vec::new();
        use nd_gesture::Axis;
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let Some((node, r)) = nodes.iter().find(|(n, _)| router.scroller(*n).is_some_and(|s| s.scrolls(axis)))
            else {
                continue;
            };
            let speed = match axis {
                Axis::Horizontal => push(at.x, r.origin.x, r.size.width),
                Axis::Vertical => push(at.y, r.origin.y, r.size.height),
            };
            let Some(s) = router.scroller_mut(*node).filter(|s| speed != 0. && s.has_room(axis, speed)) else {
                continue;
            };
            scrolls.push(*r);
            let (mut to, by) = (s.offset(), speed * seconds as f32);
            match axis {
                Axis::Horizontal => to.x += by,
                Axis::Vertical => to.y += by,
            }
            if by != 0. {
                s.scroll_to(to);
            }
        }
        scrolls
    }

    /// Moves a scroll view to `offset` (clamped), as a scroll bar drag or page does.
    pub fn scroll_to(&self, window: WindowId, node: NodeId, offset: Point) {
        let mut windows = self.windows.borrow_mut();
        if let Some(s) = windows.get_mut(&window).and_then(|w| w.router.scroller_mut(node)) {
            s.scroll_to(offset);
        }
    }

    /// Registers the extent of a widget that draws its own content, moves it to `to` when given,
    /// and returns the offset to draw at, the pull past an edge included.
    pub fn place(
        &self,
        window: WindowId,
        node: NodeId,
        set: &GestureSet,
        viewport: Size,
        content: Size,
        to: Option<Point>,
    ) -> Point {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        w.router.set_scroll_extent(node, set, viewport, content);
        let Some(s) = w.router.scroller_mut(node) else { return Point::default() };
        if let Some(to) = to {
            s.scroll_to(to);
        }
        s.offset()
    }

    /// A drag on `node` moved what it scrolls by `by`, in offset units: `began` takes hold of it
    /// and `done` lets go, with the speed it has.
    pub fn pan(&self, window: WindowId, node: NodeId, began: bool, by: Point, done: bool) {
        let now = self.now();
        let mut windows = self.windows.borrow_mut();
        let Some(w) = windows.get_mut(&window) else { return };
        #[cfg(target_os = "linux")]
        let adwaita = w.adwaita;
        let Some(s) = w.router.scroller_mut(node) else { return };
        if began {
            #[cfg(target_os = "linux")]
            if adwaita {
                s.set_overshoot_scale(1.);
            }
            s.begin(now);
        }
        s.track(by, None, now);
        if done {
            s.end(now);
        }
    }

    /// A virtualized list's offset in the router as input and flings left it, `None` before the
    /// list is registered.
    pub fn list_offset(&self, window: WindowId, node: NodeId) -> Option<f32> {
        let windows = self.windows.borrow();
        windows.get(&window)?.router.scroller(node).map(|s| s.offset().y)
    }

    /// Puts the list's scroller on the model: registers the scrollable `range` the model reports,
    /// then moves the scroller's coordinates so its in-range offset is the model's `position`,
    /// keeping a fling or bounce running. Returns the offset after, rubber band included.
    pub fn sync_list(
        &self,
        window: WindowId,
        node: NodeId,
        set: &GestureSet,
        viewport: Size,
        range: f32,
        position: f32,
    ) -> f32 {
        let mut windows = self.windows.borrow_mut();
        let w = windows.entry(window).or_insert_with(|| self.window_state());
        let content = Size { width: viewport.width, height: viewport.height + range.max(0.) };
        w.router.set_scroll_extent(node, set, viewport, content);
        let Some(s) = w.router.scroller_mut(node) else { return position };
        let offset = s.offset().y;
        let edge = offset.clamp(0., range.max(0.));
        if (edge - position).abs() > 0.25 {
            s.shift(Point { x: 0., y: position - edge });
        }
        s.offset().y
    }

    pub fn row_config(&self, window: WindowId, node: NodeId, set: &GestureSet, width: f32) {
        self.windows
            .borrow_mut()
            .entry(window)
            .or_insert_with(|| self.window_state())
            .router
            .set_row_config(node, set, width);
    }

    /// How far a swiped row's content is pulled, and whether a release runs its action.
    pub fn row_pull(&self, window: WindowId, node: NodeId) -> Option<(f32, bool)> {
        let windows = self.windows.borrow();
        let row = windows.get(&window)?.router.row(node)?;
        Some((row.offset(), row.armed().is_some()))
    }

    pub fn forget_window(&self, window: WindowId) {
        self.windows.borrow_mut().remove(&window);
    }

    /// Moves the physics of `nodes` to another window, which a view moved to.
    pub fn hand_over(&self, from: WindowId, to: WindowId, nodes: &[NodeId]) {
        let mut windows = self.windows.borrow_mut();
        let Some(mut source) = windows.remove(&from) else { return };
        let target = windows.entry(to).or_insert_with(|| self.window_state());
        for node in nodes {
            source.router.hand_over(*node, &mut target.router);
        }
        windows.insert(from, source);
    }

    pub fn forget(&self, node: NodeId) {
        #[cfg(target_os = "linux")]
        self.bound.borrow_mut().remove(&node);
        self.content.borrow_mut().remove(&node);
        for w in self.windows.borrow_mut().values_mut() {
            w.router.forget(node);
        }
    }

    /// Forgets the scroll view's content extent before its children prepaint again.
    pub fn clear_content(&self, node: NodeId) {
        self.content.borrow_mut().remove(&node);
    }

    /// Wraps a scroll view's child so it lays out in place and paints shifted by the offset the
    /// view has once layout is known.
    pub fn shifted(&self, window: WindowId, scroller: NodeId, child: AnyElement) -> AnyElement {
        Shifted { window, scroller, inner: child, gestures: self.clone() }.into_any_element()
    }
}

/// Applies the router's outputs: events go onto the queue for the app, scroll offsets need a
/// redraw (the caller's), haptics are a no-op off macOS.
pub(crate) fn deliver(backend: &crate::backend::GpuiBackend, outputs: Vec<Output>) -> (bool, bool) {
    let events = backend.state.borrow().events.clone();
    let (mut queued, mut scrolled) = (false, false);
    for output in outputs {
        match output {
            Output::Event(node, event) if backend.image_view_gesture(node, &event) => scrolled = true,
            Output::Event(node, event) => {
                emit_gesture(&events.emitter(node), event);
                queued = true;
            }
            #[cfg(not(target_os = "linux"))]
            Output::Scroll { .. } => scrolled = true,
            #[cfg(target_os = "linux")]
            Output::Scroll { node, offset } => {
                if let Some(binding) = backend.gestures.bound.borrow().get(&node) {
                    (binding.apply)(if binding.set.scroll.horizontal { offset.x } else { offset.y });
                }
                scrolled = true;
            }
            #[cfg(target_os = "linux")]
            Output::ExternalScroll { node, dx } => {
                backend.scroll_shelf(node, dx);
                scrolled = true;
            }
            Output::Haptic(_) => {}
        }
    }
    (queued, scrolled)
}

pub(crate) fn key_modifiers(m: &gpui::Modifiers) -> KeyModifiers {
    KeyModifiers { shift: m.shift, control: m.control, alt: m.alt, platform: m.platform }
}

/// The nd button of a GPUI press that is neither the primary nor the secondary button.
pub(crate) fn other_button(button: gpui::MouseButton) -> Option<PointerButton> {
    match button {
        gpui::MouseButton::Middle => Some(PointerButton::Middle),
        gpui::MouseButton::Navigate(gpui::NavigationDirection::Back) => Some(PointerButton::Back),
        gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward) => Some(PointerButton::Forward),
        _ => None,
    }
}

fn gesture_phase(phase: TouchPhase) -> GesturePhase {
    match phase {
        TouchPhase::Started => GesturePhase::Began,
        TouchPhase::Moved => GesturePhase::Changed,
        TouchPhase::Ended => GesturePhase::Ended,
        TouchPhase::Cancelled => GesturePhase::Cancelled,
    }
}

pub(crate) fn pinch_event(event: &gpui::PinchEvent) -> GestureEvent {
    let phase = gesture_phase(event.phase);
    GestureEvent::Pinch(PinchEvent {
        position: Point { x: event.position.x.as_f32(), y: event.position.y.as_f32() },
        scale: 1. + event.delta,
        phase,
    })
}

pub(crate) fn force_click(at: Point) -> GestureEvent {
    GestureEvent::ForceClick(ForceClickEvent { position: at })
}

/// A scroll view's child, laid out where Taffy put it and painted shifted by the scroll offset.
/// Its unshifted bounds feed the scroll view's content extent.
/// `child` painted (and hit) `by` away from where layout put it.
pub(crate) fn offset(child: AnyElement, by: gpui::Point<Pixels>) -> AnyElement {
    Offset { by, inner: child }.into_any_element()
}

struct Offset {
    by: gpui::Point<Pixels>,
    inner: AnyElement,
}

impl IntoElement for Offset {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Offset {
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
        window.with_element_offset(self.by, |window| self.inner.prepaint(window, cx));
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

/// `child` drawn `by` times its size about its centre, its layout untouched. GPUI's hitboxes
/// follow the drawing. The node bounds nd records stay the layout's, as an AppKit view's frame
/// ignores its layer's transform, and the hit path maps the pointer through the scale instead.
pub(crate) fn scale(child: AnyElement, by: f32) -> AnyElement {
    Scaled { by, inner: child }.into_any_element()
}

struct Scaled {
    by: f32,
    inner: AnyElement,
}

impl IntoElement for Scaled {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Scaled {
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
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        window.with_element_scale(self.by, bounds.center(), |window| self.inner.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        window.with_element_scale(self.by, bounds.center(), |window| self.inner.paint(window, cx));
    }
}

struct Shifted {
    window: WindowId,
    scroller: NodeId,
    inner: AnyElement,
    gestures: Gestures,
}

impl IntoElement for Shifted {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Shifted {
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
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let rect = Rect::new(
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        );
        {
            let mut content = self.gestures.content.borrow_mut();
            let union = content.entry(self.scroller).or_insert(rect);
            let right = (union.origin.x + union.size.width).max(rect.origin.x + rect.size.width);
            let bottom = (union.origin.y + union.size.height).max(rect.origin.y + rect.size.height);
            union.origin.x = union.origin.x.min(rect.origin.x);
            union.origin.y = union.origin.y.min(rect.origin.y);
            union.size.width = right - union.origin.x;
            union.size.height = bottom - union.origin.y;
        }
        let offset = self.gestures.scroll_metrics(self.window, self.scroller).map_or(Point::default(), |(at, _)| at);
        let shift = point(px(-offset.x), px(-offset.y));
        window.with_element_offset(shift, |window| self.inner.prepaint(window, cx));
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

#[cfg(test)]
mod tests {
    use super::*;
    use nd_gesture::GestureSet;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_discrete_wheel_lights_only_the_adwaita_edge() {
        let node = NodeId(1);
        let set = GestureSet { scroll: nd_gesture::Axes::BOTH, ..Default::default() };
        let bounds = Rect::new(0., 0., 640., 480.);
        let hit = [HitEntry { node, gestures: &set, bounds }];
        let wheel = gpui::ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Lines(point(0., -3.)),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        };
        for adwaita in [false, true] {
            let mut w = WindowGestures { adwaita, ..Default::default() };
            w.router.set_scroll_extent(node, &set, bounds.size, Size { width: 640., height: 1440. });
            let end = Point { x: 0., y: 960. };
            w.router.scroller_mut(node).unwrap().scroll_to(end);
            w.scroll(&wheel, Point::default(), 0., &hit);
            let glow = |w: &WindowGestures| w.router.scroller(node).unwrap().overshoot().y;
            assert_eq!(glow(&w), if adwaita { 61. } else { 0. });
            assert_eq!(w.router.scroll_offset(node), end);
            w.router.step(1.);
            assert_eq!(glow(&w), 0.);
            assert!(!w.router.needs_frame());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn loading_rows_above_a_pulled_list_releases_the_top_edge() {
        let gestures = Gestures::default();
        let (window, node) = (WindowId(1), NodeId(2));
        gestures.set_adwaita(window, true);
        let set = GestureSet { scroll: nd_gesture::Axes { horizontal: false, vertical: true }, ..Default::default() };
        let viewport = Size { width: 320., height: 240. };
        let sync = |range, position| gestures.sync_list(window, node, &set, viewport, range, position);
        let pull = |dy: f32, time| {
            let mut windows = gestures.windows.borrow_mut();
            let scroller = windows.get_mut(&window).unwrap().router.scroller_mut(node).unwrap();
            scroller.set_overshoot_scale(2.5);
            scroller.track(Point { x: 0., y: -dy }, None, time);
        };
        sync(1000., 0.);
        pull(40., 0.);
        assert_eq!(gestures.overshoot(window, node).y, -100.);
        assert_eq!(sync(1500., 500.), 500.);
        assert_eq!(gestures.overshoot(window, node).y, 0.);
        pull(5., 0.01);
        assert_eq!(gestures.list_offset(window, node), Some(495.));
    }

    fn view(parent: Option<NodeId>, children: Vec<NodeId>, tap: bool) -> Node {
        let props = DivProps {
            style: Default::default(),
            scope: None,
            drag_region: false,
            titlebar_insets: false,
            scrollbar_policy: Default::default(),
            gestures: GestureSet { tap, ..GestureSet::default() },
            role: None,
            transform: Default::default(),
            hover: None,
            tracks_hover: false,
            tracks_pointer: false,
            reports_size: false,
            inert: false,
            glides: false,
            access_key: None,
            group: None,
            group_hover: None,
            active: None,
            hero: None,
            hero_part: None,
            files_out: Vec::new(),
            files_move_out: false,
        };
        Node { kind: NodeKind::View, props: Rc::new(props), parent, children, shows: Default::default() }
    }

    #[test]
    fn only_visible_overflow_takes_a_press() {
        let (root, column, card) = (NodeId(1), NodeId(2), NodeId(3));
        let bounds = HashMap::from([
            (root, Rect::new(0., 0., 600., 100.)),
            (column, Rect::new(100., 0., 400., 100.)),
            (card, Rect::new(475., 0., 100., 100.)),
        ]);
        for clipped in [false, true] {
            let mut parent = view(Some(root), vec![card], true);
            let mut props = parent.props.downcast_ref::<DivProps>().unwrap().clone();
            props.style.overflow.y = Some(gpui::Overflow::Hidden);
            if clipped {
                props.style.overflow.x = Some(gpui::Overflow::Hidden);
            }
            parent.props = Rc::new(props);
            let nodes = HashMap::from([
                (root, view(None, vec![column], false)),
                (column, parent),
                (card, view(Some(column), vec![], true)),
            ]);
            let hit = |x| hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x, y: 40. }, false, &|_| false);
            assert_eq!(hit(530.), if clipped { vec![root] } else { vec![card, column, root] });
            assert_eq!(hit(580.), vec![root]);
        }
    }

    #[test]
    fn an_empty_layer_over_the_content_lets_the_gesture_through() {
        let (root, content, layer) = (NodeId(1), NodeId(2), NodeId(3));
        let nodes = HashMap::from([
            (root, view(None, vec![content, layer], false)),
            (content, view(Some(root), vec![], true)),
            (layer, view(Some(root), vec![], false)),
        ]);
        let full = Rect::new(0., 0., 100., 100.);
        let bounds = HashMap::from([(root, full), (content, full), (layer, full)]);
        let path = hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x: 50., y: 50. }, false, &|_| false);
        assert_eq!(path, vec![content, root], "the tap reaches the content under the empty layer");
    }

    #[test]
    fn a_tap_reaches_an_item_a_sizeless_bar_draws_elsewhere() {
        let (root, content, bar, title) = (NodeId(1), NodeId(2), NodeId(3), NodeId(4));
        let nodes = HashMap::from([
            (root, view(None, vec![content, bar], false)),
            (content, view(Some(root), vec![], false)),
            (bar, view(Some(root), vec![title], false)),
            (title, view(Some(bar), vec![], true)),
        ]);
        let bounds = HashMap::from([
            (root, Rect::new(0., 0., 100., 100.)),
            (content, Rect::new(0., 0., 100., 100.)),
            (bar, Rect::new(0., 0., 0., 0.)),
            (title, Rect::new(40., 0., 20., 10.)),
        ]);
        assert_eq!(
            hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x: 50., y: 5. }, false, &|_| false),
            vec![title, bar, root]
        );
        assert_eq!(
            hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x: 50., y: 50. }, false, &|_| false),
            vec![content, root]
        );
    }

    #[test]
    fn an_overlay_takes_input_only_in_its_own_window() {
        let (root, sidebar, other, dialog) = (NodeId(1), NodeId(2), NodeId(3), NodeId(4));
        let mut modal = view(Some(other), vec![], false);
        modal.props = Rc::new(OverlayProps {
            kind: nd_ui::OverlayKind::Panel,
            modality: Modality::Modal,
            placement: nd_ui::Placement::Below,
            style: Default::default(),
        });
        let nodes = HashMap::from([
            (root, view(None, vec![sidebar], false)),
            (sidebar, view(Some(root), vec![], true)),
            (other, view(None, vec![dialog], false)),
            (dialog, modal),
        ]);
        let full = Rect::new(0., 0., 100., 100.);
        let mut bounds = HashMap::from([(root, full), (sidebar, full), (other, full), (dialog, full)]);
        let at = Point { x: 50., y: 50. };
        let hit = |bounds: &HashMap<NodeId, Rect>, start, scroll| {
            hit_path(&nodes, &|n| bounds.get(&n).copied(), start, at, scroll, &|_| false)
        };
        for dialog_at in [full, Rect::new(200., 200., 50., 50.)] {
            bounds.insert(dialog, dialog_at);
            for scroll in [false, true] {
                assert_eq!(hit(&bounds, root, scroll), vec![sidebar, root]);
                assert_eq!(hit(&bounds, sidebar, scroll), vec![sidebar], "from a floating panel");
            }
        }
        assert_eq!(hit(&bounds, other, true), vec![], "its own window stays blocked");
    }

    #[test]
    fn a_press_reaches_a_view_drawn_moved_off_its_layout() {
        // A dropped tile: laid out in its old slot, drawn in its new one until the move settles.
        let (root, tile, label) = (NodeId(1), NodeId(2), NodeId(3));
        let mut moved = view(Some(root), vec![label], true);
        let mut props = moved.props.downcast_ref::<DivProps>().unwrap().clone();
        props.transform.offset = (-117., 0.);
        moved.props = Rc::new(props);
        let nodes = HashMap::from([
            (root, view(None, vec![tile], false)),
            (tile, moved),
            (label, view(Some(tile), vec![], false)),
        ]);
        let bounds = HashMap::from([
            (root, Rect::new(0., 0., 240., 100.)),
            (tile, Rect::new(123., 40., 52., 39.)),
            (label, Rect::new(6., 40., 52., 39.)),
        ]);
        assert_eq!(
            hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x: 32., y: 60. }, false, &|_| false),
            vec![label, tile, root]
        );
        assert_eq!(
            hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x: 149., y: 60. }, false, &|_| false),
            vec![root]
        );
    }

    #[test]
    fn what_the_last_draw_left_out_takes_nothing() {
        let (root, list, shown, gone) = (NodeId(1), NodeId(2), NodeId(3), NodeId(4));
        let nodes = HashMap::from([
            (root, view(None, vec![list], false)),
            (list, view(Some(root), vec![shown, gone], true)),
            (shown, view(Some(list), vec![], true)),
            (gone, view(Some(list), vec![], true)),
        ]);
        let full = Rect::new(0., 0., 100., 100.);
        let at = Point { x: 50., y: 50. };
        for scroll in [false, true] {
            let hit = |drawn: Drawn<'_>| hit_path(&nodes, drawn, root, at, scroll, &|_| false);
            assert_eq!(hit(&|_| Some(full)), vec![gone, list, root]);
            assert_eq!(hit(&|n| (n != gone).then_some(full)), vec![shown, list, root]);
        }
    }

    #[test]
    fn the_topmost_layer_wins_when_it_takes_the_gesture() {
        let (root, under, over) = (NodeId(1), NodeId(2), NodeId(3));
        let nodes = HashMap::from([
            (root, view(None, vec![under, over], false)),
            (under, view(Some(root), vec![], true)),
            (over, view(Some(root), vec![], true)),
        ]);
        let full = Rect::new(0., 0., 100., 100.);
        let bounds = HashMap::from([(root, full), (under, full), (over, full)]);
        assert_eq!(
            hit_path(&nodes, &|n| bounds.get(&n).copied(), root, Point { x: 50., y: 50. }, false, &|_| false),
            vec![over, root]
        );
    }
}
