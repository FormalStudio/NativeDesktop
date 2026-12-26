//! Drag and drop between elements, in one window or across the app's windows (ARCHITECTURE.md
//! 6.1). A source is a `div` with [`Div::draggable`](crate::Div::draggable), or a widget whose
//! parts drag (a source list's rows) and reports them as [`DragSource`]. A target names the
//! kinds it takes with `accepts_drops`. `nd-ui` owns the session: it finds the window and the
//! innermost accepting target under the pointer from the windows' screen frames and the
//! backend's bounds, and reports [`DragOver`] and [`Dropped`] to the target and [`DragEnded`]
//! to the source. A backend may own the pointer for the length of a drag (AppKit's dragging
//! session draws the image across windows); it then reports where the pointer is per window.
//!
//! A source that lifts (`.lift_on_drag()`) has the backend carry a picture of it under the
//! pointer for the whole drag ([`DragPreview`]). A target that springs (`.on_spring_load`)
//! hears [`SpringLoaded`] once a drag has rested on it, or on one place in it, for
//! [`SPRING_LOAD_DELAY`]: the frames of a drag over such a target keep the clock running. A drag
//! held near the edge of a scroll view scrolls it on the same frames.
//!
//! Files from another app can be let go before it has said which they are. The target is the one
//! under the pointer then ([`App::hold_drop`]); it hears [`Dropped`] once they are known if it is
//! still there, or with [`DropFiles`] at once.
//!
//! Another app can offer text, by itself or beside files. Beside files the drag is of the files
//! wherever a target takes them, and of the text ([`DragItem::TEXT`]) over any other that takes it.

use std::cell::RefCell;
use std::rc::Rc;

use nd_core::{NodeId, Point, Rect, Size, WindowId};
use nd_gesture::{GesturePhase, KeyModifiers};
use nd_gpui::gpui::SharedString;

use crate::backend::{DropRelease, PaintedTarget};
use crate::events::EventQueue;
use crate::{App, Window};

/// A node of a window, and the place in it.
type Target = (WindowId, NodeId, Option<DropSlot>);
/// Where a release drops, and whether the screen showed that.
type Landing = (Option<Target>, bool);

/// What is dragged: an app-defined kind targets filter on, and the dragged things' ids. `id` is
/// the first of `ids`, the one a single drag carries.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DragItem {
    pub kind: SharedString,
    pub id: SharedString,
    pub ids: Vec<SharedString>,
    /// How many more things the other app the drag comes from named, which are no files here.
    pub left_out: usize,
}

impl DragItem {
    /// The kind of files dragged in from outside the app (a file manager's), each id a path.
    pub const FILES: &str = "files";

    /// The kind of text dragged in from outside the app (a browser's selection). `id` is the text once
    /// it is dropped, and empty while it is dragged: the other app is asked for it at the drop.
    pub const TEXT: &str = "nd.text";

    pub fn new(kind: impl Into<SharedString>, id: impl Into<SharedString>) -> Self {
        let id = id.into();
        Self { kind: kind.into(), id: id.clone(), ids: vec![id], left_out: 0 }
    }

    /// Files or text of another app that it has yet to give.
    fn unknown(kind: &'static str) -> Self {
        Self::many(kind, std::iter::empty::<SharedString>())
    }

    /// Several things dragged together, such as the selected rows of a list.
    pub fn many(kind: impl Into<SharedString>, ids: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        let ids: Vec<SharedString> = ids.into_iter().map(Into::into).collect();
        Self { kind: kind.into(), id: ids.first().cloned().unwrap_or_default(), ids, left_out: 0 }
    }
}

/// Where a widget that places drops itself (a source list, a list, a tab strip) would put one:
/// the index among the children of `parent`, or among the roots without one. `on` is the item
/// the drop lands on rather than between (a folder row, a tab), by its id in the widget. A widget
/// that takes a drop as a whole ([`outline_drops`](crate::Div::outline_drops)) has it at index 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropSlot {
    pub parent: Option<SharedString>,
    pub index: usize,
    pub on: Option<SharedString>,
}

impl DropSlot {
    /// Whether both mark the same place. An item keeps its id as others come and go above it.
    fn same_place(&self, other: &Self) -> bool {
        self.on == other.on && (self.on.is_some() || self == other)
    }

    /// Between items: at `index` among `parent`'s children.
    pub fn at(parent: Option<SharedString>, index: usize) -> Self {
        Self { parent, index, on: None }
    }
}

/// What a target does with what is dropped on it, whatever keys are held: see
/// [`Div::drop_action`](crate::Div::drop_action).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAction {
    /// The files stay where they are.
    Copy,
    /// The files are gone from where they were, to another folder or to the trash.
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragOverPhase {
    Entered,
    Moved,
    Exited,
}

/// A drag the target accepts is over it.
#[derive(Clone, Debug, PartialEq)]
pub struct DragOver {
    pub item: DragItem,
    pub phase: DragOverPhase,
    /// In the target window's coordinates.
    pub position: Point,
    /// From the target's top-left.
    pub local: Point,
    pub source_window: WindowId,
    pub slot: Option<DropSlot>,
    /// Held now: the platform's copy key (Control, Option on macOS) asks for a copy, Shift for a
    /// move.
    pub modifiers: KeyModifiers,
}

/// The pointer was released over the target.
#[derive(Clone, Debug, PartialEq)]
pub struct Dropped {
    pub item: DragItem,
    pub position: Point,
    pub local: Point,
    pub source_window: WindowId,
    pub slot: Option<DropSlot>,
    /// The name the target goes by ([`Div::drop_destination`](crate::Div::drop_destination)): what
    /// the screen showed, so drop there. `None` for a drop on one of its items, which `slot` names.
    pub destination: Option<SharedString>,
    /// Held at the release.
    pub modifiers: KeyModifiers,
    /// What the other app that the files come from agreed to: `Copy` where it lets them only be
    /// copied, whatever the target's [`drop_action`](crate::Div::drop_action) says. On Linux and
    /// Windows also `Copy` in a window that does not
    /// [take file moves](crate::WindowOptions::takes_file_moves). `None` for a drag of this app's own.
    pub action: Option<DropAction>,
}

/// What the app that dropped files hears of them: that they were taken, or, once every copy of this
/// is gone without [`taken`](Self::taken), that they were not. That app can delete files it hears
/// were moved, so a target that moves them itself answers when it has. An answer that takes over
/// ten seconds is one that they were not. Nothing hears it of a drag of the app's own.
#[derive(Clone)]
pub struct DropAnswer(Rc<Unanswered>);

/// Where the answer goes, and which of [`App::external_drags`] it is for.
struct Unanswered(RefCell<Option<(EventQueue, WindowId, u64)>>);

impl DropAnswer {
    fn new(asks: Option<(EventQueue, WindowId, u64)>) -> Self {
        Self(Rc::new(Unanswered(RefCell::new(asks))))
    }

    pub fn taken(&self) {
        self.0.answer(true);
    }
}

impl Unanswered {
    fn answer(&self, taken: bool) {
        if let Some((events, window, drag)) = self.0.take() {
            let settle = move |_: &mut Window, cx: &mut App| {
                if cx.external_drags == drag {
                    cx.backend.settle_file_drop(window, taken);
                }
            };
            events.push_call(window, Box::new(settle));
        }
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        self.answer(false);
    }
}

impl std::fmt::Debug for DropAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropAnswer").field("open", &self.0.0.borrow().is_some()).finish()
    }
}

impl PartialEq for DropAnswer {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

type TakeFiles = Box<dyn FnOnce(&DragItem, DropAnswer, &mut Window, &mut App)>;
type LostFiles = Box<dyn FnOnce(&mut Window, &mut App)>;

enum Files {
    Known(DragItem, DropAnswer),
    Awaited { take: Option<TakeFiles>, lost: Option<LostFiles> },
}

/// What a drop brought, which the app it comes from may not have named yet. Settle at once what
/// the drop is on, and leave what needs the files to [`then`](Self::then): the window can show
/// something else by the time they are known.
#[derive(Clone)]
pub struct DropFiles(Rc<RefCell<Files>>);

impl DropFiles {
    fn known(item: DragItem, answer: DropAnswer) -> Self {
        Self(Rc::new(RefCell::new(Files::Known(item, answer))))
    }

    fn awaited() -> Self {
        Self(Rc::new(RefCell::new(Files::Awaited { take: None, lost: None })))
    }

    /// Runs `f` with what was dropped: now, or once it is known. Never, when the files do not come
    /// or the window closes first. Call it while the drop is handled.
    pub fn then(
        &self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&DragItem, DropAnswer, &mut Window, &mut App) + 'static,
    ) {
        let (item, answer) = match &mut *self.0.borrow_mut() {
            Files::Known(item, answer) => (item.clone(), answer.clone()),
            Files::Awaited { take, .. } => {
                *take = Some(Box::new(f));
                return;
            }
        };
        f(&item, answer, window, cx);
    }

    /// Runs `f` if the files are never known: the app they come from failed to name them, or did
    /// not in time.
    pub fn if_lost(&self, f: impl FnOnce(&mut Window, &mut App) + 'static) {
        if let Files::Awaited { lost, .. } = &mut *self.0.borrow_mut() {
            *lost = Some(Box::new(f));
        }
    }
}

/// Hands a drop whose files are known to a handler that answers itself whether it took them.
pub(crate) fn hear_files(
    drop: &Dropped,
    f: &dyn Fn(&Dropped, &DropFiles, &mut Window, &mut App),
    window: &mut Window,
    cx: &mut App,
) {
    let answer = cx.drop_answer.take().unwrap_or_else(|| DropAnswer::new(None));
    f(drop, &DropFiles::known(drop.item.clone(), answer), window, cx);
}

/// Files were let go over the target before they were known. `drop` is where; its item has no
/// ids. A target that leaves `files` alone hears [`Dropped`] once they are known.
#[derive(Clone)]
pub struct DropHeld {
    pub drop: Dropped,
    pub files: DropFiles,
}

/// A drop waiting for its files, on what was under it at the release.
pub(crate) struct HeldDrop {
    window: WindowId,
    /// What was under it takes drops, but not this one.
    refused: bool,
    on: Option<(NodeId, DropHeld)>,
    /// What there takes the text beside the files, should there be no files after all.
    text: Option<(NodeId, Dropped)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragOutcome {
    /// A target in `window` took it.
    Dropped { window: WindowId },
    /// Escape, or a release over a window where nothing takes it.
    Cancelled,
    /// Released outside every window of the app, at `screen` (global points, top-left origin).
    Outside { screen: Point },
}

/// A drag rested on a target that springs for [`SPRING_LOAD_DELAY`]: open what is under
/// it (a folder) so the drag can go on inside. `slot` is where in a widget target it is, as
/// [`DragOver`] has it.
#[derive(Clone, Debug, PartialEq)]
pub struct SpringLoaded {
    pub item: DragItem,
    pub slot: Option<DropSlot>,
}

/// How long a drag rests on a spring-loaded target before it opens, in seconds. GNOME opens it
/// after half a second, as Files does.
pub const SPRING_LOAD_DELAY: f64 = 0.7;

/// How far the pointer moves, along either axis, and still rests: GTK's drag threshold, which Files
/// asks for. Past it the time to open a target starts over, so a slow drag across a folder opens
/// nothing, and a target that came under the pointer by itself gets to open.
const SPRING_LOAD_SLACK: f32 = 8.;

/// What the picture a drag carries does, for [`Backend::drag_preview`](crate::backend::Backend::drag_preview).
/// Frames are in global screen points, top-left origin, at the source's own size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragPreview {
    /// Under the pointer with its frame at `frame`. `lifted`: the source asked to lift, so the
    /// picture rises a little larger, casting a shadow, and shows over its own window too.
    /// Otherwise it is a plain picture of a drag outside its window.
    At { frame: Rect, lifted: bool },
    /// The drag is over: the picture shrinks into `frame` and fades (`into`, a drop on a
    /// target), or settles back onto it (Escape, or a release where nothing takes it), then
    /// goes.
    Land { frame: Rect, into: bool },
    /// Gone at once.
    Gone,
}

/// Reported to the source once its drag is over.
#[derive(Clone, Debug, PartialEq)]
pub struct DragEnded {
    pub item: DragItem,
    pub outcome: DragOutcome,
}

/// Where a pointer reported by a widget source is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragPoint {
    /// In the coordinates of the source's window.
    Window(Point),
    /// Global screen points, top-left origin.
    Screen(Point),
}

/// A backend reports a drag from a part of a widget (a source list row) to the widget's node.
/// `native` says the backend owns the pointer meanwhile: moves then arrive through
/// [`App::drag_moved`] from whichever window the pointer is over, and the release through
/// [`App::drag_released`].
#[derive(Clone, Debug, PartialEq)]
pub struct DragSource {
    pub item: DragItem,
    pub phase: GesturePhase,
    pub at: DragPoint,
    pub native: bool,
    pub modifiers: KeyModifiers,
}

/// Whether an item stays off the target, or off a slot of one that has slots.
pub(crate) type Refuses = Rc<dyn Fn(&DragItem, Option<&DropSlot>) -> bool>;

/// What a target, or a slot of one that has slots, does with an item where the keys have no say.
pub(crate) type ActsOn = Rc<dyn Fn(&DragItem, Option<&DropSlot>) -> Option<DropAction>>;

/// What a node does in drags: the item it drags as, and the kinds it takes.
#[derive(Clone, Default)]
pub(crate) struct DragSpec {
    pub item: Option<DragItem>,
    pub accepts: Vec<SharedString>,
    /// Its drag carries a lifted picture of it.
    pub lift: bool,
    /// It hears [`SpringLoaded`].
    pub springs: bool,
    pub refuses: Option<Refuses>,
    pub action: Option<ActsOn>,
    /// What the app calls the place a drop here goes to.
    pub destination: Option<SharedString>,
    /// The backend outlines it while a drag would drop on it as a whole.
    pub outline: bool,
    /// The widget takes files without the app's `accepts`, and reports them as it does pasted ones.
    pub keeps_files: bool,
}

/// The frames it takes until what a frame changed is on screen: that frame's own paint, and the
/// start of the next one.
const FRAMES_TO_SHOW: u8 = 2;

/// Where a lifted source was grabbed, from its top-left, and its size.
#[derive(Clone, Copy, Debug)]
struct Lift {
    grab: Point,
    size: Size,
}

/// The target a drag is over and where in it, since when: for spring loading.
#[derive(Clone, Debug)]
struct Dwell {
    node: NodeId,
    on: Option<SharedString>,
    /// The first frame after the drag came over it. The clock only runs on frames, so the time
    /// when the drag arrived can be the last frame of an idle window, long gone.
    since: Option<f64>,
    /// Where the pointer came to rest, in screen points.
    at: Point,
    sprung: bool,
}

/// Why the drag looks at what is under it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// The pointer moved.
    Moved,
    /// The pointer moved no more than a hand at rest does, while what is under it changes.
    Shaken,
    /// The pointer is where it was, on content the drag itself scrolls.
    Scrolled,
    /// The pointer was reported again where it is. The keys can have changed.
    Still,
    /// Nothing was reported, and what is under the pointer may have changed.
    Laid,
}

pub(crate) struct Session {
    item: DragItem,
    source_window: WindowId,
    source: NodeId,
    native: bool,
    /// Another app's, which hears whether its files were taken.
    external: bool,
    /// Another app's files or text, which it has yet to give. Nothing opens for them.
    unnamed: bool,
    /// The text beside another app's files, or the files while the drag is of the text.
    beside: Option<DragItem>,
    over: Option<(WindowId, NodeId)>,
    /// What is under the pointer takes drops, but not this one here.
    refused: Option<NodeId>,
    /// Where the target over said the drop would land.
    slot: Option<DropSlot>,
    /// Where the pointer last was, in screen points.
    screen: Option<Point>,
    /// The source is shown as a picture following the pointer outside its window.
    previewing: bool,
    modifiers: KeyModifiers,
    lift: Option<Lift>,
    dwell: Option<Dwell>,
    /// Where the pointer was, in screen points, as what is under it changed by itself (a folder
    /// opened, a list was sorted). Nothing opens until the pointer has moved from there.
    unmoved: Option<Point>,
    /// Where the pointer last was over a target, in that target window's coordinates: the
    /// frames of a drag over a target that springs look again from there, since what is under
    /// a still pointer changes when a folder opens.
    last: Option<(WindowId, Point)>,
    /// The pointer is near an edge of something that scrolls that way: the frame it last moved
    /// on.
    scrolling: Option<f64>,
    /// A frame changed the window, and what is under the pointer once that is laid out is unknown.
    stale: bool,
    /// Frames until the mark is on screen, after it moved to another place while the pointer was
    /// still. A release until then drops nothing: the user has not seen where it would go.
    unseen: u8,
    /// Where the pointer was, in screen points, as what is under it began to change.
    rest: Option<Point>,
}

/// Whether a pointer that went from `a` to `b` can be a hand at rest.
fn is_shake(a: Point, b: Point) -> bool {
    (a.x - b.x).abs().max((a.y - b.y).abs()) <= SPRING_LOAD_SLACK
}

fn contains(r: &Rect, p: Point) -> bool {
    p.x >= r.origin.x && p.y >= r.origin.y && p.x < r.origin.x + r.size.width && p.y < r.origin.y + r.size.height
}

impl App {
    /// Starts a drag of `item` from `source` in `window`. A drag already running is cancelled.
    pub fn begin_drag(&mut self, window: WindowId, source: NodeId, item: DragItem, native: bool) {
        if self.drag.is_some() {
            self.cancel_drag();
        }
        self.drag = Some(Session {
            item,
            source_window: window,
            source,
            native,
            external: false,
            unnamed: false,
            beside: None,
            over: None,
            refused: None,
            slot: None,
            screen: None,
            previewing: false,
            modifiers: KeyModifiers::default(),
            lift: None,
            dwell: None,
            unmoved: None,
            last: None,
            scrolling: None,
            stale: false,
            unseen: 0,
            rest: None,
        });
    }

    /// The running drag carries a lifted picture of its source, grabbed at `at` (the press, in
    /// the source window's coordinates).
    fn lift(&mut self, at: Point) {
        let Some(session) = self.drag.as_ref() else { return };
        let Some(bounds) = self.backend.probe(session.source).bounds else { return };
        let grab = Point { x: at.x - bounds.origin.x, y: at.y - bounds.origin.y };
        if let Some(session) = self.drag.as_mut() {
            session.lift = Some(Lift { grab, size: bounds.size });
        }
    }

    /// Whether a drag's frames have work: a spring-loaded target waiting out its delay, or a
    /// scroll view under its edge.
    pub(crate) fn drag_needs_frame(&self) -> bool {
        self.drag.as_ref().is_some_and(|s| {
            s.scrolling.is_some()
                || s.stale
                || s.unseen > 0
                || s.unmoved.is_none() && s.dwell.as_ref().is_some_and(|d| !d.sprung)
        })
    }

    /// The window under the running drag laid something out anew: the next frame looks again.
    pub fn drag_stale(&mut self) {
        if let Some(session) = self.drag.as_mut().filter(|s| s.last.is_some()) {
            session.stale = true;
        }
    }

    /// Scrolls what the drag is held at the edge of, by as much as `seconds` take.
    fn drag_scroll(&mut self, seconds: f64) -> bool {
        let Some(session) = self.drag.as_ref() else { return false };
        let Some((window, at)) = session.last else { return false };
        let taken = self
            .windows
            .get(&window)
            .and_then(|w| w.tree.as_ref())
            .is_some_and(|t| !t.drop_targets(&session.item.kind).is_empty());
        taken && self.backend.drag_scroll(window, at, seconds)
    }

    /// A frame of the running drag: looks again at what is under a still pointer, and opens a
    /// spring-loaded target the drag has rested on long enough.
    pub(crate) fn drag_frame(&mut self) {
        let now = self.now();
        let scrolling = self.drag.as_ref().and_then(|s| s.scrolling);
        // The first frame after an idle window has a clock that stood still.
        let scrolled = scrolling.is_some_and(|at| self.drag_scroll((now - at).clamp(0., 0.1)));
        let Some(session) = self.drag.as_mut() else { return };
        session.scrolling = scrolled.then_some(now);
        session.unseen = session.unseen.saturating_sub(1);
        if session.unseen == 0 {
            session.rest = None;
        }
        let look = std::mem::take(&mut session.stale) || scrolled;
        if let Some((window, at)) = session.last {
            self.choose_kind(window, at);
            let hit = self.target_at(window, at).map(|(n, local)| (window, n, at, local));
            if look || hit.map(|h| h.1) != self.drag.as_ref().and_then(|s| s.over).map(|o| o.1) {
                self.hover(hit, if scrolled { Look::Scrolled } else { Look::Laid });
            }
        }
        let delay = self.backend.spring_load_delay();
        let Some(session) = self.drag.as_mut().filter(|s| s.unmoved.is_none()) else { return };
        let Some(dwell) = session.dwell.as_mut().filter(|d| !d.sprung) else { return };
        if now - *dwell.since.get_or_insert(now) < delay {
            return;
        }
        dwell.sprung = true;
        session.unmoved = session.screen;
        let node = dwell.node;
        let sprung = SpringLoaded { item: session.item.clone(), slot: session.slot.clone() };
        self.events().push(node, Box::new(sprung));
    }

    /// The keys held during the running drag, for a backend that owns its pointer.
    pub fn set_drag_modifiers(&mut self, modifiers: KeyModifiers) {
        if let Some(session) = self.drag.as_mut() {
            session.modifiers = modifiers;
        }
    }

    /// A drag from outside the app (files from a file manager) entered `window`. Targets that
    /// accept `item.kind` see it as any drag; [`DragEnded`] goes to the window's root.
    pub fn begin_external_drag(&mut self, window: WindowId, item: DragItem) {
        let Some(root) = self.windows.get(&window).and_then(|w| w.tree.as_ref()).map(|t| t.root_node()) else {
            return;
        };
        let beside =
            (self.text_beside_files && item.kind == DragItem::FILES).then(|| DragItem::unknown(DragItem::TEXT));
        self.begin_drag(window, root, item, false);
        self.external_drags += 1;
        if let Some(session) = self.drag.as_mut() {
            session.external = true;
            session.beside = beside;
        }
    }

    /// Whether the app that drags files in next offers text beside them.
    pub fn text_beside_files(&mut self, text: bool) {
        self.text_beside_files = text;
    }

    /// Text of another app is over `window` at `at`. [`App::forget_awaited_drag`] or
    /// [`App::drag_released`] follows.
    pub fn text_dragged(&mut self, window: WindowId, at: Point) {
        if self.drag.is_none() {
            self.begin_external_drag(window, DragItem::unknown(DragItem::TEXT));
            if let Some(session) = self.drag.as_mut() {
                session.unnamed = true;
            }
        }
        if self.drags_text() {
            self.drag_moved(window, at);
        }
    }

    fn drags_text(&self) -> bool {
        self.drag.as_ref().is_some_and(|s| s.external && s.item.kind == DragItem::TEXT)
    }

    /// What takes text at `at`, by itself or, with `files`, beside files that nothing there takes.
    fn text_target(&self, window: WindowId, at: Point, files: bool) -> Option<(NodeId, Point)> {
        let (node, local) = self.target_of(window, at, DragItem::TEXT, None)?;
        let tree = self.windows.get(&window)?.tree.as_ref()?;
        let takes_files = || tree.keeps_files(node) || self.target_of(window, at, DragItem::FILES, None).is_some();
        let refused = tree.refuses(node, &DragItem::unknown(DragItem::TEXT), None);
        (!refused && !(files && takes_files())).then_some((node, local))
    }

    /// Makes a drag of files with text one of either, for what is under it at `at` in `window`.
    fn choose_kind(&mut self, window: WindowId, at: Point) {
        let Some(session) = self.drag.as_ref() else { return };
        let Some(beside) = &session.beside else { return };
        let is_text = session.item.kind == DragItem::TEXT;
        let files = if is_text { beside } else { &session.item };
        // A link comes as a list that names no file.
        let has_files = session.unnamed || !files.ids.is_empty();
        if self.text_target(window, at, has_files).is_some() == is_text {
            return;
        }
        self.hover(None, Look::Moved);
        if let Some(session) = self.drag.as_mut()
            && let Some(beside) = session.beside.as_mut()
        {
            std::mem::swap(&mut session.item, beside);
        }
    }

    /// Files from another app are over `window` at `at`, and are not known yet: the drag shows
    /// where they would land. [`App::begin_external_drag`] or [`App::hold_drop`] follows.
    pub fn await_external_drag(&mut self, window: WindowId, at: Point, modifiers: KeyModifiers) {
        // A drag of this app's own that comes back is read as files too.
        if self.drag.as_ref().is_some_and(|s| !s.unnamed) {
            return;
        }
        if self.drag.is_none() {
            self.begin_external_drag(window, DragItem::unknown(DragItem::FILES));
        }
        if let Some(session) = self.drag.as_mut() {
            session.unnamed = true;
            session.modifiers = modifiers;
        }
        self.drag_moved(window, at);
    }

    /// The files of [`App::await_external_drag`] left the window, or never got a name.
    pub fn forget_awaited_drag(&mut self) {
        if self.drag.as_ref().is_some_and(|s| s.unnamed) {
            self.cancel_drag();
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether the running drag is over a target that takes it.
    pub fn drag_has_target(&self) -> bool {
        self.drag.as_ref().is_some_and(|s| s.over.is_some())
    }

    /// Whether a release now drops nothing, on the window neither: a target that takes the drag's kind
    /// is there but refused the item, or came under a still pointer and is not marked on screen yet, or
    /// an overlay without one is. Once the drag is over, whether its release was one of those.
    pub fn drag_refused(&self) -> bool {
        self.drag.as_ref().map_or(self.release_refused, |s| {
            let layer = || s.last.is_some_and(|(w, at)| self.backend.drop_layer(w, at));
            s.refused.is_some() || s.unseen > 0 || s.over.is_none() && layer()
        })
    }

    /// Where a release drops, and whether that is what the screen showed. `under` is what is under the
    /// pointer now. `Err` when the drop is refused.
    fn release_target(
        &self,
        release: DropRelease,
        (window, under): (Option<WindowId>, Option<Target>),
        item: &DragItem,
        source: Option<NodeId>,
    ) -> Result<Landing, ()> {
        let tree_of = |node: NodeId| {
            self.windows.iter().find_map(|(w, s)| s.tree.as_ref().filter(|t| !t.gone(node)).map(|tree| (*w, tree)))
        };
        let renamed = |node: NodeId, slot: Option<&DropSlot>| {
            // An item is itself wherever its list leads.
            let whole = slot.is_none_or(|slot| slot.on.is_none());
            let shown = release.painted.iter().find(|p| p.node == node).and_then(|p| p.target.name.clone());
            whole && tree_of(node).is_some_and(|(_, tree)| tree.drop_destination(node) != shown)
        };
        let node = under.as_ref().map(|(_, node, _)| *node);
        // What was on top there on screen, as `target_of` finds what is now.
        let own = |node: NodeId| source.is_some_and(|s| tree_of(node).is_some_and(|(_, tree)| tree.within(node, s)));
        let shown =
            |p: &&PaintedTarget| Some(p.window) == window && p.target.kinds.contains(&item.kind) && !own(p.node);
        let top = release.painted.iter().find(shown);
        let named = top.is_some_and(|p| p.target.name.is_some())
            || node.is_some_and(|n| tree_of(n).is_some_and(|(_, tree)| tree.drop_destination(n).is_some()));
        // A name stands for one place, and the drop was on another.
        let strayed = named && top.map(|p| p.node) != node;
        if let Some((node, slot)) =
            release.seen.iter().find(|(seen, _)| Some(*seen) == node && !strayed).or(release.marked.as_ref()).cloned()
        {
            return match tree_of(node) {
                Some((w, tree))
                    if !renamed(node, slot.as_ref())
                        && tree.accepts(node, &item.kind)
                        && !tree.refuses(node, item, slot.as_ref()) =>
                {
                    Ok((Some((w, node, slot)), true))
                }
                _ => Err(()),
            };
        }
        match under {
            _ if strayed => Err(()),
            Some((_, node, slot)) if renamed(node, slot.as_ref()) => Err(()),
            Some((_, node, slot)) if slot.is_some() || tree_of(node).is_some_and(|(_, t)| t.outlines(node)) => Err(()),
            under => Ok((under, false)),
        }
    }

    /// What a drop on `node` calls the place it goes to.
    fn destination(&self, window: WindowId, node: NodeId, slot: Option<&DropSlot>) -> Option<SharedString> {
        let tree = self.windows.get(&window)?.tree.as_ref()?;
        tree.drop_destination(node).filter(|_| slot.is_none_or(|slot| slot.on.is_none()))
    }

    /// Fixes the running drag on what its release drops on. Returns whether it is refused.
    fn settle_release(&mut self, release: Option<DropRelease>) -> bool {
        let Some(release) = release else { return self.drag_refused() };
        let Some(session) = self.drag.as_ref() else { return false };
        let refused = session.refused.zip(session.last).map(|(node, (w, _))| (w, node, None));
        let under = session.over.map(|(w, node)| (w, node, session.slot.clone())).or(refused);
        let window = under.as_ref().map(|(w, ..)| *w).or(session.last.map(|(w, _)| w));
        let source = window.and_then(|w| self.own_source(w, session));
        let Ok((target, shown)) = self.release_target(release, (window, under), &session.item, source) else {
            return true;
        };
        if !shown {
            return self.drag_refused();
        }
        let Some((w, node, slot)) = target else { return false };
        if session.over != Some((w, node)) {
            self.hover(None, Look::Moved);
        }
        if let Some(session) = self.drag.as_mut() {
            session.over = Some((w, node));
            session.slot = slot;
            session.refused = None;
            session.unseen = 0;
        }
        false
    }

    /// Escape ends the running drag, unless the backend owns it (its session takes the key).
    pub(crate) fn drag_escapes(&self) -> bool {
        self.drag.as_ref().is_some_and(|s| !s.native)
    }

    /// The pointer of the running drag is at `at` in `window`'s coordinates.
    pub fn drag_moved(&mut self, window: WindowId, at: Point) {
        let Some(screen) = self.window_frame(window).map(|f| Point { x: f.origin.x + at.x, y: f.origin.y + at.y })
        else {
            return;
        };
        if self.backend.take_drag_stale() {
            self.drag_stale();
        }
        let Some(session) = self.drag.as_mut() else { return };
        // A window reports the pointer again where it is when what is under it changes.
        let before = session.screen.replace(screen);
        if session.unmoved.is_some_and(|from| !is_shake(from, screen)) {
            session.unmoved = None;
        }
        let changing = session.stale || session.unseen > 0;
        let rest = session.rest.take().or(before).filter(|rest| changing && is_shake(*rest, screen));
        session.rest = rest;
        let look = if before == Some(screen) {
            Look::Still
        } else if rest.is_some() || session.scrolling.is_some() {
            Look::Shaken
        } else {
            Look::Moved
        };
        let target = if session.native { Some((window, at)) } else { self.window_at(screen, window) };
        if let Some((window, at)) = target {
            self.choose_kind(window, at);
        }
        let hit = target.and_then(|(w, p)| self.target_at(w, p).map(|(n, local)| (w, n, p, local)));
        if let Some(session) = self.drag.as_mut() {
            session.last = target;
        }
        self.hover(hit, look);
        let now = self.now();
        let scrolls = self.drag_scroll(0.);
        if let Some(session) = self.drag.as_mut() {
            session.scrolling = scrolls.then(|| session.scrolling.unwrap_or(now));
        }
        self.preview(target.map(|(w, _)| w), screen);
    }

    /// The window saw the pointer of the running drag move, or its button go up (`released`),
    /// at `at` in its coordinates. A source's own gesture reports its drag; this carries the drag
    /// on once the source has left the tree (a spring-loaded folder replaced the page it was
    /// on), since no gesture outlives its element. While the source is there it does nothing.
    pub fn drag_pointer(&mut self, window: WindowId, at: Point, released: bool) {
        let Some(session) = self.drag.as_ref().filter(|s| !s.native) else { return };
        let (source, source_window) = (session.source, session.source_window);
        let gone = self.windows.get(&source_window).and_then(|w| w.tree.as_ref()).is_none_or(|t| t.gone(source));
        if !gone {
            return;
        }
        if released {
            self.drag_released(window, at);
        } else {
            self.drag_moved(window, at);
        }
    }

    /// The pointer of a drag the backend owns left every window.
    pub fn drag_exited(&mut self) {
        self.hover(None, Look::Moved);
        if let Some(session) = self.drag.as_mut() {
            session.last = None;
            session.scrolling = None;
        }
    }

    /// Files from another app were let go at `at` in `window`, and are not known yet: what is
    /// under the pointer now is what they land on. [`App::held_files`] follows.
    pub fn hold_drop(&mut self, window: WindowId, at: Point, modifiers: KeyModifiers) {
        let release = self.backend.take_drop_release();
        self.held_drop = None;
        self.await_external_drag(window, at, modifiers);
        if self.drags_text() {
            self.release_drag(window, at, release);
            return;
        }
        let text = self.drag.as_ref().is_some_and(|s| s.beside.is_some());
        let text = text
            .then(|| self.text_target(window, at, false))
            .flatten()
            .map(|(node, local)| (node, self.dropped_text(window, node, at, local, modifiers)));
        let unseen = self.drag.as_ref().is_some_and(|s| s.unnamed && s.unseen > 0);
        self.forget_awaited_drag();
        let item = DragItem::unknown(DragItem::FILES);
        let hit = self.target_of(window, at, &item.kind, None).map(|(node, _)| {
            let slot = self.backend.drop_slot(node, Some(at), &item);
            let _ = self.backend.drop_slot(node, None, &item);
            (window, node, slot)
        });
        let hit = match release {
            Some(release) => self.release_target(release, (Some(window), hit), &item, None),
            None => Ok((hit, false)),
        };
        let unseen = unseen && !matches!(hit, Ok((_, true)));
        let hit = hit.map(|(hit, _)| hit);
        let tree = self.windows.get(&window).and_then(|w| w.tree.as_ref());
        let refused = match &hit {
            Ok(Some((_, node, slot))) => unseen || tree.is_some_and(|t| t.refuses(*node, &item, slot.as_ref())),
            Ok(None) => self.backend.drop_layer(window, at),
            Err(()) => true,
        };
        let on = hit.ok().flatten().filter(|_| !refused).map(|(_, node, slot)| {
            let local = self.local(node, at);
            let destination = self.destination(window, node, slot.as_ref());
            let action = self.backend.agreed_action(window, modifiers);
            let drop =
                Dropped { item, position: at, local, source_window: window, slot, destination, modifiers, action };
            let held = DropHeld { drop, files: DropFiles::awaited() };
            self.events().push(node, Box::new(held.clone()));
            (node, held)
        });
        self.external_drags += 1;
        self.held_drop = Some(HeldDrop { window, refused, on, text });
    }

    /// The files of the last [`App::hold_drop`], or `None` when they never came. They go to what
    /// they were let go on, or nowhere if it has left the window. `unclaimed` runs when nothing
    /// there takes files.
    pub fn held_files(&mut self, item: Option<DragItem>, unclaimed: impl FnOnce(&mut App) + 'static) {
        let Some(held) = self.held_drop.take() else { return };
        let (window, drag) = (held.window, self.external_drags);
        // Behind the target's `DropHeld`, which can still be in the queue.
        self.events().push_call(
            window,
            Box::new(move |handle, cx| {
                // A link comes as a list that names no file.
                let text = held.text.filter(|_| item.as_ref().is_some_and(|item| item.ids.is_empty()));
                let Some(item) = item.filter(|_| text.is_none()) else {
                    let lost = held.on.and_then(|(_, held)| match &mut *held.files.0.borrow_mut() {
                        Files::Awaited { lost, .. } => lost.take(),
                        Files::Known(..) => None,
                    });
                    if let Some(lost) = lost {
                        lost(handle, cx);
                    }
                    if let Some((node, drop)) = text {
                        cx.drop_text(window, node, drop);
                    }
                    return;
                };
                let answer = DropAnswer::new(Some((cx.events().clone(), window, drag)));
                let Some((node, DropHeld { drop, files })) = held.on else {
                    if !held.refused {
                        unclaimed(cx);
                    }
                    return;
                };
                let tree = cx.windows.get(&window).and_then(|w| w.tree.as_ref());
                if tree.is_some_and(|t| t.refuses(node, &item, drop.slot.as_ref())) {
                    return;
                }
                let take = match &mut *files.0.borrow_mut() {
                    Files::Awaited { take, .. } => take.take(),
                    Files::Known(..) => None,
                };
                match take {
                    Some(take) => take(&item, answer, handle, cx),
                    None => cx.deliver_files(answer, window, node, Dropped { item, ..drop }),
                }
            }),
        );
    }

    fn dropped_text(
        &self,
        window: WindowId,
        node: NodeId,
        position: Point,
        local: Point,
        modifiers: KeyModifiers,
    ) -> Dropped {
        Dropped {
            item: DragItem::unknown(DragItem::TEXT),
            position,
            local,
            source_window: window,
            slot: None,
            destination: self.destination(window, node, None),
            modifiers,
            action: Some(DropAction::Copy),
        }
    }

    /// Another app's text was dropped on `node`: the widget puts it in, or the element hears it once it
    /// is read.
    fn drop_text(&mut self, window: WindowId, node: NodeId, drop: Dropped) {
        let answer = DropAnswer::new(Some((self.events().clone(), window, self.external_drags)));
        if self.backend.drop_text(window, node, drop.position, &answer) {
            return;
        }
        let deliver = move |app: &mut App, text: Option<String>| {
            let Some(text) = text.filter(|text| !text.is_empty()) else { return };
            let item = DragItem::new(DragItem::TEXT, text);
            let tree = app.windows.get(&window).and_then(|w| w.tree.as_ref());
            if tree.is_some_and(|t| t.refuses(node, &item, drop.slot.as_ref())) {
                return;
            }
            app.deliver_files(answer, window, node, Dropped { item, ..drop });
        };
        self.backend.read_dropped_text(window, Box::new(deliver));
    }

    /// The drop a handler is hearing of did nothing: another app it came from keeps its files.
    pub fn decline_drop(&mut self) {
        self.drop_answer = None;
    }

    /// Another app's files dropped on `node`. A handler that leaves `answer` alone takes them by
    /// hearing of them.
    fn deliver_files(&mut self, answer: DropAnswer, window: WindowId, node: NodeId, dropped: Dropped) {
        let events = self.events();
        events.push_call(
            window,
            Box::new(move |_, cx| {
                let tree = cx.windows.get(&window).and_then(|w| w.tree.as_ref());
                cx.drop_answer = tree.is_some_and(|t| !t.gone(node)).then_some(answer);
            }),
        );
        events.push(node, Box::new(dropped));
        events.push_call(
            window,
            Box::new(move |_, cx| {
                if let Some(answer) = cx.drop_answer.take() {
                    answer.taken();
                }
            }),
        );
    }

    /// The pointer of the running drag was released at `at` in `window`'s coordinates. Returns
    /// whether a target took it.
    pub fn drag_released(&mut self, window: WindowId, at: Point) -> bool {
        let release = self.backend.take_drop_release();
        self.release_drag(window, at, release)
    }

    fn release_drag(&mut self, window: WindowId, at: Point, release: Option<DropRelease>) -> bool {
        self.drag_moved(window, at);
        let refused = self.settle_release(release);
        self.release_refused = refused;
        if refused {
            self.hover(None, Look::Moved);
        }
        let Some(session) = self.drag.take() else { return false };
        let screen = session.screen.unwrap_or(at);
        if let Some((w, node)) = session.over {
            self.land(&session, Some((w, node)), screen);
            let _ = self.backend.drop_slot(node, None, &session.item);
            self.backend.drop_outline(None);
            let position =
                self.window_frame(w).map_or(at, |f| Point { x: screen.x - f.origin.x, y: screen.y - f.origin.y });
            let local = self.local(node, position);
            let dropped = Dropped {
                item: session.item.clone(),
                position,
                local,
                source_window: session.source_window,
                slot: session.slot.clone(),
                destination: self.destination(w, node, session.slot.as_ref()),
                modifiers: session.modifiers,
                action: session.external.then(|| self.backend.agreed_action(w, session.modifiers)).flatten(),
            };
            if session.external && session.item.kind == DragItem::TEXT {
                self.drop_text(w, node, Dropped { action: Some(DropAction::Copy), ..dropped });
            } else if session.external {
                let answer = DropAnswer::new(Some((self.events().clone(), w, self.external_drags)));
                self.deliver_files(answer, w, node, dropped);
            } else {
                self.events().push(node, Box::new(dropped));
            }
            self.end(session, DragOutcome::Dropped { window: w });
            return true;
        }
        self.land(&session, None, screen);
        let outcome = if self.window_at(screen, window).is_some() {
            DragOutcome::Cancelled
        } else {
            DragOutcome::Outside { screen }
        };
        if refused && session.external {
            self.backend.settle_file_drop(window, false);
        }
        self.end(session, outcome);
        false
    }

    /// A drag the backend owns ended at `screen` without a target taking it (a release outside
    /// the app's windows, or Escape).
    pub fn drag_finished(&mut self, screen: Point) {
        let Some(session) = self.drag.take() else { return };
        if let Some((_, node)) = session.over {
            let _ = self.backend.drop_slot(node, None, &session.item);
            self.backend.drop_outline(None);
        }
        self.end_preview(&session);
        let inside = self.window_ids().any(|w| self.window_frame(w).is_some_and(|f| contains(&f, screen)));
        let outcome = if inside { DragOutcome::Cancelled } else { DragOutcome::Outside { screen } };
        self.end(session, outcome);
    }

    /// Escape: the drag ends where it started.
    pub fn cancel_drag(&mut self) {
        self.hover(None, Look::Moved);
        let Some(session) = self.drag.take() else { return };
        let screen = session.screen.unwrap_or_default();
        self.land(&session, None, screen);
        self.end(session, DragOutcome::Cancelled);
    }

    /// The drag is over: a lifted picture shrinks into the target it was dropped on (`onto`),
    /// or settles back on its source; a plain one outside its window goes.
    fn land(&mut self, session: &Session, onto: Option<(WindowId, NodeId)>, screen: Point) {
        let Some(lift) = session.lift else {
            self.end_preview(session);
            return;
        };
        let on_screen = |app: &App, w: WindowId, r: Rect| {
            app.window_frame(w).map(|f| Rect {
                origin: Point { x: f.origin.x + r.origin.x, y: f.origin.y + r.origin.y },
                size: r.size,
            })
        };
        let (frame, into) = match onto {
            // A widget that places drops (a list) takes it at its row under the pointer, so it
            // shrinks where it is; an element takes it whole.
            Some((w, node)) => {
                let bounds = self.backend.probe(node).bounds.filter(|_| session.slot.is_none());
                let at =
                    Rect { origin: Point { x: screen.x - lift.grab.x, y: screen.y - lift.grab.y }, size: lift.size };
                (bounds.and_then(|b| on_screen(self, w, b)).unwrap_or(at), true)
            }
            None => {
                let home =
                    self.backend.probe(session.source).bounds.and_then(|b| on_screen(self, session.source_window, b));
                let at =
                    Rect { origin: Point { x: screen.x - lift.grab.x, y: screen.y - lift.grab.y }, size: lift.size };
                (home.unwrap_or(at), home.is_none())
            }
        };
        let reduce = self.reduce_motion();
        self.backend.drag_preview(session.source_window, session.source, DragPreview::Land { frame, into }, reduce);
    }

    fn end(&mut self, session: Session, outcome: DragOutcome) {
        self.backend.drop_action(None);
        self.events().push(session.source, Box::new(DragEnded { item: session.item, outcome }));
    }

    /// Moves the hover to `hit` (window, target, position, local), reporting the exit from the
    /// old target and the entry or move over the new one.
    fn hover(&mut self, hit: Option<(WindowId, NodeId, Point, Point)>, look: Look) {
        let Some(item) = self.drag.as_ref().map(|s| s.item.clone()) else { return };
        let mut slot = None;
        let mut refused = None;
        let hit = hit.filter(|(w, node, position, _)| {
            slot = self.backend.drop_slot(*node, Some(*position), &item);
            let tree = self.windows.get(w).and_then(|s| s.tree.as_ref());
            refused = tree.is_some_and(|t| t.refuses(*node, &item, slot.as_ref())).then_some(*node);
            if refused.is_some() {
                let _ = self.backend.drop_slot(*node, None, &item);
            }
            refused.is_none()
        });
        slot = slot.filter(|_| refused.is_none());
        let onto = hit.map(|(w, n, _, _)| (w, n));
        let whole = onto.filter(|(w, n)| {
            slot.as_ref().is_none_or(|s| s.on.is_none())
                && self.windows.get(w).and_then(|s| s.tree.as_ref()).is_some_and(|t| t.outlines(*n))
        });
        self.backend.drop_outline(whole.map(|(_, node)| node));
        let text = self.drags_text();
        let action = onto.and_then(|(w, n)| {
            if text {
                return Some((w, DropAction::Copy));
            }
            let tree = self.windows.get(&w)?.tree.as_ref()?;
            Some((w, tree.drop_action(n, &item, slot.as_ref())?))
        });
        self.backend.drop_action(action);
        let Some(session) = self.drag.as_mut() else { return };
        let same_place = session.over == onto
            && match (&session.slot, &slot) {
                (Some(old), Some(new)) => old.same_place(new),
                (old, new) => old.is_none() == new.is_none(),
            };
        if !same_place {
            session.unseen = if look == Look::Moved || onto.is_none() { 0 } else { FRAMES_TO_SHOW };
        }
        if look == Look::Laid && same_place && session.refused == refused {
            session.slot = slot;
            return;
        }
        let source_window = session.source_window;
        let modifiers = session.modifiers;
        let old = session.over;
        session.over = onto;
        session.refused = refused;
        session.slot = None;
        if hit.is_none() {
            session.dwell = None;
        }
        if let Some((_, node)) = old
            && old != onto
        {
            let _ = self.backend.drop_slot(node, None, &item);
            self.events().push(
                node,
                Box::new(DragOver {
                    item: item.clone(),
                    phase: DragOverPhase::Exited,
                    position: Point::default(),
                    local: Point::default(),
                    source_window,
                    slot: None,
                    modifiers,
                }),
            );
        }
        let springs = hit.is_some_and(|(w, n, _, _)| {
            self.windows.get(&w).and_then(|s| s.tree.as_ref()).is_some_and(|t| t.springs(n))
        });
        if let Some((w, node, position, local)) = hit {
            let phase = if old == Some((w, node)) { DragOverPhase::Moved } else { DragOverPhase::Entered };
            if let Some(session) = self.drag.as_mut() {
                session.slot = slot.clone();
                let on = slot.as_ref().and_then(|s| s.on.clone());
                let at = session.screen.unwrap_or(position);
                let same = session.dwell.as_ref().filter(|d| d.node == node && d.on == on);
                let (stays, rests) = (same.is_some(), same.is_some_and(|d| d.sprung || is_shake(d.at, at)));
                // Between the rows of a widget there is nothing to open.
                if !springs || session.unnamed || slot.is_some() && on.is_none() {
                    session.dwell = None;
                } else if !rests {
                    if !stays && look != Look::Moved && session.unmoved.is_none() {
                        session.unmoved = session.screen;
                    }
                    session.dwell = Some(Dwell { node, on, since: None, at, sprung: false });
                }
            }
            self.events()
                .push(node, Box::new(DragOver { item, phase, position, local, source_window, slot, modifiers }));
        }
    }

    /// Shows the source as a picture under the pointer while the pointer is outside its window,
    /// for a drag the backend does not draw itself.
    fn preview(&mut self, over: Option<WindowId>, screen: Point) {
        let reduce = self.reduce_motion();
        let Some(session) = self.drag.as_mut() else { return };
        if session.native {
            return;
        }
        let (w, n) = (session.source_window, session.source);
        if let Some(lift) = session.lift {
            session.previewing = true;
            let frame =
                Rect { origin: Point { x: screen.x - lift.grab.x, y: screen.y - lift.grab.y }, size: lift.size };
            self.backend.drag_preview(w, n, DragPreview::At { frame, lifted: true }, reduce);
            return;
        }
        let outside = over != Some(session.source_window);
        if outside || session.previewing {
            session.previewing = outside;
            let preview = if outside {
                let size = self.backend.probe(n).bounds.map_or(Size::default(), |b| b.size);
                let origin = Point { x: screen.x - size.width / 2., y: screen.y - size.height / 2. };
                DragPreview::At { frame: Rect { origin, size }, lifted: false }
            } else {
                DragPreview::Gone
            };
            self.backend.drag_preview(w, n, preview, reduce);
        }
    }

    fn end_preview(&mut self, session: &Session) {
        if session.previewing {
            let reduce = self.reduce_motion();
            self.backend.drag_preview(session.source_window, session.source, DragPreview::Gone, reduce);
        }
    }

    fn window_frame(&self, window: WindowId) -> Option<Rect> {
        self.backend.window_state(window).and_then(|s| s.frame)
    }

    /// The window under `screen` and the point in its coordinates. `prefer` wins where windows
    /// overlap, since nd does not know their stacking order.
    fn window_at(&self, screen: Point, prefer: WindowId) -> Option<(WindowId, Point)> {
        let at = |w: WindowId| {
            let state = self.backend.window_state(w)?;
            let frame = state.frame.filter(|f| state.visible && contains(f, screen))?;
            Some((w, Point { x: screen.x - frame.origin.x, y: screen.y - frame.origin.y }))
        };
        at(prefer).or_else(|| self.window_ids().filter(|w| *w != prefer).find_map(at))
    }

    fn local(&self, node: NodeId, at: Point) -> Point {
        let origin = self.backend.probe(node).bounds.map_or(Point::default(), |b| b.origin);
        Point { x: at.x - origin.x, y: at.y - origin.y }
    }

    /// The topmost node in `window` that takes the running drag's kind and is under `at`,
    /// with `at` from its top-left.
    fn target_at(&self, window: WindowId, at: Point) -> Option<(NodeId, Point)> {
        let session = self.drag.as_ref()?;
        self.target_of(window, at, &session.item.kind, self.own_source(window, session))
    }

    /// The element in `window` that the drag is of. A list is a target of its own rows; an element is no
    /// target of its own drag.
    fn own_source(&self, window: WindowId, session: &Session) -> Option<NodeId> {
        let tree = self.windows.get(&window)?.tree.as_ref()?;
        (session.source_window == window && tree.drag_item(session.source).is_some()).then_some(session.source)
    }

    fn target_of(&self, window: WindowId, at: Point, kind: &str, source: Option<NodeId>) -> Option<(NodeId, Point)> {
        let tree = self.windows.get(&window)?.tree.as_ref()?;
        let under: Vec<(NodeId, Rect)> = tree
            .drop_targets(kind)
            .into_iter()
            .filter(|n| source.is_none_or(|s| !tree.within(*n, s)))
            .filter_map(|n| {
                let probe = self.backend.probe(n);
                let b = probe.bounds.filter(|b| probe.visible != Some(false) && contains(b, at))?;
                Some((n, b))
            })
            .collect();
        let nodes: Vec<NodeId> = under.iter().map(|(n, _)| *n).collect();
        let (n, b) = match self.backend.drop_topmost(window, at, &nodes) {
            Some(top) => under.into_iter().find(|(n, _)| Some(*n) == top),
            None => under.into_iter().min_by(|a, b| {
                let area = |r: &Rect| r.size.width * r.size.height;
                let nested = tree.within(b.0, a.0).cmp(&tree.within(a.0, b.0));
                area(&a.1).total_cmp(&area(&b.1)).then(nested)
            }),
        }?;
        Some((n, Point { x: at.x - b.origin.x, y: at.y - b.origin.y }))
    }

    /// Runs the session for a drag event on a `draggable` node, or a widget's [`DragSource`].
    /// Returns whether the event belonged to drag and drop.
    pub(crate) fn drag_event(&mut self, node: NodeId, event: &dyn std::any::Any) -> bool {
        // The source's last events can arrive after it left the tree (its page went in the same
        // batch); they still end its drag.
        let source = self.drag.as_ref().filter(|s| s.source == node).map(|s| s.source_window);
        let window = self
            .windows
            .iter()
            .find(|(_, s)| s.tree.as_ref().is_some_and(|t| t.contains(node)))
            .map(|(w, _)| *w)
            .or(source);
        let Some(window) = window else { return false };
        if let Some(source) = event.downcast_ref::<DragSource>() {
            if source.phase != GesturePhase::Began {
                self.set_drag_modifiers(source.modifiers);
            }
            let at = |app: &App| match source.at {
                DragPoint::Window(p) => Some(p),
                DragPoint::Screen(s) => {
                    app.window_frame(window).map(|f| Point { x: s.x - f.origin.x, y: s.y - f.origin.y })
                }
            };
            match source.phase {
                GesturePhase::Began => {
                    self.begin_drag(window, node, source.item.clone(), source.native);
                    self.set_drag_modifiers(source.modifiers);
                }
                GesturePhase::Changed if !source.native => {
                    if let Some(p) = at(self) {
                        self.drag_moved(window, p);
                    }
                }
                GesturePhase::Changed => {}
                GesturePhase::Ended | GesturePhase::Cancelled if source.native => {
                    if self.drag.as_ref().is_some_and(|s| s.source == node) {
                        let screen = match source.at {
                            DragPoint::Screen(s) => s,
                            DragPoint::Window(p) => self
                                .window_frame(window)
                                .map_or(p, |f| Point { x: f.origin.x + p.x, y: f.origin.y + p.y }),
                        };
                        self.drag_finished(screen);
                    }
                }
                GesturePhase::Ended => {
                    if let Some(p) = at(self) {
                        self.drag_released(window, p);
                    }
                }
                GesturePhase::Cancelled => self.cancel_drag(),
            }
            return true;
        }
        let Some(drag) = event.downcast_ref::<nd_gesture::DragEvent>() else { return false };
        let item = self.windows.get(&window).and_then(|w| w.tree.as_ref()).and_then(|t| t.drag_item(node));
        let Some(item) = item.or_else(|| source.and(self.drag.as_ref().map(|s| s.item.clone()))) else {
            return false;
        };
        if drag.phase != GesturePhase::Began && self.drag.as_ref().is_some_and(|s| s.source == node) {
            self.set_drag_modifiers(drag.modifiers);
        }
        match drag.phase {
            GesturePhase::Began => {
                self.begin_drag(window, node, item, false);
                self.set_drag_modifiers(drag.modifiers);
                if self.windows[&window].tree.as_ref().is_some_and(|t| t.drag_lifts(node)) {
                    self.lift(drag.start);
                }
                self.drag_moved(window, drag.position);
            }
            GesturePhase::Changed => {
                if self.drag.as_ref().is_some_and(|s| s.source == node) {
                    self.drag_moved(window, drag.position);
                }
            }
            GesturePhase::Ended => {
                if self.drag.as_ref().is_some_and(|s| s.source == node) {
                    self.drag_released(window, drag.position);
                }
            }
            GesturePhase::Cancelled => {
                if self.drag.as_ref().is_some_and(|s| s.source == node) {
                    self.cancel_drag();
                }
            }
        }
        // The node's own `.on_drag` still sees the gesture.
        false
    }
}
