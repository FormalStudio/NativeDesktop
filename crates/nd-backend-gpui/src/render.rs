//! Builds a window's GPUI elements from the backend's retained copy of its tree. Called from the
//! window's GPUI view while GPUI draws; GPUI lays the result out with its own Taffy, from the same
//! `StyleRefinement`s `nd-ui` lays out with on retained backends.
//!
//! Every node is wrapped in [`Tracked`], which records the bounds GPUI gave it, so probes and
//! semantic actions see what was painted.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use nd_components::{ContextMenuRequested, GlassProps, ScaffoldProps, SubtreeScope};
use nd_core::time::Instant;
use nd_core::{NodeId, Point, Rect, WindowId};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, AnyElement, App, AppContext as _, Bounds, ContentMask, Decorations, ElementId, FontFeatures, FontWeight,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Refineable, StatefulInteractiveElement, StyleRefinement, Styled, WindowControlArea, div, px,
};
use nd_theme::color::{over, with_alpha};
use nd_theme::{Ground, Preset, Theme, ThemeRefinement, ThemeRegistry};
use nd_ui::backend::{DropTarget, NodeKind, PaintedTarget};
use nd_ui::overlay::Overlay;
use nd_ui::semantics::{Paint, PaintKind, Shows};
use nd_ui::surface::NativeSurface;
use nd_ui::{
    Bezel, ButtonVariant, ClickEvent, DivProps, DropSlot, Scope, TextProps, TitlebarInsets, WindowControls,
    WindowControlsProps, with_titlebar_insets,
};

use crate::backend::{GpuiBackend, Node, Wake, is_button};
use crate::forms::glyph::Glyph;
use crate::os::{ChromeContext, OsHooks};

/// Round what a drag would drop on.
pub(crate) fn drop_ring(bounds: Bounds<Pixels>, color: Hsla, radius: Pixels) -> gpui::PaintQuad {
    let mut ring = gpui::outline(bounds, color, gpui::BorderStyle::Solid).corner_radii(radius);
    ring.border_widths = px(2.).into();
    ring
}

/// Paints over the window's content, with what this frame laid out.
pub(crate) fn over_all(paint: impl FnOnce(&mut gpui::Window, &mut App) + 'static) -> AnyElement {
    let layer = gpui::canvas(|_, _, _| (), move |_, (), window, cx| paint(window, cx)).absolute().size_0();
    gpui::deferred(layer).with_priority(crate::overlay::PANEL_PRIORITY).into_any_element()
}

/// Where a node that listens with `.on_use` hears of a press, a key or a scroll in it.
struct UseTarget {
    emit: nd_ui::events::Emit,
    wake: Wake,
}

impl UseTarget {
    fn report(&self) -> impl Fn(&mut App) + Clone + 'static {
        let (emit, wake) = (self.emit.clone(), self.wake.clone());
        move |cx| {
            emit.emit(nd_ui::Used);
            wake(cx);
        }
    }

    /// A key that reaches the node or anything in it, in the active window.
    fn key(&self) -> impl Fn(&gpui::KeyDownEvent, &mut gpui::Window, &mut App) + 'static {
        let report = self.report();
        move |_, window, cx| {
            if window.is_window_active() {
                report(cx);
            }
        }
    }

    /// Hears presses and scrolls over the node's box, under its children. A div's own listeners
    /// miss a press on a scroll bar, which takes the hover from what is under it, and a scroll
    /// a child keeps to itself. What blocks the pointer outright, a menu or a sheet over the
    /// node, still hides it.
    fn layer(&self) -> impl IntoElement {
        let report = self.report();
        gpui::canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let (id, press) = (hitbox.id, report.clone());
                // A press activates the window, so it counts before the platform says so.
                window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture && id.should_handle_scroll(window) {
                        press(cx);
                    }
                });
                window.on_mouse_event(move |_: &gpui::ScrollEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && id.should_handle_scroll(window)
                        && window.is_window_active()
                    {
                        report(cx);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// Records the bounds GPUI laid an element out at, and its frame in its parent's.
pub(crate) struct Tracked {
    node: NodeId,
    inner: AnyElement,
    bounds: Rc<RefCell<HashMap<NodeId, Rect>>>,
    laid: Rc<RefCell<Layouts>>,
    /// The nd parent, whose element GPUI prepaints first; `None` for content placed apart from
    /// it (an overlay).
    parent: Option<NodeId>,
    /// Glides when layout moves it (`DivProps::glides`).
    glides: bool,
    /// Outlined as what a drag would drop on, in this color.
    ring: Option<Hsla>,
    /// Laid out and not shown (`visibility: Hidden`).
    hidden: bool,
}

/// Where GPUI laid each node out, before the offsets, scales and scrolling that move what is
/// drawn.
#[derive(Default)]
pub(crate) struct Layouts {
    nodes: HashMap<NodeId, Laid>,
    /// GPUI's layout of each node of the tree being laid out, kept while a scroll into view waits
    /// for it.
    pub ids: Option<HashMap<NodeId, LayoutId>>,
    /// A gliding node moved and was drawn where it was. nd has to run a frame before the next
    /// paint to start its glide, or that paint would draw it at its new place.
    pub moved: bool,
    /// A node landed elsewhere than in the last frame, and the one more frame that takes is
    /// asked for. Splits, panes, header rows and scroll extents are built from the last frame's
    /// layout, so a frame that changes the layout still shows them where they were.
    pub settling: bool,
    /// The element a drag would drop on as a whole.
    pub outlined: Option<NodeId>,
    /// The one a paint outlined.
    pub outline_shown: Option<(NodeId, Shown)>,
    /// What takes drops, for the next paint.
    pub targets: HashMap<NodeId, Rc<DropTarget>>,
    /// What the screen showed at the release of a drag that nd has yet to hear of. No frame of nd's
    /// runs until then: it would scroll, open or replace what the drop is on.
    pub release: Option<Released>,
    /// Windows whose tree changed since their last paint.
    pub unpainted: HashSet<WindowId>,
    /// Where each node was last painted.
    pub spots: HashMap<NodeId, crate::occlusion::Spot>,
    /// The OS windows whose last draw asked for the next frame.
    pub running: HashSet<gpui::WindowId>,
    /// The frames of the views the drag last scrolled, until it is known to scroll none. The next
    /// step can be late, and a step can be too short to move what is painted.
    pub drag_scrolls: Vec<(WindowId, Rect)>,
    /// A drag runs in the app.
    pub dragging: bool,
    /// A list painted other rows than the drag last looked at.
    pub drag_stale: bool,
}

/// A place in a widget marked for a drag at `at`, in the window's coordinates.
#[derive(Clone, Debug)]
pub(crate) struct DropMark {
    pub slot: DropSlot,
    pub at: Point,
    pub drawn: MarkDrawn,
}

/// What a mark looks like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MarkDrawn {
    /// An outline around what takes the drop.
    Outline,
    /// A line between two rows.
    Line,
    /// Nothing: the space between the cells of a grid, or past the last tab.
    Nothing,
}

/// How far a pointer strays from where it was when a mark was made and still means that mark.
const DROP_SLACK: f32 = 8.;

impl DropMark {
    /// Whether a release at `at`, where the last paint has the place `now`, is on this mark. One that
    /// draws nothing told nobody where the drop goes, and a line has lost its place to a row that came
    /// under the pointer and takes drops itself.
    pub(crate) fn holds(&self, at: Point, now: Option<&DropMark>) -> bool {
        let lost = now.is_some_and(|now| self.drawn == MarkDrawn::Line && now.drawn == MarkDrawn::Outline);
        if self.drawn == MarkDrawn::Nothing || lost {
            return false;
        }
        (at.x - self.at.x).abs().max((at.y - self.at.y).abs()) <= DROP_SLACK
            || now
                .is_some_and(|DropMark { slot, .. }| *slot == self.slot || slot.on.is_some() && slot.on == self.slot.on)
    }
}

/// A paint of a widget: the draw of the OS window it was part of, and its place in the order things
/// are painted in. A widget that stays in the tree but is drawn no more keeps its last one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shown {
    window: gpui::WindowId,
    draw: u64,
    pub order: u64,
}

/// Whether a widget stands still on screen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rest {
    shown: Shown,
    /// The last paint that moved it.
    at: Option<Instant>,
    /// No paint since then left it where it was.
    last: bool,
    /// That move came right after another. One alone is a change of the layout, over once painted.
    moving: bool,
}

impl Rest {
    /// The widget was painted, elsewhere or with other content than in its paint before if it `moved`.
    pub(crate) fn new(shown: Shown, moved: bool, before: Option<Rest>) -> Self {
        let Some(before) = before else { return Self { shown, at: None, last: false, moving: false } };
        if !moved {
            return Self { shown, last: false, ..before };
        }
        Self { shown, at: Some(Instant::now()), last: true, moving: before.moves_on(true) }
    }

    /// Whether a move now would go on from the last. A slow scroll does not move the widget by a
    /// pixel on every frame, and a slow machine paints few of them while its window is `running`.
    fn moves_on(&self, running: bool) -> bool {
        let within = std::time::Duration::from_millis(if self.last && running { 1000 } else { 150 });
        self.at.is_some_and(|at| at.elapsed() < within)
    }
}

/// See [`Layouts::release`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Released {
    /// The places under the pointer at rest, as painted.
    pub seen: Vec<Place>,
    /// What was marked.
    pub marked: Option<Place>,
    /// See [`nd_ui::backend::DropRelease::painted`].
    pub painted: Vec<PaintedTarget>,
}

/// Somewhere to drop, by what is there rather than where that was.
#[derive(Clone, Debug)]
pub(crate) enum Place {
    /// The element or list outlined, as a whole.
    Whole(NodeId),
    /// The row a list marked and its index then, if any, and the list's rows then.
    Row {
        node: NodeId,
        slot: DropSlot,
        row: Option<(nd_virtual::RowId, usize)>,
        generation: u64,
    },
    /// The row of a source list, or the slot between those of its rows.
    Source {
        node: NodeId,
        slot: DropSlot,
        ids: Vec<gpui::SharedString>,
    },
    Tab {
        node: NodeId,
        slot: DropSlot,
    },
}

impl Place {
    pub(crate) fn node(&self) -> NodeId {
        match self {
            Place::Whole(node) | Place::Row { node, .. } | Place::Source { node, .. } | Place::Tab { node, .. } => {
                *node
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Laid {
    /// In the window.
    origin: gpui::Point<Pixels>,
    /// Relative to its parent's.
    frame: Rect,
    glides: bool,
    /// Where in its parent it was drawn instead, waiting for its glide.
    held: Option<gpui::Point<Pixels>>,
    rest: Rest,
}

impl Layouts {
    /// For what is painted now in `window`.
    pub(crate) fn shown(&self, window: &gpui::Window) -> Shown {
        let window = window.window_handle().window_id();
        Shown { window, draw: crate::occlusion::draw_of(window), order: crate::occlusion::next_order() }
    }

    /// Whether that paint is what the screen still shows.
    pub(crate) fn on_screen(&self, shown: Shown) -> bool {
        crate::occlusion::draw_of(shown.window) == shown.draw
    }

    pub(crate) fn still(&self, rest: Rest) -> bool {
        self.on_screen(rest.shown) && !(rest.moving && rest.moves_on(self.running.contains(&rest.shown.window)))
    }

    /// Whether `node` was drawn where layout put it, and stands still there.
    pub(crate) fn node_still(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(|l| l.held.is_none() && self.still(l.rest))
    }

    /// Whether the last draw of its window had `node`.
    pub(crate) fn drawn(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(|l| self.on_screen(l.rest.shown))
    }

    /// `Backend::layout_frame`.
    pub(crate) fn frame(&self, node: NodeId) -> Option<Rect> {
        self.nodes.get(&node).map(|l| l.frame)
    }

    pub(crate) fn forget(&mut self, node: NodeId) {
        self.outline_shown.take_if(|(shown, _)| *shown == node);
        self.targets.remove(&node);
        self.nodes.remove(&node);
        self.spots.remove(&node);
    }

    /// See [`crate::occlusion::Spot::shows`].
    pub(crate) fn shows(&self, node: NodeId, at: Point) -> bool {
        self.spots.get(&node).is_some_and(|spot| spot.shows(gpui::point(px(at.x), px(at.y))))
    }

    /// See [`crate::occlusion::Spot::reached`].
    pub(crate) fn reached(&self, node: NodeId, at: Point) -> Option<u64> {
        self.spots.get(&node)?.reached(gpui::point(px(at.x), px(at.y)))
    }

    pub(crate) fn covered(&self, node: NodeId, at: Point) -> bool {
        self.spots.get(&node).is_some_and(|spot| spot.covered(gpui::point(px(at.x), px(at.y))))
    }
}

impl Tracked {
    /// Content drawn apart from its parent, which never glides.
    pub(crate) fn new(node: NodeId, inner: AnyElement, backend: &GpuiBackend) -> Self {
        Self {
            node,
            inner,
            bounds: backend.bounds.clone(),
            laid: backend.laid.clone(),
            parent: None,
            glides: false,
            ring: None,
            hidden: false,
        }
    }
}

impl IntoElement for Tracked {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Tracked {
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
        let id = self.inner.request_layout(window, cx);
        if self.parent.is_some()
            && let Some(ids) = self.laid.borrow_mut().ids.as_mut()
        {
            ids.insert(self.node, id);
        }
        (id, ())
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
        let last = self.bounds.borrow_mut().insert(self.node, rect);
        let origin = bounds.origin - window.pixel_snap_point(window.element_offset());
        let mut laid = self.laid.borrow_mut();
        if last != Some(rect) && !std::mem::replace(&mut laid.settling, true) {
            window.request_animation_frame();
        }
        let parent = self.parent.and_then(|p| laid.nodes.get(&p)).map_or(gpui::Point::default(), |p| p.origin);
        let (x, y) = ((origin.x - parent.x).as_f32(), (origin.y - parent.y).as_f32());
        let frame = Rect::new(x, y, rect.size.width, rect.size.height);
        // While nd runs no frame the glide cannot start, and the node waits where it was.
        let waits = laid.release.is_some();
        let before = laid.nodes.get(&self.node).filter(|l| l.glides).map(|l| {
            let laid = gpui::point(px(l.frame.origin.x), px(l.frame.origin.y));
            l.held.filter(|_| waits).unwrap_or(laid)
        });
        // nd learns of the move only after this paint and starts the glide from where the node
        // was, so this frame already draws it there. As in nd, a node glides only once it was
        // laid out gliding.
        let back = before
            .filter(|_| self.glides)
            .map(|b| b - gpui::point(px(x), px(y)))
            .filter(|b| b.x.as_f32().abs() >= 0.01 || b.y.as_f32().abs() >= 0.01);
        let resting = laid.nodes.get(&self.node).map(|l| l.rest);
        let rest = Rest::new(laid.shown(window), last != Some(rect), resting);
        let held = before.filter(|_| back.is_some());
        laid.nodes.insert(self.node, Laid { origin, frame, glides: self.glides, held, rest });
        if back.is_some() {
            laid.moved = true;
            window.request_animation_frame();
        }
        drop(laid);
        match back {
            Some(back) => window.with_element_offset(back, |window| self.inner.prepaint(window, cx)),
            None => self.inner.prepaint(window, cx),
        };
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
        let spot = crate::occlusion::spot(self.node, window, bounds);
        {
            let mut laid = self.laid.borrow_mut();
            laid.spots.insert(self.node, spot);
            if let Some(target) = laid.targets.get(&self.node).filter(|_| !self.hidden) {
                crate::occlusion::paint_target(window, spot, target.clone());
            }
        }
        self.inner.paint(window, cx);
        if let Some(color) = self.ring {
            window.paint_quad(drop_ring(bounds, color, px(6.)));
            let mut laid = self.laid.borrow_mut();
            laid.outline_shown = laid.outlined.filter(|n| *n == self.node).map(|n| (n, laid.shown(window)));
        } else {
            self.laid.borrow_mut().outline_shown.take_if(|(shown, _)| *shown == self.node);
        }
    }
}

/// A subtree whose root is `invisible()`: laid out, so it keeps its box, but never
/// prepainted or painted, so it shows nothing, registers no hitbox and takes no focus.
struct HiddenSubtree(AnyElement);

impl IntoElement for HiddenSubtree {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for HiddenSubtree {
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
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        _window: &mut gpui::Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _window: &mut gpui::Window,
        _cx: &mut App,
    ) {
    }
}

thread_local! {
    /// The content mask the outermost [`Inert`] subtree being prepainted draws under.
    static INERT_MASK: Cell<Option<ContentMask<Pixels>>> = const { Cell::new(None) };
}

/// How far a press may move, in pixels, before it is a drag and its `.active` pose lets go.
const PRESS_SLOP: f32 = 4.;

/// A subtree on its way out (`DivProps::inert`): drawn, but nothing in it is hit, hovered or
/// shows a cursor or tooltip. A hitbox is clipped to the content mask in effect where it is
/// inserted, which is at prepaint, so the subtree prepaints under an empty mask and paints under
/// the real one.
pub(crate) struct Inert(pub(crate) AnyElement);

impl IntoElement for Inert {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Inert {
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
        (self.0.request_layout(window, cx), ())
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
        let outer = INERT_MASK.with(|m| m.replace(Some(m.get().unwrap_or_else(|| window.content_mask()))));
        window.with_content_mask(Some(ContentMask::default()), |window| self.0.prepaint(window, cx));
        INERT_MASK.with(|m| m.set(outer));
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
        self.0.paint(window, cx);
    }
}

/// The content mask what prepaints now draws under. Inside an [`Inert`] subtree the mask in
/// effect is empty, so this is the one around the subtree; masks nested inside it are lost.
pub(crate) fn drawn_mask(window: &gpui::Window) -> ContentMask<Pixels> {
    INERT_MASK.with(Cell::get).unwrap_or_else(|| window.content_mask())
}

/// The colours the drawn chrome and controls use, taken from the theme in effect.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub background: Hsla,
    pub text: Hsla,
    pub control: Hsla,
    pub control_hover: Hsla,
    pub control_active: Hsla,
    /// A subtle button's hovered and pressed fills, which a Windows caption button takes.
    pub subtle_hover: Hsla,
    pub subtle_active: Hsla,
    pub border: Hsla,
    pub close_hover: Hsla,
}

impl Look {
    pub fn of(theme: &Theme) -> Self {
        let control = theme.surface.raised;
        let form = crate::forms::FormLook::of(theme);
        Self {
            background: theme.surface.base,
            text: theme.text.primary,
            control,
            control_hover: theme.hover(control),
            control_active: theme.pressed(control),
            subtle_hover: form.subtle_hover,
            subtle_active: form.subtle_active,
            border: theme.border.subtle,
            close_hover: theme.danger,
        }
    }
}

/// The theme, text colour and background in effect while a subtree builds.
#[derive(Clone)]
struct Ink {
    theme: Rc<Theme>,
    /// The theme without the ground's colours, which the next ground starts from.
    plain: Rc<Theme>,
    ground: Ground,
    /// The surface beneath the ground.
    under: Hsla,
    /// The subtree refinements so far, composed, for the next nested scope to stack on.
    refinement: Option<ThemeRefinement>,
    scopes: Vec<Scope>,
    text: Hsla,
    /// Opaque.
    background: Hsla,
    /// The surface a scope that flipped the scheme leaves for its node to paint.
    surface: Option<Hsla>,
    /// The node whose fill this is.
    owner: Option<NodeId>,
}

/// What a text run is drawn at, for its paint record.
#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub size: f32,
    pub weight: f32,
}

impl Run {
    pub const BODY: Run = Run { size: REM, weight: 400. };

    pub fn sized(size: f32) -> Run {
        Run { size, ..Run::BODY }
    }

    pub fn weight(self, weight: FontWeight) -> Run {
        Run { weight: weight.0, ..self }
    }
}

/// GPUI's default rem, which text with no size of its own is drawn at.
pub(crate) const REM: f32 = 16.;

fn solid(style: &StyleRefinement) -> Option<Hsla> {
    style.background.as_ref().and_then(|f| f.color()).and_then(|b| b.as_solid()).filter(|c| c.a > 0.)
}

fn run_of(style: &StyleRefinement) -> Run {
    Run {
        size: style.text.font_size.map_or(REM, |s| s.to_pixels(px(REM)).as_f32()),
        weight: style.text.font_weight.map_or(400., |w| w.0),
    }
}

fn scope_of(props: &nd_ui::backend::Props) -> Option<&SubtreeScope> {
    if let Some(d) = props.downcast_ref::<DivProps>() {
        return d.scope.as_ref().and_then(|s| s.get::<SubtreeScope>());
    }
    if let Some(g) = props.downcast_ref::<GlassProps>() {
        return Some(&g.scope);
    }
    props.downcast_ref::<ScaffoldProps>().map(|s| &s.scope)
}

struct TileInk {
    parent: NodeId,
    fill: Hsla,
    text: Option<Hsla>,
    coverage: nd_adwaita::selection::Coverage,
}

pub(crate) struct Build<'a> {
    pub backend: &'a GpuiBackend,
    pub nodes: &'a HashMap<NodeId, Node>,
    pub insets: TitlebarInsets,
    pub wake: Wake,
    pub hooks: &'a Rc<dyn OsHooks>,
    pub window_id: nd_core::WindowId,
    pub(crate) trackpad_roots: Rc<RefCell<Vec<(gpui::HitboxId, NodeId)>>>,
    /// The frame's display time in seconds, which drawn animations sample.
    pub time: f64,
    registry: &'a ThemeRegistry,
    ink: RefCell<Vec<Ink>>,
    tile_ink: RefCell<Option<TileInk>>,
    inset_cells: Cell<bool>,
    paints: RefCell<Vec<Paint>>,
    /// What covers each node built so far once its fill and its children have painted.
    covers: RefCell<HashMap<NodeId, Hsla>>,
    /// A group window's tab bar, placed under the first title row (toolbar or titlebar) built.
    pub(crate) under_title: RefCell<Option<crate::window_tabs::PlaceBar>>,
    /// Building a panel over the window's content, or something that does not show: a title row in
    /// there is not one the window's tab bar, controls and OS chrome go by.
    pub(crate) in_panel: Cell<bool>,
    /// Bottom edge of the title rows (toolbar or titlebar) as last laid out, 0 without one.
    pub(crate) title_bottom: Cell<f32>,
    /// Whether something built is the window's title row, or leaves room for its controls.
    pub(crate) owns_title_row: Cell<bool>,
    pub(crate) placed_controls: Cell<bool>,
    /// The looks where the first title row leaves room for the window's leading and trailing
    /// controls.
    pub(crate) ends: Cell<(Option<Look>, Option<Look>)>,
    /// The header bars of the scaffold being built when its toolbar splits over its panes.
    pub(crate) split: RefCell<Option<crate::drawn::SplitHeaders>>,
    /// When this frame has its panes sliding.
    pub(crate) pane_time: Cell<Option<nd_core::time::Instant>>,
    /// The toolbar search field being built to fill its title bar slot (WinUI's TitleBar
    /// content), whatever width the app gave it.
    pub(crate) fill_field: Cell<Option<NodeId>>,
    /// Drawing a closed overlay's last subtree as it animates out: its nodes are released, so
    /// controls keep no state for them and start nothing (a video would play on unheard).
    pub(crate) ghost: bool,
    /// Drawing a drag's picture of nodes that are still on screen: nothing is tracked, so their
    /// bounds stay where layout put them.
    pub(crate) picture: bool,
    /// Set while assistive technology reads the window.
    pub(crate) focus: Option<crate::a11y::Focus>,
}

impl<'a> Build<'a> {
    pub fn new(
        backend: &'a GpuiBackend,
        nodes: &'a HashMap<NodeId, Node>,
        registry: &'a ThemeRegistry,
        insets: TitlebarInsets,
        wake: Wake,
        hooks: &'a Rc<dyn OsHooks>,
        window_id: nd_core::WindowId,
    ) -> Self {
        let theme = registry.window_theme(window_id).clone();
        #[cfg(target_os = "linux")]
        backend.gestures.set_adwaita(window_id, theme.preset == Preset::Adwaita);
        crate::forms::glyph::set_icon_font(&theme, backend.state.borrow().symbolic_icons);
        let theme = Rc::new(theme);
        let ink = Ink {
            text: theme.text.primary,
            background: theme.surface.base,
            under: theme.surface.base,
            plain: theme.clone(),
            theme,
            ground: Ground::Window,
            refinement: None,
            scopes: Vec::new(),
            surface: None,
            owner: None,
        };
        Self {
            backend,
            nodes,
            insets,
            wake,
            hooks,
            window_id,
            trackpad_roots: Rc::default(),
            time: 0.,
            registry,
            ink: RefCell::new(vec![ink]),
            tile_ink: RefCell::default(),
            inset_cells: Cell::default(),
            paints: RefCell::default(),
            covers: RefCell::default(),
            under_title: RefCell::default(),
            in_panel: Cell::default(),
            title_bottom: Cell::default(),
            owns_title_row: Cell::default(),
            placed_controls: Cell::default(),
            ends: Cell::default(),
            split: RefCell::default(),
            pane_time: Cell::default(),
            fill_field: Cell::default(),
            ghost: false,
            picture: false,
            focus: None,
        }
    }

    /// Everything painted while building, in paint order.
    pub fn take_paints(&self) -> Vec<Paint> {
        self.paints.take()
    }

    fn top(&self) -> Ink {
        self.ink.borrow().last().cloned().expect("the window's ink is never popped")
    }

    /// The theme in effect where the build is.
    pub fn theme(&self) -> Rc<Theme> {
        self.top().theme
    }

    /// The colour text inherits where the build is.
    pub fn ink_text(&self) -> Hsla {
        self.top().text
    }

    /// The opaque colour under what the build is at.
    pub(crate) fn backdrop(&self) -> Hsla {
        self.top().background
    }

    pub fn look(&self) -> Look {
        Look::of(&self.top().theme)
    }

    /// The window's controls lie over what is being built, at the ends where `insets` keep clear.
    pub(crate) fn leaves_room(&self, insets: TitlebarInsets) {
        if self.in_panel.get() {
            return;
        }
        self.owns_title_row.set(true);
        let (leading, trailing) = self.ends.get();
        let look = |room: f32| (room > 0.).then(|| self.look());
        self.ends.set((leading.or_else(|| look(insets.leading)), trailing.or_else(|| look(insets.trailing))));
    }

    /// The clock of the moving selection, `None` when the OS has motion reduced: it jumps.
    pub(crate) fn selection_time(&self) -> Option<f64> {
        (self.backend.platform_reduce_motion() != Some(true)).then_some(self.time)
    }

    /// How far the window is into its inactive look: 0 while it is the active window, 1 once
    /// it is not. libadwaita's backdrop state eases in over its 200 ms state change, WinUI's
    /// deactivated title bar switches at once, and the other looks keep no inactive state.
    /// The fade is kept under `key`, the node that draws it.
    pub(crate) fn inactive(&self, key: NodeId, window: &mut gpui::Window) -> f32 {
        let theme = self.theme();
        let duration = match theme.preset {
            Preset::Adwaita if self.backend.platform_reduce_motion() != Some(true) => theme.motion.fast.as_secs_f64(),
            Preset::Adwaita | Preset::Fluent => 0.,
            _ => return 0.,
        };
        let target = with_alpha(gpui::black(), if window.is_window_active() { 0. } else { 1. });
        let (shown, moving) = self.backend.fades.sample(key, target, self.time, duration, nd_adwaita::ease::OUT);
        if moving {
            window.request_animation_frame();
        }
        shown.a
    }

    /// Builds what `inside` returns with the colours of `ground`, a region of libadwaita's palette.
    /// The other looks have one set for the whole window.
    pub(crate) fn grounded<R>(&self, ground: Ground, inside: impl FnOnce() -> R) -> R {
        let entered = self.enter_ground(ground);
        let out = inside();
        if entered {
            self.ink.borrow_mut().pop();
        }
        out
    }

    // What a wrapper needs before the children is worked out in a call that has returned when they
    // are built: in an unoptimised build a theme is kilobytes of stack at every level of the tree.
    fn enter_ground(&self, ground: Ground) -> bool {
        let mut ink = self.top();
        if ink.theme.preset != Preset::Adwaita {
            return false;
        }
        ink.under = ink.theme.surface.base;
        let theme = Rc::new(ink.plain.on_over(ground, ink.under));
        if ink.text == ink.theme.text.primary {
            ink.text = theme.text.primary;
        }
        (ink.theme, ink.ground) = (theme, ground);
        self.ink.borrow_mut().push(ink);
        true
    }

    /// [`Build::grounded`] on `ground`, or `inside` as it is without one.
    pub(crate) fn over_ground<R>(&self, ground: Option<Ground>, inside: impl FnOnce() -> R) -> R {
        match ground {
            Some(ground) => self.grounded(ground, inside),
            None => inside(),
        }
    }

    /// Records a fill under `node` and builds what `inside` returns over it, with `text` as
    /// the colour text inside inherits.
    pub fn painted<R>(
        &self,
        node: NodeId,
        fill: Option<Hsla>,
        text: Option<Hsla>,
        what: &str,
        inside: impl FnOnce() -> R,
    ) -> R {
        self.enter_fill(node, fill, text, what);
        let out = inside();
        if let Some(done) = self.ink.borrow_mut().pop() {
            self.covers.borrow_mut().insert(node, done.background);
        }
        out
    }

    fn enter_fill(&self, node: NodeId, fill: Option<Hsla>, text: Option<Hsla>, what: &str) {
        let mut ink = self.top();
        ink.surface = None;
        ink.owner = Some(node);
        if let Some(fill) = fill.filter(|c| c.a > 0.) {
            self.paints.borrow_mut().push(Paint {
                node: Some(node),
                kind: PaintKind::Fill,
                color: fill,
                background: ink.background,
                scopes: ink.scopes.clone(),
                label: what.into(),
            });
            ink.background = over(fill, ink.background);
        }
        if let Some(text) = text {
            ink.text = text;
        }
        self.ink.borrow_mut().push(ink);
    }

    /// Records a text run of `node`: `color` or the inherited colour, over `fill` when the run
    /// has a background of its own.
    pub fn text_run(&self, node: NodeId, text: &str, run: Run, color: Option<Hsla>, fill: Option<Hsla>) -> Hsla {
        let ink = self.top();
        let background = fill.map_or(ink.background, |f| over(f, ink.background));
        let color = color.unwrap_or(ink.text);
        self.paints.borrow_mut().push(Paint {
            node: Some(node),
            kind: PaintKind::Text { size: run.size, weight: run.weight },
            color,
            background,
            scopes: ink.scopes.clone(),
            label: text.into(),
        });
        color
    }

    /// Records what a drawn widget painted, each over its own fills and then what the build
    /// has painted beneath the widget.
    pub(crate) fn record_marks(&self, node: NodeId, marks: Vec<crate::nav::Mark>) {
        let ink = self.top();
        let mut paints = self.paints.borrow_mut();
        for mark in marks {
            let background = mark.under.iter().fold(ink.background, |b, f| over(*f, b));
            let kind = match mark.text {
                Some((size, weight)) => PaintKind::Text { size, weight },
                None => PaintKind::Fill,
            };
            paints.push(Paint {
                node: Some(node),
                kind,
                color: mark.color,
                background,
                scopes: ink.scopes.clone(),
                label: mark.label,
            });
        }
    }

    /// Enters the theme of `node`'s subtree scope, if it has one, for what `inside` builds. A
    /// scope that changes the scheme leaves its surface for the node to paint, so text inside
    /// reads on it.
    fn scoped<R>(&self, node: &Node, inside: impl FnOnce() -> R) -> R {
        let entered = self.enter_scope(node);
        let out = inside();
        if entered {
            self.ink.borrow_mut().pop();
        }
        out
    }

    fn enter_scope(&self, node: &Node) -> bool {
        let Some(scope) = scope_of(&node.props) else { return false };
        let Some(refinement) = &scope.theme else { return false };
        let outer = self.top();
        let composed = match &outer.refinement {
            Some(o) => refinement.over(o),
            None => refinement.clone(),
        };
        let theme = self.registry.resolve_subtree(Some(self.window_id), &composed);
        let mut scopes = outer.scopes.clone();
        scopes.push(Scope::new(scope.clone()));
        let plain = Rc::new(theme);
        let flips = plain.scheme != outer.theme.scheme;
        let under = if flips { plain.surface.base } else { outer.under };
        let theme = Rc::new(plain.on_over(outer.ground, under));
        let surface = flips.then_some(theme.surface.base);
        self.ink.borrow_mut().push(Ink {
            text: theme.text.primary,
            background: outer.background,
            plain,
            theme,
            ground: outer.ground,
            under,
            refinement: Some(composed),
            scopes,
            surface,
            owner: None,
        });
        true
    }

    pub fn node(&self, id: NodeId, window: &mut gpui::Window, cx: &mut App) -> AnyElement {
        let node = &self.nodes[&id];
        if !node.shows.nothing() {
            return self.shown_node(id, node, window, cx);
        }
        let (in_panel, placed) = (self.in_panel.replace(true), self.placed_controls.get());
        let element = self.shown_node(id, node, window, cx);
        self.in_panel.set(in_panel);
        self.placed_controls.set(placed);
        element
    }

    fn shown_node(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut App) -> AnyElement {
        let painted = self.paints.borrow().len();
        let element = self.scoped(node, || self.element(id, node, window, cx));
        if node.shows.nothing() {
            self.paints.borrow_mut().truncate(painted);
            self.covers.borrow_mut().remove(&id);
        }
        let element = match node.shows {
            Shows::Shown => element,
            Shows::Invisible => HiddenSubtree(element).into_any_element(),
            Shows::Gone => div().hidden().child(element).into_any_element(),
        };
        // An overlay is tracked where its panel is, not at its empty place in the page: two frames for
        // one node would never settle.
        if self.picture || node.props.downcast_ref::<nd_ui::OverlayProps>().is_some() {
            return element;
        }
        let glides = !self.ghost && node.props.downcast_ref::<DivProps>().is_some_and(|d| d.glides);
        let hidden = node.shows.nothing();
        let ring = (self.backend.laid.borrow().outlined == Some(id)).then(|| self.top().theme.accent);
        let tracked = Tracked {
            node: id,
            inner: element,
            bounds: self.backend.bounds.clone(),
            laid: self.backend.laid.clone(),
            parent: node.parent,
            glides,
            ring,
            hidden,
        }
        .into_any_element();
        let title_row = crate::window_tabs::is_title_row(node) && !self.in_panel.get();
        if title_row {
            self.owns_title_row.set(true);
        }
        if title_row && let Some(b) = self.backend.bounds.borrow().get(&id) {
            self.title_bottom.set(self.title_bottom.get().max(b.origin.y + b.size.height));
        }
        if title_row && let Some(bar) = self.take_tab_bar(id, window) {
            return div().w_full().flex_none().flex().flex_col().child(tracked).child(bar).into_any_element();
        }
        tracked
    }

    /// The group window's tab bar for the title row `id`, once. It dims with the row in an
    /// inactive window, as libadwaita's tab bar does.
    pub(crate) fn take_tab_bar(&self, id: NodeId, window: &mut gpui::Window) -> Option<AnyElement> {
        let place = if self.in_panel.get() { None } else { self.under_title.take() }?;
        Some(
            div()
                .w_full()
                .opacity(1. - 0.5 * self.inactive(id, window))
                .child(place(false, &self.theme()))
                .into_any_element(),
        )
    }

    /// The children of a panel over the window's content.
    pub(crate) fn panel_children(&self, node: &Node, window: &mut gpui::Window, cx: &mut App) -> Vec<AnyElement> {
        let outer = self.in_panel.replace(true);
        let children = node.children.iter().map(|c| self.node(*c, window, cx)).collect();
        self.in_panel.set(outer);
        children
    }

    /// Whether `id`'s subtree holds a native surface ([`crate::custom::CustomWidget::native_surface`]).
    fn hosts_native(&self, id: NodeId) -> bool {
        let node = &self.nodes[&id];
        let native = match node.kind {
            NodeKind::Widget(w) => {
                w.type_id == std::any::TypeId::of::<NativeSurface>()
                    || crate::custom::lookup(w.type_id).is_some_and(|c| c.native_surface())
            }
            _ => false,
        };
        native || node.children.iter().any(|c| self.hosts_native(*c))
    }

    fn element(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut App) -> AnyElement {
        // A child that filled this node last frame, a backdrop under an overlay say, is what
        // the later children draw over.
        let children = |w: &mut gpui::Window, cx: &mut App| -> Vec<AnyElement> {
            let at = self.backend.bounds.borrow().get(&id).copied();
            let mut out = Vec::with_capacity(node.children.len());
            for (i, child) in node.children.iter().enumerate() {
                self.covers.borrow_mut().remove(child);
                let element = self.node(*child, w, cx);
                // Stacked over a native surface, which the display server puts above everything
                // GPUI draws: the surface cuts itself around it. Passive, so the page keeps the
                // keyboard while a load bar or a find bar sits on it.
                let stacked = self.nodes[child]
                    .props
                    .downcast_ref::<DivProps>()
                    .is_some_and(|d| d.style.position == Some(gpui::Position::Absolute))
                    && node.children[..i].iter().any(|c| self.hosts_native(*c));
                out.push(if stacked {
                    crate::occlusion::Occluding::passive(element).into_any_element()
                } else {
                    element
                });
                let fills = at.is_some_and(|at| self.backend.bounds.borrow().get(child).is_some_and(|b| same(*b, at)));
                if fills
                    && let Some(cover) = self.covers.borrow().get(child).copied()
                    && let Some(ink) = self.ink.borrow_mut().last_mut().filter(|i| i.owner == Some(id))
                {
                    ink.background = cover;
                }
            }
            out
        };
        match node.kind {
            NodeKind::Root => {
                let ink = self.top();
                // Under an OS backdrop the root paints nothing, so the material shows through.
                let fill = if self.hooks.backdrop(self.window_id) { gpui::transparent_black() } else { ink.background };
                self.painted(id, Some(ink.background), Some(ink.text), "window", || {
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .bg(fill)
                        .text_color(ink.text)
                        .children(children(window, cx))
                        .children(self.dialog_layer(id, window))
                        .into_any_element()
                })
            }
            NodeKind::View => {
                let props = node.props.downcast_ref::<DivProps>().expect("View node needs DivProps");
                if props.scope.as_ref().is_some_and(|s| s.get::<nd_virtual::SelectionTarget>().is_some()) {
                    let mut marker = div();
                    marker.style().refine(&props.style);
                    marker.style().background = None;
                    return marker.into_any_element();
                }
                let own = solid(&props.style)
                    .or_else(|| self.tile_ink.borrow().as_ref().filter(|tile| tile.parent == id).map(|tile| tile.fill));
                // Any background of its own, a transparent one included, stands in for the surface
                // a flipped scope paints, as on AppKit.
                let surface = props.style.background.is_none().then(|| self.top().surface).flatten();
                let element = self.painted(id, own.or(surface), props.style.text.color, "view", || {
                    match self.headed_by_toolbar(node, props, children(window, cx)) {
                        Ok((headed, children)) => self.view(id, &headed, surface, children, window),
                        Err(children) => self.view(id, props, surface, children, window),
                    }
                });
                // Scaled about its own centre, then moved by the offset, as CSS's
                // `translate() scale()` with a centred origin.
                let (x, y) = props.transform.offset;
                let scale = props.transform.scale;
                let element = if scale == 1. { element } else { crate::gestures::scale(element, scale) };
                let element = if (x, y) == (0., 0.) {
                    element
                } else {
                    crate::gestures::offset(element, gpui::point(px(x), px(y)))
                };
                let element = if props.inert { Inert(element).into_any_element() } else { element };
                // A hero in flight crosses what is drawn after it (the player bar under an
                // expanded player), so it paints over the window's content until it lands.
                if props.hero.is_some() && ((x, y) != (0., 0.) || scale != 1.) {
                    return gpui::deferred(element).with_priority(crate::overlay::HERO_PRIORITY).into_any_element();
                }
                element
            }
            NodeKind::Text => {
                let props = node.props.downcast_ref::<TextProps>().expect("Text node needs TextProps");
                if let Some(rich) = &props.rich {
                    return self.rich_text(id, node, props, rich);
                }
                let mut d = div();
                d.style().refine(&props.style);
                if props.tabular_nums {
                    d.style().text.font_features = Some(FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
                }
                let opacity = props.style.opacity.unwrap_or(1.);
                // Never left to GPUI's default (black): every run carries the colour it is audited at.
                let color = props.style.text.color.unwrap_or(self.top().text);
                let fill = solid(&props.style);
                self.text_run(id, &props.text, run_of(&props.style), Some(with_alpha(color, color.a * opacity)), fill);
                d.style().text.color = Some(color);
                d.child(props.text.clone()).into_any_element()
            }
            NodeKind::Widget(_) if is_button(node.kind) => self.button(id, node, window, cx),
            NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<WindowControls>() => {
                let props = node.props.downcast_ref::<WindowControlsProps>().expect("WindowControlsProps");
                self.window_controls(node, props, window)
            }
            // Its bounds are its content's, which the overlay layer places and records after this
            // node's placeholder.
            NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<Overlay>() => self.overlay(id, node, window, cx),
            NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<NativeSurface>() => self.surface(id, node),
            NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<nd_virtual::ListWidget>() => {
                self.virtual_list(id, node, window, cx)
            }
            NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<nd_components::TabStripKind>() => {
                let props = node.props.downcast_ref::<nd_components::TabStripProps>().expect("TabStripProps");
                self.tab_strip(id, props)
            }
            NodeKind::Widget(w) if let Some(layout) = self.layout_widget(id, w, node, window, cx) => layout,
            NodeKind::Widget(w) if let Some(intent) = self.intent(id, w, node, window, cx) => intent,
            NodeKind::Widget(w) if let Some(custom) = crate::custom::lookup(w.type_id) => {
                custom.element(&crate::custom::CustomCx::new(self, id, &node.props), window)
            }
            NodeKind::Canvas => {
                let props = node.props.downcast_ref::<nd_ui::CanvasProps>().expect("Canvas node needs CanvasProps");
                crate::media::paint::canvas(self, id, props, window, cx)
            }
            NodeKind::Image | NodeKind::Widget(_) => {
                // Not mapped yet (canvas and images land with M4 and M6); keeps its layout box.
                div().into_any_element()
            }
        }
    }

    /// Reports a click on a link run of `node` and, unless the app handles it, opens the link
    /// with the system.
    pub(crate) fn link_handler(&self, node: NodeId, opens: bool) -> crate::rich::OnLink {
        let emit = self.backend.state.borrow().events.emitter(node);
        let wake = self.wake.clone();
        Rc::new(move |link: gpui::SharedString, _, cx: &mut App| {
            if opens {
                cx.open_url(&link);
            }
            emit.emit(nd_ui::LinkClicked { link });
            wake(cx);
        })
    }

    /// Records each run of rich text as its own text paint.
    pub(crate) fn rich_runs(
        &self,
        node: NodeId,
        rich: &nd_ui::RichText,
        base: &crate::rich::Base<'_>,
        fill: Option<Hsla>,
    ) {
        for span in rich.spans().iter().filter(|s| !s.text.trim().is_empty()) {
            let run = Run { size: base.size.as_f32() * span.style.scale(), weight: span.style.weight(base.weight) };
            self.text_run(node, &span.text, run, Some(base.color(&span.style)), fill);
        }
    }

    /// The text size `node` inherits: the nearest container's that sets one, else the body
    /// size the window's root gives text nothing sized.
    fn inherited_text_size(&self, node: &Node) -> f32 {
        let mut at = node.parent;
        while let Some(parent) = at.and_then(|p| self.nodes.get(&p)) {
            if let Some(size) = parent.props.downcast_ref::<DivProps>().and_then(|d| d.style.text.font_size) {
                return size.to_pixels(px(REM)).as_f32();
            }
            at = parent.parent;
        }
        let theme = self.theme();
        if theme.preset == Preset::MacOs { REM } else { theme.text_styles[nd_theme::TextStyle::Body].size.as_f32() }
    }

    fn rich_text(&self, id: NodeId, node: &Node, props: &TextProps, rich: &nd_ui::RichText) -> AnyElement {
        let theme = self.theme();
        let mut run = run_of(&props.style);
        if props.style.text.font_size.is_none() {
            run.size = self.inherited_text_size(node);
        }
        let opacity = props.style.opacity.unwrap_or(1.);
        let color = props.style.text.color.unwrap_or(self.top().text);
        let base = crate::rich::Base {
            theme: &theme,
            size: px(run.size),
            leading: 1.25,
            weight: run.weight,
            color: with_alpha(color, color.a * opacity),
            ink: None,
        };
        self.rich_runs(id, rich, &base, solid(&props.style));
        let on_link = rich.has_links().then(|| self.link_handler(id, props.opens_links));
        let mut d = div();
        d.style().refine(&props.style);
        d.child(crate::rich::element(ElementId::Integer(id.0), rich, &base, on_link)).into_any_element()
    }

    fn in_source_pane(&self, node: &Node) -> bool {
        let mut at = node.parent;
        while let Some(parent) = at.and_then(|id| self.nodes.get(&id)) {
            if let Some(pane) = parent.props.downcast_ref::<nd_components::PaneProps>() {
                return pane.role == nd_components::PaneRole::Sidebar;
            }
            at = parent.parent;
        }
        false
    }

    pub(crate) fn tile_label(&self, text: gpui::SharedString, plain: Hsla) -> (AnyElement, Hsla) {
        let ink = self.tile_ink.borrow();
        if let Some(tile) = ink.as_ref()
            && let Some(covered) = tile.text
        {
            let inside = self.ink.borrow().iter().any(|ink| ink.owner == Some(tile.parent));
            (tile.coverage.text(text, plain, covered), if inside { covered } else { plain })
        } else {
            (text.into_any_element(), plain)
        }
    }

    fn selection_target(&self, id: NodeId) -> Option<(NodeId, &StyleRefinement)> {
        let node = self.nodes.get(&id)?;
        if node.props.downcast_ref::<nd_virtual::ListProps>().is_some() {
            return None;
        }
        if let Some(d) = node.props.downcast_ref::<DivProps>()
            && d.scope.as_ref().is_some_and(|s| s.get::<nd_virtual::SelectionTarget>().is_some())
        {
            return Some((id, &d.style));
        }
        node.children.iter().find_map(|&child| self.selection_target(child))
    }

    /// A list shows the ground it is on: libadwaita's view colour comes from its pane.
    fn virtual_list(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut App) -> AnyElement {
        let props = node.props.downcast_ref::<nd_virtual::ListProps>().expect("ListProps").clone();
        let emit = self.backend.state.borrow().events.emitter(id);
        let look = self.look();
        let theme = self.theme();
        let fluent = theme.preset == nd_theme::Preset::Fluent;
        // A sidebar's selection is the platform's subtle one, the surface under it one hover
        // step deeper: libadwaita's navigation sidebar tints the row with a tenth of the text
        // colour, WinUI's navigation view with its subtle fill and an accent pill. Other lists
        // keep the pressed control fill.
        let control = self.ctl(id, true, window, cx, || ()).0;
        let focus = control.sink;
        let gutter = (props.inset
            && matches!(props.kind, nd_virtual::ListKind::List | nd_virtual::ListKind::Table(_))
            && theme.preset == Preset::Adwaita
            && !self.in_source_pane(node))
        .then_some(if props.narrow_inset { theme.spacing.narrow_list_gutter } else { theme.spacing.list_gutter });
        let fluent_rows = fluent && (props.inset || props.kind == nd_virtual::ListKind::List);
        let rest = if fluent_rows {
            look.subtle_hover
        } else if props.inset {
            theme.hover(self.top().background)
        } else {
            look.control_active
        };
        let emphasized = if props.inset {
            theme.preset == Preset::Adwaita && focus.ring(window) && !self.in_source_pane(node)
        } else {
            focus.focus.is_focused(window)
        };
        let mut selection = if emphasized && !fluent_rows { theme.selection } else { rest };
        let selection_radius = if fluent_rows
            || props.inset
            || (theme.preset == Preset::Adwaita && props.kind == nd_virtual::ListKind::Grid)
        {
            theme.radius.md
        } else {
            px(0.)
        };
        let sidebar = crate::virtual_list::SidebarSelection {
            adwaita: theme.preset == Preset::Adwaita,
            inset: gutter.map_or(if fluent { 4. } else { 6. }, Pixels::as_f32),
            fluent_pressed: fluent_rows.then_some(look.subtle_active),
        };
        let mut target = None;
        let is_table = matches!(props.kind, nd_virtual::ListKind::Table(_));
        let outer_cells =
            self.inset_cells.replace(gutter.is_some() || props.inset && is_table && theme.preset != Preset::Adwaita);
        let rows = node
            .children
            .iter()
            .filter_map(|c| {
                let tag = self
                    .nodes
                    .get(c)?
                    .props
                    .downcast_ref::<DivProps>()?
                    .scope
                    .as_ref()?
                    .get::<nd_virtual::RowTag>()?
                    .clone();
                let selected = props.selected.contains(&tag.row);
                let mut ink = None;
                if selected
                    && props.selection == nd_virtual::Selection::Single
                    && !props.own_highlight
                    && let Some((id, style)) = self.selection_target(*c)
                    && let Some(tile) = self.nodes[&id].parent
                {
                    let coverage = nd_adwaita::selection::Coverage::default();
                    selection = solid(style).unwrap_or(selection);
                    ink = Some(TileInk {
                        parent: tile,
                        fill: selection,
                        text: style.text.color,
                        coverage: coverage.clone(),
                    });
                    let index = self.nodes[&tile]
                        .parent
                        .and_then(|strip| self.nodes[&strip].children.iter().position(|&child| child == tile))
                        .unwrap_or_default();
                    target = Some(crate::virtual_list::SelectionTarget {
                        id,
                        index,
                        bounds: self.backend.bounds.clone(),
                        radius: style.corner_radii.top_left.map(|r| r.to_pixels(window.rem_size())),
                        coverage,
                    });
                }
                let fill = (selected && ink.is_none()).then_some(selection);
                let outer = self.tile_ink.replace(ink);
                let element = self.painted(*c, fill, None, "selected row", || {
                    if tag.expandable {
                        self.painted(*c, Some(self.top().text), None, "disclosure", || ());
                    }
                    self.node(*c, window, cx)
                });
                self.tile_ink.replace(outer);
                let element = if let Some(gutter) = gutter {
                    let padding = if props.kind == nd_virtual::ListKind::List { px(6.) } else { px(0.) };
                    div()
                        .w_full()
                        .px(gutter + padding)
                        .child(div().w_full().overflow_x_hidden().child(element))
                        .into_any_element()
                } else {
                    element
                };
                Some(crate::virtual_list::Row { tag, node: *c, element })
            })
            .collect();
        self.inset_cells.set(outer_cells);
        let header = match &props.kind {
            nd_virtual::ListKind::Table(columns) => {
                let caption =
                    (theme.preset == Preset::Adwaita).then(|| theme.text_styles[nd_theme::TextStyle::Caption1]);
                let (run, text) = match caption {
                    Some(style) => (Run::sized(style.size.as_f32()).weight(FontWeight::BOLD), theme.text.secondary),
                    None => (Run::BODY, self.top().text),
                };
                for column in columns {
                    self.text_run(id, &column.title, run, Some(text), None);
                }
                Some(crate::virtual_list::header(
                    columns,
                    &look,
                    text,
                    caption,
                    gutter.unwrap_or_default(),
                    emit.clone(),
                    self.wake.clone(),
                ))
            }
            _ => None,
        };
        // Half the selection's step: libadwaita lists hover at a twenty-fifth of the text
        // colour against the tenth they select at.
        let hover_color = if fluent_rows {
            rest
        } else if props.inset {
            rest.opacity(0.5)
        } else {
            theme.hover(self.top().background).opacity(0.6)
        };
        crate::virtual_list::VirtualList {
            node: id,
            props,
            rows,
            header,
            emit,
            wake: self.wake.clone(),
            presenters: self.backend.lists.clone(),
            backend: self.backend.clone(),
            scrollbar: crate::scrollbar::ScrollbarLook::of(&theme),
            window_id: self.window_id,
            selection_color: selection,
            card: crate::row_picture::CardLook { fill: theme.surface.base.into(), border: theme.accent.into() },
            selection_radius,
            target,
            time: self.time,
            reduce: self.backend.platform_reduce_motion() == Some(true),
            hover_color,
            sidebar,
            row_gutter: gutter.unwrap_or_default(),
            disclosure_color: self.top().text,
            edges: crate::scrollbar::adwaita_edge_colors(&theme),
            #[cfg(target_os = "linux")]
            dark: theme.is_dark(),
            focus,
            accent: theme.accent,
            on_accent: theme.text.on_accent,
            ring_color: control.look.focus_ring,
            ring_inner: control.look.focus_inner.filter(|_| fluent_rows),
            ring_radius: theme.radius.sm,
        }
        .into_any_element()
    }

    fn view(
        &self,
        id: NodeId,
        props: &DivProps,
        surface: Option<Hsla>,
        children: Vec<AnyElement>,
        window: &mut gpui::Window,
    ) -> AnyElement {
        if props.titlebar_insets {
            self.leaves_room(self.insets);
        }
        let mut style =
            if props.titlebar_insets { with_titlebar_insets(&props.style, self.insets) } else { props.style.clone() };
        if self.inset_cells.get()
            && let Some(cell) = props.scope.as_ref().and_then(|scope| scope.get::<nd_virtual::CellTag>())
        {
            let is_adwaita = self.theme().preset == Preset::Adwaita;
            let leading = if is_adwaita { crate::virtual_list::cell_leading(cell.0) } else { px(6.) };
            style.padding.left = Some(leading.into());
            style.padding.right = Some(px(6.).into());
        }
        if let Some(surface) = surface {
            style.background = Some(surface.into());
        }
        // Spelled out on every view, so text under a subtree scope takes the scope's colour.
        style.text.color = Some(self.top().text);
        let menu = props.scope.as_ref().and_then(|s| s.get::<SubtreeScope>()).is_some_and(|s| s.context_menu);
        let gestures = &self.backend.gestures;
        let last_bounds = self.backend.bounds.borrow().get(&id).copied();
        if let Some(row) = props.gestures.row_swipe.map(|_| last_bounds.map_or(0., |b| b.size.width)) {
            gestures.row_config(self.window_id, id, &props.gestures, row);
        }
        let mut children = children;
        if props.gestures.row_swipe.is_some_and(|swipe| swipe.act_at.is_some())
            && let Some(tag) = props.scope.as_ref().and_then(|s| s.get::<nd_virtual::RowTag>())
            && let Some(spec) = &tag.actions
        {
            let theme = self.theme();
            children.splice(0..0, crate::row_swipe::affordance(gestures, self.window_id, id, spec, &theme));
        }
        if props.reports_size {
            children.push(self.size_reporter(id));
        }
        let scrollbar = (props.gestures.scroll.any() && props.scrollbar_policy == nd_ui::ScrollbarPolicy::Automatic)
            .then(|| crate::scrollbar::ScrollbarLook::of(&self.theme()))
            .flatten();
        let children = if props.gestures.scroll.any() {
            // nd scrolls it (momentum, rubber band); GPUI only clips.
            gestures.register_scroll(self.window_id, id, &props.gestures, last_bounds);
            gestures.clear_content(id);
            for (axis, scrolls) in [
                (&mut style.overflow.x, props.gestures.scroll.horizontal),
                (&mut style.overflow.y, props.gestures.scroll.vertical),
            ] {
                if scrolls {
                    *axis = Some(gpui::Overflow::Hidden);
                }
            }
            let mut shifted: Vec<AnyElement> =
                children.into_iter().map(|c| gestures.shifted(self.window_id, id, c)).collect();
            if let (Some(look), Some(bounds)) = (scrollbar, last_bounds) {
                let scroll = props.gestures.scroll;
                for (axis, length, cross, enabled) in [
                    (gpui::Axis::Vertical, bounds.size.height, bounds.size.width, scroll.vertical),
                    (
                        gpui::Axis::Horizontal,
                        bounds.size.width,
                        bounds.size.height,
                        scroll.horizontal && look.adwaita(),
                    ),
                ] {
                    if !enabled {
                        continue;
                    }
                    let frame = crate::scrollbar::Frame {
                        backend: self.backend,
                        source: crate::scrollbar::Source::Gestures,
                        window: self.window_id,
                        node: id,
                        time: self.time,
                        axis,
                        length,
                        cross,
                        reduce_motion: self.backend.platform_reduce_motion() == Some(true),
                    };
                    if style.position.is_none() {
                        style.position = Some(gpui::Position::Relative);
                    }
                    shifted.extend(crate::scrollbar::indicator(look, frame, window));
                }
            }
            if props.gestures.scroll.vertical
                && let Some((offset, max)) = gestures.scroll_metrics(self.window_id, id)
            {
                let edges = crate::scrollbar::adwaita_edges(&self.theme(), offset.y, max.y);
                if !edges.is_empty() && style.position.is_none() {
                    style.position = Some(gpui::Position::Relative);
                }
                shifted.extend(edges);
            }
            #[cfg(target_os = "linux")]
            if let Some(glow) = self.overshoot(id, &style, window) {
                shifted.push(glow);
            }
            shifted
        } else {
            children
        };
        let x = if props.gestures.navigate && !props.gestures.swipe_page {
            gestures.navigation_offset(self.window_id, id)
        } else {
            0.
        };
        let children = if x != 0. {
            style.overflow.x = Some(gpui::Overflow::Hidden);
            children.into_iter().map(|child| crate::gestures::offset(child, gpui::point(px(x), px(0.)))).collect()
        } else {
            children
        };
        // A closing overlay and a drag's picture draw nodes that are gone or drawn elsewhere.
        let semantics = nd_ui::semantics::of_view(props).filter(|_| !self.ghost);
        let describe = |d: gpui::Stateful<gpui::Div>| match semantics.clone() {
            Some(sem) => {
                let (note, clicks) = (self.note(id), props.gestures.tap);
                crate::a11y::describe(d, id, sem, note, clicks, self.focus.as_ref(), self.backend)
            }
            None => d,
        };
        // A drawn scroll bar shows while the pointer moves over its view.
        let bar_activity = scrollbar
            .is_some_and(|look| look.adwaita() || props.gestures.scroll.vertical)
            .then(|| self.backend.scrollbars.clone());
        let used = props
            .tracks_use
            .then(|| UseTarget { emit: self.backend.state.borrow().events.emitter(id), wake: self.wake.clone() });
        if !props.drag_region {
            let mut d = div();
            d.style().refine(&style);
            if let Some(bars) = bar_activity {
                d = d.on_mouse_move(move |_: &gpui::MouseMoveEvent, window, _| {
                    if bars.pointer_moved(id) {
                        window.refresh();
                    }
                });
            }
            if let Some(hover) = props.hover.clone() {
                d = d.hover(move |mut s| {
                    s.refine(&hover);
                    s
                });
            }
            if menu {
                let emit = self.backend.state.borrow().events.emitter(id);
                let (wake, bounds) = (self.wake.clone(), self.backend.bounds.clone());
                d = d.on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, _, cx| {
                    let origin = bounds.borrow().get(&id).map_or(nd_core::Point::default(), |b| b.origin);
                    let (x, y) = (event.position.x.as_f32() - origin.x, event.position.y.as_f32() - origin.y);
                    crate::window_handle::keep(cx);
                    emit.emit(ContextMenuRequested { node: id, x, y });
                    wake(cx);
                    cx.stop_propagation();
                });
            }
            if props.active.is_some() {
                d = self.reports_presses(d, id);
            }
            if props.tracks_pointer {
                let emit = self.backend.state.borrow().events.emitter(id);
                let wake = self.wake.clone();
                d = d.on_mouse_move(move |_, _, cx| {
                    emit.emit(nd_ui::PointerMoved);
                    wake(cx);
                });
            }
            if let Some(used) = &used {
                d = d.capture_key_down(used.key()).child(used.layer());
            }
            if props.tracks_hover {
                let emit = self.backend.state.borrow().events.emitter(id);
                let wake = self.wake.clone();
                return self
                    .files_out(describe(d.id(ElementId::NamedInteger("hover".into(), id.0))), id, props)
                    .on_hover(move |hovered: &bool, _, cx| {
                        emit.emit(nd_ui::HoverChanged { hovered: *hovered });
                        wake(cx);
                    })
                    .children(children)
                    .into_any_element();
            }
            if semantics.is_some() || !props.files_out.is_empty() {
                let d = describe(d.id(ElementId::Integer(id.0)));
                return self.files_out(d, id, props).children(children).into_any_element();
            }
            return d.children(children).into_any_element();
        }
        let mut d = describe(div().id(ElementId::Integer(id.0)));
        d.style().refine(&style);
        let _ = window;
        let d = d.window_control_area(WindowControlArea::Drag);
        let d = match &used {
            Some(used) => d.capture_key_down(used.key()).child(used.layer()),
            None => d,
        };
        if crate::window_handle::applies(self.theme().preset) {
            return d
                .on_mouse_down(MouseButton::Left, crate::window_handle::press_bar)
                .children(children)
                .child(crate::window_handle::handle_of(Some(id)))
                .into_any_element();
        }
        d.on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            if event.click_count >= 2 {
                // macOS follows AppleActionOnDoubleClick; elsewhere a double click maximizes.
                if cfg!(target_os = "macos") { window.titlebar_double_click() } else { window.zoom_window() }
            } else {
                start_window_move(window);
            }
        })
        .on_scroll(pan_title_bar)
        .children(children)
        .into_any_element()
    }

    /// `d`, whose drag carries its files once it leaves the window (`Div::drag_out_files`).
    fn files_out(&self, d: gpui::Stateful<gpui::Div>, id: NodeId, props: &DivProps) -> gpui::Stateful<gpui::Div> {
        let (files, moves) = (&props.files_out, props.files_move_out);
        if files.is_empty() || self.ghost {
            return d;
        }
        let (handed, over) = (self.backend.files_handed.clone(), self.window_id);
        let (bounds, grab) = (self.backend.bounds.clone(), Rc::new(Cell::new(gpui::Point::default())));
        let held = grab.clone();
        d.on_drag(files.to_vec(), move |_, at, _, cx| {
            held.set(at);
            cx.new(|_| gpui::Empty)
        })
        .external_drag_payload(move |files: &Vec<std::path::PathBuf>, window, _| {
            let at = bounds.borrow().get(&id).map(|r| {
                let (origin, size) = (r.origin, r.size);
                Bounds::new(gpui::point(px(origin.x), px(origin.y)), gpui::size(px(size.width), px(size.height)))
            });
            let picture = at.and_then(|at| crate::row_picture::small(at, grab.get(), window));
            let entries = files.iter().map(|path| (path.clone(), path.is_dir()));
            let carried = gpui::FileDragPaths::new(entries).with_picture(picture).with_moves(moves);
            *handed.borrow_mut() = Some((over, crate::host::file_item(files, 0)));
            Some(gpui::ExternalDragPayload::Files(carried))
        })
    }

    /// Reports the div's laid-out size (`nd_ui::Resized`) when it changes, from a canvas filling
    /// it: GPUI lays the div out, so its size is known only at prepaint.
    /// `d` reporting presses on node `id` (`.active`): one going down, and its end when the
    /// button comes up anywhere or the pointer moves far enough to start a drag.
    fn reports_presses(&self, d: gpui::Div, id: NodeId) -> gpui::Div {
        let emit = self.backend.state.borrow().events.emitter(id);
        let (wake, presses) = (self.wake.clone(), self.backend.presses.clone());
        let press = move |at: Option<gpui::Point<gpui::Pixels>>, cx: &mut App| {
            let was = match at {
                Some(at) => presses.borrow_mut().insert(id, at).is_some(),
                None => presses.borrow_mut().remove(&id).is_some(),
            };
            if was != at.is_some() {
                emit.emit(nd_ui::PressChanged { pressed: at.is_some() });
                wake(cx);
            }
        };
        let (down, up, up_out, moved) = (press.clone(), press.clone(), press.clone(), press);
        let held = self.backend.presses.clone();
        d.on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| down(Some(event.position), cx))
            .on_mouse_up(MouseButton::Left, move |_, _, cx| up(None, cx))
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| up_out(None, cx))
            .on_mouse_move(move |event: &gpui::MouseMoveEvent, _, cx| {
                let from = held.borrow().get(&id).copied();
                if let Some(from) = from {
                    let (dx, dy) = ((event.position.x - from.x).as_f32(), (event.position.y - from.y).as_f32());
                    if event.pressed_button != Some(MouseButton::Left) || dx.hypot(dy) > PRESS_SLOP {
                        moved(None, cx);
                    }
                }
            })
    }

    fn size_reporter(&self, id: NodeId) -> AnyElement {
        let emit = self.backend.state.borrow().events.emitter(id);
        let (wake, reported) = (self.wake.clone(), self.backend.reported_sizes.clone());
        gpui::canvas(
            move |bounds, _, cx| {
                let laid = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
                if reported.borrow_mut().insert(id, laid) != Some(laid) {
                    emit.emit(nd_ui::Resized { width: laid.0, height: laid.1 });
                    wake(cx);
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    fn button(&self, id: NodeId, node: &Node, window: &mut gpui::Window, cx: &mut App) -> AnyElement {
        let props = GpuiBackend::button_label(&node.props);
        let emit = self.backend.state.borrow().events.emitter(id);
        let wake = self.wake.clone();
        let look = self.look();
        let theme = self.theme();
        // An icon-only button draws its glyph; one with no glyph here shows its tooltip. An
        // accent button with a circled icon (the composer's send) is the filled circle itself,
        // with the bare mark in it, as Messages draws it.
        let explicit = props.style.background.as_ref().and_then(|f| f.color()).and_then(|b| b.as_solid());
        let accent = props.variant == ButtonVariant::Accent || explicit.is_some();
        // A text size on an icon-only button sizes its glyph, as AppKit sizes a symbol from the
        // button's font: a player's play button over its skips.
        let icon = props.style.text.font_size.map_or(px(16.), |s| s.to_pixels(px(16.)));
        let button_icon = props.icon.as_deref().and_then(nd_icons::Icon::from_name);
        let glyph = button_icon.filter(|_| props.label.is_empty()).map(Glyph::of);
        let mark = glyph.filter(|_| accent).and_then(|g| g.bare_mark(icon, window.scale_factor()));
        let glyph = mark.or(glyph);
        let label = if props.label.is_empty() {
            props
                .tooltip
                .clone()
                .or_else(|| button_icon.map(|icon| icon.fallback().lucide().into()))
                .or_else(|| props.icon.clone())
                .unwrap_or_default()
        } else {
            props.label.clone()
        };
        let (fill, ink) = match explicit {
            Some(fill) => (fill, props.style.text.color.unwrap_or_else(|| readable_ink(fill))),
            None if accent => (theme.accent, theme.text.on_accent),
            None => (look.control, look.text),
        };
        // libadwaita's buttons: a tint of the text colour (nothing on a flat one), the accent for
        // the suggested action, the destructive colour over a tint of itself; no outline.
        let checked = props.checked == Some(true) && !accent;
        let kind = {
            use nd_adwaita::Button;
            let flat = matches!(props.bezel, Bezel::Borderless | Bezel::Plain);
            match props.variant {
                _ if checked && flat => Button::FlatChecked,
                _ if checked => Button::Checked,
                ButtonVariant::Accent | ButtonVariant::Primary => Button::Suggested,
                ButtonVariant::Destructive => Button::Destructive,
                _ if flat => Button::Flat,
                _ => Button::Regular,
            }
        };
        let adwaita = (theme.preset == nd_theme::Preset::Adwaita && explicit.is_none()).then(|| kind.fills(&theme));
        let (fill, ink) = adwaita.map_or((fill, ink), |a| (a.rest, a.ink));
        // A toggle that is on sits pressed in with an accent glyph, as WinUI's toggle states draw it.
        let (fill, ink) = if checked && adwaita.is_none() { (theme.pressed(fill), theme.accent) } else { (fill, ink) };
        let (fill, ink) = if props.enabled { (fill, ink) } else { (theme.disabled(fill), theme.text.tertiary) };
        // WinUI's Button: ControlFillColorDefault, Secondary and Tertiary inside an elevation
        // border, its accent button AccentFillColorDefault at 100, 90 and 80%.
        let fluent = (theme.preset == nd_theme::Preset::Fluent).then(|| crate::forms::FormLook::fluent(&theme));
        let fill = match &fluent {
            Some(f) if explicit.is_none() && !accent && props.enabled => f.fill,
            _ => fill,
        };
        // Pressed and disabled, WinUI drops the elevation row (the accent button its whole
        // border) and takes the text a step down; disabled, the fills are the Disabled ones.
        let settled = props.enabled && !self.backend.fades.pointer(id).pressed;
        let dark = theme.is_dark();
        let (fill, ink) = match &fluent {
            Some(_) if explicit.is_some() || settled => (fill, ink),
            Some(f) if !props.enabled => {
                let off = f.disabled(&theme);
                if accent { (off.accent, off.on_accent) } else { (off.fill, off.text) }
            }
            // TextOnAccentFillColorSecondary.
            Some(_) if accent => (fill, with_alpha(theme.text.on_accent, if dark { 0.5 } else { 0.7 })),
            Some(_) => (fill, theme.text.secondary),
            None => (fill, ink),
        };
        // Borderless: no bezel until the pointer is over it.
        let flat = matches!(props.bezel, Bezel::Borderless | Bezel::Plain);
        let bezel = !flat || accent || adwaita.is_some();
        let rest = (bezel || checked).then_some(fill);
        self.painted(id, rest, None, "button", || {
            if glyph.is_some() {
                self.record_marks(
                    id,
                    vec![crate::nav::Mark { label: label.to_string(), color: ink, under: vec![], text: None }],
                );
            } else {
                self.text_run(id, &label, Run::BODY, Some(ink), None);
            }
        });
        let mut button = div()
            .id(ElementId::Integer(id.0))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .when_some(props.checked, |d, on| d.aria_toggled(crate::a11y::toggled(on)))
            .flex()
            .items_center()
            .justify_center()
            // The look's control radius: WinUI rounds a button at 4 px, libadwaita at 9.
            .rounded(theme.radius.md)
            .text_color(ink)
            // The press stays with the button: inside a drag region it never starts a window
            // move, and a list row under it is not picked. Blocking the mouse instead would
            // unhover every ancestor, and a row that shows its close button only while hovered
            // would take the button away under the pointer.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        // A labelled button with an icon leads with it, as libadwaita's button content does.
        let leading = button_icon.filter(|_| !props.label.is_empty()).map(Glyph::of);
        button = match (glyph, leading) {
            (glyph, leading) if adwaita.is_some() => {
                let face = match (glyph, leading) {
                    (Some(g), _) => nd_adwaita::button::Face::Icon(g, icon),
                    (None, Some(g)) => nd_adwaita::button::Face::Leading(g, label),
                    (None, None) => nd_adwaita::button::Face::Label(label),
                };
                nd_adwaita::button::face(button, face, ink, theme.control.regular, self.selection_time())
            }
            (Some(g), _) if fluent.is_some() => {
                button.size(theme.control.regular).child(crate::forms::glyph::glyph(g, icon, ink, px(1.5)))
            }
            (Some(g), _) => button.size(px(28.)).child(crate::forms::glyph::glyph(g, icon, ink, px(1.75))),
            (None, Some(g)) => button
                .gap(px(6.))
                .pl(px(10.))
                .pr(px(12.))
                .py(px(4.))
                .min_h(if fluent.is_some() { px(32.) } else { px(0.) })
                .child(crate::forms::glyph::glyph(g, px(16.), ink, px(1.75)))
                .child(label),
            // WinUI's ButtonPadding (11, 5, 11, 6) inside a 1 px border, 32 px tall.
            (None, None) if fluent.is_some() => button.px(px(11.)).min_h(px(32.)).child(label),
            (None, None) => button.px(px(12.)).py(px(4.)).child(label),
        };
        let circle = props.bezel == Bezel::Circle || mark.is_some();
        // The elevation edge follows the button's outline, which a circle rounds fully.
        let edge_radius = if circle { px(999.) } else { theme.radius.md };
        if bezel {
            button = match &fluent {
                Some(f) => fluent_bezel(button, f, accent, settled, fill, edge_radius, dark),
                // libadwaita's buttons have no border.
                None if adwaita.is_some() => button.bg(fill),
                None => button.border_1().border_color(look.border).bg(fill),
            };
        } else if checked {
            button = button.bg(fill);
        }
        if circle {
            button = button.rounded_full();
        }
        let mut button = crate::forms::with_style(button, &props.style);
        if matches!(theme.preset, Preset::Adwaita | Preset::Fluent)
            && let Some(text) = props.tooltip.clone()
        {
            button = crate::overlay::hover_tip(button, &theme, text);
        }
        if fluent.is_some() {
            let (ctl, _) = self.ctl(id, props.enabled, window, cx, || ());
            if ctl.ring() {
                button = button.child(crate::forms::toggle::focus_visual(ctl.look, edge_radius));
            }
            if props.enabled {
                button = crate::forms::toggle::pressable(button, &ctl)
                    .capture_any_mouse_down(|_, window, _| window.prevent_default());
            } else {
                self.backend.fades.forget(id);
            }
        }
        let note = self.note(id);
        if !props.enabled {
            return crate::a11y::noted(button, note.as_ref(), true).into_any_element();
        }
        button = crate::a11y::noted(button, note.as_ref(), false);
        // libadwaita's buttons are tab stops with a 2 px outline. A click
        // leaves the keyboard focus where it was, so pressing a toolbar button never pulls it
        // out of a text field.
        if adwaita.is_some() {
            let (ctl, _) = self.ctl(id, true, window, cx, || ());
            if ctl.focused {
                let radius = if circle { px(17.) } else { theme.radius.md };
                button = button.child(nd_adwaita::button::focus_ring(&ctl.look, kind, radius));
            }
            button = button.track_focus(ctl.focus()).capture_any_mouse_down(|_, window, _| window.prevent_default());
        }
        // Rest, hover and pressed fills fade into each other at the look's own speed (WinUI's
        // 83 ms), or switch at once when the OS has animations off.
        let (hover, active) = match (&fluent, adwaita) {
            (Some(f), _) if explicit.is_none() && accent => (f.accent_hover, f.accent_active),
            // SubtleButton: SubtleFillColorSecondary and Tertiary.
            (Some(f), _) if explicit.is_none() && !bezel => (f.subtle_hover, f.subtle_active),
            (Some(f), _) if explicit.is_none() => (f.fill_hover, f.fill_active),
            (_, Some(a)) => (a.hover, a.active),
            _ => (theme.hover(fill), theme.pressed(fill)),
        };
        let duration =
            if self.backend.platform_reduce_motion() == Some(true) { 0. } else { theme.motion.fast.as_secs_f64() };
        let curve = if adwaita.is_some() { nd_adwaita::ease::OUT_QUAD } else { nd_adwaita::ease::LINEAR };
        let fades = self.backend.fades.clone();
        let pointer = fades.pointer(id);
        let rest = if bezel || checked { fill } else { with_alpha(fill, 0.) };
        let target = if pointer.pressed {
            active
        } else if pointer.hovered {
            hover
        } else {
            rest
        };
        let (shown, moving) = fades.sample(id, target, self.time, duration, curve);
        if moving {
            window.request_animation_frame();
        }
        let (on_hover, on_down, on_up, on_up_out) = (fades.clone(), fades.clone(), fades.clone(), fades);
        let (invoker, window_id) = (self.backend.invoker.clone(), self.window_id);
        button
            .bg(shown)
            .on_hover(move |hovered, window, _| {
                on_hover.set_pointer(id, |p| p.hovered = *hovered);
                window.refresh();
            })
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                on_down.set_pointer(id, |p| p.pressed = true);
                window.refresh();
            })
            .on_mouse_up(gpui::MouseButton::Left, move |_, window, _| {
                on_up.set_pointer(id, |p| p.pressed = false);
                window.refresh();
            })
            .on_mouse_up_out(gpui::MouseButton::Left, move |_, window, _| {
                on_up_out.set_pointer(id, |p| p.pressed = false);
                window.refresh();
            })
            .on_click(move |_, _, cx| {
                invoker.borrow_mut().insert(window_id, id);
                emit.emit(ClickEvent);
                wake(cx);
            })
            .into_any_element()
    }

    /// The OS's own controls where it draws them (macOS traffic lights, server decorations);
    /// drawn buttons only under client-side decorations, for the actions the compositor offers.
    fn window_controls(&self, node: &Node, props: &WindowControlsProps, window: &mut gpui::Window) -> AnyElement {
        self.placed_controls.set(true);
        if !self.in_panel.get() {
            self.owns_title_row.set(true);
        }
        let parent = |node: &Node| node.parent.and_then(|id| self.nodes.get(&id));
        let in_title_row = std::iter::successors(parent(node), |n| parent(n)).any(crate::window_tabs::is_title_row);
        let cx = ChromeContext {
            window: self.window_id,
            at: props.at,
            embedded: props.embedded,
            look: self.look(),
            leading: self.look(),
            in_title_row,
            fills_title_row: parent(node).is_some_and(crate::window_tabs::is_title_row),
        };
        if let Some(custom) = self.hooks.window_controls(&cx, window) {
            return custom;
        }
        #[cfg(target_os = "macos")]
        if let Some(at) = props.at {
            window.set_traffic_light_position(gpui::point(px(at.x), px(at.y)));
        }
        match window.window_decorations() {
            Decorations::Server => div().absolute().into_any_element(),
            Decorations::Client { .. } if cfg!(target_os = "macos") => div().absolute().into_any_element(),
            Decorations::Client { .. } => drawn_controls(&cx, window),
        }
    }
}

/// Minimize, maximize and close at the window's trailing top corner, each only when the window
/// manager offers it. The OS lanes replace these through [`OsHooks::window_controls`].
pub fn drawn_controls(cx: &ChromeContext, window: &gpui::Window) -> AnyElement {
    let offered = window.window_controls();
    let look = cx.look;
    let button = |name: &'static str, glyph: &'static str, area: WindowControlArea, hover: Hsla| {
        div()
            .id(name)
            .role(gpui::Role::Button)
            .aria_label(name)
            .w(px(CONTROL_WIDTH))
            .h(px(CONTROL_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .window_control_area(area)
            .hover(move |s| s.bg(hover))
            .occlude()
            .child(glyph)
    };
    let mut row = div().absolute().top_0().right_0().flex().flex_row().text_color(look.text);
    if offered.minimize {
        row = row.child(
            button("minimize", "\u{2212}", WindowControlArea::Min, look.control_hover)
                .on_click(|_, window, _| window.minimize_window()),
        );
    }
    if offered.maximize {
        row = row.child(
            button("maximize", "\u{25a1}", WindowControlArea::Max, look.control_hover)
                .on_click(|_, window, _| window.zoom_window()),
        );
    }
    row.child(
        button("close", "\u{00d7}", WindowControlArea::Close, look.close_hover)
            .on_click(|_, window, cx| crate::window_tabs::user_close(window, cx)),
    )
    .into_any_element()
}

pub const CONTROL_WIDTH: f32 = 46.;
pub const CONTROL_HEIGHT: f32 = 32.;

/// A press on a title bar: it moves the window, and the second of a double click zooms it.
pub(crate) fn press_title_bar(event: &gpui::MouseDownEvent, window: &mut gpui::Window, cx: &mut App) {
    cx.stop_propagation();
    if event.click_count >= 2 {
        window.zoom_window();
    } else {
        start_window_move(window);
    }
}

/// A finger dragged over a title bar moves the window.
pub(crate) fn pan_title_bar(event: &gpui::ScrollEvent, window: &mut gpui::Window, cx: &mut App) {
    if crate::window_handle::finger_drags(event) {
        cx.stop_propagation();
        start_window_move(window);
    }
}

/// The OS move a drag region starts. `ND_DIAG_WINDOW=1` prints `nd: window move` once the request
/// is out, so a tier 3 test moves the pointer only after the compositor can follow it.
pub(crate) fn start_window_move(window: &mut gpui::Window) {
    window.start_window_move();
    report_window_move();
}

pub(crate) fn report_window_move() {
    if std::env::var_os("ND_DIAG_WINDOW").is_some_and(|v| v == "1") {
        eprintln!("nd: window move");
    }
}

fn same(a: Rect, b: Rect) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 0.5;
    near(a.origin.x, b.origin.x)
        && near(a.origin.y, b.origin.y)
        && near(a.size.width, b.size.width)
        && near(a.size.height, b.size.height)
}

/// White or black, whichever reads better on `fill`.
fn readable_ink(fill: Hsla) -> Hsla {
    use nd_gpui::gpui::{black, white};
    use nd_theme::color::contrast;
    if contrast(white(), fill) >= contrast(black(), fill) { white() } else { black() }
}

/// A Fluent bezel button's fill and outline. AccentButton: ControlStrokeColorOnAccentDefault,
/// with ControlStrokeColorOnAccentSecondary on the bottom row in its place; the standard button:
/// its stroke and elevation row. `settled` (not pressed) shows the rows.
pub(crate) fn fluent_bezel(
    button: gpui::Stateful<gpui::Div>,
    f: &crate::forms::FormLook,
    accent: bool,
    settled: bool,
    fill: gpui::Hsla,
    radius: gpui::Pixels,
    dark: bool,
) -> gpui::Stateful<gpui::Div> {
    let button = button.relative().border_1().bg(fill);
    if !accent {
        return button
            .border_color(f.border)
            .children(settled.then(|| crate::forms::toggle::elevation_edge(*f, radius)).flatten());
    }
    let button = button.border_color(gpui::transparent_black());
    if !settled {
        return button;
    }
    // GPUI draws a div's own border over its children, so the ring is a child, open at the
    // bottom for the row.
    let shade = with_alpha(gpui::black(), if dark { 0.137 } else { 0.4 });
    let mut edged = *f;
    edged.elevation = Some(crate::forms::Elevation { stroke: shade, top: false });
    // Nothing under the row: the button's own border is clear.
    edged.base.border = gpui::transparent_black();
    let ring = div()
        .absolute()
        .top(px(-1.))
        .left(px(-1.))
        .right(px(-1.))
        .bottom(px(-1.))
        .rounded(radius)
        .border_t_1()
        .border_l_1()
        .border_r_1()
        .border_color(with_alpha(gpui::white(), 0.078));
    button.child(ring).children(crate::forms::toggle::elevation_edge(edged, radius))
}

/// WinUI's ToolTip (ToolTip_themeresources.xaml): Caption text in 9,6,9,8 of padding, at most
/// 320 wide, on the control radius with the flyout stroke and [`TIP_SHADOW`].
#[derive(Clone)]
pub(crate) struct FluentTip {
    pointer: Option<gpui::Point<Pixels>>,
    text: gpui::SharedString,
    look: crate::forms::FormLook,
    family: gpui::SharedString,
}

/// The y offset and blur of the shadow under a WinUI tooltip, in the flyout shadow's colour:
/// its popup casts a tighter one than a flyout, about 4 px at the sides, measured in the WinUI 3
/// Gallery.
pub(crate) const TIP_SHADOW: (gpui::Pixels, gpui::Pixels) = (px(2.), px(3.));

impl FluentTip {
    pub(crate) fn at_pointer(mut self, pointer: gpui::Point<Pixels>) -> Self {
        self.pointer = Some(pointer);
        self
    }

    /// A tooltip on the theme's overlay surface, for drawn controls that show one on hover.
    pub(crate) fn of(theme: &nd_theme::Theme, text: gpui::SharedString) -> Self {
        let look = crate::forms::FormLook::fluent(theme);
        Self { pointer: None, text, look, family: theme.fonts.body.family.clone() }
    }
}

impl gpui::Render for FluentTip {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        crate::occlusion::follow_frames(cx);
        let margin = window.client_inset().unwrap_or_default() + px(6.);
        let viewport = window.viewport_size();
        let label = div()
            .max_w(px(320.))
            .when(self.pointer.is_some(), |d| {
                d.max_w(px(320.).min((viewport.width - margin * 2.).max(px(0.))))
                    .max_h((viewport.height - margin * 2.).max(px(0.)))
                    .overflow_hidden()
            })
            .px(px(9.))
            .pt(px(6.))
            .pb(px(8.))
            .rounded(px(4.))
            .border_1()
            .border_color(self.look.popover_stroke)
            .shadow(vec![gpui::BoxShadow {
                color: self.look.popover_shadow.0,
                offset: gpui::point(px(0.), TIP_SHADOW.0),
                blur_radius: TIP_SHADOW.1,
                spread_radius: px(0.),
                inset: false,
            }])
            .font_family(self.family.clone())
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(self.look.text)
            .child(self.text.clone());
        let Some(pointer) = self.pointer else { return label.bg(self.look.popover).into_any_element() };
        let label = self.look.flyout_surface(label);
        let label = crate::overlay::flyout_enter(label, "nd-tooltip", cx.reduce_motion());
        crate::overlay::anchored_tip(label, crate::overlay::TipAnchor::Pointer(pointer), viewport, margin)
            .into_any_element()
    }
}

#[cfg(test)]
mod drop_mark_tests {
    use super::{DropMark, MarkDrawn, Point};

    fn mark(on: Option<&str>, index: usize, drawn: MarkDrawn) -> DropMark {
        let slot = nd_ui::DropSlot { parent: None, index, on: on.map(|on| on.to_owned().into()) };
        DropMark { slot, at: Point { x: 40., y: 60. }, drawn }
    }

    #[test]
    fn a_line_gives_way_to_a_folder_that_came_under_the_pointer() {
        let near = Point { x: 40., y: 63. };
        let (line, folder) = (mark(None, 2, MarkDrawn::Line), mark(Some("a"), 2, MarkDrawn::Outline));
        assert!(!line.holds(near, Some(&folder)));
        assert!(line.holds(near, Some(&mark(None, 3, MarkDrawn::Line))), "the pointer strayed a little");
        assert!(line.holds(near, None));
        assert!(folder.holds(near, Some(&line)), "the outline is what the screen showed");
    }

    #[test]
    fn a_mark_that_draws_nothing_holds_no_drop() {
        let space = mark(None, 9, MarkDrawn::Nothing);
        assert!(!space.holds(space.at, None));
        assert!(!space.holds(space.at, Some(&space.clone())));
    }
}
