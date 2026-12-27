//! The GPUI presenter of `nd-virtual` lists, tables, grids and trees (ARCHITECTURE.md 7). Our own
//! element, not GPUI's `list`: GPUI's `ListState` trusts heights of rows outside the viewport
//! until `splice` (`gpui/src/elements/list.rs:1-4`), which is where "last rows disappearing"
//! comes from. Here every rendered row is measured at the list's width on every frame before the
//! model places anything, and the model never clamps against an estimate.
//!
//! The rows are the list node's children, rendered by the owner for the model's render range.
//! When the viewport needs rows that are not rendered, the presenter emits `ViewportChanged` and
//! wakes the host; the list's handler renders them in the next app frame, which runs before GPUI
//! draws again.

use nd_core::time::Instant;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;

use nd_core::{NodeId, Rect, WindowId};
use nd_gpui::gpui::{
    self, AnyElement, App, AvailableSpace, Bounds, ContentMask, DispatchPhase, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Refineable, SharedString, Style, fill, point, px, size,
};
use nd_ui::events::Emit;
use nd_virtual::selection::{self, Extend, Nav};
use nd_virtual::{
    Align, ListHandle, ListKind, ListProps, RowActivated, RowDisclosed, RowId, RowMeta, RowTag, RowsSelected,
    Selection, ViewportChanged,
};

use crate::backend::Wake;
use crate::forms::glyph::{Glyph, glyph};
use crate::render::{DropMark, MarkDrawn, Rest, Shown};
use crate::row_picture::{CardLook, RowPicture};

/// Points of indentation per tree level; the disclosure triangle sits in the last one.
pub(crate) const INDENT: f32 = 16.;
/// A marquee held this close to the viewport's top or bottom edge, or past it, scrolls.
const EDGE: f32 = 24.;
/// Points a press may travel before it is a drag rather than a click.
const SLOP: f32 = 4.;

fn now() -> f64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// A list's presenter state, kept across frames by the backend.
#[derive(Default)]
pub struct Presenter {
    /// The router's offset for this list when the presenter last synced it with the model, in
    /// router coordinates (`0` is the model's lowest offset). What it moved since is the user's.
    router: Option<f32>,
    /// Rows painted in the last frame: their node and their rectangle in window coordinates.
    pub(crate) painted: Vec<(RowId, NodeId, Rect)>,
    /// The viewport in window coordinates, below a table's header.
    pub(crate) viewport: Rect,
    /// The rendered rows when it last asked the app for others, so it asks once per change.
    asked: Option<Range<usize>>,
    edges: (bool, bool),
    /// Where a Shift range grows from, and the row keys move from.
    anchor: Option<RowId>,
    cursor: Option<RowId>,
    /// When the user made the input that moved the cursor to its row.
    cursor_turned: Option<Instant>,
    /// The selection the presenter last reported, and the one the props last carried: props
    /// moving to anything but the report are the app's own change, which resets the anchor.
    reported: Vec<RowId>,
    seen: Vec<RowId>,
    highlight: Highlight,
    pressed_row: Option<RowId>,
    marquee: Option<Marquee>,
    /// A plain press on a row of a multiple selection: it collapses the selection to that row
    /// on release, unless the press became a drag (the group moves together).
    pending: Option<(RowId, Point<Pixels>)>,
    /// A press on a row of a list whose rows drag: where, and the row's bounds.
    press: Option<(RowId, Point<Pixels>, Bounds<Pixels>)>,
    /// The rows being dragged out, drawn under the pointer.
    drag: Option<RowsDrag>,
    /// Where a drag over the list would drop.
    pub(crate) drop: Option<ListDrop>,
    /// What the last paint marked for a drag.
    pub(crate) drop_shown: Option<(ListDrop, Shown)>,
    /// How [`painted`](Self::painted) stands, and the model's generation it is of.
    pub(crate) rest: Option<(Rest, u64)>,
    /// The row a menu key scrolled to, whose menu opens once a frame has painted it.
    pub(crate) menu_due: Option<(WindowId, RowId)>,
}

/// Where a drag over a list would drop, among the rows of `generation`.
#[derive(Clone)]
pub(crate) struct ListDrop {
    pub mark: DropMark,
    /// The row it is on, and its index.
    pub row: Option<(RowId, usize)>,
    /// That row is outlined.
    pub outlined: bool,
    /// The y in window coordinates of the line between rows it would drop into.
    pub line: Option<f32>,
    /// It is on the list as a whole.
    pub whole: bool,
    pub generation: u64,
}

impl ListDrop {
    /// Where a drag at `at` would drop among the `painted` rows: on the row under it that
    /// [`drop_on`](nd_virtual::List::drop_on) lets take it, outlined, else into the slot between rows,
    /// marked with a line. A grid drops on the cell under it.
    pub(crate) fn at(props: &ListProps, painted: &[(RowId, NodeId, Rect)], at: nd_core::Point) -> Self {
        let core = props.handle.0.borrow();
        let grid = props.kind == ListKind::Grid;
        let under = painted
            .iter()
            .find(|(_, _, r)| {
                let (x, y) = (at.x - r.origin.x, at.y - r.origin.y);
                y >= 0. && y < r.size.height && (!grid || (x >= 0. && x < r.size.width))
            })
            .and_then(|(row, _, _)| Some((*row, core.index_of(*row)?)));
        let takes = |row: &(RowId, usize)| props.drop_on.as_ref().is_some_and(|on| on.contains(&row.0));
        let onto = under.filter(takes);
        let made = |row: Option<(RowId, usize)>, index: usize, outlined: bool, line: Option<f32>, whole: bool| Self {
            mark: DropMark {
                slot: nd_ui::DropSlot { parent: None, index, on: row.map(|(row, _)| row.0.to_string().into()) },
                at,
                drawn: match (outlined || whole, line) {
                    (true, _) => MarkDrawn::Outline,
                    (_, Some(_)) => MarkDrawn::Line,
                    _ => MarkDrawn::Nothing,
                },
            },
            row,
            outlined,
            line,
            whole,
            generation: core.generation(),
        };
        if props.drop_whole && onto.is_none() {
            return made(None, 0, false, None, true);
        }
        if grid || onto.is_some() {
            let row = if grid { under.filter(|row| props.drop_on.is_none() || takes(row)) } else { onto };
            return made(row, row.map_or(core.len(), |(_, index)| index), row.is_some(), None, false);
        }
        let mut rows: Vec<(usize, f32, f32)> =
            painted.iter().filter_map(|(row, _, r)| Some((core.index_of(*row)?, r.origin.y, r.size.height))).collect();
        rows.sort_by_key(|r| r.0);
        let (index, line) = nd_virtual::drop_slot(&rows, at.y, core.len());
        made(under.filter(|_| props.drop_on.is_none()), index, false, line, false)
    }
}

impl Presenter {
    /// The row a context menu asked for by the keyboard belongs to.
    pub(crate) fn menu_row(&self, selected: &[RowId]) -> Option<RowId> {
        self.cursor.filter(|row| selected.contains(row)).or(selected.last().copied())
    }
}

type HighlightKey = (RowId, usize, Option<(NodeId, usize)>);

struct Scroll {
    top: f64,
    routed: f32,
    height: Pixels,
}

#[derive(Default)]
struct Highlight {
    slide: nd_adwaita::selection::Slide,
    last: Option<(HighlightKey, f64)>,
}

impl Highlight {
    fn sample(
        &mut self,
        row: HighlightKey,
        target: Bounds<Pixels>,
        scroll: Scroll,
        now: f64,
        reduce: bool,
    ) -> Bounds<Pixels> {
        let travel = self.last.is_some_and(|(key, _)| key != row);
        if let Some((key, previous)) = self.last
            && travel
        {
            // The model offset can include anchor corrections for the very insertion we are animating.
            let dy = if key.0 == row.0 { scroll.routed } else { (scroll.top - previous) as f32 };
            self.slide.scroll(px(dy), scroll.height);
        }
        self.last = Some((row, scroll.top));
        self.slide.sample(target, now, reduce, travel)
    }
}

struct RowsDrag {
    item: nd_ui::DragItem,
    rows: Vec<RowId>,
    /// The rows' files went to the platform's drag when the pointer left the window: the
    /// release then happens in another app, and the platform says when it is over.
    handed: bool,
    /// The pointer, and where it holds the pressed row from its top-left.
    at: Point<Pixels>,
    grab: Point<Pixels>,
    size: gpui::Size<Pixels>,
    picture: Option<RowPicture>,
}

impl RowsDrag {
    /// Lets go of the picture's texture.
    fn end(&mut self, window: &mut gpui::Window, cx: &mut App) {
        if let Some(picture) = self.picture.take() {
            cx.drop_image(picture.image, Some(window));
        }
    }
}

/// What a row's GPUI drag carries, so that GPUI can hand the files of the rows being dragged to
/// the platform when the pointer leaves the window (`List::drag_out_files`). nd's own drag
/// session runs alongside it and stays the drag inside the app.
struct FilesOut {
    node: NodeId,
    presenters: Presenters,
    files: Rc<HashMap<RowId, PathBuf>>,
}

impl FilesOut {
    /// GPUI starts the row's drag on any press past its own threshold, so a press that never
    /// became an nd row drag (past `SLOP`) offers nothing.
    fn payload(&self) -> Option<gpui::ExternalDragPayload> {
        let mut presenters = self.presenters.borrow_mut();
        let drag = presenters.get_mut(&self.node)?.drag.as_mut()?;
        let entries = files_out(&drag.rows, &self.files);
        if entries.is_empty() {
            return None;
        }
        drag.handed = true;
        let picture = drag.picture.as_ref().map(|picture| picture.outside(drag.grab));
        let files = gpui::FileDragPaths::new(entries).with_picture(picture).with_moves(true);
        Some(gpui::ExternalDragPayload::Files(files))
    }
}

/// The dragged rows' files in drag order, each with whether it is a directory.
fn files_out(rows: &[RowId], files: &HashMap<RowId, PathBuf>) -> Vec<(PathBuf, bool)> {
    rows.iter().filter_map(|r| files.get(r)).map(|p| (p.clone(), p.is_dir())).collect()
}

/// A rubber band dragged out from empty space.
struct Marquee {
    /// The press: x in window coordinates, y in content coordinates, so the band stays on the
    /// rows it started at while the list scrolls.
    from: (f32, f64),
    /// The pointer now, in window coordinates.
    to: (f32, f32),
    /// What was selected at the press, for a marquee that adds to it or toggles it.
    base: Vec<RowId>,
    extend: Extend,
    swept: Vec<RowId>,
}

fn row_span(view: Rect, gutter: Pixels) -> Range<f32> {
    view.origin.x + gutter.as_f32()..view.origin.x + view.size.width - gutter.as_f32()
}

/// The rows the band touches, in list order.
fn swept(handle: &ListHandle, view: Rect, gutter: Pixels, m: &Marquee) -> Vec<RowId> {
    let core = handle.0.borrow();
    let top = core.scroll_top();
    let to = top + f64::from(m.to.1 - view.origin.y);
    let (y0, y1) = (m.from.1.min(to), m.from.1.max(to));
    let (a, b) = (m.from.0 - view.origin.x, m.to.0 - view.origin.x);
    let (x0, x1) = (f64::from(a.min(b)), f64::from(a.max(b)));
    let grid = core.grid();
    let span = row_span(view, gutter);
    if grid.is_none() && (span.is_empty() || m.from.0.max(m.to.0) < span.start || m.from.0.min(m.to.0) >= span.end) {
        return Vec::new();
    }
    let lanes = core.lanes();
    let mut out = Vec::new();
    for (i, row) in core.ids().iter().enumerate() {
        let (rt, rh) = (core.top(i), grid.map_or(core.height(i), |g| g.item_height));
        if rt > y1 {
            break;
        }
        let touches = grid.is_none_or(|g| {
            let rx = (i % lanes) as f64 * (g.item_width + g.gap);
            rx <= x1 && rx + g.item_width >= x0
        });
        if rt + rh >= y0 && touches {
            out.push(*row);
        }
    }
    out
}

/// Points a held marquee scrolls by this frame: towards the edge it is near, faster the further
/// past it.
fn edge_speed(y: f32, view: Rect) -> f32 {
    let (top, bottom) = (view.origin.y + EDGE, view.origin.y + view.size.height - EDGE);
    let d = if y < top {
        y - top
    } else if y > bottom {
        y - bottom
    } else {
        0.
    };
    (d / 2.).clamp(-40., 40.)
}

pub(crate) type Presenters = Rc<RefCell<HashMap<NodeId, Presenter>>>;

pub(crate) struct Row {
    pub tag: RowTag,
    pub node: NodeId,
    pub element: AnyElement,
}

/// A tree row's hierarchy, from the model (the row's own tag can be a render behind).
fn meta(handle: &ListHandle, row: RowId) -> RowMeta {
    let core = handle.0.borrow();
    core.index_of(row).map(|i| core.meta(i)).unwrap_or_default()
}

/// Points a tree row is indented by: its depth plus the disclosure column.
fn tree_indent(kind: &ListKind, handle: &ListHandle, row: RowId) -> f32 {
    if *kind == ListKind::Tree { (f32::from(meta(handle, row).depth) + 1.) * INDENT } else { 0. }
}

pub(crate) struct SelectionTarget {
    pub id: NodeId,
    pub index: usize,
    pub bounds: Rc<RefCell<HashMap<NodeId, Rect>>>,
    pub radius: Option<Pixels>,
    pub coverage: nd_adwaita::selection::Coverage,
}

pub(crate) struct VirtualList {
    pub node: NodeId,
    pub props: ListProps,
    pub rows: Vec<Row>,
    pub header: Option<AnyElement>,
    pub emit: Emit,
    pub wake: Wake,
    pub presenters: Presenters,
    pub backend: crate::GpuiBackend,
    pub scrollbar: Option<crate::scrollbar::ScrollbarLook>,
    pub window_id: nd_core::WindowId,
    pub selection_color: Hsla,
    /// The picture of rows dragged out of the window.
    pub card: CardLook,
    pub selection_radius: Pixels,
    pub target: Option<SelectionTarget>,
    pub time: f64,
    pub reduce: bool,
    /// Under the row the pointer is over, in a list whose rows select or activate.
    pub hover_color: Hsla,
    pub sidebar: SidebarSelection,
    pub row_gutter: Pixels,
    pub disclosure_color: Hsla,
    /// libadwaita's raised and undershoot shades at the scroll edges, under that look.
    pub edges: Option<(Hsla, Hsla)>,
    #[cfg(target_os = "linux")]
    pub dark: bool,
    /// The list's keyboard focus: a press focuses it, keys move the selection while it holds it.
    pub focus: crate::forms::Sink,
    /// The marquee's band.
    pub accent: Hsla,
    pub on_accent: Hsla,
    /// The keyboard focus ring, 2 px wide.
    pub ring_color: Hsla,
    pub ring_inner: Option<Hsla>,
    pub ring_radius: Pixels,
}

/// How an inset list (a sidebar's) draws its selection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SidebarSelection {
    pub adwaita: bool,
    /// From the list's edges.
    pub inset: f32,
    /// SubtleFillColorTertiary for pressed and selected pointer-over rows.
    pub fluent_pressed: Option<Hsla>,
}

impl SidebarSelection {
    fn inner(self, b: Bounds<Pixels>) -> Bounds<Pixels> {
        let y = if self.fluent_pressed.is_some() { px(2.) } else { px(1.) };
        Bounds::new(
            point(b.origin.x + px(self.inset), b.origin.y + y),
            size((b.size.width - px(self.inset * 2.)).max(px(0.)), (b.size.height - y * 2.).max(px(0.))),
        )
    }
}

pub(crate) struct Prepainted {
    hitbox: Hitbox,
    /// Indices into `rows` that are painted, with their bounds.
    placed: Vec<(usize, Bounds<Pixels>)>,
    selected: Vec<(RowId, Bounds<Pixels>)>,
    disclosures: Vec<(Bounds<Pixels>, bool)>,
    header: Option<Bounds<Pixels>>,
    /// The router's offset and scrollable range this frame.
    scrolled: (f32, f32),
    scrollbar: Option<AnyElement>,
    /// Over each placed row of a list whose rows carry files out of the app, the element GPUI's
    /// own drag starts from: any row, since a drag from one carries the whole selection.
    handles: Vec<AnyElement>,
}

impl IntoElement for VirtualList {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

fn rect(b: Bounds<Pixels>) -> Rect {
    Rect::new(b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(), b.size.height.as_f32())
}

impl VirtualList {
    /// The marquee's band in window coordinates, cut to the viewport.
    fn band(&self, view: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let presenters = self.presenters.borrow();
        let m = presenters.get(&self.node)?.marquee.as_ref()?;
        let top = self.props.handle.0.borrow().scroll_top();
        let y = view.origin.y.as_f32() + (m.from.1 - top) as f32;
        let (x0, x1) = (m.from.0.min(m.to.0), m.from.0.max(m.to.0));
        let (y0, y1) = (y.min(m.to.1), y.max(m.to.1));
        let band = Bounds::from_corners(point(px(x0), px(y0)), point(px(x1), px(y1)));
        Some(band.intersect(&view))
    }

    /// Asks the app for the rows the model wants when they are not the ones rendered.
    fn ask_for_rows(&self, render: Range<usize>, edges: (bool, bool), cx: &mut App) {
        let rendered: HashSet<RowId> = self.rows.iter().map(|r| r.tag.row).collect();
        let core = self.props.handle.0.borrow();
        let wanted: Vec<RowId> = render.clone().filter_map(|i| core.row(i)).collect();
        drop(core);
        let mut presenters = self.presenters.borrow_mut();
        let p = presenters.entry(self.node).or_default();
        let missing = wanted.len() != rendered.len() || wanted.iter().any(|r| !rendered.contains(r));
        let edges_changed = p.edges != edges;
        if (missing && p.asked.as_ref() != Some(&render)) || edges_changed {
            p.asked = Some(render);
            p.edges = edges;
            drop(presenters);
            self.emit.emit(ViewportChanged { at_start: edges.0, at_end: edges.1 });
            (self.wake)(cx);
        }
    }
}

impl gpui::Element for VirtualList {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Integer(self.node.0))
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
        let mut style = Style::default();
        style.refine(&self.props.style);
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Prepainted {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        window.set_focus_handle(&self.focus.focus, cx);
        let header = self.header.as_mut().map(|h| {
            let available = size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent);
            let measured = h.layout_as_root(available, window, cx);
            h.prepaint_at(bounds.origin, window, cx);
            Bounds::new(bounds.origin, measured)
        });
        let header_h = header.map_or(Pixels::ZERO, |h| h.size.height);
        let view = Bounds::new(
            point(bounds.origin.x, bounds.origin.y + header_h),
            size(bounds.size.width, (bounds.size.height - header_h).max(px(0.))),
        );
        let width = view.size.width.as_f32();
        let handle = self.props.handle.clone();
        let grid = handle.0.borrow().grid();

        let viewport = nd_core::Size { width, height: view.size.height.as_f32() };
        {
            let mut core = handle.0.borrow_mut();
            core.set_viewport(f64::from(width), f64::from(viewport.height));
            core.set_time(now());
        }
        // The window's router owns scroll motion (momentum, rubber band, nested arbitration); the
        // model owns position. What the router moved since the last frame goes to the model as a
        // user scroll.
        let routed = self.backend.gestures.list_offset(self.window_id, self.node);
        let last = self.presenters.borrow().get(&self.node).and_then(|p| p.router);
        let delta = routed.zip(last).map_or(0., |(routed, last)| routed - last);
        if delta != 0. {
            handle.0.borrow_mut().scroll_by(f64::from(delta));
        }
        let held = self.presenters.borrow().get(&self.node).and_then(|p| p.marquee.as_ref().map(|m| m.to.1));
        let edge = held.map_or(0., |y| edge_speed(y, rect(view)));
        if edge != 0. {
            handle.0.borrow_mut().scroll_by(f64::from(edge));
            window.request_animation_frame();
        }
        // Rows are laid out only where it matters: in the viewport, or with a height the model
        // has not measured at this width. Overscan rows already measured are only kept ready.
        let kind = self.props.kind.clone();
        let by_row: HashMap<RowId, usize> = self.rows.iter().enumerate().map(|(i, r)| (r.tag.row, i)).collect();
        let mut laid: HashSet<usize> = HashSet::new();
        for _ in 0..4 {
            let need: Vec<usize> = {
                let core = handle.0.borrow();
                let visible: HashSet<RowId> = core.visible().iter().map(|p| p.row).collect();
                self.rows
                    .iter()
                    .enumerate()
                    .filter(|(i, r)| !laid.contains(i) && (visible.contains(&r.tag.row) || !core.is_fresh(r.tag.row)))
                    .map(|(i, _)| i)
                    .collect()
            };
            if need.is_empty() {
                break;
            }
            for i in need {
                let row = &mut self.rows[i];
                let indent = tree_indent(&kind, &handle, row.tag.row);
                let available = match grid {
                    Some(g) => size(
                        AvailableSpace::Definite(px(g.item_width as f32)),
                        AvailableSpace::Definite(px(g.item_height as f32)),
                    ),
                    None => size(AvailableSpace::Definite(px((width - indent).max(0.))), AvailableSpace::MinContent),
                };
                let measured = row.element.layout_as_root(available, window, cx);
                handle.0.borrow_mut().report_height(row.tag.row, f64::from(measured.height.as_f32()));
                laid.insert(i);
            }
        }
        let layout = handle.0.borrow_mut().layout();
        // Keep the router on the model's position (rows above changed height, a jump, new rows),
        // without stopping a fling; past an edge the difference is the rubber band, drawn as is.
        let (lo, hi) = handle.0.borrow().bounds();
        let range = (hi - lo) as f32;
        let model = (layout.scroll_top - lo) as f32;
        let synced =
            self.backend.gestures.sync_list(self.window_id, self.node, &self.props.gestures, viewport, range, model);
        let overscroll = synced - synced.clamp(0., range.max(0.));
        self.presenters.borrow_mut().entry(self.node).or_default().router = Some(synced);
        self.ask_for_rows(layout.render.clone(), (layout.at_start, layout.at_end), cx);
        if handle.0.borrow().animating() || layout.unmeasured {
            window.request_animation_frame();
        }

        let selected: HashSet<RowId> = self.props.selected.iter().copied().collect();
        let focused = self.focus.focus.is_focused(window);
        let cursor = (self.presenters.borrow().get(&self.node).filter(|_| focused))
            .and_then(|p| Some((p.cursor?, p.cursor_turned)));
        let files = (self.props.drag_kind.is_some() && !self.props.drag_files.is_empty())
            .then(|| Rc::new(self.props.drag_files.clone()));
        let mut handles = Vec::new();
        let mut placed = Vec::new();
        let mut painted = Vec::new();
        let mut sel = Vec::new();
        let mut disclosures = Vec::new();
        window.with_content_mask(Some(ContentMask { bounds: view }), |window| {
            for p in &layout.visible {
                let Some(&i) = by_row.get(&p.row) else { continue };
                let tag = meta(&handle, p.row);
                let indent = tree_indent(&kind, &handle, p.row);
                if !laid.contains(&i) {
                    let available =
                        size(AvailableSpace::Definite(px((width - indent).max(0.))), AvailableSpace::MinContent);
                    self.rows[i].element.layout_as_root(available, window, cx);
                }
                let x = match grid {
                    Some(g) => p.lane as f32 * (g.item_width + g.gap) as f32,
                    None => indent,
                };
                // Rounded to whole points like the rest of GPUI's layout, so rows tile exactly.
                let origin =
                    point(view.origin.x + px(x), view.origin.y + px((p.y - f64::from(overscroll)).round() as f32));
                let h = match grid {
                    Some(g) => g.item_height as f32,
                    None => p.height as f32,
                };
                let w = match grid {
                    Some(g) => g.item_width as f32,
                    None => width - indent,
                };
                let row_bounds = Bounds::new(origin, size(px(w), px(h)));
                let name = ElementId::NamedInteger(format!("nd-row-{}", self.node.0).into(), p.row.0);
                if let Some((_, turned)) = cursor.filter(|(row, _)| *row == p.row) {
                    window.insert_key_control(name.clone(), turned, false);
                }
                let across = if grid.is_some() {
                    row_bounds
                } else {
                    Bounds { size: size(view.size.width, px(h)), ..row_bounds }
                };
                window.insert_control(name, across);
                self.rows[i].element.prepaint_at(origin, window, cx);
                let full = Bounds::new(point(view.origin.x, origin.y), size(view.size.width, px(h)));
                if selected.contains(&p.row) {
                    sel.push((p.row, if grid.is_some() { row_bounds } else { full }));
                }
                if let Some(files) = &files {
                    use gpui::{
                        AppContext as _, InteractiveElement as _, StatefulInteractiveElement as _, Styled as _,
                    };
                    let b = if grid.is_some() { row_bounds } else { full };
                    let out = FilesOut { node: self.node, presenters: self.presenters.clone(), files: files.clone() };
                    let mut handle = gpui::div()
                        .id(ElementId::NamedInteger("drag-out".into(), p.row.0))
                        .w(b.size.width)
                        .h(b.size.height)
                        .on_drag(out, |_, _, _, cx| cx.new(|_| gpui::Empty))
                        .external_drag_payload(|out: &FilesOut, _, _| out.payload())
                        .into_any_element();
                    handle.layout_as_root(
                        size(AvailableSpace::Definite(b.size.width), AvailableSpace::Definite(b.size.height)),
                        window,
                        cx,
                    );
                    handle.prepaint_at(b.origin, window, cx);
                    handles.push(handle);
                }
                if tag.expandable {
                    let d = Bounds::new(point(origin.x - px(INDENT), origin.y), size(px(INDENT), px(h)));
                    disclosures.push((d, tag.expanded));
                }
                placed.push((i, row_bounds));
                painted.push((p.row, self.rows[i].node, rect(row_bounds)));
            }
        });
        let mut presenters = self.presenters.borrow_mut();
        let state = presenters.entry(self.node).or_default();
        if self.props.selection == Selection::Single
            && !self.props.own_highlight
            && let [row] = self.props.selected.as_slice()
            && let [(_, b)] = sel.as_mut_slice()
            && let Some(index) = handle.0.borrow().index_of(*row)
        {
            if let Some(tile) = &self.target
                && let Some(r) = tile.bounds.borrow().get(&tile.id)
            {
                *b = Bounds::new(point(px(r.origin.x), px(r.origin.y)), size(px(r.size.width), px(r.size.height)));
            } else if self.props.inset || self.sidebar.fluent_pressed.is_some() {
                *b = self.sidebar.inner(*b);
            }
            let target = Bounds::new(b.origin - view.origin, b.size);
            let scroll = layout.scroll_top + f64::from(overscroll);
            *b = state.highlight.sample(
                (*row, index, self.target.as_ref().map(|t| (t.id, t.index))),
                target,
                Scroll { top: scroll, routed: delta, height: view.size.height },
                self.time,
                self.reduce,
            );
            b.origin += view.origin;
            if let Some(tile) = &self.target {
                tile.coverage.set(*b);
            }
            if state.highlight.slide.moving(self.time) {
                window.request_animation_frame();
            }
        } else if self.props.selection == Selection::Single
            && !self.props.own_highlight
            && self.props.selected.len() == 1
            && sel.is_empty()
            && layout.visible.iter().any(|p| selected.contains(&p.row))
        {
            // A jump can need a frame to materialize the newly visible row.
            window.request_animation_frame();
        } else {
            state.highlight = Highlight::default();
            if self.props.inset || self.sidebar.fluent_pressed.is_some() {
                for (_, b) in &mut sel {
                    *b = self.sidebar.inner(*b);
                }
            }
        }
        if self.backend.laid.borrow().dragging && state.painted != painted {
            self.backend.laid.borrow_mut().drag_stale = true;
            window.request_animation_frame();
        }
        let moves = state.painted != painted || state.viewport != rect(view) || handle.0.borrow().animating();
        let shown = self.backend.laid.borrow().shown(window);
        state.rest = Some((Rest::new(shown, moves, state.rest.map(|(rest, _)| rest)), handle.0.borrow().generation()));
        state.painted = painted;
        state.viewport = rect(view);
        if state.menu_due.is_some_and(|(_, row)| crate::menu_keys::shown(state, row).is_some()) {
            (self.wake)(cx);
        }
        if state.seen != self.props.selected {
            state.seen = self.props.selected.clone();
            if state.reported != self.props.selected {
                state.reported = self.props.selected.clone();
                state.anchor = self.props.selected.last().copied();
                state.cursor = state.anchor;
                state.cursor_turned = None;
            }
        }
        if edge != 0.
            && let Some(m) = state.marquee.as_mut()
        {
            let now = swept(&handle, rect(view), self.row_gutter, m);
            if now != m.swept {
                m.swept = now;
                let rows = selection::marquee(handle.0.borrow().ids(), &m.base, &m.swept, m.extend);
                state.reported = rows.clone();
                self.emit.emit(RowsSelected { rows, cursor: state.cursor });
                (self.wake)(cx);
            }
        }
        // Outside the window the platform draws the picture.
        let preview = state.drag.as_ref().filter(|d| !d.handed).map(|d| {
            let picture = d.picture.as_ref().map(|picture| (picture.image.clone(), picture.size));
            (d.at - d.grab, d.size, picture, d.item.ids.len())
        });
        drop(presenters);
        if let Some((origin, size, picture, count)) = preview {
            use gpui::{ParentElement as _, Styled as _};
            let card = gpui::div().w(size.width).h(size.height);
            let mut card = match picture {
                Some((image, size)) => {
                    card.child(gpui::img(image).absolute().top_0().left_0().w(size.width).h(size.height))
                }
                None => card
                    .rounded(px(6.))
                    .border_1()
                    .border_color(self.accent)
                    .bg(self.selection_color.opacity(0.85))
                    .opacity(0.9),
            };
            if count > 1 {
                card = card.child(
                    gpui::div()
                        .absolute()
                        .top(px(-8.))
                        .right(px(-8.))
                        .min_w(px(20.))
                        .h(px(20.))
                        .px(px(5.))
                        .rounded_full()
                        .bg(self.accent)
                        .text_color(self.on_accent)
                        .text_size(px(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(count.to_string()),
                );
            }
            let mut card = card.into_any_element();
            card.layout_as_root(gpui::AvailableSpace::min_size(), window, cx);
            window.defer_draw(card, origin, 2, None);
        }
        let scrollbar = self.scrollbar.and_then(|look| {
            use gpui::{ParentElement as _, Styled as _};
            let frame = crate::scrollbar::Frame {
                backend: &self.backend,
                source: crate::scrollbar::Source::Gestures,
                window: self.window_id,
                node: self.node,
                time: self.time,
                axis: gpui::Axis::Vertical,
                length: view.size.height.as_f32(),
                cross: view.size.width.as_f32(),
                reduce_motion: self.reduce,
            };
            let bar = crate::scrollbar::indicator(look, frame, window)?;
            let mut layer = gpui::div().relative().w(view.size.width).h(view.size.height).child(bar).into_any_element();
            layer.layout_as_root(view.size.map(AvailableSpace::Definite), window, cx);
            layer.prepaint_at(view.origin, window, cx);
            Some(layer)
        });
        Prepainted { hitbox, placed, selected: sel, disclosures, header, scrolled: (synced, range), handles, scrollbar }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut Prepainted,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let emit = self.emit.clone();
        let wake = self.wake.clone();
        // An unselectable row leaves the pointer and presses to its own content.
        let rows: Vec<(RowId, Bounds<Pixels>)> = prepainted
            .placed
            .iter()
            .filter(|(i, _)| self.rows[*i].tag.selectable)
            .map(|(i, b)| (self.rows[*i].tag.row, *b))
            .collect();
        let unselectable: HashSet<RowId> = prepainted
            .placed
            .iter()
            .filter(|(i, _)| !self.rows[*i].tag.selectable)
            .map(|(i, _)| self.rows[*i].tag.row)
            .collect();
        let disclosures: Vec<(RowId, Bounds<Pixels>, bool)> = prepainted
            .placed
            .iter()
            .map(|(i, b)| (self.rows[*i].tag.row, *b, meta(&self.props.handle, self.rows[*i].tag.row)))
            .filter(|(_, _, m)| m.expandable)
            .map(|(r, b, m)| (r, b, m.expanded))
            .collect();
        let selection = self.props.selection;
        let selected = self.props.selected.clone();
        let tree = self.props.kind == ListKind::Tree;
        let grid = self.props.kind == ListKind::Grid;
        let hitbox = prepainted.hitbox.clone();
        let view_rect = self.presenters.borrow().get(&self.node).map_or(rect(bounds), |p| p.viewport);
        let ctx = Pick {
            node: self.node,
            handle: self.props.handle.clone(),
            presenters: self.presenters.clone(),
            emit: emit.clone(),
            wake: wake.clone(),
            selection,
            selected: selected.clone(),
            unselectable: Rc::new(unselectable),
            card: self.card,
        };
        // Before any child paints: painting one leaves GPUI's active dispatch node on it, and a
        // key listener added after would sit off the list's focus path.
        if selection != Selection::None {
            let (pick, focus) = (ctx.clone(), self.focus.clone());
            let page = (view_rect.size.height / self.props.handle.0.borrow().estimate().max(1.) as f32) as usize;
            window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !focus.focus.is_focused(window) {
                    return;
                }
                let before = pick.with(|p| p.cursor);
                let used = pick.key(event, tree, page.saturating_sub(1).max(1), cx);
                pick.with(|p| {
                    if Some(p.cursor) != before {
                        p.cursor_turned = window.turns_keys_at();
                    }
                });
                if used {
                    focus.keyboard();
                    cx.stop_propagation();
                    window.refresh();
                }
            });
        }
        // Before the list's own listeners, so the list sees every move before GPUI's drag start
        // on a row stops it from reaching further.
        for handle in &mut prepainted.handles {
            handle.paint(window, cx);
        }
        // The row under the pointer gets the hover fill, as GTK's navigation lists and boxed
        // tables show it; a move onto another row repaints. A plain list of mixed rows (a page
        // of headers and shelves) leaves hover to the rows themselves.
        let fluent = self.sidebar.fluent_pressed;
        let hovers = selection != Selection::None
            && (fluent.is_some() || self.props.inset || matches!(self.props.kind, ListKind::Table(_) | ListKind::Tree));
        let gutter = self.row_gutter;
        let row_at = move |rows: &[(RowId, Bounds<Pixels>)], at: Point<Pixels>| {
            if !row_span(view_rect, gutter).contains(&at.x.as_f32()) {
                return None;
            }
            rows.iter()
                .find(|(_, b)| if grid { b.contains(&at) } else { at.y >= b.top() && at.y < b.bottom() })
                .map(|(r, b)| (*r, *b))
        };
        if self.scrollbar.is_some() && prepainted.scrolled.1 > 0. {
            let (bars, node, hitbox) = (self.backend.scrollbars.clone(), self.node, hitbox.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Capture
                    && event.position.y >= px(view_rect.origin.y)
                    && hitbox.is_hovered(window)
                    && bars.pointer_moved(node)
                {
                    window.refresh();
                }
            });
        }
        let hovered = (hovers && hitbox.is_hovered(window)).then(|| row_at(&rows, window.mouse_position())).flatten();
        if hovers {
            let (rows, hitbox) = (rows.clone(), hitbox.clone());
            let shown = hovered.map(|(r, _)| r);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let now = hitbox.is_hovered(window).then(|| row_at(&rows, event.position)).flatten().map(|(r, _)| r);
                if now != shown {
                    window.refresh();
                }
            });
        }
        let all: Vec<(RowId, Bounds<Pixels>)> =
            prepainted.placed.iter().map(|(i, b)| (self.rows[*i].tag.row, *b)).collect();
        let marquees = matches!(self.props.kind, ListKind::Table(_) | ListKind::Grid) && selection != Selection::None;
        let drags = self.props.drag_kind.is_some();
        let drag_kind = self.props.drag_kind.clone();
        let drag_ids = Rc::new(self.props.drag_ids.clone());
        let focus = self.focus.clone();
        let pick = ctx.clone();
        // A press a row's own control took focus for (a text field renaming the row) is that
        // control's: the list neither selects, activates nor takes the keys.
        let before: Rc<RefCell<Option<gpui::FocusHandle>>> = Rc::default();
        let held = before.clone();
        window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                *held.borrow_mut() = window.focused(cx);
            }
        });
        let pressed_ids = drag_ids.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            let now = window.focused(cx);
            if now.is_some() && now != before.borrow_mut().take() && now.as_ref() != Some(&focus.focus) {
                return;
            }
            let at = event.position;
            let in_view = at.y.as_f32() >= view_rect.origin.y;
            if event.button == MouseButton::Left && in_view {
                focus.pressed();
                focus.take_focus(window, cx);
            }
            if tree
                && event.button == MouseButton::Left
                && let Some((row, _, expanded)) = disclosures.iter().find(|(_, b, _)| {
                    at.y >= b.top() && at.y < b.bottom() && at.x < b.left() && at.x >= b.left() - px(INDENT)
                })
            {
                emit.emit(RowDisclosed { row: *row, expanded: !expanded });
                wake(cx);
                return;
            }
            let extend = Extend::from(crate::gestures::key_modifiers(&event.modifiers));
            let hit = row_at(&all, at).map(|(r, _)| r);
            match (event.button, hit) {
                // It still drags when the app lets it (a separator between tabs), without selecting.
                (MouseButton::Left, Some(row)) if pick.unselectable.contains(&row) => {
                    if drags
                        && pressed_ids.contains_key(&row)
                        && let Some((_, b)) = all.iter().find(|(r, _)| *r == row)
                    {
                        pick.with(|p| p.press = Some((row, at, *b)));
                    }
                }
                (MouseButton::Left, Some(row)) if event.click_count >= 2 => {
                    emit.emit(RowActivated(row));
                    wake(cx);
                }
                (MouseButton::Left, Some(row)) if selection != Selection::None => {
                    if fluent.is_some() {
                        pick.with(|p| p.pressed_row = Some(row));
                        window.refresh();
                    }
                    let dragged = drags && pressed_ids.contains_key(&row);
                    if dragged && let Some((_, b)) = all.iter().find(|(r, _)| *r == row) {
                        pick.with(|p| p.press = Some((row, at, *b)));
                    }
                    // A row that may drag selects on release, so the press that starts a drag
                    // reports no selection (an app playing on select would play the dragged row).
                    let collapses =
                        selection == Selection::Multiple && extend == Extend::default() && selected.contains(&row);
                    if collapses || (dragged && extend == Extend::default()) {
                        pick.with(|p| p.pending = Some((row, at)));
                        return;
                    }
                    pick.click(row, extend, window, cx);
                }
                // The context menu acts on what is selected: a right click outside the selection
                // selects that row alone first, as Finder and Nautilus do.
                (MouseButton::Right, Some(row))
                    if selection != Selection::None
                        && !selected.contains(&row)
                        && !pick.unselectable.contains(&row) =>
                {
                    pick.click(row, Extend::default(), window, cx);
                }
                (MouseButton::Left, None) if in_view && selection != Selection::None => {
                    let keep = selection == Selection::Multiple && extend != Extend::default();
                    if !keep && !selected.is_empty() {
                        pick.report(Vec::new(), None, cx);
                    }
                    if marquees && selection == Selection::Multiple {
                        let top = pick.handle.0.borrow().scroll_top();
                        let from = (at.x.as_f32(), top + f64::from(at.y.as_f32() - view_rect.origin.y));
                        let base = if keep { selected.clone() } else { Vec::new() };
                        let m = Marquee { from, to: (at.x.as_f32(), at.y.as_f32()), base, extend, swept: Vec::new() };
                        pick.with(|p| p.marquee = Some(m));
                    }
                }
                _ => {}
            }
        });
        let pick = ctx.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            if let Some(kind) = &drag_kind
                && pick.drag(kind, &drag_ids, event, window, cx)
            {
                window.refresh();
                return;
            }
            let at = (event.position.x.as_f32(), event.position.y.as_f32());
            let moved = pick.with(|p| {
                if p.pending.is_some_and(|(_, from)| {
                    (from.x.as_f32() - at.0).abs() > SLOP || (from.y.as_f32() - at.1).abs() > SLOP
                }) {
                    p.pending = None;
                }
                let m = p.marquee.as_mut()?;
                m.to = at;
                let now = swept(&pick.handle, p.viewport, gutter, m);
                (now != m.swept).then(|| {
                    m.swept = now;
                    selection::marquee(pick.handle.0.borrow().ids(), &m.base, &m.swept, m.extend)
                })
            });
            if let Some(rows) = moved.flatten() {
                let cursor = pick.with(|p| p.cursor).flatten();
                pick.report(rows, cursor, cx);
            }
            if pick.with(|p| p.marquee.is_some()) == Some(true) {
                window.refresh();
            }
        });
        let pick = ctx.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && event.button == MouseButton::Left
                && fluent.is_some()
                && pick.with(|p| p.pressed_row.take()).flatten().is_some()
            {
                window.refresh();
            }
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            let (pending, marquee, drag) = pick
                .with(|p| (p.pending.take(), p.marquee.take(), (p.press.take(), p.drag.take()).1))
                .unwrap_or_default();
            if let Some(mut drag) = drag {
                drag.end(window, cx);
                let source =
                    crate::nav::drag_source(&drag.item, nd_ui::GesturePhase::Ended, event.position, &event.modifiers);
                pick.emit.emit(source);
                (pick.wake)(cx);
                cx.stop_propagation();
                window.refresh();
                return;
            }
            if let Some((row, _)) = pending.filter(|_| !window.input_predates_target()) {
                pick.click(row, Extend::default(), window, cx);
            }
            if marquee.is_some() {
                window.refresh();
            }
        });
        // The platform's drag ended (dropped in another app, or let go nowhere): the release
        // never reached this window, so the drag ends where the pointer left it. A drop back in
        // this window arrives as a release first and has already ended it.
        let pick = ctx.clone();
        window.on_mouse_event(move |event: &gpui::FileDropEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !matches!(event, gpui::FileDropEvent::Ended) {
                return;
            }
            let Some(mut drag) = pick.with(|p| p.drag.take_if(|d| d.handed)).flatten() else { return };
            drag.end(window, cx);
            pick.with(|p| p.press = None);
            let mut source =
                crate::nav::drag_source(&drag.item, nd_ui::GesturePhase::Ended, drag.at, &gpui::Modifiers::default());
            source.native = true;
            pick.emit.emit(source);
            (pick.wake)(cx);
            window.refresh();
        });

        if let (Some(header), Some(_)) = (self.header.as_mut(), prepainted.header) {
            header.paint(window, cx);
        }
        let view = {
            let p = self.presenters.borrow();
            p.get(&self.node).map(|p| p.viewport)
        };
        let view = view.map_or(bounds, |v| {
            Bounds::new(point(px(v.origin.x), px(v.origin.y)), size(px(v.size.width), px(v.size.height)))
        });
        let selected_rows: HashSet<RowId> = self.props.selected.iter().copied().collect();
        let own = self.props.own_highlight;
        let pressed = fluent.and_then(|_| self.presenters.borrow().get(&self.node)?.pressed_row);
        window.with_content_mask(Some(ContentMask { bounds: view }), |window| {
            if let Some((row, b)) = hovered.filter(|(r, _)| !own && !selected_rows.contains(r)) {
                let full = Bounds::new(point(view.origin.x, b.origin.y), size(view.size.width, b.size.height));
                if self.props.inset || fluent.is_some() {
                    let inner = self.sidebar.inner(full);
                    let color = fluent.filter(|_| pressed == Some(row)).unwrap_or(self.hover_color);
                    window.paint_quad(fill(inner, color).corner_radii(self.selection_radius));
                } else {
                    window.paint_quad(fill(full, self.hover_color));
                }
            }
            let radius = self.target.as_ref().and_then(|tile| tile.radius).unwrap_or(self.selection_radius);
            for (row, b) in prepainted.selected.iter().filter(|_| !own) {
                let over =
                    hovered.is_some_and(|(r, bounds)| r == *row && pressed != Some(r) && bounds.contains(&b.center()));
                let color = fluent.filter(|_| over && self.target.is_none()).unwrap_or(self.selection_color);
                window.paint_quad(fill(*b, color).corner_radii(radius));
                if fluent.is_some() && selection != Selection::None && b.size.height > px(8.) {
                    let mark = if self.target.is_some() {
                        let at = point(b.center().x - px(8.), b.bottom() - px(5.));
                        Bounds::new(at, size(px(16.), px(3.)))
                    } else {
                        // NavigationView keeps a fixed pill. ListViewItem grows it past
                        // 56 px and takes 6 px off its height while pressed.
                        let h = if self.props.inset {
                            px(16.)
                        } else {
                            let available = b.size.height + px(4.);
                            let height = (available - px(40.)).max(px(16.));
                            if pressed == Some(*row) { height - px(6.) } else { height }
                        }
                        .min(b.size.height - px(4.));
                        let at = point(b.origin.x, b.origin.y + (b.size.height - h) / 2.);
                        Bounds::new(at, size(px(3.), h))
                    };
                    window.paint_quad(fill(mark, self.accent).corner_radii(px(1.5)));
                }
            }
            for (b, expanded) in &prepainted.disclosures {
                paint_disclosure(window, *b, *expanded, self.disclosure_color);
            }
            for (i, _) in &prepainted.placed {
                self.rows[*i].element.paint(window, cx);
            }
            let line = self.presenters.borrow().get(&self.node).and_then(|p| p.drop.as_ref()?.line);
            if let Some(y) = line {
                let inset = if self.props.inset { px(self.sidebar.inset) } else { px(0.) };
                let at = point(view.origin.x + inset, px(y) - px(1.));
                let line = Bounds::new(at, size(view.size.width - inset * 2., px(2.)));
                window.paint_quad(fill(line, self.accent).corner_radii(px(1.)));
            }
            enum Ring {
                Focus,
                Drop,
            }
            let row_ring = |b: Bounds<Pixels>, kind: Ring| {
                let b = if grid {
                    b
                } else {
                    Bounds::new(point(view.origin.x, b.origin.y), size(view.size.width, b.size.height))
                };
                let (color, radius) = match kind {
                    Ring::Focus => (self.ring_color, self.ring_radius),
                    Ring::Drop => (self.accent, px(6.)),
                };
                let (bounds, radius) = if fluent.is_some() && matches!(kind, Ring::Focus) {
                    (b.inset(px(1.)), self.selection_radius)
                } else if self.props.inset && self.sidebar.adwaita {
                    (self.sidebar.inner(b), self.selection_radius)
                } else if self.props.inset && matches!(kind, Ring::Focus) {
                    let inset = px(self.sidebar.inset);
                    (
                        Bounds::new(
                            point(b.origin.x + inset, b.origin.y),
                            size(b.size.width - inset * 2., b.size.height),
                        ),
                        radius,
                    )
                } else {
                    (b, radius)
                };
                crate::render::drop_ring(bounds, color, radius)
            };
            let drop = self.presenters.borrow().get(&self.node).and_then(|p| p.drop.clone());
            let target = drop.as_ref().filter(|drop| drop.outlined).and_then(|drop| drop.row);
            let target = target.and_then(|(t, _)| prepainted.placed.iter().find(|(i, _)| self.rows[*i].tag.row == t));
            if let Some((_, b)) = target {
                window.paint_quad(row_ring(*b, Ring::Drop));
            }
            if let Some(p) = self.presenters.borrow_mut().get_mut(&self.node) {
                let shown = self.backend.laid.borrow().shown(window);
                p.drop_shown = drop.filter(|drop| !drop.outlined || target.is_some()).map(|drop| (drop, shown));
            }
            // Finder lets the selection stand in for focus. WinUI always outlines the keyboard row.
            let cursor = self.presenters.borrow().get(&self.node).and_then(|p| p.cursor);
            let placed = cursor
                .filter(|r| fluent.is_some() || !selected_rows.contains(r))
                .and_then(|r| prepainted.placed.iter().find(|(i, _)| self.rows[*i].tag.row == r));
            if let Some((_, b)) = placed.filter(|_| self.focus.ring(window)) {
                let ring = row_ring(*b, Ring::Focus);
                if let Some(inner) = self.ring_inner {
                    let bounds = ring.bounds.inset(px(2.));
                    window.paint_quad(
                        gpui::outline(bounds, inner, gpui::BorderStyle::Solid)
                            .corner_radii((self.selection_radius - px(2.)).max(px(0.))),
                    );
                }
                window.paint_quad(ring);
            }
            if let Some(band) = self.band(view) {
                window.paint_quad(fill(band, self.accent.opacity(0.2)));
                window.paint_quad(gpui::outline(band, self.accent.opacity(0.8), gpui::BorderStyle::Solid));
            }
            if let Some(edges) = self.edges {
                let (offset, max) = prepainted.scrolled;
                nd_adwaita::scroll::paint_edges(window, view, edges, offset, max);
                #[cfg(target_os = "linux")]
                crate::overshoot::paint(
                    window,
                    view,
                    crate::overshoot::radii(&self.props.style, window),
                    self.dark,
                    self.backend.gestures.overshoot(self.window_id, self.node),
                );
            }
            if let Some(bar) = &mut prepainted.scrollbar {
                bar.paint(window, cx);
            }
        });
    }
}

/// What the presenter's input handlers share: the list, its presenter state and the way to
/// report a selection.
#[derive(Clone)]
struct Pick {
    node: NodeId,
    handle: ListHandle,
    presenters: Presenters,
    emit: Emit,
    wake: Wake,
    selection: Selection,
    selected: Vec<RowId>,
    unselectable: Rc<HashSet<RowId>>,
    card: CardLook,
}

impl Pick {
    fn with<T>(&self, f: impl FnOnce(&mut Presenter) -> T) -> Option<T> {
        self.presenters.borrow_mut().get_mut(&self.node).map(f)
    }

    fn report(&self, rows: Vec<RowId>, cursor: Option<RowId>, cx: &mut App) {
        self.with(|p| p.reported = rows.clone());
        self.emit.emit(RowsSelected { rows, cursor });
        (self.wake)(cx);
    }

    fn click(&self, row: RowId, extend: Extend, window: &gpui::Window, cx: &mut App) {
        let anchor = self.with(|p| p.anchor).flatten();
        let picked = {
            let core = self.handle.0.borrow();
            selection::click(core.ids(), &self.selected, anchor, row, self.selection, extend)
        };
        self.with(|p| {
            p.anchor = picked.anchor;
            p.cursor = picked.cursor;
            p.cursor_turned = window.turns_keys_at();
        });
        // A click that leaves the selection as it was reports nothing, as AppKit's table does:
        // apps take a click on the selected row with a tap handler of their own.
        if picked.selected != self.selected {
            self.report(picked.selected, picked.cursor, cx);
        }
    }

    /// A move with the button held: past the slop a press on a row drags the selection (or the
    /// row alone, leaving the selection, when it was not selected), and later moves carry the
    /// drag. True while a drag runs.
    fn drag(
        &self,
        kind: &SharedString,
        ids: &HashMap<RowId, SharedString>,
        event: &MouseMoveEvent,
        window: &gpui::Window,
        cx: &mut App,
    ) -> bool {
        let at = event.position;
        let running = self.with(|p| {
            let d = p.drag.as_mut()?;
            d.at = at;
            Some(d.item.clone())
        });
        if let Some(Some(item)) = running {
            self.emit.emit(crate::nav::drag_source(&item, nd_ui::GesturePhase::Changed, at, &event.modifiers));
            (self.wake)(cx);
            return true;
        }
        let Some(Some((row, from, bounds))) = self.with(|p| p.press) else { return false };
        if (at.x - from.x).abs().as_f32() <= SLOP && (at.y - from.y).abs().as_f32() <= SLOP {
            return false;
        }
        let rows = if self.selected.contains(&row) { self.selected.clone() } else { vec![row] };
        let item = nd_ui::DragItem::many(kind.clone(), rows.iter().filter_map(|r| ids.get(r).cloned()));
        let grab = point(from.x - bounds.origin.x, from.y - bounds.origin.y);
        let size = gpui::size(bounds.size.width.min(px(240.)), bounds.size.height.min(px(120.)));
        let picture = RowPicture::take(Bounds::new(bounds.origin, size), item.ids.len(), &self.card, window);
        self.with(|p| {
            p.press = None;
            p.pressed_row = None;
            p.pending = None;
            p.marquee = None;
            p.drag = Some(RowsDrag {
                item: item.clone(),
                rows,
                handed: false,
                at,
                grab: point(grab.x.min(size.width), grab.y.min(size.height)),
                size,
                picture,
            });
        });
        self.emit.emit(crate::nav::drag_source(&item, nd_ui::GesturePhase::Began, from, &event.modifiers));
        self.emit.emit(crate::nav::drag_source(&item, nd_ui::GesturePhase::Changed, at, &event.modifiers));
        (self.wake)(cx);
        true
    }

    /// A key while the list has focus; true when it was the list's.
    fn key(&self, event: &KeyDownEvent, tree: bool, page: usize, cx: &mut App) -> bool {
        let k = &event.keystroke;
        let m = k.modifiers;
        let (anchor, cursor) = self.with(|p| (p.anchor, p.cursor)).unwrap_or_default();
        let (ids, lanes) = {
            let core = self.handle.0.borrow();
            (core.ids().to_vec(), core.lanes())
        };
        if k.key == "a" && m.secondary(cx) && !m.shift && !m.alt {
            if self.selection != Selection::Multiple {
                return false;
            }
            let rows: Vec<RowId> = ids.iter().copied().filter(|r| !self.unselectable.contains(r)).collect();
            self.report(rows, cursor, cx);
            return true;
        }
        if m.secondary(cx) || m.alt {
            return false;
        }
        let at = cursor.and_then(|c| ids.iter().position(|r| *r == c));
        if (k.key == "enter" || k.key == "kp_enter") && !m.shift {
            let Some(row) = cursor else { return false };
            self.emit.emit(RowActivated(row));
            (self.wake)(cx);
            return true;
        }
        if tree
            && let (Some(i), Some(row)) = (at, cursor)
            && (k.key == "left" || k.key == "right")
        {
            let meta = self.handle.0.borrow().meta(i);
            let open = k.key == "right";
            if meta.expandable && meta.expanded != open {
                self.emit.emit(RowDisclosed { row, expanded: open });
                (self.wake)(cx);
                return true;
            }
            // Left on a collapsed row goes to its parent, right on an open one to its first
            // child, as in NSOutlineView.
            let target = if open {
                (meta.expandable && i + 1 < ids.len()).then_some(i + 1)
            } else {
                (0..i).rev().find(|j| self.handle.0.borrow().meta(*j).depth < meta.depth)
            };
            if let Some(t) = target {
                self.land(&ids, anchor, t, false, cx);
            }
            return true;
        }
        let nav = match k.key.as_str() {
            "up" => Nav::Up,
            "down" => Nav::Down,
            "left" => Nav::Left,
            "right" => Nav::Right,
            "home" => Nav::Home,
            "end" => Nav::End,
            "pageup" => Nav::PageUp,
            "pagedown" => Nav::PageDown,
            _ => return false,
        };
        let Some(t) = selection::step(ids.len(), lanes, at, nav, page, |i| !self.unselectable.contains(&ids[i])) else {
            return matches!(nav, Nav::Up | Nav::Down) || lanes > 1;
        };
        self.land(&ids, anchor, t, m.shift, cx);
        true
    }

    /// The cursor moved by a key to the row at `index`: select and scroll it into view.
    fn land(&self, ids: &[RowId], anchor: Option<RowId>, index: usize, range: bool, cx: &mut App) {
        let picked = selection::key(ids, anchor, ids[index], self.selection, range);
        self.handle.0.borrow_mut().scroll_to(ids[index], Align::Nearest, 0., false);
        self.with(|p| {
            p.anchor = picked.anchor;
            p.cursor = picked.cursor;
        });
        self.report(picked.selected, picked.cursor, cx);
    }
}

/// A small filled triangle: pointing right when collapsed, down when expanded.
fn paint_disclosure(window: &mut gpui::Window, b: Bounds<Pixels>, expanded: bool, color: Hsla) {
    let c = point(b.left() + b.size.width / 2., b.top() + px(INDENT / 2. + 2.));
    let s = px(4.);
    let mut path = gpui::Path::new(if expanded { point(c.x - s, c.y - s / 2.) } else { point(c.x - s / 2., c.y - s) });
    if expanded {
        path.line_to(point(c.x + s, c.y - s / 2.));
        path.line_to(point(c.x, c.y + s / 2.));
    } else {
        path.line_to(point(c.x + s / 2., c.y));
        path.line_to(point(c.x - s / 2., c.y + s));
    }
    window.paint_path(path, color);
}

pub(crate) fn cell_leading(column: usize) -> Pixels {
    px(if column == 0 { 6. } else { 7. })
}

/// A table's header: column titles, clicking a sortable one reports `SortChanged`.
pub(crate) fn header(
    columns: &[nd_virtual::Column],
    look: &crate::render::Look,
    text: gpui::Hsla,
    caption: Option<nd_theme::TypeStyle>,
    gutter: Pixels,
    emit: Emit,
    wake: Wake,
) -> AnyElement {
    use gpui::{InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div};
    let row = div().flex().flex_row().w_full().px(gutter).text_color(text);
    let mut row = match caption {
        Some(style) => row
            .h(style.line_height.max(px(24.)) + px(6.))
            .text_size(style.size)
            .natural_line_height(style.line_height)
            .font_weight(gpui::FontWeight::BOLD),
        None => row.h(px(24.)).border_b_1().border_color(look.border),
    };
    for (i, c) in columns.iter().enumerate() {
        let (emit, wake) = (emit.clone(), wake.clone());
        let (id, sortable, sort) = (c.id.clone(), c.sortable, c.sort);
        let arrow = sort.map(|direction| {
            let icon = match direction {
                nd_virtual::SortDirection::Ascending => Glyph::ChevronUp,
                nd_virtual::SortDirection::Descending => Glyph::ChevronDown,
            };
            glyph(icon, px(16.), text, px(1.75))
        });
        row = row.child(
            div()
                .id(ElementId::Integer(i as u64))
                .w(px(c.width))
                .flex_shrink_0()
                .px(px(6.))
                .when(caption.is_some(), |d| d.pl(cell_leading(i)))
                .flex()
                .items_center()
                .overflow_hidden()
                .gap(px(4.))
                .child(div().min_w_0().truncate().child(c.title.clone()))
                .children(arrow)
                .when(sortable, |d| {
                    d.on_click(move |_, _, cx| {
                        let direction = match sort {
                            Some(nd_virtual::SortDirection::Ascending) => nd_virtual::SortDirection::Descending,
                            _ => nd_virtual::SortDirection::Ascending,
                        };
                        emit.emit(nd_virtual::SortChanged { column: id.clone(), direction });
                        wake(cx);
                    })
                }),
        );
    }
    row.into_any_element()
}

use gpui::prelude::FluentBuilder;

#[cfg(test)]
mod tests {
    use super::*;

    fn row(y: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(y)), size(px(240.), px(height)))
    }

    fn viewport(top: f64) -> Scroll {
        Scroll { top, routed: 0., height: px(240.) }
    }

    #[test]
    fn inserting_above_a_flinging_row_moves_the_slide_origin_with_the_scroll() {
        let mut h = Highlight::default();
        let key = RowId(42);
        h.sample((key, 3, None), row(80., 40.), viewport(100.), 0., false);
        let scroll = Scroll { routed: 12., ..viewport(152.) };
        assert_eq!(h.sample((key, 4, None), row(108., 40.), scroll, 1., false), row(68., 40.));
    }

    #[test]
    fn pinned_tile_tracks_each_resize_frame() {
        let mut h = Highlight::default();
        for i in 0..40 {
            let mut tile = row(10., 64. + i as f32);
            tile.origin.x = px(150. + 2. * i as f32);
            tile.size.width = px(60. + i as f32);
            assert_eq!(
                h.sample((RowId(1), 1, Some((NodeId(3), 0))), tile, viewport(0.), f64::from(i) / 60., false),
                tile
            );
        }
    }

    #[test]
    fn selection_slides_between_measured_rows_and_reverses_from_the_last_frame() {
        let mut h = Highlight::default();
        let (a, b) = (row(9., 53.), row(112., 84.));
        assert_eq!(h.sample((RowId(1), 1, None), a, viewport(0.), 0., false), a);
        assert_eq!(h.sample((RowId(3), 3, None), b, viewport(0.), 1., false), a);
        let mid = h.sample((RowId(3), 3, None), b, viewport(0.), 1.034, false);
        assert!(mid.top() > a.top() && mid.top() < b.top());
        assert!(mid.size.height > a.size.height && mid.size.height < b.size.height);
        assert_eq!(h.sample((RowId(1), 1, None), a, viewport(0.), 1.034, false), mid);
        assert!(h.slide.moving(1.034));
        assert_eq!(h.sample((RowId(1), 1, None), a, viewport(0.), 2., false), a);
        assert!(!h.slide.moving(2.));
    }

    #[test]
    fn scrolling_up_while_correcting_an_estimate_keeps_the_highlight_on_its_row() {
        let mut core = nd_virtual::Core::new();
        core.set_estimate(40.);
        core.set_viewport(240., 240.);
        core.set_rows((0..30).map(RowId).collect());
        core.scroll_to_offset(400.);
        let mut h = Highlight::default();
        let mut sample = |layout: nd_virtual::Layout, now| {
            let p = layout.visible.iter().find(|p| p.row == RowId(12)).unwrap();
            let target = row(p.y as f32, p.height as f32);
            assert_eq!(h.sample((p.row, p.index, None), target, viewport(layout.scroll_top), now, false), target);
            p.y
        };
        assert_eq!(sample(core.layout(), 0.), 80.);
        core.scroll_by(-10.);
        core.report_height(RowId(8), 90.);
        let layout = core.layout();
        assert_eq!(layout.scroll_top, 440.);
        assert_eq!(sample(layout, 0.016), 90.);
    }

    #[test]
    fn an_insert_above_the_same_key_slides_but_scrolling_tracks_the_content() {
        let mut h = Highlight::default();
        let key = RowId(42);
        let (before, after) = (row(26., 48.), row(81., 48.));
        h.sample((key, 1, None), before, viewport(0.), 0., false);
        assert_eq!(h.sample((key, 2, None), after, viewport(0.), 1., false), before);
        let mid = h.sample((key, 2, None), after, viewport(0.), 1.034, false);
        assert!(mid.top() > before.top() && mid.top() < after.top());
        assert_eq!(h.sample((key, 2, None), after, viewport(0.), 2., false), after);
        assert_eq!(h.sample((key, 2, None), before, viewport(55.), 3., false), before);
        assert!(!h.slide.moving(3.));
    }

    #[test]
    fn a_jump_starts_at_the_edge_the_old_row_crossed() {
        for (scroll, edge) in [(400., -40.), (-400., 240.)] {
            let mut h = Highlight::default();
            let from = row(120., 40.);
            let to = row(80., 40.);
            h.sample((RowId(1), 1, None), from, viewport(0.), 0., false);
            assert_eq!(h.sample((RowId(2), 2, None), to, viewport(scroll), 1., false), row(edge, 40.));
            let mid = h.sample((RowId(2), 2, None), to, viewport(scroll), 1.034, false);
            assert!(mid.top() > px(edge.min(80.)) && mid.top() < px(edge.max(80.)));
            assert_eq!(h.sample((RowId(2), 2, None), to, viewport(scroll), 2., false), to);
        }
    }

    #[test]
    fn down_at_the_bottom_edge_starts_at_the_row_scrolled_up_one_place() {
        let mut h = Highlight::default();
        let bottom = row(200., 40.);
        h.sample((RowId(5), 5, None), bottom, viewport(0.), 0., false);
        assert_eq!(h.sample((RowId(6), 6, None), bottom, viewport(40.), 1., false), row(160., 40.));
        let mid = h.sample((RowId(6), 6, None), bottom, viewport(40.), 1.034, false);
        assert!(mid.top() > px(160.) && mid.top() < bottom.top());
        assert_eq!(h.sample((RowId(6), 6, None), bottom, viewport(40.), 2., false), bottom);
    }

    #[test]
    fn reduced_motion_cancels_the_trip_including_a_grid_lane_change() {
        let mut h = Highlight::default();
        let a = row(0., 64.);
        let mut b = a;
        b.origin.x = px(250.);
        h.sample((RowId(1), 1, None), a, viewport(0.), 0., false);
        assert_eq!(h.sample((RowId(2), 2, None), b, viewport(0.), 1., false), a);
        let mid = h.sample((RowId(2), 2, None), b, viewport(0.), 1.03, false);
        assert!(mid.left() > a.left() && mid.left() < b.left());
        assert_eq!(h.sample((RowId(2), 2, None), b, viewport(0.), 1.04, true), b);
        assert_eq!(h.sample((RowId(1), 1, None), a, viewport(0.), 1.05, true), a);
        assert!(!h.slide.moving(1.05));
    }
}
