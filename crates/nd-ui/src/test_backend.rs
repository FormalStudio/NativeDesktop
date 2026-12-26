//! A backend with no OS: records every op and enforces the seam contract (see
//! [`crate::backend`]) by panicking on the first violation, so tier 1 tests fail at the op that
//! broke it.

use std::collections::{HashMap, HashSet};

use nd_core::{NodeId, Rect, Size, WindowId};

use crate::backend::{Backend, Constraint, NodeKind, Phase, Props, PropsPatch, SurfaceOp};
use crate::events::EventQueue;
use crate::semantics::{ActionError, Probe, SemanticAction};
use crate::transaction::Op;
use crate::{Button, ClickEvent};

type MeasureFn = Box<dyn FnMut(NodeId, &Props, Constraint) -> Size>;
/// Simulates a native widget's side effects on create and update, such as a delegate the
/// setter fires synchronously. Gets the event queue a real widget would emit through.
type WidgetHook = Box<dyn FnMut(NodeId, NodeKind, &Props, &EventQueue)>;

/// One recorded backend call.
#[derive(Clone, Debug)]
pub enum Recorded {
    Begin(WindowId),
    Op(Op),
    Commit(WindowId),
    Measure(NodeId, Constraint),
}

struct Node {
    kind: NodeKind,
    props: Props,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    frame: Option<Rect>,
}

pub struct TestBackend {
    log: Vec<Recorded>,
    nodes: HashMap<NodeId, Node>,
    open: Option<(WindowId, Phase)>,
    focused: Option<NodeId>,
    submitted: Vec<NodeId>,
    measure: MeasureFn,
    retains_frames: bool,
    events: EventQueue,
    on_apply: Option<WidgetHook>,
    probes: HashMap<NodeId, Probe>,
    laid_out: HashMap<NodeId, Rect>,
    performed: Vec<(NodeId, SemanticAction)>,
    haptics: Vec<nd_gesture::Haptic>,
    commands: Vec<(WindowId, crate::backend::WindowCommand)>,
    private: HashSet<WindowId>,
    windows: HashMap<WindowId, Rect>,
    previews: Vec<(NodeId, crate::DragPreview)>,
    settled: Vec<bool>,
    outlined: Option<NodeId>,
    drop_action: Option<crate::DropAction>,
    slots: HashMap<NodeId, crate::DropSlot>,
    release: Option<crate::backend::DropRelease>,
    agreed: Option<crate::DropAction>,
    drag_stale: bool,
    drag_scrolls: bool,
    /// The windows opened so far, when the test opens them itself.
    hosted: Option<HashSet<WindowId>>,
}

impl Default for TestBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl TestBackend {
    pub fn new() -> Self {
        Self {
            log: Vec::new(),
            nodes: HashMap::new(),
            open: None,
            focused: None,
            submitted: Vec::new(),
            measure: Box::new(|_, _, _| Size::default()),
            retains_frames: true,
            events: EventQueue::default(),
            on_apply: None,
            probes: HashMap::new(),
            laid_out: HashMap::new(),
            performed: Vec::new(),
            haptics: Vec::new(),
            commands: Vec::new(),
            private: HashSet::new(),
            windows: HashMap::new(),
            previews: Vec::new(),
            settled: Vec::new(),
            outlined: None,
            drop_action: None,
            slots: HashMap::new(),
            release: None,
            agreed: None,
            drag_stale: false,
            drag_scrolls: false,
            hosted: None,
        }
    }

    /// Puts `window` on screen at `frame` (global points), for drags across windows.
    pub fn set_window_frame(&mut self, window: WindowId, frame: Rect) {
        self.windows.insert(window, frame);
    }

    /// Drag previews asked for so far: the source and what its picture does.
    pub fn previews(&self) -> &[(NodeId, crate::DragPreview)] {
        &self.previews
    }

    /// Whether the files of each drop from outside were taken, since the last call.
    pub fn take_settled(&mut self) -> Vec<bool> {
        std::mem::take(&mut self.settled)
    }

    /// What a drop where the drag is does whatever the keys.
    pub fn drop_action(&self) -> Option<crate::DropAction> {
        self.drop_action
    }

    /// The element outlined as what a drag would drop on.
    pub fn outlined(&self) -> Option<NodeId> {
        self.outlined
    }

    /// Where in `node` a drag anywhere over it would land, as a widget with rows says once it has
    /// painted other ones.
    pub fn set_drop_slot(&mut self, node: NodeId, slot: crate::DropSlot) {
        self.slots.insert(node, slot);
        self.drag_stale = true;
    }

    /// What the screen showed as the button of the drag goes up.
    pub fn set_drop_release(&mut self, release: crate::backend::DropRelease) {
        self.release = Some(release);
    }

    /// What the app that files are dragged from agreed to.
    pub fn set_agreed_action(&mut self, action: Option<crate::DropAction>) {
        self.agreed = action;
    }

    /// Whether a drag is held where it scrolls what is under it.
    pub fn set_drag_scrolls(&mut self, scrolls: bool) {
        self.drag_scrolls = scrolls;
    }

    /// The node's frame from the window's top-left, from the frames layout gave it and its
    /// ancestors.
    pub fn window_frame_of(&self, node: NodeId) -> Option<Rect> {
        let mut frame = self.nodes.get(&node)?.frame?;
        let mut at = self.nodes.get(&node)?.parent;
        while let Some(p) = at {
            let n = self.nodes.get(&p)?;
            if let Some(f) = n.frame {
                frame.origin.x += f.origin.x;
                frame.origin.y += f.origin.y;
            }
            at = n.parent;
        }
        Some(frame)
    }

    /// What [`Backend::probe`] answers for `node`, standing in for a native control's state.
    pub fn set_probe(&mut self, node: NodeId, probe: Probe) {
        self.probes.insert(node, probe);
    }

    /// What [`Backend::layout_frame`] answers for `node` once frames are off
    /// ([`Self::without_frames`]): the frame the backend's own layout gave it.
    pub fn set_layout_frame(&mut self, node: NodeId, frame: Rect) {
        self.laid_out.insert(node, frame);
    }

    /// Semantic actions carried out so far, in order.
    pub fn performed(&self) -> &[(NodeId, SemanticAction)] {
        &self.performed
    }

    /// Haptics played so far, in order.
    pub fn haptics(&self) -> &[nd_gesture::Haptic] {
        &self.haptics
    }

    /// Window commands received, oldest first.
    pub fn window_commands(&self) -> &[(WindowId, crate::backend::WindowCommand)] {
        &self.commands
    }

    /// Whether the app keeps `window` out of captures.
    pub fn is_private(&self, window: WindowId) -> bool {
        self.private.contains(&window)
    }

    /// Behaves like AppKit, which has no native window until a later turn: here
    /// [`Self::host`].
    pub fn opening_later(mut self) -> Self {
        self.hosted = Some(HashSet::new());
        self
    }

    pub fn host(&mut self, window: WindowId) {
        self.hosted.get_or_insert_default().insert(window);
    }

    /// Behaves like the GPUI backend, which lays out itself and never receives frames.
    pub fn without_frames(mut self) -> Self {
        self.retains_frames = false;
        self
    }

    pub fn on_measure(&mut self, f: impl FnMut(NodeId, &Props, Constraint) -> Size + 'static) {
        self.measure = Box::new(f);
    }

    /// Runs `f` after every create and update, with the node's new props, inside the
    /// transaction, the way a native setter runs.
    pub fn on_apply(&mut self, f: impl FnMut(NodeId, NodeKind, &Props, &EventQueue) + 'static) {
        self.on_apply = Some(Box::new(f));
    }

    pub fn events(&self) -> &EventQueue {
        &self.events
    }

    /// Live nodes matching `f`, in id order.
    pub fn find(&self, mut f: impl FnMut(NodeKind, &Props) -> bool) -> Vec<NodeId> {
        let mut found: Vec<NodeId> =
            self.nodes.iter().filter(|(_, n)| f(n.kind, &n.props)).map(|(id, _)| *id).collect();
        found.sort();
        found
    }

    /// Nodes created since the log was last taken.
    pub fn created(&self) -> Vec<NodeId> {
        self.ops()
            .filter_map(|op| match op {
                Op::Create { node, .. } => Some(*node),
                _ => None,
            })
            .collect()
    }

    /// Transactions committed since the log was last taken.
    pub fn commits(&self) -> usize {
        self.log.iter().filter(|r| matches!(r, Recorded::Commit(_))).count()
    }

    /// True while a transaction is open, for tests asserting what runs outside one.
    pub fn in_transaction(&self) -> bool {
        self.open.is_some()
    }

    fn applied(&mut self, node: NodeId) {
        if let Some(mut hook) = self.on_apply.take() {
            let n = &self.nodes[&node];
            hook(node, n.kind, &n.props.clone(), &self.events);
            self.on_apply = Some(hook);
        }
    }

    pub fn log(&self) -> &[Recorded] {
        &self.log
    }

    pub fn take_log(&mut self) -> Vec<Recorded> {
        std::mem::take(&mut self.log)
    }

    /// The ops of the recorded log, without transaction brackets and queries.
    pub fn ops(&self) -> impl Iterator<Item = &Op> {
        self.log.iter().filter_map(|r| match r {
            Recorded::Op(op) => Some(op),
            _ => None,
        })
    }

    pub fn is_live(&self, node: NodeId) -> bool {
        self.nodes.contains_key(&node)
    }

    pub fn live_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn kind(&self, node: NodeId) -> Option<NodeKind> {
        self.nodes.get(&node).map(|n| n.kind)
    }

    pub fn props(&self, node: NodeId) -> Option<&Props> {
        self.nodes.get(&node).map(|n| &n.props)
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.nodes.get(&node).and_then(|n| n.parent)
    }

    pub fn children(&self, node: NodeId) -> &[NodeId] {
        self.nodes.get(&node).map_or(&[], |n| &n.children)
    }

    pub fn frame(&self, node: NodeId) -> Option<Rect> {
        self.nodes.get(&node).and_then(|n| n.frame)
    }

    /// Fields the app had submit, oldest first.
    pub fn submitted(&self) -> &[NodeId] {
        &self.submitted
    }

    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    fn enter(&mut self, phase: Phase, what: &str) {
        let Some((_, last)) = self.open.as_mut() else {
            panic!("TestBackend: {what} outside a transaction");
        };
        assert!(phase >= *last, "TestBackend: {what} in phase {phase:?} after {last:?}");
        *last = phase;
    }

    fn node(&mut self, node: NodeId, what: &str) -> &mut Node {
        match self.nodes.get_mut(&node) {
            Some(n) => n,
            None => panic!("TestBackend: {what} names {node:?}, which is not live"),
        }
    }

    /// True when `node` hangs off a root, through its ancestors.
    fn is_rooted(&self, mut node: NodeId) -> bool {
        loop {
            let Some(n) = self.nodes.get(&node) else { return false };
            if n.kind == NodeKind::Root {
                return true;
            }
            match n.parent {
                Some(p) => node = p,
                None => return false,
            }
        }
    }

    fn attach(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>, what: &str) {
        let mut ancestor = Some(parent);
        while let Some(a) = ancestor {
            assert!(a != node, "TestBackend: {what} would make {node:?} its own ancestor");
            ancestor = self.nodes.get(&a).and_then(|n| n.parent);
        }
        let children = &mut self.node(parent, what).children;
        let at = match before {
            Some(b) => match children.iter().position(|c| *c == b) {
                Some(i) => i,
                None => panic!("TestBackend: {what} before {b:?}, which is not a child of {parent:?}"),
            },
            None => children.len(),
        };
        children.insert(at, node);
        self.node(node, what).parent = Some(parent);
    }

    fn detach(&mut self, node: NodeId, what: &str) {
        let Some(parent) = self.node(node, what).parent.take() else {
            panic!("TestBackend: {what} on {node:?}, which is not attached");
        };
        self.node(parent, what).children.retain(|c| *c != node);
    }
}

impl Backend for TestBackend {
    fn hosts(&self, window: WindowId) -> bool {
        self.hosted.as_ref().is_none_or(|w| w.contains(&window))
    }

    fn set_event_queue(&mut self, events: EventQueue) {
        self.events = events;
    }

    fn begin(&mut self, window: WindowId) {
        assert!(self.open.is_none(), "TestBackend: begin inside an open transaction");
        self.open = Some((window, Phase::Create));
        self.log.push(Recorded::Begin(window));
    }

    fn create(&mut self, node: NodeId, kind: NodeKind, props: &Props) {
        self.enter(Phase::Create, "create");
        assert!(!self.nodes.contains_key(&node), "TestBackend: create of live {node:?}");
        self.nodes.insert(node, Node { kind, props: props.clone(), parent: None, children: Vec::new(), frame: None });
        self.log.push(Recorded::Op(Op::Create { node, kind, props: props.clone() }));
        self.applied(node);
    }

    fn insert(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        self.enter(Phase::Structure, "insert");
        let n = self.node(node, "insert");
        assert!(n.kind != NodeKind::Root, "TestBackend: insert of root {node:?}");
        assert!(n.parent.is_none(), "TestBackend: insert of attached {node:?}");
        self.attach(parent, node, before, "insert");
        self.log.push(Recorded::Op(Op::Insert { parent, node, before }));
    }

    fn move_node(&mut self, node: NodeId, parent: NodeId, before: Option<NodeId>) {
        self.enter(Phase::Structure, "move");
        self.detach(node, "move");
        self.attach(parent, node, before, "move");
        self.log.push(Recorded::Op(Op::Move { node, parent, before }));
    }

    fn remove(&mut self, node: NodeId) {
        self.enter(Phase::Structure, "remove");
        self.detach(node, "remove");
        if self.focused.is_some_and(|f| !self.is_rooted(f)) {
            self.focused = None;
        }
        self.log.push(Recorded::Op(Op::Remove { node }));
    }

    fn update(&mut self, node: NodeId, patch: &PropsPatch) {
        self.enter(Phase::Update, "update");
        let n = self.node(node, "update");
        assert!(
            n.props.props_eq(&*patch.old),
            "TestBackend: update of {node:?} from stale props {:?}, backend has {:?}",
            patch.old,
            n.props
        );
        assert!(!patch.old.props_eq(&*patch.new), "TestBackend: update of {node:?} with equal props");
        n.props = patch.new.clone();
        self.log.push(Recorded::Op(Op::Update { node, patch: patch.clone() }));
        self.applied(node);
    }

    fn reaffirm(&mut self, node: NodeId) {
        self.enter(Phase::Update, "reaffirm");
        self.node(node, "reaffirm");
        self.log.push(Recorded::Op(Op::Reaffirm { node }));
    }

    fn set_frame(&mut self, node: NodeId, frame: Rect) {
        self.enter(Phase::Frame, "set_frame");
        assert!(self.retains_frames, "TestBackend: set_frame on a backend that lays out itself");
        self.node(node, "set_frame").frame = Some(frame);
        self.log.push(Recorded::Op(Op::SetFrame { node, frame }));
    }

    fn surface(&mut self, node: NodeId, op: &SurfaceOp) {
        self.enter(Phase::Update, "surface");
        self.node(node, "surface");
        self.log.push(Recorded::Op(Op::Surface { node, op: op.clone() }));
    }

    fn focus(&mut self, node: Option<NodeId>) {
        self.enter(Phase::Focus, "focus");
        if let Some(n) = node {
            assert!(self.is_rooted(n), "TestBackend: focus on {n:?}, which is not in a window");
        }
        self.focused = node;
        self.log.push(Recorded::Op(Op::Focus { node }));
    }

    fn submit(&mut self, node: NodeId) -> bool {
        assert!(self.open.is_none(), "TestBackend: submit inside a transaction");
        let Some(n) = self.nodes.get(&node) else { return false };
        let NodeKind::Widget(kind) = n.kind else { return false };
        let Some(event) = kind.submit(&*n.props) else { return false };
        self.events.emitter(node).emit_boxed(event);
        self.submitted.push(node);
        true
    }

    fn release(&mut self, node: NodeId) {
        self.enter(Phase::Release, "release");
        let n = self.node(node, "release");
        let kind = n.kind;
        assert!(
            kind == NodeKind::Root || !self.is_rooted(node),
            "TestBackend: release of {node:?} while it is still in a window"
        );
        if let Some(parent) = self.nodes[&node].parent
            && let Some(p) = self.nodes.get_mut(&parent)
        {
            p.children.retain(|c| *c != node);
        }
        let children = self.nodes.remove(&node).map(|n| n.children).unwrap_or_default();
        for c in children {
            if let Some(child) = self.nodes.get_mut(&c) {
                child.parent = None;
            }
        }
        if self.focused == Some(node) {
            self.focused = None;
        }
        self.log.push(Recorded::Op(Op::Release { node }));
    }

    fn commit(&mut self, window: WindowId) {
        match self.open.take() {
            Some((open, _)) => assert_eq!(open, window, "TestBackend: commit for another window"),
            None => panic!("TestBackend: commit without begin"),
        }
        self.log.push(Recorded::Commit(window));
    }

    fn measure(&mut self, node: NodeId, constraint: Constraint) -> Size {
        let props = self.node(node, "measure").props.clone();
        self.log.push(Recorded::Measure(node, constraint));
        (self.measure)(node, &props, constraint)
    }

    fn boundary_size(&self, _node: NodeId) -> Option<Size> {
        None
    }

    fn retains_frames(&self) -> bool {
        self.retains_frames
    }

    fn layout_frame(&self, node: NodeId) -> Option<Rect> {
        self.laid_out.get(&node).copied()
    }

    fn probe(&self, node: NodeId) -> Probe {
        self.probes
            .get(&node)
            .cloned()
            .unwrap_or_else(|| Probe { bounds: self.window_frame_of(node), ..Probe::default() })
    }

    fn window_state(&self, window: WindowId) -> Option<crate::semantics::WindowState> {
        let frame = *self.windows.get(&window)?;
        Some(crate::semantics::WindowState {
            key: false,
            main: false,
            visible: true,
            frame: Some(frame),
            fullscreen: false,
            entering_fullscreen: false,
        })
    }

    fn drag_preview(&mut self, _window: WindowId, node: NodeId, preview: crate::DragPreview, _reduce: bool) {
        self.previews.push((node, preview));
    }

    fn drop_slot(
        &mut self,
        node: NodeId,
        at: Option<nd_core::Point>,
        _item: &crate::DragItem,
    ) -> Option<crate::DropSlot> {
        at.and_then(|_| self.slots.get(&node).cloned())
    }

    fn take_drop_release(&mut self) -> Option<crate::backend::DropRelease> {
        self.release.take()
    }

    fn take_drag_stale(&mut self) -> bool {
        std::mem::take(&mut self.drag_stale)
    }

    fn drag_scroll(&mut self, _window: WindowId, _at: nd_core::Point, _seconds: f64) -> bool {
        self.drag_scrolls
    }

    fn drop_action(&mut self, action: Option<(WindowId, crate::DropAction)>) {
        self.drop_action = action.map(|(_, action)| action);
    }

    fn drop_outline(&mut self, node: Option<NodeId>) {
        self.outlined = node;
    }

    fn agreed_action(&self, _window: WindowId, _modifiers: nd_gesture::KeyModifiers) -> Option<crate::DropAction> {
        self.agreed
    }

    fn settle_file_drop(&mut self, _window: WindowId, taken: bool) {
        self.settled.push(taken);
    }

    /// A button answers clicks the way its native control would, by emitting [`ClickEvent`].
    /// Focus is nd's own; everything else is unsupported here.
    fn haptic(&mut self, haptic: nd_gesture::Haptic) {
        self.haptics.push(haptic);
    }

    fn window_command(&mut self, window: WindowId, command: crate::backend::WindowCommand) {
        self.commands.push((window, command));
    }

    fn set_window_private(&mut self, window: WindowId, private: bool) -> crate::CapturePrivacy {
        if private {
            self.private.insert(window);
            crate::CapturePrivacy::Hidden
        } else {
            self.private.remove(&window);
            crate::CapturePrivacy::Shown
        }
    }

    fn perform(&mut self, node: NodeId, action: &SemanticAction) -> Result<(), ActionError> {
        let Some(n) = self.nodes.get(&node) else {
            return Err(ActionError::NotActionable(format!("{node:?} is not live")));
        };
        if self.probes.get(&node).and_then(|p| p.enabled) == Some(false) {
            return Err(ActionError::NotActionable(format!("{node:?} is disabled")));
        }
        if let NodeKind::Widget(w) = n.kind
            && let Some(response) = w.respond(&*n.props, action)
        {
            self.events.emitter(node).emit_boxed(response?);
            self.performed.push((node, action.clone()));
            return Ok(());
        }
        if *action == SemanticAction::ScrollIntoView {
            self.performed.push((node, action.clone()));
            return Ok(());
        }
        let button = n.kind == NodeKind::Widget(crate::backend::WidgetKind::of::<Button>());
        if button && n.props.downcast_ref::<crate::ButtonProps>().is_some_and(|p| !p.enabled) {
            return Err(ActionError::NotActionable(format!("{node:?} is disabled")));
        }
        let clicks = match action {
            SemanticAction::Click if button => 1,
            SemanticAction::DoubleClick if button => 2,
            _ => return Err(ActionError::Unsupported(format!("{action:?} on {:?}", n.kind))),
        };
        for _ in 0..clicks {
            self.events.emitter(node).emit(ClickEvent);
        }
        self.performed.push((node, action.clone()));
        Ok(())
    }
}
