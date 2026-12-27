//! The retained tree and the reconciler (ARCHITECTURE.md 3.7, 3.14).
//!
//! One `Tree` per window. A frame re-renders only the views notified since the last one, top
//! down, and reconciles each view's output against its own retained subtree: children match by
//! identity, props compare with `PartialEq`, handlers swap without a backend call. A view's
//! output is spliced into its parent's native children, so views add no native node or layout
//! box of their own. Ops go into one transaction per window per frame, with layout inside it.

use std::any::TypeId;
use std::collections::{HashMap, HashSet};
use std::mem;
use std::rc::Rc;

use nd_core::{NodeId, Rect, Size, WindowId};
use nd_gpui::gpui::{
    AbsoluteLength, KeyBinding, Length, Position, Refineable, SharedString, StyleRefinement, Visibility, px,
};
use nd_gpui::taffy::{self, TaffyTree, prelude::TaffyMaxContent};

use crate::animation::{self, Animation, MotionSpec, MotionState, MotionTokens, Pose, Transform, Values};
use crate::app::{AnyView, App, EntityId};
use crate::backend::{AvailableSpace, Backend, BoundaryInsets, Constraint, DropTarget, NodeKind, Props, PropsPatch};
use crate::canvas::{self, CanvasProps, PaintFn};
use crate::dispatch::DispatchTree;
use crate::element::{AnyElement, DispatchProps, DivProps, Element, Handler, HeroPart, Key, NodeElement, RootProps};
use crate::layout::{to_taffy, with_titlebar_insets};
use crate::overlay::{Modality, OverlayProps, is_overlay};
use crate::transaction::{MeasureCache, Op, Transaction};
use crate::window::{TitlebarInsets, Window};
use nd_gpui::layout::MinMax;

/// Frames a mounting hero waits for its own frame before it rises into place instead.
const HERO_WAIT_FRAMES: u32 = 4;
/// How far below its place a hero with no source on screen starts as it fades in, in points.
const HERO_RISE: f64 = 16.;
/// The scale a hero going back with no source on screen shrinks to as it fades out.
const HERO_SHRINK: f64 = 0.95;
/// The share of its flight, nearest a fallback, over which a hero fades out as it lands there
/// (and in as it leaves it).
const HERO_FALLBACK_FADE: f64 = 0.4;
/// How far a hero's source must move, in points, before a hero going back follows it.
const HERO_FOLLOW: f32 = 0.5;

mod semantic_walk;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SlotKind {
    Node(NodeKind),
    View(TypeId),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Ident {
    kind: SlotKind,
    key: Key,
    occurrence: u32,
}

/// A child position in the element tree: a native node, or a view whose output sits there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Node(NodeId),
    View(EntityId),
}

/// The handlers of nodes that are gone, for the events they have on their way.
pub(crate) type LastHandlers = Vec<(NodeId, TypeId, Handler)>;

struct RNode {
    ident: Ident,
    props: Props,
    layout: StyleRefinement,
    measured: bool,
    /// Element children, views included.
    slots: Vec<Slot>,
    /// Native children as the backend has them: `slots` with views flattened to their roots.
    native: Vec<NodeId>,
    handlers: Vec<(TypeId, Handler)>,
    last: Vec<TypeId>,
    dispatch: DispatchProps,
    taffy: taffy::NodeId,
    frame: Option<Rect>,
    /// The native node it is a child of.
    parent: Option<NodeId>,
    /// Created this frame; its own children are not inserted yet.
    fresh: bool,
    /// The box a native layout container gives this node (3.15 layout boundaries); its own
    /// style's position and size are replaced by it.
    boundary: Option<Boundary>,
    /// A `div` that animates: its motions and what its element last asked for. `props` and
    /// `layout` above are what is presented.
    motion: Option<Animated>,
    /// A canvas's paint closure; its props hold what it painted, for the size they name.
    paint: Option<PaintFn>,
    drag: crate::drag::DragSpec,
}

/// The size a canvas lays out at before its first frame: its style's, when given in points.
fn styled_size(layout: &StyleRefinement) -> (f32, f32) {
    let v = animation::values(layout, &Transform::default());
    (v[4].unwrap_or(0.) as f32, v[5].unwrap_or(0.) as f32)
}

/// See [`RNode::motion`].
struct Animated {
    state: MotionState,
    props: Props,
    layout: StyleRefinement,
    /// The pose it leaves to when its element is gone (`.exit_to`).
    exit: Option<Pose>,
    /// How it glides when layout moves it (`.animate_layout`), resolved.
    flip: Option<Animation>,
    /// Laid out since it asked to glide. Only a later move glides: the first layout that sees
    /// the request places it, as the first layout after mounting does.
    laid_out: bool,
}

/// A div's props and layout with `values` presented in place of its own.
fn present_div(props: &Props, layout: &StyleRefinement, values: &Values) -> (Props, StyleRefinement) {
    let mut div = props.downcast_ref::<DivProps>().expect("only divs animate").clone();
    animation::present(&mut div.style, &mut div.transform, values);
    let mut layout = layout.clone();
    animation::present(&mut layout, &mut Transform::default(), values);
    (Rc::new(div), layout)
}

/// A div's props and layout as it shows now: its group hover style while a group lights it,
/// its active pose while a press on it is held, and on its source's frame while a hero goes
/// back.
fn shown(
    lit: &HashSet<NodeId>,
    pressed: &HashSet<NodeId>,
    away: Option<&Values>,
    id: NodeId,
    props: &Props,
    layout: &StyleRefinement,
) -> (Props, StyleRefinement) {
    let Some(div) = props.downcast_ref::<DivProps>() else { return (props.clone(), layout.clone()) };
    let hover = div.group_hover.as_ref().filter(|_| lit.contains(&id)).map(|(_, s)| s);
    let active = div.active.filter(|_| pressed.contains(&id));
    if hover.is_none() && active.is_none() && away.is_none() {
        return (props.clone(), layout.clone());
    }
    let mut div = div.clone();
    let mut layout = layout.clone();
    if let Some(style) = hover {
        div.style.refine(style);
        layout.refine(style);
    }
    if let Some(pose) = active {
        if let Some(o) = pose.opacity {
            div.style.opacity = Some(o);
            layout.opacity = Some(o);
        }
        if let Some(offset) = pose.offset {
            div.transform.offset = offset;
        }
        if let Some(scale) = pose.scale {
            div.transform.scale = scale;
        }
    }
    if let Some(values) = away {
        animation::present(&mut div.style, &mut div.transform, values);
        animation::present(&mut layout, &mut Transform::default(), values);
    }
    (Rc::new(div), layout)
}

/// The left and top border widths of a style, in points: an absolute child's insets start
/// inside them.
fn border_of(style: &StyleRefinement) -> (f32, f32) {
    let points = |l: Option<AbsoluteLength>| match l {
        Some(AbsoluteLength::Pixels(p)) => p.as_f32(),
        _ => 0.,
    };
    (points(style.border_widths.left), points(style.border_widths.top))
}

/// `style` taken out of its parent's flow and held at `at`, a box in the parent's padding box.
fn pinned(style: &StyleRefinement, at: Rect) -> StyleRefinement {
    let mut style = style.clone();
    style.position = Some(Position::Absolute);
    style.inset.left = Some(px(at.origin.x).into());
    style.inset.top = Some(px(at.origin.y).into());
    style.inset.right = Some(Length::Auto);
    style.inset.bottom = Some(Length::Auto);
    for margin in [&mut style.margin.left, &mut style.margin.top, &mut style.margin.right, &mut style.margin.bottom] {
        *margin = Some(px(0.).into());
    }
    style.size.width = Some(px(at.size.width).into());
    style.size.height = Some(px(at.size.height).into());
    style.min_size = Default::default();
    style.max_size = Default::default();
    style
}

/// Whether a node keeps its layout box and shows nothing.
fn invisible(props: &Props) -> bool {
    props.downcast_ref::<DivProps>().is_some_and(|d| d.style.visibility == Some(Visibility::Hidden))
}

/// A div's props drawn fully transparent, its layout untouched.
fn hidden(props: &Props) -> Props {
    let mut div = props.downcast_ref::<DivProps>().expect("div").clone();
    div.style.opacity = Some(0.);
    Rc::new(div)
}

/// The values that put an element whose frame at rest is `home` (with `targets` there) onto
/// `source`: its size when given in points, else a scale about its centre, and the source's
/// `look`.
fn pose_on(targets: &Values, source: Rect, home: Rect, look: &Values) -> Values {
    let mut out = *look;
    let (ox, oy) = (targets[1].unwrap_or(0.), targets[2].unwrap_or(0.));
    if targets[4].is_some() && targets[5].is_some() {
        out[1] = Some(ox + f64::from(source.origin.x - home.origin.x));
        out[2] = Some(oy + f64::from(source.origin.y - home.origin.y));
        out[4] = Some(f64::from(source.size.width));
        out[5] = Some(f64::from(source.size.height));
    } else {
        let centre = |r: Rect| (r.origin.x + r.size.width / 2., r.origin.y + r.size.height / 2.);
        let (s, h) = (centre(source), centre(home));
        out[1] = Some(ox + f64::from(s.0 - h.0));
        out[2] = Some(oy + f64::from(s.1 - h.1));
        out[3] = Some(f64::from(source.size.width / home.size.width));
    }
    out
}

/// Where a hero's source is now.
#[derive(Clone, Copy, Debug)]
enum Source {
    /// Node `node`, the first of the hero's keys mounted and not on its way out, laid out at
    /// `rect`; `fallback` when it is not the hero's own key.
    At { node: NodeId, rect: Rect, fallback: bool },
    /// Mounted but not laid out yet: on a backend that lays out as it paints, until its first
    /// paint.
    Unmeasured,
    /// Not on screen.
    Gone,
}

/// A hero going back: the source node it lands on, at `rect` when last looked at, and the
/// hero's frame at home.
#[derive(Clone, Copy, Debug)]
struct Onto {
    node: NodeId,
    rect: Rect,
    home: Rect,
}

/// Whether `a` and `b` differ by more than [`HERO_FOLLOW`] in any edge.
fn moved(a: Rect, b: Rect) -> bool {
    [a.origin.x - b.origin.x, a.origin.y - b.origin.y, a.size.width - b.size.width, a.size.height - b.size.height]
        .iter()
        .any(|d| d.abs() > HERO_FOLLOW)
}

/// A hero in flight: the sizes its parts keep, inside its source's border and inside its own
/// at home.
#[derive(Clone, Copy, Debug)]
struct Flight {
    source: Size,
    home: Size,
}

/// `frame`'s size inside a border `border` points wide.
fn inside(frame: Rect, border: (f32, f32)) -> Size {
    Size { width: (frame.size.width - 2. * border.0).max(0.), height: (frame.size.height - 2. * border.1).max(0.) }
}

/// The border a hero's look draws, as (left, top) like [`border_of`].
fn look_border(look: &Values) -> (f32, f32) {
    let w = look[animation::BORDER].unwrap_or(0.) as f32;
    (w, w)
}

struct ViewSlot {
    view: AnyView,
    ident: Ident,
    root: Option<Slot>,
    /// The native node the view's output is inserted into.
    parent: NodeId,
    /// Views above it; dirty views render shallowest first.
    depth: u32,
}

/// A mounted view's retained subtree, lifted out of one window's tree for another to adopt.
pub(crate) struct Lifted {
    top: EntityId,
    /// Its root is still attached in the window it left.
    attached: bool,
    /// The lifted view first, then the views under it.
    views: Vec<(EntityId, ViewSlot)>,
    nodes: Vec<(NodeId, RNode)>,
    overlays: Vec<NodeId>,
}

/// The nodes of a tree whose dispatch tree runs listeners.
pub(crate) struct Lent {
    pub window: WindowId,
    root: NodeId,
    nodes: HashMap<NodeId, RNode>,
}

impl Lent {
    pub fn keyed(&self, id: &str) -> Option<(NodeId, Option<nd_core::Rect>)> {
        keyed(self.root, &self.nodes, id)
    }
}

fn keyed(root: NodeId, nodes: &HashMap<NodeId, RNode>, id: &str) -> Option<(NodeId, Option<nd_core::Rect>)> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let node = &nodes[&n];
        if matches!(&node.ident.key, Key::Id(k) if k.as_ref() == id) {
            return Some((n, node.frame));
        }
        stack.extend(node.native.iter().rev().copied());
    }
    None
}

pub(crate) struct Tree {
    window: WindowId,
    root: NodeId,
    root_view: AnyView,
    nodes: HashMap<NodeId, RNode>,
    views: HashMap<EntityId, ViewSlot>,
    taffy: TaffyTree<NodeId>,
    tx: Transaction,
    needs_layout: bool,
    insets: TitlebarInsets,
    /// Views placed in this frame's output so far; a second placement is a render bug.
    placed: HashSet<EntityId>,
    /// Views whose old position is gone this frame. They keep their nodes until the frame ends,
    /// so a view that moved to a parent reconciled later is adopted there, not rebuilt.
    orphans: Vec<EntityId>,
    /// Orphans kept, detached, until every window drew this frame, so another window can adopt
    /// them with their native nodes (a view moved between windows never rebuilds, so a web view
    /// in it never reloads). Only while the app has more than one window.
    parked: Vec<EntityId>,
    /// The app frame this tree last drew in.
    drawn_in: u64,
    /// Views rendered in this frame, mounted or re-rendered. One that notifies itself while
    /// rendering stays dirty for the next frame instead of rendering again in this one.
    rendered: HashSet<EntityId>,
    /// Mirrors the native nodes as the backend has them, with each node's key context and
    /// action listeners.
    /// Nodes that emitted an event since the last frame (see [`Op::Reaffirm`]).
    pub(crate) reaffirm: HashSet<NodeId>,
    /// Kept until the queue of events is empty.
    pub(crate) gone: LastHandlers,
    pub(crate) dispatch: DispatchTree<App>,
    /// Open overlays, oldest first. Their focus (save, trap, restore, Escape) is the dispatch
    /// tree's focus scopes; this list serves app deactivation.
    overlays: Vec<NodeId>,
    /// Nodes with a motion in flight; the window needs frames while there are any.
    animating: HashSet<NodeId>,
    /// The motion [`Tree::animate`] built for the node being mounted or reconciled.
    pending_motion: Option<Animated>,
    /// Hover groups the pointer is over, and the nodes under them that take their
    /// `group_hover` style.
    hovered_groups: HashSet<NodeId>,
    lit: HashSet<NodeId>,
    /// Nodes with an `.active` pose a press is held on.
    pressed: HashSet<NodeId>,
    /// Heroes mounted this frame, hidden until their frame is known and they can start from
    /// their source's.
    heroes_pending: Vec<NodeId>,
    heroes_still_pending: Vec<NodeId>,
    /// Frames each pending hero has waited for its own frame.
    hero_waits: HashMap<NodeId, u32>,
    /// Heroes asked to go back whose destination is not worked out yet, and the values that
    /// put the ones going back on their source's frame.
    away_pending: Vec<NodeId>,
    hero_away: HashMap<NodeId, Values>,
    /// A hero's frame at rest, for going back from mid-flight.
    hero_home: HashMap<NodeId, Rect>,
    /// Heroes going back onto a source, which they follow until they are home again.
    hero_onto: HashMap<NodeId, Onto>,
    /// Heroes whose flight is to or from a fallback ([`crate::Div::hero_fallback`]): their
    /// source's content stays hidden.
    hero_fallback: HashSet<NodeId>,
    /// Heroes in flight between a source and home.
    flights: HashMap<NodeId, Flight>,
    /// Nodes that are part of a hero (`.hero_part`), with the props and layout they show of
    /// their own; [`Tree::follow_heroes`] presents them.
    parts: HashMap<NodeId, (Props, StyleRefinement)>,
    /// Nodes that report their size, laid out at a new one this frame.
    resized: Vec<(NodeId, Size)>,
    /// Nodes whose element is gone, still drawn while their exit pose plays. They stay in
    /// their parent's slots, so the same element coming back takes them up again.
    retired: HashSet<NodeId>,
    /// Retired nodes and everything in them: no handler hears them.
    inert: HashSet<NodeId>,
    /// Where a backend that lays out as it paints last laid out each node with a layout
    /// animation, within its parent.
    painted_at: HashMap<NodeId, (f32, f32)>,
    /// That backend painted a transaction since: the next frame reads the painted frames.
    layout_check: bool,
}

fn idents(elements: &[AnyElement]) -> Vec<Ident> {
    let mut seen: HashMap<(SlotKind, Key), u32> = HashMap::new();
    elements
        .iter()
        .map(|el| {
            let (kind, key) = match &el.0 {
                Element::Node(n) => (SlotKind::Node(n.kind), n.key.clone()),
                Element::View(v) => (SlotKind::View(v.view_type()), Key::Entity(v.entity_id())),
                Element::Deferred(_) => unreachable!("deferred elements are built before matching"),
            };
            let count = seen.entry((kind, key.clone())).or_default();
            let occurrence = *count;
            *count += 1;
            Ident { kind, key, occurrence }
        })
        .collect()
}

/// What a native layout container gives a child node.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Boundary {
    /// A fixed box, with edges kept clear inside it.
    Box(Size, BoundaryInsets),
    /// A fixed width; the height is the content's (a row a native list hosts).
    Width(f32),
}

/// The node's own style, or, inside a native layout container, that style pinned to the box
/// the container gives it.
fn pin_to_boundary(mut style: taffy::Style, boundary: Option<Boundary>) -> taffy::Style {
    if let Some(Boundary::Width(width)) = boundary {
        style.position = taffy::Position::Absolute;
        style.inset = taffy::Rect {
            left: taffy::LengthPercentageAuto::length(0.),
            top: taffy::LengthPercentageAuto::length(0.),
            right: taffy::LengthPercentageAuto::auto(),
            bottom: taffy::LengthPercentageAuto::auto(),
        };
        style.margin = taffy::Rect::zero();
        style.size = taffy::Size { width: taffy::Dimension::length(width), height: taffy::Dimension::auto() };
        style.min_size.width = MinMax::auto();
        style.max_size.width = MinMax::auto();
        return style;
    }
    if let Some(Boundary::Box(size, insets)) = boundary {
        let add = |p: taffy::LengthPercentage, by: f32| match p.into_raw().tag() {
            taffy::CompactLength::LENGTH_TAG => taffy::LengthPercentage::length(p.into_raw().value() + by),
            _ => taffy::LengthPercentage::length(by),
        };
        style.padding = taffy::Rect {
            top: add(style.padding.top, insets.top),
            right: add(style.padding.right, insets.right),
            bottom: add(style.padding.bottom, insets.bottom),
            left: add(style.padding.left, insets.left),
        };
        style.position = taffy::Position::Absolute;
        style.inset = taffy::Rect {
            left: taffy::LengthPercentageAuto::length(0.),
            top: taffy::LengthPercentageAuto::length(0.),
            right: taffy::LengthPercentageAuto::auto(),
            bottom: taffy::LengthPercentageAuto::auto(),
        };
        style.margin = taffy::Rect::zero();
        style.size =
            taffy::Size { width: taffy::Dimension::length(size.width), height: taffy::Dimension::length(size.height) };
        style.min_size = taffy::Size::auto();
        style.max_size = taffy::Size::auto();
    }
    style
}

fn pads(props: &Props) -> bool {
    props.downcast_ref::<DivProps>().is_some_and(|p| p.titlebar_insets)
}

fn root_style(size: Size) -> taffy::Style {
    taffy::Style {
        display: taffy::Display::Flex,
        flex_direction: taffy::FlexDirection::Column,
        size: taffy::Size {
            width: taffy::Dimension::length(size.width),
            height: taffy::Dimension::length(size.height),
        },
        ..Default::default()
    }
}

impl Tree {
    pub(crate) fn new(
        window: WindowId,
        root: NodeId,
        size: Size,
        root_view: AnyView,
        bindings: Vec<KeyBinding>,
    ) -> Self {
        let mut taffy = TaffyTree::new();
        taffy.disable_rounding();
        let root_taffy = taffy.new_leaf(root_style(size)).expect("taffy root");
        let mut tx = Transaction::new(window);
        let props: Props = Rc::new(RootProps);
        tx.push(Op::Create { node: root, kind: NodeKind::Root, props: props.clone() });
        let mut nodes = HashMap::new();
        nodes.insert(
            root,
            RNode {
                ident: Ident { kind: SlotKind::Node(NodeKind::Root), key: Key::Id("root".into()), occurrence: 0 },
                props,
                layout: StyleRefinement::default(),
                measured: false,
                slots: Vec::new(),
                native: Vec::new(),
                handlers: Vec::new(),
                last: Vec::new(),
                dispatch: DispatchProps::default(),
                taffy: root_taffy,
                frame: None,
                parent: None,
                fresh: false,
                boundary: None,
                motion: None,
                paint: None,
                drag: crate::drag::DragSpec::default(),
            },
        );
        let mut dispatch = DispatchTree::new(bindings);
        dispatch.set_root(root);
        Self {
            window,
            root,
            root_view,
            nodes,
            views: HashMap::new(),
            taffy,
            tx,
            needs_layout: true,
            insets: TitlebarInsets::default(),
            placed: HashSet::new(),
            orphans: Vec::new(),
            parked: Vec::new(),
            drawn_in: 0,
            reaffirm: HashSet::new(),
            gone: Vec::new(),
            rendered: HashSet::new(),
            dispatch,
            overlays: Vec::new(),
            animating: HashSet::new(),
            pending_motion: None,
            hovered_groups: HashSet::new(),
            lit: HashSet::new(),
            pressed: HashSet::new(),
            heroes_pending: Vec::new(),
            heroes_still_pending: Vec::new(),
            hero_waits: HashMap::new(),
            away_pending: Vec::new(),
            hero_away: HashMap::new(),
            hero_home: HashMap::new(),
            hero_onto: HashMap::new(),
            hero_fallback: HashSet::new(),
            flights: HashMap::new(),
            parts: HashMap::new(),
            resized: Vec::new(),
            retired: HashSet::new(),
            inert: HashSet::new(),
            painted_at: HashMap::new(),
            layout_check: false,
        }
    }

    pub(crate) fn contains(&self, node: NodeId) -> bool {
        self.nodes.contains_key(&node)
    }

    /// Whether `node` left the tree, or is on its way out (`.exit_to`) and takes no input.
    pub(crate) fn gone(&self, node: NodeId) -> bool {
        !self.contains(node) || self.inert.contains(&node)
    }

    /// Nodes that take drags of `kind`, in no particular order.
    pub(crate) fn drop_targets(&self, kind: &str) -> Vec<NodeId> {
        // Not one on its way out (`.exit_to`), nor anything in it.
        self.nodes
            .iter()
            .filter(|(id, _)| !self.inert.contains(id) && self.accepts(**id, kind))
            .map(|(id, _)| *id)
            .collect()
    }

    pub(crate) fn drag_item(&self, node: NodeId) -> Option<crate::DragItem> {
        self.nodes.get(&node)?.drag.item.clone()
    }

    /// Whether `node`'s drag lifts a picture of it (`.lift_on_drag()`).
    pub(crate) fn drag_lifts(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(|n| n.drag.lift)
    }

    /// Whether `node` opens under a drag held over it (`.on_spring_load`).
    pub(crate) fn springs(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(|n| n.drag.springs)
    }

    /// Whether `node` is outlined under a drag it takes as a whole (`.outline_drops()`).
    pub(crate) fn outlines(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(|n| n.drag.outline)
    }

    pub(crate) fn refuses(&self, node: NodeId, item: &crate::DragItem, slot: Option<&crate::DropSlot>) -> bool {
        self.nodes.get(&node).and_then(|n| n.drag.refuses.as_ref()).is_some_and(|refuses| refuses(item, slot))
    }

    /// What `node` calls the place its drops go to (`.drop_destination()`). An empty name is none.
    pub(crate) fn drop_destination(&self, node: NodeId) -> Option<SharedString> {
        self.nodes.get(&node)?.drag.destination.clone().filter(|name| !name.is_empty())
    }

    /// `node` as a target of drags. One on its way out is none.
    fn drop_target(&self, node: NodeId) -> Option<DropTarget> {
        let kinds = self.nodes.get(&node).filter(|_| !self.inert.contains(&node))?.drag.accepts.clone();
        (!kinds.is_empty()).then(|| DropTarget { kinds, name: self.drop_destination(node) })
    }

    /// Tells the backend what target `node` is now, if it `was` another.
    fn push_drop_target(&mut self, node: NodeId, was: Option<DropTarget>) {
        let target = self.drop_target(node);
        if target != was {
            self.tx.push(Op::DropTarget { node, target: target.map(Rc::new) });
        }
    }

    /// Whether `node` takes drags of `kind`. One that is invisible, or in something that is, takes none.
    pub(crate) fn accepts(&self, node: NodeId, kind: &str) -> bool {
        self.nodes.get(&node).is_some_and(|n| n.drag.accepts.iter().any(|k| k == kind))
            && !std::iter::successors(self.nodes.get(&node), |n| self.nodes.get(&n.parent?))
                .any(|n| invisible(&n.props))
    }

    pub(crate) fn drop_action(
        &self,
        node: NodeId,
        item: &crate::DragItem,
        slot: Option<&crate::DropSlot>,
    ) -> Option<crate::DropAction> {
        self.nodes.get(&node)?.drag.action.as_ref()?(item, slot)
    }

    /// Whether `node` is `ancestor` or inside it.
    pub(crate) fn within(&self, node: NodeId, ancestor: NodeId) -> bool {
        let mut at = Some(node);
        while let Some(n) = at {
            if n == ancestor {
                return true;
            }
            at = self.nodes.get(&n).and_then(|n| n.parent);
        }
        false
    }

    pub(crate) fn handler(&self, node: NodeId, event: TypeId) -> Option<Handler> {
        let found = self.nodes.get(&node)?;
        if self.inert.contains(&node) && !found.last.contains(&event) {
            return None;
        }
        found.handlers.iter().find(|(t, _)| *t == event).map(|(_, h)| h.clone())
    }

    /// Open overlays, oldest first.
    pub(crate) fn open_overlays(&self) -> impl Iterator<Item = (NodeId, Modality)> + '_ {
        self.overlays.iter().filter_map(|n| Some((*n, self.overlay_modality(*n)?)))
    }

    fn overlay_modality(&self, node: NodeId) -> Option<Modality> {
        self.nodes.get(&node)?.props.downcast_ref::<OverlayProps>().map(|p| p.modality)
    }

    /// The node `window.focus(id)` lands on: the first node keyed `id` in tree order that is
    /// focusable or has a focusable descendant, which is then the one focused.
    /// The node keyed `id` and its laid-out frame, when it has one.
    pub(crate) fn keyed(&self, id: &str) -> Option<(NodeId, Option<nd_core::Rect>)> {
        keyed(self.root, &self.nodes, id)
    }

    /// Takes the nodes out, to look them up while the rest of the tree is leased.
    pub(crate) fn lend(&mut self) -> Lent {
        Lent { window: self.window, root: self.root, nodes: std::mem::take(&mut self.nodes) }
    }

    pub(crate) fn take_back(&mut self, lent: Lent) {
        debug_assert!(self.nodes.is_empty() && self.root == lent.root);
        self.nodes = lent.nodes;
    }

    pub(crate) fn focus_target(&self, id: &str) -> Option<NodeId> {
        fn first_focusable(tree: &Tree, node: NodeId) -> Option<NodeId> {
            if tree.dispatch.is_focusable(node) {
                return Some(node);
            }
            tree.nodes.get(&node)?.native.iter().find_map(|c| first_focusable(tree, *c))
        }
        let mut stack = vec![self.root];
        while let Some(n) = stack.pop() {
            if self.inert.contains(&n) {
                continue;
            }
            let node = &self.nodes[&n];
            if matches!(&node.ident.key, Key::Id(k) if k.as_ref() == id)
                && let Some(target) = first_focusable(self, n)
            {
                return Some(target);
            }
            stack.extend(node.native.iter().rev().copied());
        }
        None
    }

    pub(crate) fn needs_frame(&self) -> bool {
        self.needs_layout
            || !self.tx.is_empty()
            || !self.reaffirm.is_empty()
            || !self.animating.is_empty()
            || !self.heroes_pending.is_empty()
            || !self.away_pending.is_empty()
            || self.layout_check
    }

    /// `el` as presented at `now`: a div that animates gets its motions started or retargeted
    /// and the sampled values in place of its own. `node` is its retained node, if it has one.
    fn animate(
        &mut self,
        node: Option<NodeId>,
        id: NodeId,
        mut el: NodeElement,
        now: f64,
        reduce: bool,
        tokens: &MotionTokens,
    ) -> NodeElement {
        let previous = node.and_then(|n| self.nodes.get_mut(&n)).and_then(|n| n.motion.take());
        let (Some(mut spec), Some(div)) = (el.motion, el.props.downcast_ref::<DivProps>()) else {
            self.animating.remove(&id);
            return el;
        };
        spec.animation = tokens.resolve(spec.animation, reduce);
        let hero = div.hero.clone();
        let away = hero.as_ref().is_some_and(|h| h.away);
        if !away {
            self.hero_away.remove(&id);
            self.hero_onto.remove(&id);
            self.away_pending.retain(|n| *n != id);
        } else if node.is_some() && !self.hero_away.contains_key(&id) && !self.away_pending.contains(&id) {
            self.away_pending.push(id);
        }
        let (shown_props, shown_layout) =
            shown(&self.lit, &self.pressed, self.hero_away.get(&id), id, &el.props, &el.layout);
        let transform = shown_props.downcast_ref::<DivProps>().map_or_else(Transform::default, |d| d.transform);
        let targets = self.targets(id, hero.is_some(), &shown_layout, &transform);
        let laid_out = previous.as_ref().is_some_and(|p| p.flip.is_some() && p.laid_out);
        let mut state = match previous {
            Some(mut previous) => {
                previous.state.set_snap_size(spec.snap_size);
                previous.state.retarget(spec.animation, targets, now, reduce);
                previous.state
            }
            // Only a node mounting now comes in from its enter pose.
            None if node.is_some() => MotionState::new(MotionSpec { enter: None, ..spec }, targets, now, reduce),
            None => MotionState::new(spec, targets, now, reduce),
        };
        // Reduce motion leaves out a hero's travel: it fades in where it lands.
        if node.is_none() && reduce && hero.as_ref().is_some_and(|h| !h.away) {
            state.start_from(&animation::only(animation::OPACITY, 0.), now, reduce);
        }
        state.settle(now);
        let base = (el.props.clone(), el.layout.clone());
        if state.is_moving() {
            (el.props, el.layout) = present_div(&shown_props, &shown_layout, &state.sample(now));
            self.animating.insert(id);
        } else {
            (el.props, el.layout) = (shown_props, shown_layout);
            self.animating.remove(&id);
        }
        // A hero mounting shows nothing until its frame is known; then it starts on its source.
        if node.is_none() && hero.is_some_and(|h| !h.away) && !reduce {
            el.props = hidden(&el.props);
            self.heroes_pending.push(id);
        }
        let flip = spec.layout.map(|a| tokens.resolve(a, reduce));
        self.pending_motion = Some(Animated { state, props: base.0, layout: base.1, exit: spec.exit, flip, laid_out });
        el
    }

    /// The pointer entered or left `node`. A hover group lights or dims the nodes under it.
    pub(crate) fn hover_changed(&mut self, node: NodeId, hovered: bool, now: f64, reduce: bool) {
        let is_group =
            self.nodes.get(&node).and_then(|n| n.props.downcast_ref::<DivProps>()).is_some_and(|d| d.group.is_some());
        if !is_group {
            return;
        }
        if hovered {
            self.hovered_groups.insert(node);
        } else {
            self.hovered_groups.remove(&node);
        }
        self.relight(now, reduce);
    }

    /// A press on `node` began or ended. One with an `.active` pose moves to it, or back.
    pub(crate) fn press_changed(&mut self, node: NodeId, pressed: bool, now: f64, reduce: bool) {
        let active =
            self.nodes.get(&node).and_then(|n| n.props.downcast_ref::<DivProps>()).is_some_and(|d| d.active.is_some());
        let changed = if pressed && active { self.pressed.insert(node) } else { self.pressed.remove(&node) };
        if changed {
            self.retarget_shown(node, now, reduce);
        }
    }

    /// Recomputes which nodes hovered groups light, and moves the ones that changed.
    fn relight(&mut self, now: f64, reduce: bool) {
        self.hovered_groups.retain(|g| self.nodes.contains_key(g));
        let mut lit = HashSet::new();
        for &group in &self.hovered_groups {
            let Some(name) = self.nodes[&group].props.downcast_ref::<DivProps>().and_then(|d| d.group.clone()) else {
                continue;
            };
            let mut stack = self.nodes[&group].native.clone();
            while let Some(n) = stack.pop() {
                let node = &self.nodes[&n];
                if node
                    .props
                    .downcast_ref::<DivProps>()
                    .and_then(|d| d.group_hover.as_ref())
                    .is_some_and(|(g, _)| *g == name)
                {
                    lit.insert(n);
                }
                stack.extend(node.native.iter().copied());
            }
        }
        let changed: Vec<NodeId> = lit.symmetric_difference(&self.lit).copied().collect();
        self.lit = lit;
        for n in changed {
            self.retarget_shown(n, now, reduce);
        }
    }

    /// Starts node `n` towards what it shows now (its group hover and hero state applied).
    fn retarget_shown(&mut self, n: NodeId, now: f64, reduce: bool) {
        if self.retired.contains(&n) {
            return;
        }
        let Some(anim) = self.nodes.get(&n).and_then(|n| n.motion.as_ref()) else { return };
        let (props, layout) = shown(&self.lit, &self.pressed, self.hero_away.get(&n), n, &anim.props, &anim.layout);
        let div = props.downcast_ref::<DivProps>();
        let transform = div.map_or_else(Transform::default, |d| d.transform);
        let targets = self.targets(n, div.is_some_and(|d| d.hero.is_some()), &layout, &transform);
        let Some(anim) = self.nodes.get_mut(&n).and_then(|n| n.motion.as_mut()) else { return };
        let animation = anim.state.animation();
        anim.state.retarget(animation, targets, now, reduce);
        self.animating.insert(n);
    }

    /// What node `id`, shown with `layout` and `transform`, moves towards: a hero's look too,
    /// and its flight's end.
    fn targets(&self, id: NodeId, hero: bool, layout: &StyleRefinement, transform: &Transform) -> Values {
        let values = animation::values(layout, transform);
        if !hero {
            return values;
        }
        let mut values = animation::with_look(values, layout, None);
        if let Some(progress) = self.hero_away.get(&id).and_then(|away| away[animation::PROGRESS]) {
            values[animation::PROGRESS] = Some(progress);
        }
        values
    }

    /// Works out where heroes come from and go back to, from the frames the backend drew last,
    /// and keeps heroes going back on their source as it moves.
    /// Returns the heroes going back that have nowhere to go: they are already done.
    pub(crate) fn place_heroes(
        &mut self,
        backend: &dyn Backend,
        now: f64,
        reduce: bool,
        tokens: &MotionTokens,
    ) -> Vec<NodeId> {
        let mut stranded = Vec::new();
        for id in mem::take(&mut self.heroes_pending) {
            let Some(hero) = self.hero_of(id) else {
                self.hero_waits.remove(&id);
                continue;
            };
            let source = self.source_of(backend, &hero);
            let home = backend.probe(id).bounds.filter(|r| r.size.width > 0. && r.size.height > 0.);
            // A backend that lays out as it paints (GPUI) knows a frame a frame later: the hero
            // stays hidden until both ends are known rather than appearing in place.
            let unknown = match source {
                Source::At { .. } => home.is_none(),
                Source::Unmeasured => true,
                Source::Gone => false,
            };
            if unknown && self.wait_for_frames(id) {
                self.heroes_still_pending.push(id);
                continue;
            }
            self.hero_waits.remove(&id);
            let Some(anim) = self.nodes.get(&id).and_then(|n| n.motion.as_ref()) else { continue };
            let targets = anim.state.targets();
            let own = border_of(&anim.layout);
            if let (Source::At { node, rect: source, fallback }, Some(home)) = (source, home) {
                let look = self.flight_look(id, node, source, fallback);
                self.hero_home.insert(id, home);
                self.set_fallback(id, fallback);
                self.flights.insert(id, Flight { source: inside(source, look_border(&look)), home: inside(home, own) });
                let from = pose_on(&targets, source, home, &look);
                let Some(anim) = self.nodes.get_mut(&id).and_then(|n| n.motion.as_mut()) else { continue };
                anim.state.start_from(&from, now, reduce);
            } else {
                // Nothing on screen to come out of: it rises into place as it fades in.
                let mut from = animation::only(animation::OPACITY, 0.);
                from[2] = targets[2].map(|y| y + HERO_RISE);
                let Some(anim) = self.nodes.get_mut(&id).and_then(|n| n.motion.as_mut()) else { continue };
                anim.state.start_from(&from, now, reduce);
            }
            self.animating.insert(id);
        }
        self.heroes_pending.append(&mut self.heroes_still_pending);
        let mut waiting = Vec::new();
        for id in mem::take(&mut self.away_pending) {
            let Some(hero) = self.hero_of(id).filter(|h| h.away) else { continue };
            // Reduce motion leaves out the travel, and a source no longer on screen leaves
            // nowhere to travel to: it fades out where it is.
            let source = if reduce { Source::Gone } else { self.source_of(backend, &hero) };
            let (node, rect, fallback) = match source {
                Source::At { node, rect, fallback } => (node, rect, fallback),
                // Mounted with the page it went back to, and not laid out yet: the hero holds
                // until it is, so it never flies to where the page will not have it.
                Source::Unmeasured if self.wait_for_frames(id) => {
                    waiting.push(id);
                    continue;
                }
                Source::Unmeasured | Source::Gone => {
                    self.hero_waits.remove(&id);
                    self.fade_away(id, now, reduce, &mut stranded);
                    continue;
                }
            };
            self.hero_waits.remove(&id);
            let moving = self.nodes.get(&id).and_then(|n| n.motion.as_ref()).is_some_and(|m| m.state.is_moving());
            let probed = backend.probe(id).bounds.filter(|r| r.size.width > 0. && r.size.height > 0.);
            let home = if moving { self.hero_home.get(&id).copied().or(probed) } else { probed };
            let Some(home) = home else {
                self.fade_away(id, now, reduce, &mut stranded);
                continue;
            };
            // From rest it waits for the view around it to fade, then travels home; parts that
            // follow the flight fade with it instead.
            let at = if moving || self.holds_parts(id) { now } else { now + tokens.hero_hold(reduce) };
            self.fly_back(id, Onto { node, rect, home }, fallback, at, reduce);
        }
        self.away_pending = waiting;
        // A source that moves while its hero goes back (the page it is on rising in, its grid
        // laying out again) or leaves takes the hero with it, or sends it to a fallback.
        let mut onto: Vec<(NodeId, Onto)> = self.hero_onto.iter().map(|(id, o)| (*id, *o)).collect();
        onto.sort_by_key(|(id, _)| *id);
        for (id, was) in onto {
            let Some(hero) = self.hero_of(id).filter(|h| h.away) else {
                self.hero_onto.remove(&id);
                continue;
            };
            match self.source_of(backend, &hero) {
                Source::At { node, rect, fallback } if node != was.node || moved(rect, was.rect) => {
                    self.fly_back(id, Onto { node, rect, home: was.home }, fallback, now, reduce);
                }
                Source::At { .. } | Source::Unmeasured => {}
                Source::Gone => self.fade_away(id, now, reduce, &mut stranded),
            }
        }
        stranded
    }

    /// Counts a frame hero `id` has waited for a frame to be known: true while it may wait
    /// longer.
    fn wait_for_frames(&mut self, id: NodeId) -> bool {
        let tries = self.hero_waits.entry(id).or_insert(0);
        *tries += 1;
        *tries <= HERO_WAIT_FRAMES
    }

    fn set_fallback(&mut self, id: NodeId, fallback: bool) {
        if fallback {
            self.hero_fallback.insert(id);
        } else {
            self.hero_fallback.remove(&id);
        }
    }

    /// Sends hero `id` back onto `onto`'s source from `at`, in the source's look.
    fn fly_back(&mut self, id: NodeId, onto: Onto, fallback: bool, at: f64, reduce: bool) {
        let look = self.flight_look(id, onto.node, onto.rect, fallback);
        let Some(anim) = self.nodes.get(&id).and_then(|n| n.motion.as_ref()) else { return };
        let mut base = anim.props.downcast_ref::<DivProps>().map_or_else(Transform::default, |d| d.transform);
        base.scale = 1.;
        let targets = animation::values(&anim.layout, &base);
        let flight =
            Flight { source: inside(onto.rect, look_border(&look)), home: inside(onto.home, border_of(&anim.layout)) };
        self.hero_away.insert(id, pose_on(&targets, onto.rect, onto.home, &look));
        self.hero_onto.insert(id, onto);
        self.set_fallback(id, fallback);
        self.flights.insert(id, flight);
        self.retarget_shown(id, at, reduce);
    }

    /// Fades hero `id` out where it is, shrinking a little, for one going back with nowhere to
    /// travel. It lands when the fade does, or at once when it already shows nothing.
    fn fade_away(&mut self, id: NodeId, now: f64, reduce: bool, stranded: &mut Vec<NodeId>) {
        let mut away = animation::only(animation::OPACITY, 0.);
        if !reduce {
            away[animation::SCALE] = Some(HERO_SHRINK);
        }
        self.hero_away.insert(id, away);
        self.hero_onto.remove(&id);
        self.retarget_shown(id, now, reduce);
        if !self.nodes.get(&id).and_then(|n| n.motion.as_ref()).is_some_and(|m| m.state.is_moving()) {
            stranded.push(id);
        }
    }

    fn hero_of(&self, id: NodeId) -> Option<crate::element::HeroFrom> {
        self.nodes.get(&id)?.props.downcast_ref::<DivProps>()?.hero.clone()
    }

    /// Where `hero`'s source is: the element keyed its id, else the first of its fallbacks on
    /// screen. Elements on their way out (a page being replaced) are not on screen.
    fn source_of(&self, backend: &dyn Backend, hero: &crate::element::HeroFrom) -> Source {
        let keys = std::iter::once(&hero.id).chain(&hero.fallbacks);
        for (i, key) in keys.enumerate() {
            let Some(node) = self.live_keyed(key) else { continue };
            return match backend.probe(node).bounds.filter(|r| r.size.width > 0. && r.size.height > 0.) {
                Some(rect) => Source::At { node, rect, fallback: i > 0 },
                None => Source::Unmeasured,
            };
        }
        Source::Gone
    }

    /// The first node keyed `id` in tree order that is not on its way out.
    fn live_keyed(&self, id: &str) -> Option<NodeId> {
        let mut stack = vec![self.root];
        while let Some(n) = stack.pop() {
            if self.inert.contains(&n) {
                continue;
            }
            let node = &self.nodes[&n];
            if matches!(&node.ident.key, Key::Id(k) if k.as_ref() == id) {
                return Some(n);
            }
            stack.extend(node.native.iter().rev().copied());
        }
        None
    }

    /// The look hero `id` takes on its source `node`, laid out at `rect`. A fallback with no
    /// fill of its own (a folder's card, drawn by what it holds) leaves the hero its own.
    fn flight_look(&self, id: NodeId, node: NodeId, rect: Rect, fallback: bool) -> Values {
        let look = self.source_look(node, rect);
        let own = self.nodes.get(&id).and_then(|n| n.motion.as_ref()).map(|m| &m.layout);
        match own.filter(|_| fallback) {
            Some(layout) => {
                animation::fill_from(look, &animation::with_look([None; animation::CHANNELS], layout, None))
            }
            None => look,
        }
    }

    /// The look a hero takes on its source `node`, laid out at `rect`: the source's corner
    /// radius, border and fill as it shows now.
    fn source_look(&self, node: NodeId, rect: Rect) -> Values {
        let style = self
            .nodes
            .get(&node)
            .and_then(|n| n.props.downcast_ref::<DivProps>().map(|d| d.style.clone()))
            .unwrap_or_default();
        let cap = f64::from(rect.size.width.min(rect.size.height)) / 2.;
        let mut look = animation::with_look([None; animation::CHANNELS], &style, Some(cap));
        look[animation::PROGRESS] = Some(0.);
        look
    }

    /// The nearest hero above node `n`.
    fn hero_above(&self, n: NodeId) -> Option<NodeId> {
        let mut at = self.nodes.get(&n)?.parent;
        while let Some(p) = at {
            let node = self.nodes.get(&p)?;
            if node.props.downcast_ref::<DivProps>().is_some_and(|d| d.hero.is_some()) {
                return Some(p);
            }
            at = node.parent;
        }
        None
    }

    /// Whether parts follow hero `id`'s flight.
    fn holds_parts(&self, id: NodeId) -> bool {
        self.parts.keys().any(|p| self.hero_above(*p) == Some(id))
    }

    /// Records what part `id` shows of its own, for [`Tree::follow_heroes`] to present.
    fn remember_part(&mut self, id: NodeId, props: &Props, layout: &StyleRefinement) {
        if props.downcast_ref::<DivProps>().is_some_and(|d| d.hero_part.is_some()) {
            self.parts.insert(id, (props.clone(), layout.clone()));
        } else {
            self.parts.remove(&id);
        }
    }

    /// Presents each part of a hero as its flight has it now: its opacity from the hero's
    /// progress and, while the hero flies, its size from the flight's end it belongs to. A hero
    /// flying to or from a fallback fades out near it. Runs last in a frame, over what the
    /// render and the motions presented.
    pub(crate) fn follow_heroes(&mut self, now: f64) {
        self.flights
            .retain(|id, _| self.nodes.get(id).and_then(|n| n.motion.as_ref()).is_some_and(|m| m.state.is_flying()));
        let mut ids: Vec<NodeId> = self.parts.keys().copied().collect();
        ids.sort();
        for id in ids {
            let Some(hero) = self.hero_above(id) else { continue };
            let Some(anim) = self.nodes.get(&hero).and_then(|n| n.motion.as_ref()) else { continue };
            let progress = anim.state.sample(now)[animation::PROGRESS].unwrap_or(1.);
            let flight = self.flights.get(&hero).copied();
            let (props, layout) = &self.parts[&id];
            let Some(own) = props.downcast_ref::<DivProps>() else { continue };
            let Some(part) = own.hero_part else { continue };
            let hidden = part == HeroPart::Source && self.hero_fallback.contains(&hero);
            let opacity = if hidden { 0. } else { part.opacity(progress as f32) };
            let size = flight.map(|f| match part {
                HeroPart::Source => f.source,
                HeroPart::Destination => f.home,
            });
            let mut div = own.clone();
            let mut layout = layout.clone();
            for style in [&mut div.style, &mut layout] {
                style.opacity = Some(opacity);
                if let Some(size) = size {
                    style.size.width = Some(px(size.width).into());
                    style.size.height = Some(px(size.height).into());
                }
            }
            let props: Props = Rc::new(div);
            let Some(node) = self.nodes.get_mut(&id) else { continue };
            if !node.props.props_eq(&*props) {
                let patch = PropsPatch { old: mem::replace(&mut node.props, props), new: node.props.clone() };
                self.tx.push(Op::Update { node: id, patch });
            }
            if node.layout != layout {
                node.layout = layout;
                let node = &self.nodes[&id];
                let style = self.taffy_style(&node.layout, &node.props, node.boundary);
                self.needs_layout |= self.taffy.set_style(node.taffy, style).is_ok();
            }
        }
        let mut fading: Vec<NodeId> = self.hero_fallback.iter().copied().collect();
        fading.sort();
        for id in fading {
            let Some(node) = self.nodes.get(&id) else { continue };
            let Some(anim) = node.motion.as_ref() else { continue };
            let values = anim.state.sample(now);
            let near = (values[animation::PROGRESS].unwrap_or(1.) / HERO_FALLBACK_FADE).min(1.);
            let opacity = (values[animation::OPACITY].unwrap_or(1.) * near) as f32;
            let Some(div) = node.props.downcast_ref::<DivProps>().filter(|d| d.style.opacity != Some(opacity)) else {
                continue;
            };
            let mut div = div.clone();
            div.style.opacity = Some(opacity);
            let props: Props = Rc::new(div);
            let Some(node) = self.nodes.get_mut(&id) else { continue };
            let patch = PropsPatch { old: mem::replace(&mut node.props, props), new: node.props.clone() };
            self.tx.push(Op::Update { node: id, patch });
        }
    }

    /// Advances every motion in flight to `now`: presented values reach the backend as
    /// updates. Returns the nodes whose motions all came to rest.
    pub(crate) fn step_motion(&mut self, now: f64) -> Vec<NodeId> {
        let mut ended = Vec::new();
        let mut done = Vec::new();
        let mut ids: Vec<NodeId> = self.animating.iter().copied().collect();
        ids.sort();
        for id in ids {
            let Some(anim) = self.nodes.get_mut(&id).and_then(|n| n.motion.as_mut()) else {
                self.animating.remove(&id);
                continue;
            };
            let settled = anim.state.settle(now);
            let moving = anim.state.is_moving();
            if let Some(op) = self.present(id, now) {
                self.tx.push(op);
            }
            let retired = self.retired.contains(&id);
            if settled && !retired {
                ended.push(id);
            }
            if !moving {
                self.animating.remove(&id);
                if retired {
                    done.push(id);
                }
            }
        }
        for id in done {
            self.drop_retired(id);
        }
        ended
    }

    /// Node `id` with its motions sampled at `now`: its layout takes the presented values at
    /// once, and the props update comes back for the caller's transaction.
    fn present(&mut self, id: NodeId, now: f64) -> Option<Op> {
        let anim = self.nodes.get(&id)?.motion.as_ref()?;
        let (shown_props, shown_layout) =
            shown(&self.lit, &self.pressed, self.hero_away.get(&id), id, &anim.props, &anim.layout);
        let (props, layout) = present_div(&shown_props, &shown_layout, &anim.state.sample(now));
        self.remember_part(id, &props, &layout);
        let node = self.nodes.get_mut(&id)?;
        let op = (!node.props.props_eq(&*props)).then(|| {
            let patch = PropsPatch { old: mem::replace(&mut node.props, props), new: node.props.clone() };
            Op::Update { node: id, patch }
        });
        if node.layout != layout {
            node.layout = layout;
            let node = &self.nodes[&id];
            let style = self.taffy_style(&node.layout, &node.props, node.boundary);
            self.taffy.set_style(node.taffy, style).expect("taffy node");
            self.needs_layout = true;
        }
        op
    }

    /// The box node `n` is held at while it exits, in its parent's padding box: its last
    /// frame. `None` when that is not known (not laid out yet).
    fn held_frame(&self, n: NodeId, backend: &dyn Backend) -> Option<Rect> {
        let node = self.nodes.get(&n)?;
        let parent = self.nodes.get(&node.parent?)?;
        let at = if backend.retains_frames() { node.frame? } else { backend.layout_frame(n)? };
        let (bx, by) = border_of(&parent.layout);
        Some(Rect::new(at.origin.x - bx, at.origin.y - by, at.size.width, at.size.height))
    }

    /// Keeps node `slot`, whose element is gone, drawn where it was while it plays its exit
    /// pose: out of its parent's flow, inert, out of the dispatch tree. False when it has no
    /// exit to play or no frame to hold it at, and goes now.
    fn retire(&mut self, slot: Slot, backend: &dyn Backend, now: f64, reduce: bool) -> bool {
        let Slot::Node(n) = slot else { return false };
        if self.retired.contains(&n) {
            return true;
        }
        let Some(pose) = self.nodes.get(&n).and_then(|n| n.motion.as_ref()).and_then(|m| m.exit) else {
            return false;
        };
        let Some(at) = self.held_frame(n, backend) else { return false };
        let anim = self.nodes.get_mut(&n).and_then(|n| n.motion.as_mut()).expect("motion");
        if !anim.state.exit(pose, now, reduce) {
            return false;
        }
        anim.layout = pinned(&anim.layout, at);
        let mut div = anim.props.downcast_ref::<DivProps>().expect("only divs animate").clone();
        div.style = pinned(&div.style, at);
        div.inert = true;
        anim.props = Rc::new(div);
        self.retired.insert(n);
        let mut stack = vec![n];
        while let Some(c) = stack.pop() {
            let target = self.drop_target(c);
            self.inert.insert(c);
            self.push_drop_target(c, target);
            stack.extend(self.nodes[&c].native.iter().copied());
        }
        if self.dispatch.contains(n) {
            self.dispatch.remove(n);
        }
        self.animating.insert(n);
        if let Some(op) = self.present(n, now) {
            self.tx.push(op);
        }
        true
    }

    /// A retired node's element is back: it takes input again. Its motions turn from where
    /// they are when it reconciles.
    fn revive(&mut self, n: NodeId) {
        self.retired.remove(&n);
        let mut stack = vec![n];
        while let Some(c) = stack.pop() {
            self.inert.remove(&c);
            self.push_drop_target(c, None);
            stack.extend(self.nodes[&c].native.iter().copied());
        }
    }

    /// Puts revived node `n` back in the dispatch tree, in its place under `parent`.
    fn redispatch(&mut self, parent: NodeId, n: NodeId) {
        if !self.dispatch.contains(parent) {
            return;
        }
        let native = &self.nodes[&parent].native;
        let after = native.iter().position(|c| *c == n).map_or(native.len(), |i| i + 1);
        let before = native[after..].iter().copied().find(|c| !self.inert.contains(c) && self.dispatch.contains(*c));
        self.dispatch.place(parent, n, before);
        self.bind_dispatch_subtree(n);
    }

    /// Drops node `id`, whose exit has played out.
    fn drop_retired(&mut self, id: NodeId) {
        let parent = self.nodes.get(&id).and_then(|n| n.parent);
        if let Some(node) = parent.and_then(|p| self.nodes.get_mut(&p)) {
            node.slots.retain(|s| *s != Slot::Node(id));
        }
        self.unmount(Slot::Node(id));
        if let Some(parent) = parent.filter(|p| self.nodes.contains_key(p)) {
            self.sync_children(parent);
        }
    }

    /// Whether any node glides when layout moves it.
    fn follows_layout(&self) -> bool {
        self.nodes.values().any(|n| n.motion.as_ref().is_some_and(|m| m.flip.is_some()))
    }

    /// On a backend that lays out as it paints (GPUI) frames are known only once painted: a
    /// node with a layout animation that the last paint put somewhere else within its parent
    /// starts from where the paint before had it. That paint drew it there too (`glides`).
    pub(crate) fn follow_painted_layout(&mut self, backend: &dyn Backend, now: f64, reduce: bool) {
        self.layout_check = false;
        if backend.retains_frames() {
            return;
        }
        let mut painted = Vec::new();
        for (&id, node) in &self.nodes {
            if !node.motion.as_ref().is_some_and(|m| m.flip.is_some()) || self.retired.contains(&id) {
                continue;
            }
            let at = self.held_frame(id, backend).map(|r| (r.origin.x, r.origin.y));
            painted.push((id, at));
        }
        painted.sort_by_key(|p| p.0);
        for (id, at) in painted {
            let Some(at) = at else {
                self.painted_at.remove(&id);
                continue;
            };
            let Some(old) = self.painted_at.insert(id, at) else { continue };
            let by = (old.0 - at.0, old.1 - at.1);
            if by.0.abs() < 0.01 && by.1.abs() < 0.01 {
                continue;
            }
            self.shift(id, by, now, reduce);
        }
    }

    /// Node `id`'s layout frame moved by `by`: it glides from where it showed.
    fn shift(&mut self, id: NodeId, by: (f32, f32), now: f64, reduce: bool) {
        let Some(anim) = self.nodes.get_mut(&id).and_then(|n| n.motion.as_mut()) else { return };
        let Some(flip) = anim.flip else { return };
        anim.state.shift(flip, (f64::from(by.0), f64::from(by.1)), now, reduce);
        if anim.state.is_moving() {
            self.animating.insert(id);
        }
    }

    /// Paints canvas `n` again for `width` x `height`, when that is not the size it was painted
    /// for.
    pub(crate) fn repaint_canvas(&mut self, n: NodeId, width: f32, height: f32, app: &mut App) {
        let Some(node) = self.nodes.get(&n) else { return };
        let Some(paint) = node.paint.clone() else { return };
        if node.props.downcast_ref::<CanvasProps>().is_some_and(|p| (p.width, p.height) == (width, height)) {
            return;
        }
        let props: Props = Rc::new(canvas::record(&paint, node.layout.clone(), width, height, app));
        let node = self.nodes.get_mut(&n).expect("node");
        let patch = PropsPatch { old: mem::replace(&mut node.props, props), new: node.props.clone() };
        self.tx.push(Op::Update { node: n, patch });
    }

    /// Canvases laid out at a size they were not painted for, with that size.
    fn stale_canvases(&self) -> Vec<(NodeId, f32, f32)> {
        let mut out: Vec<(NodeId, f32, f32)> = self
            .nodes
            .iter()
            .filter(|(_, n)| n.paint.is_some())
            .filter_map(|(id, n)| {
                let f = n.frame?;
                let p = n.props.downcast_ref::<CanvasProps>()?;
                ((p.width, p.height) != (f.size.width, f.size.height)).then_some((*id, f.size.width, f.size.height))
            })
            .collect();
        out.sort_by_key(|c| c.0);
        out
    }

    /// Marks every measured node for measuring again.
    pub(crate) fn remeasure(&mut self) {
        for node in self.nodes.values().filter(|n| n.measured) {
            let _ = self.taffy.mark_dirty(node.taffy);
        }
        self.needs_layout = true;
    }

    pub(crate) fn view_node(&self, view: EntityId) -> Option<NodeId> {
        self.native_of(self.views.get(&view)?.root?)
    }

    pub(crate) fn resize(&mut self, size: Size) {
        let root = self.nodes[&self.root].taffy;
        self.taffy.set_style(root, root_style(size)).expect("taffy root");
        self.needs_layout = true;
    }

    pub(crate) fn root_node(&self) -> NodeId {
        self.root
    }

    pub(crate) fn root_view_id(&self) -> EntityId {
        self.root_view.entity_id()
    }

    /// Re-lays out the elements padded by the titlebar insets.
    pub(crate) fn set_titlebar_insets(&mut self, insets: TitlebarInsets) {
        if self.insets == insets {
            return;
        }
        self.insets = insets;
        let padded: Vec<NodeId> = self.nodes.iter().filter(|(_, n)| pads(&n.props)).map(|(id, _)| *id).collect();
        for id in padded {
            let node = &self.nodes[&id];
            let style = self.taffy_style(&node.layout, &node.props, node.boundary);
            self.taffy.set_style(self.nodes[&id].taffy, style).expect("taffy node");
        }
        self.needs_layout = true;
    }

    /// The node's Taffy style: padded by the titlebar insets when it asks for them, pinned to
    /// the box a native layout container gives it.
    fn taffy_style(&self, layout: &StyleRefinement, props: &Props, boundary: Option<Boundary>) -> taffy::Style {
        let style = if pads(props) { to_taffy(&with_titlebar_insets(layout, self.insets)) } else { to_taffy(layout) };
        pin_to_boundary(style, boundary)
    }

    /// Releases every node in one last transaction.
    /// Returns the handlers of what its nodes may still say.
    pub(crate) fn close(mut self, app: &mut App) -> LastHandlers {
        let root = self.root;
        let slots = mem::take(&mut self.nodes.get_mut(&root).expect("root").slots);
        for slot in slots {
            self.unmount(slot);
        }
        self.orphans.append(&mut self.parked);
        self.release_orphans(app);
        self.sync_children(root);
        self.tx.push(Op::Release { node: root });
        let tx = mem::replace(&mut self.tx, Transaction::new(self.window));
        tx.commit(&mut *app.backend, &mut app.measure_cache);
        self.gone
    }

    /// Queues nd's latest focus change for the backend; the transaction applies it last.
    pub(crate) fn push_focus_change(&mut self) {
        if let Some(node) = self.dispatch.take_focus_change() {
            self.tx.push(Op::Focus { node });
        }
    }

    fn native_of(&self, slot: Slot) -> Option<NodeId> {
        match slot {
            Slot::Node(n) => Some(n),
            Slot::View(e) => self.native_of(self.views.get(&e)?.root?),
        }
    }

    fn ident_of(&self, slot: Slot) -> &Ident {
        match slot {
            Slot::Node(n) => &self.nodes[&n].ident,
            Slot::View(e) => &self.views[&e].ident,
        }
    }

    fn render_view(&mut self, view: &AnyView, window: &mut Window, app: &mut App) -> AnyElement {
        let id = view.entity_id();
        app.dirty.remove(&id);
        self.rendered.insert(id);
        *app.render_counts.entry(id).or_default() += 1;
        view.render(window, app).resolve(window, app)
    }

    fn mount(
        &mut self,
        el: AnyElement,
        ident: Ident,
        parent: NodeId,
        depth: u32,
        window: &mut Window,
        app: &mut App,
    ) -> Slot {
        match el.0 {
            Element::View(view) => self.mount_view(view, ident, parent, depth, window, app),
            Element::Node(node) => Slot::Node(self.mount_node(*node, ident, depth, window, app)),
            Element::Deferred(_) => unreachable!("deferred elements are built before mounting"),
        }
    }

    fn mount_node(&mut self, el: NodeElement, ident: Ident, depth: u32, window: &mut Window, app: &mut App) -> NodeId {
        let id = app.alloc_node();
        let mut el = self.animate(None, id, el, window.now(), app.reduce_motion, &app.motion);
        let motion = self.pending_motion.take();
        if let Some(paint) = &el.paint {
            let (w, h) = styled_size(&el.layout);
            el.props = Rc::new(canvas::record(paint, el.layout.clone(), w, h, app));
        }
        if is_overlay(el.kind) {
            self.overlays.push(id);
        }
        self.remember_part(id, &el.props, &el.layout);
        self.tx.push(Op::Create { node: id, kind: el.kind, props: el.props.clone() });
        let style = self.taffy_style(&el.layout, &el.props, None);
        let taffy = if el.measured { self.taffy.new_leaf_with_context(style, id) } else { self.taffy.new_leaf(style) };
        self.nodes.insert(
            id,
            RNode {
                ident,
                props: el.props,
                layout: el.layout,
                measured: el.measured,
                slots: Vec::new(),
                native: Vec::new(),
                handlers: el.handlers,
                last: el.last,
                dispatch: el.dispatch,
                taffy: taffy.expect("taffy node"),
                frame: None,
                parent: None,
                fresh: true,
                boundary: None,
                motion,
                paint: el.paint,
                drag: el.drag,
            },
        );
        self.push_drop_target(id, None);
        let children: Vec<AnyElement> = el.children.into_iter().map(|c| c.resolve(window, app)).collect();
        let idents = idents(&children);
        let slots = children.into_iter().zip(idents).map(|(c, i)| self.mount(c, i, id, depth, window, app)).collect();
        self.nodes.get_mut(&id).expect("node").slots = slots;
        id
    }

    fn mount_view(
        &mut self,
        view: AnyView,
        ident: Ident,
        parent: NodeId,
        depth: u32,
        window: &mut Window,
        app: &mut App,
    ) -> Slot {
        let id = view.entity_id();
        assert!(self.placed.insert(id), "{id:?} is rendered in two places");
        if self.views.contains_key(&id) {
            self.adopt(id, ident, parent, depth);
            return Slot::View(id);
        }
        if let Some(&from) = app.view_windows.get(&id)
            && from != self.window
            && let Some(lifted) = app.lift_view(from, id)
        {
            self.implant(lifted, ident, parent, depth, app);
            return Slot::View(id);
        }
        app.view_windows.insert(id, self.window);
        self.views.insert(id, ViewSlot { view: view.clone(), ident, root: None, parent, depth });
        // Deferred elements in the view's subtree build while it mounts, so they see the view.
        app.rendering.push(id);
        let el = self.render_view(&view, window, app);
        let root_ident = idents(std::slice::from_ref(&el)).remove(0);
        let root = self.mount(el, root_ident, parent, depth + 1, window, app);
        app.rendering.pop();
        self.views.get_mut(&id).expect("view").root = Some(root);
        Slot::View(id)
    }

    /// Takes a mounted view to `parent`, keeping its native nodes: an orphan from earlier in
    /// this frame, or one still under a parent that is reconciled later in it, which is
    /// detached from there now.
    fn adopt(&mut self, id: EntityId, ident: Ident, parent: NodeId, depth: u32) {
        if let Some(i) = self.orphans.iter().position(|o| *o == id) {
            self.orphans.swap_remove(i);
        } else {
            let old = self.views[&id].parent;
            let slot = Slot::View(id);
            let held = self.nodes.get(&old).is_some_and(|n| n.slots.contains(&slot));
            // Not in its parent's slots: that parent is mid-reconcile and kept it this frame.
            assert!(held, "{id:?} is rendered in two places");
            self.nodes.get_mut(&old).expect("node").slots.retain(|s| *s != slot);
            self.sync_children(old);
        }
        let view = self.views.get_mut(&id).expect("view");
        let (old_depth, root) = (view.depth, view.root);
        view.ident = ident;
        view.parent = parent;
        view.depth = depth;
        if depth != old_depth
            && let Some(root) = root
        {
            self.shift_depth(root, depth as i64 - old_depth as i64);
        }
    }

    /// Moves the views under `slot` by `delta` levels, after the view above them moved.
    fn shift_depth(&mut self, slot: Slot, delta: i64) {
        match slot {
            Slot::Node(n) => {
                for s in self.nodes[&n].slots.clone() {
                    self.shift_depth(s, delta);
                }
            }
            Slot::View(e) => {
                let view = self.views.get_mut(&e).expect("view");
                view.depth = (view.depth as i64 + delta) as u32;
                if let Some(root) = view.root {
                    self.shift_depth(root, delta);
                }
            }
        }
    }

    /// Forgets a subtree. The backend gets a release per node; the remove of its top node comes
    /// from the parent's `sync_children`. Views inside it become orphans until the frame ends.
    fn unmount(&mut self, slot: Slot) {
        match slot {
            Slot::Node(n) => {
                let node = self.nodes.remove(&n).expect("node");
                let _ = self.taffy.remove(node.taffy);
                let last = node.handlers.into_iter().filter(|(event, _)| node.last.contains(event));
                self.gone.extend(last.map(|(event, handler)| (n, event, handler)));
                self.overlays.retain(|o| *o != n);
                self.animating.remove(&n);
                self.lit.remove(&n);
                self.pressed.remove(&n);
                self.hovered_groups.remove(&n);
                self.hero_away.remove(&n);
                self.hero_home.remove(&n);
                self.hero_onto.remove(&n);
                self.hero_fallback.remove(&n);
                self.flights.remove(&n);
                self.parts.remove(&n);
                self.retired.remove(&n);
                self.inert.remove(&n);
                self.painted_at.remove(&n);
                self.tx.push(Op::Release { node: n });
                for s in node.slots {
                    if let Slot::View(e) = s {
                        // Its parent is going, so its root is detached here rather than by a
                        // parent's sync.
                        if let Some(root) = self.native_of(s) {
                            self.tx.push(Op::Remove { node: root });
                            self.dispatch.detach(root);
                        }
                        self.orphans.push(e);
                    } else {
                        self.unmount(s);
                    }
                }
                if self.dispatch.contains(n) {
                    self.dispatch.remove(n);
                }
            }
            Slot::View(e) => self.orphans.push(e),
        }
    }

    /// Releases the views no parent adopted this frame, with everything under them.
    fn release_orphans(&mut self, app: &mut App) {
        while let Some(e) = self.orphans.pop() {
            let view = self.views.remove(&e).expect("view");
            app.view_windows.remove(&e);
            if let Some(root) = view.root {
                self.unmount(root);
            }
        }
    }

    fn flatten(&self, slots: &[Slot], out: &mut Vec<NodeId>) {
        for slot in slots {
            if let Some(n) = self.native_of(*slot) {
                out.push(n);
            }
        }
    }

    /// Brings the backend's children of `parent` in line with its slots: removes, then inserts
    /// and moves from the end so `before` is always in place. An unchanged list sends nothing.
    fn sync_children(&mut self, parent: NodeId) {
        let mut desired = Vec::new();
        self.flatten(&self.nodes[&parent].slots, &mut desired);
        let node = self.nodes.get_mut(&parent).expect("node");
        if node.native == desired {
            return;
        }
        let keep: HashSet<NodeId> = desired.iter().copied().collect();
        let mut list = mem::take(&mut node.native);
        for n in &list {
            if !keep.contains(n) {
                self.tx.push(Op::Remove { node: *n });
                self.dispatch.detach(*n);
            }
        }
        list.retain(|n| keep.contains(n));
        let mut before: Option<NodeId> = None;
        // Retired nodes are drawn but not dispatched to; a parent inside one is not either.
        let dispatching = self.dispatch.contains(parent);
        let mut dispatch_before: Option<NodeId> = None;
        for &n in desired.iter().rev() {
            let at = |list: &Vec<NodeId>| before.and_then(|b| list.iter().position(|x| *x == b)).unwrap_or(list.len());
            let dispatched = dispatching && !self.inert.contains(&n);
            match list.iter().position(|x| *x == n) {
                None => {
                    list.insert(at(&list), n);
                    self.tx.push(Op::Insert { parent, node: n, before });
                    if dispatched {
                        let fresh = !self.dispatch.contains(n);
                        self.dispatch.place(parent, n, dispatch_before);
                        if fresh {
                            self.bind_dispatch_subtree(n);
                        }
                    }
                }
                Some(i) if list.get(i + 1).copied() != before => {
                    list.remove(i);
                    list.insert(at(&list), n);
                    self.tx.push(Op::Move { node: n, parent, before });
                    if dispatched {
                        self.dispatch.place(parent, n, dispatch_before);
                    }
                }
                Some(_) => {}
            }
            before = Some(n);
            if dispatched {
                dispatch_before = Some(n);
            }
        }
        let taffy_children: Vec<taffy::NodeId> = desired.iter().map(|n| self.nodes[n].taffy).collect();
        let node = self.nodes.get_mut(&parent).expect("node");
        self.taffy.set_children(node.taffy, &taffy_children).expect("taffy children");
        for child in &desired {
            if let Some(child) = self.nodes.get_mut(child) {
                child.parent = Some(parent);
            }
        }
        self.nodes.get_mut(&parent).expect("node").native = desired;
        self.needs_layout = true;
    }

    /// Inserts the children of nodes created this frame, top down, after their own insert.
    fn sync_fresh(&mut self, slot: Slot) {
        match slot {
            Slot::Node(n) => {
                let node = self.nodes.get_mut(&n).expect("node");
                if !node.fresh {
                    return;
                }
                node.fresh = false;
                let slots = node.slots.clone();
                self.sync_children(n);
                for s in slots {
                    self.sync_fresh(s);
                }
            }
            Slot::View(e) => {
                if let Some(root) = self.views[&e].root {
                    self.sync_fresh(root);
                }
            }
        }
    }

    fn reconcile_node(&mut self, n: NodeId, el: NodeElement, depth: u32, window: &mut Window, app: &mut App) {
        let mut el = self.animate(Some(n), n, el, window.now(), app.reduce_motion, &app.motion);
        let motion = self.pending_motion.take();
        if let Some(paint) = &el.paint {
            let node = &self.nodes[&n];
            let (w, h) = match node.props.downcast_ref::<CanvasProps>() {
                Some(p) if p.width > 0. || p.height > 0. => (p.width, p.height),
                _ => styled_size(&el.layout),
            };
            el.props = Rc::new(canvas::record(paint, el.layout.clone(), w, h, app));
        }
        self.remember_part(n, &el.props, &el.layout);
        let node = self.nodes.get_mut(&n).expect("node");
        node.motion = motion;
        node.paint = el.paint.clone();
        let mut restyle = false;
        if !node.props.props_eq(&*el.props) {
            restyle = pads(&node.props) || pads(&el.props);
            let patch = PropsPatch { old: mem::replace(&mut node.props, el.props), new: node.props.clone() };
            self.tx.push(Op::Update { node: n, patch });
            if node.measured {
                self.taffy.mark_dirty(node.taffy).expect("taffy node");
                self.needs_layout = true;
            }
        }
        if node.layout != el.layout || restyle {
            node.layout = el.layout;
            let node = &self.nodes[&n];
            let style = self.taffy_style(&node.layout, &node.props, node.boundary);
            self.taffy.set_style(self.nodes[&n].taffy, style).expect("taffy node");
            self.needs_layout = true;
        }
        let target = self.drop_target(n);
        let node = self.nodes.get_mut(&n).expect("node");
        node.handlers = el.handlers;
        node.last = el.last;
        node.dispatch = el.dispatch;
        node.drag = el.drag;
        self.push_drop_target(n, target);
        self.bind_dispatch(n);
        self.reconcile_children(n, el.children, depth, window, app);
    }

    /// Binds `n` and the native nodes under it that the dispatch tree does not hold yet: a
    /// subtree adopted from another window arrives with its children in place.
    fn bind_dispatch_subtree(&mut self, n: NodeId) {
        self.bind_dispatch(n);
        for child in self.nodes[&n].native.clone() {
            if !self.dispatch.contains(child) {
                self.dispatch.place(n, child, None);
                self.bind_dispatch_subtree(child);
            }
        }
    }

    /// Hands the node's key context and action listeners to the dispatch tree, replacing the
    /// previous render's, without a backend call.
    fn bind_dispatch(&mut self, n: NodeId) {
        if !self.dispatch.contains(n) {
            return;
        }
        let props = &self.nodes[&n].dispatch;
        self.dispatch.set_key_context(n, props.key_context.clone());
        self.dispatch.set_focusable(n, props.focusable);
        self.dispatch.set_key_roles(n, props.roles);
        self.dispatch.set_focus_scope(n, props.focus_scope);
        self.dispatch.clear_listeners(n);
        for register in props.actions.clone() {
            register(&mut self.dispatch, n, self.window);
        }
    }

    fn reconcile_children(
        &mut self,
        parent: NodeId,
        children: Vec<AnyElement>,
        depth: u32,
        window: &mut Window,
        app: &mut App,
    ) {
        let children: Vec<AnyElement> = children.into_iter().map(|c| c.resolve(window, app)).collect();
        let old = mem::take(&mut self.nodes.get_mut(&parent).expect("node").slots);
        if old.is_empty() && children.is_empty() {
            return;
        }
        let mut by_ident: HashMap<Ident, Slot> = old.iter().map(|s| (self.ident_of(*s).clone(), *s)).collect();
        let idents = idents(&children);
        let mut matched = Vec::with_capacity(children.len());
        let mut revived = Vec::new();
        for (el, ident) in children.into_iter().zip(idents) {
            matched.push(match (by_ident.remove(&ident), el.0) {
                (Some(slot @ Slot::Node(n)), Element::Node(desc)) => {
                    if self.retired.contains(&n) {
                        revived.push(n);
                    }
                    (Ok(slot), Some(desc))
                }
                (Some(slot @ Slot::View(e)), Element::View(_)) => {
                    assert!(self.placed.insert(e), "{e:?} is rendered in two places");
                    (Ok(slot), None)
                }
                (_, el) => (Err((AnyElement(el), ident)), None),
            });
        }
        // Unmount before mounting, so a view that moved between keys is adopted, not rebuilt.
        // One with an exit pose is held, where it was among the others, until it has played.
        let gone: HashSet<Slot> = by_ident.into_values().collect();
        let mut held = Vec::new();
        for (i, slot) in old.into_iter().enumerate() {
            if !gone.contains(&slot) {
                continue;
            }
            if self.retire(slot, &*app.backend, window.now(), app.reduce_motion) {
                held.push((i, slot));
            } else {
                self.unmount(slot);
            }
        }
        for &n in &revived {
            self.revive(n);
        }
        let mut slots = Vec::with_capacity(matched.len() + held.len());
        let mut reused = Vec::with_capacity(matched.len() + held.len());
        for (slot, desc) in matched {
            slots.push(match slot {
                Ok(slot) => slot,
                Err((el, ident)) => self.mount(el, ident, parent, depth, window, app),
            });
            reused.push(desc);
        }
        for (i, slot) in held {
            let at = i.min(slots.len());
            slots.insert(at, slot);
            reused.insert(at, None);
        }
        self.nodes.get_mut(&parent).expect("node").slots = slots.clone();
        self.sync_children(parent);
        for n in revived {
            self.redispatch(parent, n);
        }
        for (slot, desc) in slots.into_iter().zip(reused) {
            match (slot, desc) {
                (Slot::Node(n), Some(desc)) => self.reconcile_node(n, *desc, depth, window, app),
                (slot, _) => self.sync_fresh(slot),
            }
        }
    }

    fn rerender_view(&mut self, id: EntityId, window: &mut Window, app: &mut App) {
        app.rendering.push(id);
        self.rerender_view_in(id, window, app);
        app.rendering.pop();
    }

    fn rerender_view_in(&mut self, id: EntityId, window: &mut Window, app: &mut App) {
        let (view, parent, depth, old) = {
            let v = &self.views[&id];
            (v.view.clone(), v.parent, v.depth, v.root)
        };
        let el = self.render_view(&view, window, app);
        let ident = idents(std::slice::from_ref(&el)).remove(0);
        if let Some(old) = old
            && *self.ident_of(old) == ident
        {
            if let (Slot::Node(n), Element::Node(desc)) = (old, el.0) {
                self.reconcile_node(n, *desc, depth + 1, window, app);
            }
            return;
        }
        let new = self.mount(el, ident, parent, depth + 1, window, app);
        self.views.get_mut(&id).expect("view").root = Some(new);
        if let Some(old) = old {
            self.unmount(old);
        }
        self.sync_children(parent);
        self.sync_fresh(new);
    }

    /// Takes a mounted view out of this window with everything under it, for another window
    /// to adopt. Its native nodes stay alive; a root still attached here is detached by the
    /// adopting window's transaction, so the backend never sees it in two places. `None` for the
    /// window's root view.
    pub(crate) fn lift(&mut self, id: EntityId, frame: u64) -> Option<Lifted> {
        if id == self.root_view.entity_id() {
            return None;
        }
        assert!(!(self.drawn_in == frame && self.placed.contains(&id)), "{id:?} is rendered in two windows");
        let view = self.views.get(&id)?;
        let (parent, root) = (view.parent, view.root.and_then(|r| self.native_of(r)));
        let mut attached = false;
        if let Some(i) = self.parked.iter().position(|e| *e == id) {
            self.parked.swap_remove(i);
        } else if let Some(i) = self.orphans.iter().position(|e| *e == id) {
            self.orphans.swap_remove(i);
        } else if self.nodes.get(&parent).is_some_and(|n| n.slots.contains(&Slot::View(id))) {
            self.nodes.get_mut(&parent).expect("node").slots.retain(|s| *s != Slot::View(id));
            self.sync_children(parent);
            attached = root.is_some_and(|root| self.tx.take_remove(root));
        }
        if let Some(root) = root
            && self.dispatch.contains(root)
        {
            self.dispatch.remove(root);
        }
        let mut lifted = Lifted { top: id, attached, views: Vec::new(), nodes: Vec::new(), overlays: Vec::new() };
        self.lift_slot(Slot::View(id), &mut lifted);
        self.needs_layout = true;
        Some(lifted)
    }

    fn lift_slot(&mut self, slot: Slot, out: &mut Lifted) {
        match slot {
            Slot::View(e) => {
                let view = self.views.remove(&e).expect("view");
                let root = view.root;
                out.views.push((e, view));
                if let Some(root) = root {
                    self.lift_slot(root, out);
                }
            }
            Slot::Node(n) => {
                let node = self.nodes.remove(&n).expect("node");
                let _ = self.taffy.remove(node.taffy);
                if let Some(i) = self.overlays.iter().position(|o| *o == n) {
                    self.overlays.remove(i);
                    out.overlays.push(n);
                }
                self.reaffirm.remove(&n);
                self.animating.remove(&n);
                self.painted_at.remove(&n);
                if self.retired.remove(&n) {
                    self.inert.remove(&n);
                }
                let slots = node.slots.clone();
                out.nodes.push((n, node));
                for s in slots {
                    self.lift_slot(s, out);
                }
            }
        }
    }

    /// Mounts a view lifted from another window at `parent`, keeping its native nodes.
    fn implant(&mut self, lifted: Lifted, ident: Ident, parent: NodeId, depth: u32, app: &mut App) {
        let Lifted { top, attached, views, nodes, overlays } = lifted;
        let moved: Vec<NodeId> = nodes.iter().map(|(n, _)| *n).collect();
        for (n, mut node) in nodes {
            node.frame = None;
            node.boundary = None;
            node.fresh = false;
            let style = self.taffy_style(&node.layout, &node.props, None);
            let taffy =
                if node.measured { self.taffy.new_leaf_with_context(style, n) } else { self.taffy.new_leaf(style) };
            node.taffy = taffy.expect("taffy node");
            if node.motion.as_ref().is_some_and(|m| m.state.is_moving()) {
                self.animating.insert(n);
            }
            self.nodes.insert(n, node);
            // One that was on its way out there is no target for the backend any more.
            self.push_drop_target(n, None);
        }
        for n in moved {
            let children: Vec<taffy::NodeId> = self.nodes[&n].native.iter().map(|c| self.nodes[c].taffy).collect();
            self.taffy.set_children(self.nodes[&n].taffy, &children).expect("taffy children");
        }
        let delta = views.first().map_or(0, |(_, v)| depth as i64 - v.depth as i64);
        for (e, mut view) in views {
            if e == top {
                view.ident = ident.clone();
                view.parent = parent;
            }
            view.depth = (view.depth as i64 + delta) as u32;
            app.view_windows.insert(e, self.window);
            self.views.insert(e, view);
        }
        self.overlays.extend(overlays);
        if attached && let Some(root) = self.view_node(top) {
            self.tx.push(Op::Remove { node: root });
        }
        self.needs_layout = true;
    }

    /// Releases the views no window adopted this frame, in a transaction of their own.
    pub(crate) fn release_parked(&mut self, app: &mut App) {
        if self.parked.is_empty() {
            return;
        }
        self.orphans.append(&mut self.parked);
        self.release_orphans(app);
        let tx = mem::replace(&mut self.tx, Transaction::new(self.window));
        tx.commit(&mut *app.backend, &mut app.measure_cache);
    }

    fn layout(&mut self, backend: &mut dyn Backend, cache: &mut MeasureCache, now: f64, reduce: bool) -> Vec<Op> {
        if !self.needs_layout {
            return Vec::new();
        }
        self.needs_layout = false;
        // A backend that lays out itself (GPUI) would drop the frames; measuring for them is
        // wasted work every resize.
        if !backend.retains_frames() {
            return Vec::new();
        }
        // Children of native layout containers (split panes, toolbar items) take the size the
        // container gives them; Taffy lays out inside that box.
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in ids {
            let boundary = match backend.boundary_size(id) {
                Some(size) => Some(Boundary::Box(size, backend.boundary_insets(id))),
                None => backend.boundary_width(id).map(Boundary::Width),
            };
            if boundary != self.nodes[&id].boundary {
                self.nodes.get_mut(&id).expect("node").boundary = boundary;
                let node = &self.nodes[&id];
                let style = self.taffy_style(&node.layout, &node.props, boundary);
                self.taffy.set_style(node.taffy, style).expect("taffy node");
            }
        }
        let root = self.nodes[&self.root].taffy;
        let space = |s: taffy::AvailableSpace| match s {
            taffy::AvailableSpace::Definite(v) => AvailableSpace::Definite(v),
            taffy::AvailableSpace::MinContent => AvailableSpace::MinContent,
            taffy::AvailableSpace::MaxContent => AvailableSpace::MaxContent,
        };
        nd_gpui::layout::compute_with_measure(
            &mut self.taffy,
            root,
            taffy::Size::MAX_CONTENT,
            |known, available, node| {
                let Some(node) = node else { return taffy::Size::ZERO };
                let constraint = Constraint {
                    width: known.width.map_or(space(available.width), AvailableSpace::Definite),
                    height: known.height.map_or(space(available.height), AvailableSpace::Definite),
                };
                let size = cache.measure(backend, *node, constraint);
                taffy::Size { width: known.width.unwrap_or(size.width), height: known.height.unwrap_or(size.height) }
            },
        )
        .expect("taffy layout");
        let mut ops = Vec::new();
        let mut moved = Vec::new();
        let mut stack = self.nodes[&self.root].native.clone();
        while let Some(n) = stack.pop() {
            let node = self.nodes.get_mut(&n).expect("node");
            // A native container that has not sized its child yet (a split pane before AppKit
            // lays out the split view) places nothing in it: its first frames would report an
            // empty size and start layout glides from it.
            if matches!(node.boundary, Some(Boundary::Box(s, _)) if s.width <= 0. && s.height <= 0.) {
                continue;
            }
            let l = self.taffy.layout(node.taffy).expect("taffy layout");
            let frame = Rect::new(l.location.x, l.location.y, l.size.width, l.size.height);
            if let Some(old) = node.frame
                && old.origin != frame.origin
                && node.motion.as_ref().is_some_and(|m| m.flip.is_some() && m.laid_out)
                && !self.retired.contains(&n)
            {
                moved.push((n, (old.origin.x - frame.origin.x, old.origin.y - frame.origin.y)));
            }
            if let Some(m) = node.motion.as_mut() {
                m.laid_out = true;
            }
            if node.frame != Some(frame) {
                if node.frame.is_none_or(|f| f.size != frame.size)
                    && node.props.downcast_ref::<DivProps>().is_some_and(|p| p.reports_size)
                {
                    self.resized.push((n, frame.size));
                }
                node.frame = Some(frame);
                ops.push(Op::SetFrame { node: n, frame });
            }
            stack.extend(node.native.iter().copied());
        }
        // In the transaction that moves them, so no frame shows them at the new place.
        for (n, by) in moved {
            self.shift(n, by, now, reduce);
            ops.extend(self.present(n, now));
        }
        ops
    }
}

impl App {
    /// One window's frame: mount the root view on the first, render dirty views shallowest
    /// first, lay out and commit one transaction.
    pub(crate) fn draw(&mut self, id: WindowId) {
        let slot = self.windows.get_mut(&id).expect("window");
        let (Some(mut window), Some(mut tree)) = (slot.window.take(), slot.tree.take()) else {
            panic!("{id:?} drawn while leased");
        };
        let outer = self.current_window.replace(id);
        tree.placed.clear();
        tree.rendered.clear();
        tree.drawn_in = self.frames;
        let stranded = tree.place_heroes(&*self.backend, window.now(), self.reduce_motion, &self.motion);
        tree.follow_painted_layout(&*self.backend, window.now(), self.reduce_motion);
        let ended: Vec<NodeId> = stranded.into_iter().chain(tree.step_motion(window.now())).collect();
        let root_view = tree.root_view.clone();
        tree.placed.insert(root_view.entity_id());
        if !tree.views.contains_key(&root_view.entity_id()) {
            let root = tree.root;
            let ident = Ident {
                kind: SlotKind::View(root_view.view_type()),
                key: Key::Entity(root_view.entity_id()),
                occurrence: 0,
            };
            tree.placed.remove(&root_view.entity_id());
            let slot = tree.mount_view(root_view, ident, root, 0, &mut window, self);
            tree.nodes.get_mut(&root).expect("root").slots = vec![slot];
            tree.sync_children(root);
            tree.sync_fresh(slot);
        }
        // Each view renders at most once per frame; one that notifies itself while rendering
        // stays dirty for the next frame instead of spinning here.
        loop {
            let mut dirty: Vec<(u32, EntityId)> = self
                .dirty
                .iter()
                .filter(|e| !tree.rendered.contains(*e) && !tree.orphans.contains(e))
                .filter_map(|e| tree.views.get(e).map(|v| (v.depth, *e)))
                .collect();
            if dirty.is_empty() {
                break;
            }
            dirty.sort();
            for (_, e) in dirty {
                // A parent rendered earlier in this pass may have unmounted it or mounted it fresh.
                let live = tree.views.contains_key(&e) && !tree.orphans.contains(&e);
                if self.dirty.contains(&e) && live && !tree.rendered.contains(&e) {
                    tree.rerender_view(e, &mut window, self);
                }
            }
        }
        // A render this frame may have started the node moving again (the next leg of a
        // sequence); its end is reported when that one settles.
        for node in ended {
            let moving = tree.nodes.get(&node).and_then(|n| n.motion.as_ref()).is_some_and(|m| m.state.is_moving());
            if !moving && tree.handler(node, std::any::TypeId::of::<crate::AnimationEnded>()).is_some() {
                self.events().emitter(node).emit(crate::AnimationEnded);
            }
        }
        // Nodes mounted under a hovered group this frame take its hover style too.
        if !tree.hovered_groups.is_empty() {
            tree.relight(window.now(), self.reduce_motion);
        }
        if self.windows.len() > 1 {
            tree.parked.append(&mut tree.orphans);
        } else {
            tree.release_orphans(self);
        }
        tree.follow_heroes(window.now());
        tree.dispatch.settle_scopes();
        let held = std::mem::take(&mut window.focus_if_lost) && tree.dispatch.focused().is_some();
        if let Some(node) = window.focus_request.take().filter(|_| !held).and_then(|id| tree.focus_target(&id)) {
            tree.dispatch.focus(node);
        }
        tree.push_focus_change();
        let mut reaffirm: Vec<NodeId> = tree.reaffirm.drain().filter(|n| tree.nodes.contains_key(n)).collect();
        reaffirm.sort();
        for node in reaffirm {
            tree.tx.push(Op::Reaffirm { node });
        }
        let target = tree.view_node(tree.root_view.entity_id());
        tree.dispatch.set_default_target(target);
        if !self.backend.retains_frames() && !tree.tx.is_empty() && tree.follows_layout() {
            tree.layout_check = true;
        }
        let tx = mem::replace(&mut tree.tx, Transaction::new(id));
        let force = tree.needs_layout;
        let (now, reduce) = (window.now(), self.reduce_motion);
        tx.commit_with(&mut *self.backend, &mut self.measure_cache, force, |backend, cache| {
            tree.layout(backend, cache, now, reduce)
        });
        // A retained backend's frames are known now; canvases laid out at a new size paint
        // again, and the next frame sends what they painted.
        for (node, width, height) in tree.stale_canvases() {
            tree.repaint_canvas(node, width, height, self);
        }
        for (node, size) in tree.resized.drain(..) {
            self.events().emitter(node).emit(crate::Resized { width: size.width, height: size.height });
        }
        self.current_window = outer;
        let slot = self.windows.get_mut(&id).expect("window");
        slot.window = Some(window);
        slot.tree = Some(tree);
    }
}
