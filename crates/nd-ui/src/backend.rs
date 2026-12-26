//! The backend seam (ARCHITECTURE.md 3.15). `nd-ui` drives every backend through [`Backend`]:
//! `nd-backend-appkit`, `nd-backend-gpui` and [`crate::test_backend::TestBackend`].
//!
//! Contract every implementation can rely on, and the conformance suite checks:
//! - Mutating ops arrive only between [`Backend::begin`] and [`Backend::commit`], one transaction
//!   per window per frame. [`crate::transaction::Transaction`] is the only producer.
//! - Inside a transaction ops arrive in [`Phase`] order: creates, structural ops (parents
//!   first), updates, frames, focus, releases.
//! - A node is named only between its `create` and its `release`. The backend holds one strong
//!   reference per node from `create` and drops it on `release`.
//! - Main thread only. A backend never calls back into `nd-ui`; native callbacks push onto the
//!   [`EventQueue`] it was given, which `nd-ui` drains after the transaction (3.13).
//! - Measuring happens inside the transaction, after updates and before frames, so a node
//!   created in this frame can be measured in the frame that lays it out.
//! - During live resize the whole transaction runs synchronously inside the OS resize pass.

use std::any::{Any, TypeId};
use std::fmt;
use std::rc::Rc;

use nd_core::{NodeId, Rect, Size, WindowId};
use nd_gpui::gpui::{SharedString, StyleRefinement};

use crate::events::EventQueue;

/// What a retained node is, decided at create time and never changed. A node whose kind changes
/// is released and recreated by the reconciler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    /// The window's content root. Created once per window and never inserted anywhere.
    Root,
    /// A styled container (`div`); a layer-backed view on AppKit.
    View,
    /// A text run.
    Text,
    /// A `canvas` painted through `Painter`.
    Canvas,
    /// An `img`.
    Image,
    /// A `NativeWidget`, built-in or app-defined.
    Widget(WidgetKind),
}

type SemanticsFn = fn(&dyn AnyProps) -> Option<crate::semantics::Semantics>;
type StyleFn = for<'a> fn(&'a dyn AnyProps) -> Option<&'a StyleRefinement>;
type NoteFn = fn(&dyn AnyProps) -> Option<crate::semantics::ControlNote>;
type RespondFn = fn(&dyn AnyProps, &crate::semantics::SemanticAction) -> Option<crate::semantics::Response>;
type RespondPartFn = fn(&dyn AnyProps, &str, &crate::semantics::SemanticAction) -> Option<crate::semantics::Response>;

/// Names a `NativeWidget` implementation by its Rust type. Equal kinds have the same type.
#[derive(Clone, Copy, Debug)]
pub struct WidgetKind {
    pub name: &'static str,
    pub type_id: TypeId,
    semantics: Option<SemanticsFn>,
    style: Option<StyleFn>,
    note: Option<NoteFn>,
    respond: Option<RespondFn>,
    respond_part: Option<RespondPartFn>,
}

impl PartialEq for WidgetKind {
    fn eq(&self, other: &Self) -> bool {
        self.type_id == other.type_id
    }
}

impl Eq for WidgetKind {}

impl std::hash::Hash for WidgetKind {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.type_id.hash(state);
    }
}

impl WidgetKind {
    pub fn of<W: 'static>() -> Self {
        Self {
            name: std::any::type_name::<W>(),
            type_id: TypeId::of::<W>(),
            semantics: None,
            style: None,
            note: None,
            respond: None,
            respond_part: None,
        }
    }

    /// A kind whose props `P` describe the node to the semantic tree and answer semantic
    /// actions (see [`WidgetSemantics`](crate::semantics::WidgetSemantics)).
    pub fn described<W: 'static, P: crate::semantics::WidgetSemantics>() -> Self {
        fn semantics<P: crate::semantics::WidgetSemantics>(
            props: &dyn AnyProps,
        ) -> Option<crate::semantics::Semantics> {
            props.downcast_ref::<P>().map(P::semantics)
        }
        fn style<P: crate::semantics::WidgetSemantics>(props: &dyn AnyProps) -> Option<&StyleRefinement> {
            props.downcast_ref::<P>().and_then(P::style)
        }
        fn note<P: crate::semantics::WidgetSemantics>(props: &dyn AnyProps) -> Option<crate::semantics::ControlNote> {
            props.downcast_ref::<P>().and_then(P::note)
        }
        fn respond<P: crate::semantics::WidgetSemantics>(
            props: &dyn AnyProps,
            action: &crate::semantics::SemanticAction,
        ) -> Option<crate::semantics::Response> {
            props.downcast_ref::<P>().and_then(|p| p.respond(action))
        }
        fn respond_part<P: crate::semantics::WidgetSemantics>(
            props: &dyn AnyProps,
            part: &str,
            action: &crate::semantics::SemanticAction,
        ) -> Option<crate::semantics::Response> {
            props.downcast_ref::<P>().and_then(|p| p.respond_part(part, action))
        }
        Self {
            semantics: Some(semantics::<P>),
            style: Some(style::<P>),
            note: Some(note::<P>),
            respond: Some(respond::<P>),
            respond_part: Some(respond_part::<P>),
            ..Self::of::<W>()
        }
    }

    /// What the props say about the node, for kinds built with [`WidgetKind::described`].
    pub fn semantics(&self, props: &dyn AnyProps) -> Option<crate::semantics::Semantics> {
        self.semantics.and_then(|f| f(props))
    }

    /// The style the widget draws with, for kinds built with [`WidgetKind::described`].
    pub(crate) fn style<'a>(&self, props: &'a dyn AnyProps) -> Option<&'a StyleRefinement> {
        self.style.and_then(|f| f(props))
    }

    /// What the widget says about the control in it, for kinds built with [`WidgetKind::described`].
    pub fn note(&self, props: &dyn AnyProps) -> Option<crate::semantics::ControlNote> {
        self.note.and_then(|f| f(props))
    }

    /// The event the control emits for `action`, for kinds built with [`WidgetKind::described`]
    /// whose props answer it. Backends that draw the widget themselves emit it.
    pub fn respond(
        &self,
        props: &dyn AnyProps,
        action: &crate::semantics::SemanticAction,
    ) -> Option<crate::semantics::Response> {
        self.respond.and_then(|f| f(props, action))
    }

    /// The event the control emits for `action` on its part at key path `part`.
    pub fn respond_part(
        &self,
        props: &dyn AnyProps,
        part: &str,
        action: &crate::semantics::SemanticAction,
    ) -> Option<crate::semantics::Response> {
        self.respond_part.and_then(|f| f(props, part, action))
    }
}

/// Type-erased props of one node. Each kind downcasts to its own props type.
pub trait AnyProps: Any + fmt::Debug {
    fn props_eq(&self, other: &dyn AnyProps) -> bool;
}

impl<T: Any + fmt::Debug + PartialEq> AnyProps for T {
    fn props_eq(&self, other: &dyn AnyProps) -> bool {
        let other: &dyn Any = other;
        other.downcast_ref::<T>().is_some_and(|other| self == other)
    }
}

impl dyn AnyProps {
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        let this: &dyn Any = self;
        this.downcast_ref()
    }
}

pub type Props = Rc<dyn AnyProps>;

/// Both sides of a props change. The reconciler sends an update only when `old != new`, and a
/// widget's `update` diffs the two to call only the setters that changed.
#[derive(Clone, Debug)]
pub struct PropsPatch {
    pub old: Props,
    pub new: Props,
}

/// One axis of a measure constraint, in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AvailableSpace {
    Definite(f32),
    MinContent,
    MaxContent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraint {
    pub width: AvailableSpace,
    pub height: AvailableSpace,
}

/// Ops on a `NativeSurface` (section 8). The full set lands with surfaces in M4.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SurfaceOp {
    SetVisible(bool),
    /// Regions covered by overlays, in the surface's coordinates.
    SetOcclusion(Vec<Rect>),
}

/// Edges a layout container keeps clear inside the box it gives a child, in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoundaryInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// What the screen showed under the pointer as the button of a drag went up. A target that marks
/// what it takes gets no drop that neither of the two covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DropRelease {
    /// Nodes there that were at rest and painted as they are, each with the place in it. The one the
    /// drag is over takes the drop at that place, marked by then or not.
    pub seen: Vec<(NodeId, Option<crate::DropSlot>)>,
    /// Else the drop goes to this node, or this place in it: it was marked.
    pub marked: Option<(NodeId, Option<crate::DropSlot>)>,
    /// The targets painted under the pointer, topmost first, also those that have left the tree since,
    /// and last the marked one if the pointer strayed from it.
    pub painted: Vec<PaintedTarget>,
}

/// A drop target as a paint showed it.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintedTarget {
    pub window: WindowId,
    pub node: NodeId,
    pub target: Rc<DropTarget>,
}

/// What a node takes drops of, and what it calls the place they go to
/// ([`Div::drop_destination`](crate::Div::drop_destination)).
#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    pub kinds: Vec<SharedString>,
    pub name: Option<SharedString>,
}

/// A window-level request from the app, outside any transaction.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum WindowCommand {
    /// Brings the window forward and makes it key; in a tab group, selects its tab.
    Activate,
    /// Shows or hides the overview of the window's tab group (macOS "Show All Tabs").
    ToggleTabOverview,
    /// Shows or hides the window's sidebar, as the toolbar's sidebar toggle does: outside the
    /// app's state, which hears of it as the pane's collapse.
    ToggleSidebar,
    /// Clears non-persistent toolbar searches and leaves search mode.
    DismissSearch,
    /// Takes the window into the OS's fullscreen (`true`) or out of it; nothing when it is
    /// already there.
    Fullscreen(bool),
    /// Gives the window's content this size, its top-left corner staying put; nothing while the
    /// OS holds the size (maximized, tiled or fullscreen).
    Resize(Size),
}

/// Where an op runs inside a transaction. Ordered: a transaction never sends an op of an
/// earlier phase after one of a later phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    Create,
    Structure,
    Update,
    Frame,
    Focus,
    Release,
}

pub trait Backend: Any {
    /// Called once, before any transaction. Native callbacks push here, never into app code.
    fn set_event_queue(&mut self, events: EventQueue);
    /// Opens the transaction for one window's frame. AppKit begins a `CATransaction` with
    /// implicit animations off.
    fn begin(&mut self, window: WindowId);
    /// Builds the native object and takes the node's strong reference. Not yet attached.
    fn create(&mut self, node: NodeId, kind: NodeKind, props: &Props);
    /// Structural: attaches a created, detached node under `parent`, before `before` or last.
    fn insert(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>);
    /// Structural: moves an attached node, keeping its native object and state.
    fn move_node(&mut self, node: NodeId, parent: NodeId, before: Option<NodeId>);
    /// Structural: detaches a node (and with it its subtree). The native object stays alive.
    fn remove(&mut self, node: NodeId);
    fn update(&mut self, node: NodeId, patch: &PropsPatch);
    /// The node emitted an event since the last frame and its props may be unchanged (the app
    /// refused the change). A controlled native object re-applies its current props, so it
    /// shows the app's value again; a no-op where the backend draws from props each frame.
    fn reaffirm(&mut self, _node: NodeId) {}
    /// Retained backends only (see [`Backend::retains_frames`]); frames are relative to the
    /// parent and rounded by the backend to its pixel grid.
    fn set_frame(&mut self, node: NodeId, frame: Rect);
    fn surface(&mut self, node: NodeId, op: &SurfaceOp);
    /// Mirrors nd focus onto the platform (`makeFirstResponder` on AppKit). `None` clears it.
    fn focus(&mut self, node: Option<NodeId>);
    /// Drops the backend's strong reference. The node is detached or under a detached subtree.
    fn release(&mut self, node: NodeId);
    /// Closes the transaction. AppKit commits the `CATransaction`; GPUI marks the affected
    /// cached views dirty.
    fn commit(&mut self, window: WindowId);

    /// Query, valid for any created node, including inside a transaction once its updates are
    /// applied. Callers go through
    /// [`crate::transaction::MeasureCache`], which caches by props and constraint.
    fn measure(&mut self, node: NodeId, constraint: Constraint) -> Size;
    /// The size a native layout container (table row, split pane, toolbar item, scroll
    /// document) gives `node`, when `node` is the child of such a layout boundary.
    fn boundary_size(&self, node: NodeId) -> Option<Size>;
    /// The width a native list gives `node`, a row it hosts: the row lays out at that width and
    /// its content's height, and the backend reads the height back from the row's frame.
    fn boundary_width(&self, _node: NodeId) -> Option<f32> {
        None
    }
    /// Inside that box, the edges the container keeps clear of content (a split pane under
    /// the toolbar): added to the node's padding, so its background still fills the box.
    fn boundary_insets(&self, _node: NodeId) -> BoundaryInsets {
        BoundaryInsets::default()
    }
    /// True when `nd-ui` lays out with Taffy and pushes frames (AppKit, tests); false when the
    /// backend lays out itself (GPUI runs Taffy inside its own element tree).
    fn retains_frames(&self) -> bool;
    /// A backend that lays out itself: `node`'s frame as last laid out, relative to its
    /// parent's, before any offset, scale or scroll moves what is drawn. `None` until it is laid
    /// out.
    fn layout_frame(&self, _node: NodeId) -> Option<Rect> {
        None
    }
    /// False while `window` has no native window to draw into: AppKit builds one on the run
    /// loop turn after the frame that opened it. Frames skip the window until then.
    fn hosts(&self, _window: WindowId) -> bool {
        true
    }

    // Automation and the semantic tree (ARCHITECTURE.md 10.1): queries and commands, never inside a
    // transaction. Each has a default, so a backend without them still renders.

    /// What the native object adds to the node's semantics (live bounds, enabled, value).
    fn probe(&self, _node: NodeId) -> crate::semantics::Probe {
        crate::semantics::Probe::default()
    }

    /// What the backend draws over `window`'s content (an alert, the about panel, a context menu) as
    /// nodes under the window's root `root`; empty when nothing does or the OS draws them.
    fn overlays(&self, _window: WindowId, _root: NodeId) -> Vec<nd_core::semantic::SemanticNode> {
        Vec::new()
    }

    /// The window as the OS has it; `None` where the backend has no OS window.
    fn window_state(&self, _window: WindowId) -> Option<crate::semantics::WindowState> {
        None
    }

    /// Carries out `action` through the native control. Events it causes go onto the event
    /// queue like any user action's.
    fn perform(
        &mut self,
        _node: NodeId,
        action: &crate::semantics::SemanticAction,
    ) -> Result<(), crate::semantics::ActionError> {
        Err(crate::semantics::ActionError::Unsupported(format!("{action:?}")))
    }

    /// Posts input events into the app's own event queue for `window`.
    fn synthesize(
        &mut self,
        _window: WindowId,
        _input: &crate::semantics::SyntheticInput,
    ) -> Result<(), crate::semantics::ActionError> {
        Err(crate::semantics::ActionError::InputUnsupported)
    }

    /// Carries out a window-level request. A no-op where the backend has no OS windows.
    fn window_command(&mut self, _window: WindowId, _command: WindowCommand) {}

    /// Whether the app quits once its last window closes. On by default; an app with a tray
    /// item turns it off to keep running behind the item.
    fn set_quit_when_windows_close(&mut self, _quit: bool) {}

    /// Ends the app as the OS's Quit does.
    fn quit(&mut self) {}

    /// The window's title changed after it opened (a native tab shows it as the tab's title).
    fn set_window_title(&mut self, _window: WindowId, _title: &str) {}

    /// Keeps the window out of captures from now on, or lets it back in. A window the platform has
    /// yet to open is out of them from its first frame.
    fn set_window_private(&mut self, _window: WindowId, _private: bool) -> crate::CapturePrivacy {
        crate::CapturePrivacy::Unsupported
    }

    /// Plays `haptic` on the trackpad, timed to the next drawn frame. A no-op where the OS has no
    /// haptics (everything but macOS).
    fn haptic(&mut self, _haptic: nd_gesture::Haptic) {}

    /// A drag is over `node`, a widget that places drops itself (a source list), at `at` in
    /// window coordinates: it shows where the drop would land and returns that slot. `None`
    /// clears what it showed. Other nodes return `None`.
    fn drop_slot(
        &mut self,
        _node: NodeId,
        _at: Option<nd_core::Point>,
        _item: &crate::DragItem,
    ) -> Option<crate::DropSlot> {
        None
    }

    /// Which of `nodes` is painted on top at `at` in `window`, of those not clipped away there or
    /// covered by an overlay. `None` when the backend does not know how it paints them.
    fn drop_topmost(&self, _window: WindowId, _at: nd_core::Point, _nodes: &[NodeId]) -> Option<Option<NodeId>> {
        None
    }

    /// Whether a popover, a menu or a dialog of `window` is at `at`, so that a drop there is not on
    /// the window itself.
    fn drop_layer(&self, _window: WindowId, _at: nd_core::Point) -> bool {
        false
    }

    /// What a drop on the target under the drag does whatever the keys, and in which window. `None` where
    /// the keys decide, and once the drag is over.
    fn drop_action(&mut self, _action: Option<(WindowId, crate::DropAction)>) {}

    /// Outlines the node, which a drag would drop on as a whole, and nothing else.
    fn drop_outline(&mut self, _node: Option<NodeId>) {}

    /// Whether `node` takes drops, and which. A backend whose paints come after its transactions keeps
    /// what each paint showed, for [`DropRelease::painted`].
    fn drop_target(&mut self, _node: NodeId, _target: Option<Rc<DropTarget>>) {}

    /// What the app that files over `window` come from agreed to, with these keys held. `None` where
    /// the platform does not say.
    fn agreed_action(&self, _window: WindowId, _modifiers: nd_gesture::KeyModifiers) -> Option<crate::DropAction> {
        None
    }

    /// What was marked on screen as the button of the drag being released went up, once. `None`
    /// where the release arrives with nothing drawn since, and is resolved where the pointer is.
    fn take_drop_release(&mut self) -> Option<DropRelease> {
        None
    }

    /// Whether what is under a drag changed on screen since the last call, by a paint alone.
    fn take_drag_stale(&mut self) -> bool {
        false
    }

    /// A drag is held at `at` in `window`: scrolls the innermost scroll view that has `at` near an
    /// edge and room past it, by as much as `seconds` take. Returns whether there is one.
    fn drag_scroll(&mut self, _window: WindowId, _at: nd_core::Point, _seconds: f64) -> bool {
        false
    }

    /// How long a drag stays over a spring-loaded target before it opens, in seconds.
    fn spring_load_delay(&self) -> f64 {
        crate::SPRING_LOAD_DELAY
    }

    /// The files another app dropped on `window` were `taken`, or nothing there took them: that app
    /// hears a move as done only when they were.
    fn settle_file_drop(&mut self, _window: WindowId, _taken: bool) {}

    /// Shows, moves, lands or takes away the picture of `node` of `window` that a drag carries
    /// (see [`DragPreview`](crate::DragPreview)). Under `reduce` motion nothing scales or
    /// travels: the picture fades in and out where it is.
    fn drag_preview(&mut self, _window: WindowId, _node: NodeId, _preview: crate::DragPreview, _reduce: bool) {}

    /// Renders the window's content to a PNG.
    fn capture(&mut self, _window: WindowId) -> Result<crate::semantics::Capture, crate::semantics::ActionError> {
        Err(crate::semantics::ActionError::Unsupported("capture".into()))
    }

    /// Every text run and fill the window last painted at rest, with the colour each was given
    /// and what it sits on.
    fn paints(&self, _window: WindowId) -> Result<Vec<crate::semantics::Paint>, crate::semantics::ActionError> {
        Err(crate::semantics::ActionError::Unsupported("paints".into()))
    }
}
