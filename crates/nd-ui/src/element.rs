//! Element descriptions: what `render` returns. Each becomes a retained node (or a view
//! boundary) through the reconciler; nothing here touches a backend.
//!
//! Identity (3.14): an element with an explicit id is keyed by it; every other element by the
//! `#[track_caller]` location of its constructor, plus an occurrence index among siblings with
//! the same location. `.when(..)` therefore never shifts a sibling onto another native node.

use std::any::{Any, TypeId};
use std::panic::Location;
use std::rc::Rc;

use nd_core::semantic::Role;
use nd_core::{NodeId, WindowId};
use nd_gesture::{
    Axes, Axis, DoubleTapEvent, DragEvent, ForceClickEvent, GestureSet, LongPressEvent, MiddleClickEvent,
    NavigateEvent, PinchEvent, RotateEvent, RowSwipeConfig, RowSwipeEvent, ScrollZoomEvent, SmartMagnifyEvent,
    SwipePageEvent, TapEvent,
};
use nd_gpui::gpui::prelude::FluentBuilder;
use nd_gpui::gpui::{Action, KeyContext, Overflow, SharedString, StyleRefinement, Styled};

use crate::animation::{Animation, AnimationEnded, MotionSpec, Pose, Transform};
use crate::app::{AnyView, App, EntityId};
use crate::backend::{AnyProps, NodeKind, Props, WidgetKind};
use crate::dispatch::{DispatchTree, FocusScope, Focusable, KeyInput, KeyRoles};
use crate::rich_text::{LinkClicked, RichText, Span};
use crate::window::Window;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Id(SharedString),
    Site(&'static Location<'static>),
    Entity(EntityId),
}

impl From<SharedString> for Key {
    fn from(id: SharedString) -> Self {
        Key::Id(id)
    }
}

impl From<&'static str> for Key {
    fn from(id: &'static str) -> Self {
        Key::Id(id.into())
    }
}

pub(crate) type Handler = Rc<dyn Fn(&dyn Any, &mut Window, &mut App)>;

/// Registers one `on_action` listener on the node's entry in its window's dispatch tree.
pub(crate) type ActionRegistrar = Rc<dyn Fn(&mut DispatchTree<App>, NodeId, WindowId)>;

/// What an element contributes to dispatch (ARCHITECTURE.md 3.12): its key context, action
/// listeners and focusability. The retained tree hands them to the window's [`DispatchTree`]
/// on every render.
#[derive(Clone, Default)]
pub struct DispatchProps {
    pub(crate) key_context: Option<KeyContext>,
    pub(crate) actions: Vec<ActionRegistrar>,
    pub(crate) focusable: Option<Focusable>,
    pub(crate) focus_scope: Option<FocusScope>,
    pub(crate) roles: KeyRoles,
}

/// Elements that take part in key dispatch: GPUI's `key_context` and `on_action`.
pub trait InteractiveElement: Sized {
    fn dispatch_props(&mut self) -> &mut DispatchProps;

    /// Names the context bindings match against while focus is in this element's subtree.
    /// Panics on a context that does not parse, like a malformed binding would.
    fn key_context<C, E>(mut self, context: C) -> Self
    where
        C: TryInto<KeyContext, Error = E>,
        E: std::fmt::Debug,
    {
        let context = context.try_into().unwrap_or_else(|e| panic!("invalid key context: {e:?}"));
        self.dispatch_props().key_context = Some(context);
        self
    }

    /// Makes the element a focus target: Tab reaches it in tree order, and bindings match in
    /// its contexts while it has focus.
    fn focusable(mut self) -> Self {
        self.dispatch_props().focusable.get_or_insert_with(Focusable::default);
        self
    }

    /// Focusable, ordered by `index` before tree order in Tab traversal (lower first).
    fn tab_index(mut self, index: isize) -> Self {
        self.dispatch_props().focusable.get_or_insert_with(Focusable::default).tab_index = index;
        self
    }

    /// Focusable; `false` keeps it out of Tab traversal while `focus` can still reach it.
    fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.dispatch_props().focusable.get_or_insert_with(Focusable::default).tab_stop = tab_stop;
        self
    }

    /// Makes the element a focus scope: mounting it saves focus (and with `trap`, moves focus in
    /// and keeps Tab inside), unmounting restores it. Overlays and sheets are scopes.
    fn focus_scope(mut self, scope: FocusScope) -> Self {
        self.dispatch_props().focus_scope = Some(scope);
        self
    }

    /// Keeps Return while focused (a multi-line text view), so it inserts a line instead of
    /// activating the default button.
    fn takes_return(mut self) -> Self {
        self.dispatch_props().roles.takes_return = true;
        self
    }

    /// Handles `A` when it bubbles through this element from the focused node. The action stops
    /// here unless the listener calls [`App::propagate`].
    fn on_action<A: Action>(mut self, listener: impl Fn(&A, &mut Window, &mut App) + 'static) -> Self {
        let listener = Rc::new(listener);
        let registrar: ActionRegistrar = Rc::new(move |tree, node, window_id| {
            let listener = listener.clone();
            tree.on_action(node, move |action: &A, acx| {
                let app = &mut *acx.cx;
                let Some(mut window) = app.windows.get_mut(&window_id).and_then(|w| w.window.take()) else {
                    acx.propagate();
                    return;
                };
                app.propagate_action = false;
                listener(action, &mut window, app);
                if let Some(slot) = app.windows.get_mut(&window_id) {
                    slot.window = Some(window);
                }
                if std::mem::take(&mut app.propagate_action) {
                    acx.propagate();
                }
            });
        });
        self.dispatch_props().actions.push(registrar);
        self
    }
}

pub(crate) struct NodeElement {
    pub kind: NodeKind,
    pub key: Key,
    pub props: Props,
    pub layout: StyleRefinement,
    /// The backend measures it (text, native widgets); containers are sized by Taffy alone.
    pub measured: bool,
    pub children: Vec<AnyElement>,
    pub handlers: Vec<(TypeId, Handler)>,
    pub dispatch: DispatchProps,
    /// How the node animates between renders (`.animate`); only `div`s set it.
    pub motion: Option<MotionSpec>,
    /// A canvas's paint closure, which the tree runs for its laid-out size.
    pub paint: Option<crate::canvas::PaintFn>,
    pub drag: crate::drag::DragSpec,
}

pub(crate) type Deferred = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;

pub(crate) enum Element {
    Node(Box<NodeElement>),
    View(AnyView),
    /// Built when the reconciler reaches it, with the app in hand; see [`deferred`].
    Deferred(Deferred),
}

/// An element built while the tree reconciles, from the window and the app: a component that
/// reads globals or entities without the caller passing them in (`settings_form::<T>()`).
/// Identity is the built element's.
pub fn deferred(build: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static) -> AnyElement {
    AnyElement(Element::Deferred(Box::new(build)))
}

impl AnyElement {
    /// Builds a deferred element, and whatever deferred element it returned, until a node or
    /// view is left.
    pub(crate) fn resolve(mut self, window: &mut Window, app: &mut App) -> AnyElement {
        while let Element::Deferred(build) = self.0 {
            self = build(window, app);
        }
        self
    }
}

pub struct AnyElement(pub(crate) Element);

impl AnyElement {
    pub(crate) fn node(node: NodeElement) -> Self {
        AnyElement(Element::Node(Box::new(node)))
    }

    pub(crate) fn view(view: AnyView) -> Self {
        AnyElement(Element::View(view))
    }
}

pub trait IntoElement: Sized {
    fn into_any_element(self) -> AnyElement;
}

impl IntoElement for AnyElement {
    fn into_any_element(self) -> AnyElement {
        self
    }
}

impl IntoElement for SharedString {
    #[track_caller]
    fn into_any_element(self) -> AnyElement {
        text(self).into_any_element()
    }
}

impl IntoElement for &'static str {
    #[track_caller]
    fn into_any_element(self) -> AnyElement {
        text(self).into_any_element()
    }
}

impl IntoElement for String {
    #[track_caller]
    fn into_any_element(self) -> AnyElement {
        text(self).into_any_element()
    }
}

pub trait ParentElement: Sized {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>);

    fn child(mut self, child: impl IntoElement) -> Self {
        self.extend([child.into_any_element()]);
        self
    }

    fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

/// Whether a scroll view draws its own scrollbars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollbarPolicy {
    #[default]
    Automatic,
    /// Keep scrolling enabled and leave the indicators to the app.
    External,
}

/// Props of a `div`. Backends map the visual part (background, radius, border, shadow,
/// opacity); layout fields are Taffy's and arrive as frames.
#[derive(Clone, Debug, PartialEq)]
pub struct DivProps {
    pub style: StyleRefinement,
    /// What a layer above `nd-ui` attached to this container (a subtree theme override, a
    /// context menu marker), for the backends that read it. A [`Semantics`](crate::semantics::Semantics)
    /// scope describes the container to the semantic tree, as a drawn native widget's root.
    pub scope: Option<Scope>,
    /// Pointer-down moves the window (ARCHITECTURE.md 5.4). Interactive children opt out by
    /// hit-test: a button inside never starts a move.
    pub drag_region: bool,
    /// Padded by the window's [`TitlebarInsets`](crate::TitlebarInsets), so content never sits
    /// under the OS window controls.
    pub titlebar_insets: bool,
    /// The gestures this node listens for, and the axes it scrolls on. Backends recognize them
    /// and report the events through the queue (ARCHITECTURE.md 6.1).
    pub gestures: GestureSet,
    pub scrollbar_policy: ScrollbarPolicy,
    /// What the container is to the semantic tree when it is more than a group (a tab page, a
    /// split pane), with its accessible name.
    pub role: Option<(Role, SharedString)>,
    /// A visual move and scale that layout never sees.
    pub transform: Transform,
    /// Refines the visual style (background, border, opacity, text colour) while the pointer
    /// is over the node. Backends apply it themselves, without a render.
    pub hover: Option<StyleRefinement>,
    /// Pointer enter and exit are reported as [`HoverChanged`].
    pub tracks_hover: bool,
    /// Pointer movement over the node is reported as [`PointerMoved`].
    pub tracks_pointer: bool,
    /// Names a hover group: descendants with a matching `group_hover` change while the pointer
    /// is anywhere over this node.
    pub group: Option<SharedString>,
    /// Refines the style while the pointer is over the nearest ancestor `group` of this name,
    /// animated (see [`Div::group_hover`]).
    pub group_hover: Option<(SharedString, StyleRefinement)>,
    /// The pose it takes while a press on it is held, animated (see [`Div::active`]).
    /// Backends report presses as [`PressChanged`].
    pub active: Option<Pose>,
    /// A shared element: it travels from another element's frame when it mounts, and back to
    /// it while `away` (see [`Div::hero_from`]).
    pub hero: Option<HeroFrom>,
    /// What it is to the hero it sits in (see [`Div::hero_part`]).
    pub hero_part: Option<HeroPart>,
    /// Size changes are reported as [`Resized`].
    pub reports_size: bool,
    /// On its way out (see [`Div::exit_to`]): drawn, but it and everything in it take no
    /// pointer input and are left out of the accessibility tree.
    pub inert: bool,
    /// Glides when layout moves it (see [`Div::animate_layout`]). A backend that lays out
    /// itself draws it where it was in the frame that moves it, which the glide starts from.
    pub glides: bool,
    /// The access key of the first control inside (`.access_key("S")`).
    pub access_key: Option<SharedString>,
    /// The files a drag of the node carries out of the window (see [`Div::drag_out_files`]).
    pub files_out: Vec<std::path::PathBuf>,
    /// Whether they may be moved (see [`Div::gives_file_moves`]).
    pub files_move_out: bool,
}

/// What an element inside a hero shows of its flight (see [`Div::hero_part`]). Its opacity
/// follows the hero's progress from source (0) to home (1), so the two never both show nothing:
/// the source's content is gone by [`HeroPart::SOURCE_GONE`], the destination's comes in from
/// [`HeroPart::DESTINATION_FROM`] to [`HeroPart::DESTINATION_IN`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeroPart {
    /// What the source shows (a card's title and preview): laid out at the source's size while
    /// the hero flies, and fading out early in the flight.
    Source,
    /// What the hero shows at home (a detail view): laid out at the hero's size at home while it
    /// flies, and fading in once the source's content is mostly gone.
    Destination,
}

impl HeroPart {
    pub const SOURCE_GONE: f32 = 0.35;
    pub const DESTINATION_FROM: f32 = 0.2;
    pub const DESTINATION_IN: f32 = 0.6;

    /// Its opacity at `progress` from source (0) to home (1).
    pub fn opacity(self, progress: f32) -> f32 {
        let ramp = |from: f32, to: f32| ((progress - from) / (to - from)).clamp(0., 1.);
        match self {
            HeroPart::Source => 1. - ramp(0., Self::SOURCE_GONE),
            HeroPart::Destination => ramp(Self::DESTINATION_FROM, Self::DESTINATION_IN),
        }
    }
}

/// Where a hero element travels from and back to: the element keyed `id`, else the first of
/// `fallbacks` that is on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct HeroFrom {
    pub id: SharedString,
    /// Elements standing in for `id` when it is not on screen (see [`Div::hero_fallback`]).
    pub fallbacks: Vec<SharedString>,
    /// Going back: the element moves onto the source's frame.
    pub away: bool,
}

/// The node was laid out at a new size (`.on_resize`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resized {
    pub width: f32,
    pub height: f32,
}

pub(crate) struct FocusWithin(pub bool);

/// The pointer entered (`hovered`) or left a node that listens with `.on_hover`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverChanged {
    pub hovered: bool,
}

/// The pointer moved over a node that listens with `.on_pointer_move`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerMoved;

/// A press on a node with an `.active` pose began (`pressed`) or ended: the button came up, or
/// the press turned into a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressChanged {
    pub pressed: bool,
}

/// Type-erased props a layer above `nd-ui` hangs on a `div`, compared by value.
#[derive(Clone, Debug)]
pub struct Scope(pub Props);

impl Scope {
    pub fn new(props: impl AnyProps) -> Self {
        Scope(Rc::new(props))
    }

    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

impl PartialEq for Scope {
    fn eq(&self, other: &Self) -> bool {
        self.0.props_eq(&*other.0)
    }
}

/// Props of the window's content root.
#[derive(Clone, Debug, PartialEq)]
pub struct RootProps;

pub struct Div {
    key: Key,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    dispatch: DispatchProps,
    scope: Option<Scope>,
    handlers: Vec<(TypeId, Handler)>,
    drag_region: bool,
    titlebar_insets: bool,
    gestures: GestureSet,
    scrollbar_policy: ScrollbarPolicy,
    role: Option<(Role, SharedString)>,
    transform: Transform,
    hover: Option<StyleRefinement>,
    tracks_hover: bool,
    tracks_pointer: bool,
    group: Option<SharedString>,
    group_hover: Option<(SharedString, StyleRefinement)>,
    active: Option<Pose>,
    hero: Option<HeroFrom>,
    hero_part: Option<HeroPart>,
    reports_size: bool,
    motion: Option<MotionSpec>,
    drag: crate::drag::DragSpec,
    access_key: Option<SharedString>,
    files_out: Vec<std::path::PathBuf>,
    files_move_out: bool,
}

#[track_caller]
pub fn div() -> Div {
    Div::at(Location::caller())
}

/// A row: flex, items centered.
#[track_caller]
pub fn h_flex() -> Div {
    Div::at(Location::caller()).flex().flex_row().items_center()
}

/// A column.
#[track_caller]
pub fn v_flex() -> Div {
    Div::at(Location::caller()).flex().flex_col()
}

/// A container whose background moves the window: pointer-down starts the OS move, a double
/// click follows the platform (zoom on macOS, maximize elsewhere). Buttons and other interactive
/// children inside it keep their clicks.
#[track_caller]
pub fn drag_region() -> Div {
    let mut div = Div::at(Location::caller());
    div.drag_region = true;
    div
}

impl Div {
    fn at(site: &'static Location<'static>) -> Self {
        Div {
            key: Key::Site(site),
            style: StyleRefinement::default(),
            children: Vec::new(),
            dispatch: DispatchProps::default(),
            scope: None,
            handlers: Vec::new(),
            drag_region: false,
            titlebar_insets: false,
            gestures: GestureSet::default(),
            scrollbar_policy: ScrollbarPolicy::Automatic,
            role: None,
            transform: Transform::default(),
            hover: None,
            tracks_hover: false,
            tracks_pointer: false,
            group: None,
            group_hover: None,
            active: None,
            hero: None,
            hero_part: None,
            reports_size: false,
            motion: None,
            drag: crate::drag::DragSpec::default(),
            access_key: None,
            files_out: Vec::new(),
            files_move_out: false,
        }
    }

    /// Gives the first control inside an access key, for controls that take no key of their own
    /// (a checkbox, a text field); see [`Button::access_key`].
    pub fn access_key(mut self, key: impl Into<SharedString>) -> Self {
        self.access_key = Some(key.into());
        self
    }

    /// Names the container's role and accessible name in the semantic tree (a tab page is a
    /// `TabPanel` named by its tab). Composed widgets set it; a plain `div` is a group.
    pub fn role(mut self, role: Role, name: impl Into<SharedString>) -> Self {
        self.role = Some((role, name.into()));
        self
    }

    /// Pads the element by the window's titlebar insets: the leading and trailing space the OS
    /// window controls take, and their height as a minimum. A custom title row uses it so no
    /// margin past the controls is tuned by hand.
    pub fn titlebar_insets(mut self) -> Self {
        self.titlebar_insets = true;
        self
    }

    /// Keys the element explicitly, for siblings whose order or presence changes.
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.key = Key::Id(id.into());
        self
    }

    /// Attaches `scope` to the node's props; see [`DivProps::scope`].
    pub fn scope(mut self, scope: Scope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn scope_ref(&self) -> Option<&Scope> {
        self.scope.as_ref()
    }

    /// Handles native events of type `E` the backend reports for this node (a context menu
    /// request). Replaces an earlier handler for `E`.
    pub fn on<E: 'static>(mut self, handler: impl Fn(&E, &mut Window, &mut App) + 'static) -> Self {
        let handler: Handler = Rc::new(move |event, window, cx| {
            if let Some(event) = event.downcast_ref::<E>() {
                handler(event, window, cx);
            }
        });
        self.handlers.retain(|(t, _)| *t != TypeId::of::<E>());
        self.handlers.push((TypeId::of::<E>(), handler));
        self
    }
}

/// Hover and animation.
impl Div {
    /// Refines the style while the pointer is over the element: GPUI's `.hover(|s| s.bg(..))`.
    /// Only what paints changes (background, border, opacity, text colour); layout does not.
    pub fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        self.hover = Some(f(StyleRefinement::default()));
        self
    }

    /// Moving between descendants keeps focus inside and does not fire the handler again.
    pub fn on_focus_within(self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on(move |e: &FocusWithin, window, cx| handler(e.0, window, cx))
    }

    /// Called with `true` when the pointer enters the element and `false` when it leaves.
    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.tracks_hover = true;
        self.on(move |e: &HoverChanged, window, cx| handler(&e.hovered, window, cx))
    }

    /// Called each time the pointer moves over the element or anything in it: what controls laid
    /// over a video listen for to come back.
    pub fn on_pointer_move(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.tracks_pointer = true;
        self.on(move |_: &PointerMoved, window, cx| handler(window, cx))
    }

    /// Makes the element a hover group named `name`: while the pointer is over it, descendants
    /// that asked for `.group_hover(name, ..)` take their hover style. A card or a row is the
    /// group; the actions on it fade in.
    pub fn group(mut self, name: impl Into<SharedString>) -> Self {
        self.group = Some(name.into());
        self.tracks_hover = true;
        self
    }

    /// Refines the style while the pointer is over the ancestor `.group(name)`, easing in and
    /// out with the platform's hover timing (or `.animate`'s animation). Opacity, offset, scale
    /// and point sizes move; other fields change at once.
    pub fn group_hover(
        mut self,
        name: impl Into<SharedString>,
        f: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Self {
        self.group_hover = Some((name.into(), f(StyleRefinement::default())));
        if self.motion.is_none() {
            self.motion = Some(MotionSpec::new(Animation::fast()));
        }
        self
    }

    /// Takes the pose `f` returns while a press on the element is held, and goes back when the
    /// button comes up or the press turns into a drag, easing with the platform's fast timing
    /// (or `.animate`'s animation): `.active(|p| p.scale(0.98))` dips a card as it is clicked.
    /// The pose's opacity, offset and scale replace the element's own.
    pub fn active(mut self, f: impl FnOnce(Pose) -> Pose) -> Self {
        self.active = Some(f(Pose::default()));
        if self.motion.is_none() {
            self.motion = Some(MotionSpec::new(Animation::fast()));
        }
        self
    }

    /// Hidden until the pointer is over the ancestor `.group(name)`, then faded in: the play
    /// and More buttons on a card.
    pub fn reveal_on_hover(self, name: impl Into<SharedString>) -> Self {
        self.opacity(0.).group_hover(name, |s| s.opacity(1.))
    }

    /// A shared element transition. When the element mounts it starts on the frame of the
    /// element keyed `id` (any element: a player bar's artwork is `"<bar id>.art"`) and moves and resizes onto its own, on the
    /// platform's spring (or `.animate`'s animation); with `away` it travels back onto that
    /// frame. Its size animates when given in points, so the element sits in a box of its
    /// final size (absolute in it) to move nothing else. Reduce motion fades it in place.
    ///
    /// The source is the element as it is when the flight starts, and going back the hero
    /// follows it if it moves before the hero lands. An element on its way out (`.exit_to`) is
    /// not a source. With none on screen the hero rises in as it fades in, and going back it
    /// fades and shrinks a little where it is.
    pub fn hero_from(mut self, id: impl Into<SharedString>, away: bool) -> Self {
        self.hero = Some(HeroFrom { id: id.into(), fallbacks: Vec::new(), away });
        if self.motion.is_none() {
            self.motion = Some(MotionSpec::new(Animation::natural()));
        }
        self
    }

    /// Where the hero (`.hero_from`, set before this) travels from and back to when the element
    /// keyed by its id is not on screen: the element keyed `id`, a note's folder for a note whose
    /// card is not on the page. Called again, each one stands in for the ones before. The hero
    /// takes on the fallback's frame and look, and what it holds of its source
    /// ([`HeroPart::Source`]) stays hidden, as it does not belong there: going back it shrinks
    /// into the fallback with its own content fading as it lands.
    pub fn hero_fallback(mut self, id: impl Into<SharedString>) -> Self {
        if let Some(hero) = &mut self.hero {
            hero.fallbacks.push(id.into());
        }
        self
    }

    /// Makes the element part of the hero it sits in, a container transform: the hero morphs
    /// from its source's look (corner radius, border, fill) to its own while it flies, and this
    /// element follows the flight. Pin it to the hero's top-left (`absolute().top_0().left_0()`);
    /// in flight it keeps the size it has at its end of the flight, so nothing in it reflows
    /// while the hero clips it, and its opacity follows [`HeroPart::opacity`] in place of its
    /// own. Outside a hero it shows as it is.
    pub fn hero_part(mut self, part: HeroPart) -> Self {
        self.hero_part = Some(part);
        self
    }

    /// Moves the element by `x`, `y` without moving anything else.
    pub fn offset(mut self, x: nd_gpui::gpui::Pixels, y: nd_gpui::gpui::Pixels) -> Self {
        self.transform.offset = (x.as_f32(), y.as_f32());
        self
    }

    /// Scales the element about its centre without changing its layout box.
    pub fn scale(mut self, scale: f32) -> Self {
        self.transform.scale = scale;
        self
    }

    /// Animates changes to the element's opacity, offset, scale and size (when given in
    /// points) with `animation`, on the window's frame clock: each render sets where it goes,
    /// and a new target mid-flight continues from where it is.
    pub fn animate(mut self, animation: Animation) -> Self {
        let spec = self.motion.unwrap_or(MotionSpec::new(animation));
        self.motion = Some(MotionSpec { animation, ..spec });
        self
    }

    /// When the element mounts, it starts at the pose `f` returns and animates to its own
    /// values (with `.animate`'s animation, a short ease-out without one).
    pub fn enter_from(mut self, f: impl FnOnce(Pose) -> Pose) -> Self {
        let spec = self.motion.unwrap_or(MotionSpec::new(Animation::ease_out(std::time::Duration::from_millis(250))));
        self.motion = Some(MotionSpec { enter: Some(f(Pose::default())), ..spec });
        self
    }

    /// When the element leaves its parent's output, it stays drawn where it was, taking no
    /// input and out of the accessibility tree, and animates to the pose `f` returns (with
    /// `.animate`'s animation, a short ease-out without one); then it goes. Layout no longer
    /// counts it, so its siblings close the gap at once (gliding with `.animate_layout`).
    /// Rendered again with the same key before it is gone, it turns back from where it is.
    /// Reduce motion keeps only the fade.
    pub fn exit_to(mut self, f: impl FnOnce(Pose) -> Pose) -> Self {
        let spec = self.motion.unwrap_or(MotionSpec::new(Animation::ease_out(std::time::Duration::from_millis(250))));
        self.motion = Some(MotionSpec { exit: Some(f(Pose::default())), ..spec });
        self
    }

    /// When layout moves the element within its parent (a sibling inserted or removed above
    /// it, a grid reflowing), it glides from where it was with `animation` instead of jumping,
    /// on top of its own offset; a new move mid-flight turns it from where it is. Sizes given
    /// in points animate as with `.animate`, which takes this animation when not set. Not on
    /// the first layout after mounting. A render that gives it an instant animation
    /// (`Animation::linear(Duration::ZERO)`) has it follow that render's moves at once, a glide
    /// in flight going on from there: for moves that track the container rather than
    /// rearrange it.
    pub fn animate_layout(mut self, animation: Animation) -> Self {
        let spec = self.motion.unwrap_or(MotionSpec::new(animation));
        self.motion = Some(MotionSpec { layout: Some(animation), ..spec });
        self
    }

    /// Sizes given in points take each render's value at once instead of animating with
    /// `.animate`, while opacity, offset and scale still move: for an element that tracks its
    /// container live, as a grid's tiles take the column width through a window or sidebar
    /// resize. A size already in flight lands where it is asked to be.
    pub fn snap_size(mut self) -> Self {
        let spec = self.motion.unwrap_or(MotionSpec::new(Animation::fast()));
        self.motion = Some(MotionSpec { snap_size: true, ..spec });
        self
    }

    /// Called with the element's laid-out size when it changes, after the frame that laid it
    /// out: for content that depends on the room it is given (a grid choosing its columns).
    pub fn on_resize(mut self, handler: impl Fn(&Resized, &mut Window, &mut App) + 'static) -> Self {
        self.reports_size = true;
        self.on(handler)
    }

    /// Called when every value the element animates has come to rest.
    pub fn on_animation_end(self, handler: impl Fn(&AnimationEnded, &mut Window, &mut App) + 'static) -> Self {
        self.on(handler)
    }
}

/// Gesture modifiers (ARCHITECTURE.md 6.1). Each one marks the gesture on the node, so the backend
/// recognizes it, and installs the handler; nested recognizers are arbitrated by the backend's
/// arena, so an inner tap and an outer drag never both fire for one press.
impl Div {
    /// Scrolls its content vertically: `NSScrollView` on AppKit, framework momentum and rubber
    /// band on GPUI backends. GPUI's names, which there need an id; here call-site identity
    /// already keeps the scroll position.
    pub fn overflow_y_scroll(mut self) -> Self {
        self.style.overflow.y = Some(Overflow::Scroll);
        self
    }

    pub fn overflow_x_scroll(mut self) -> Self {
        self.style.overflow.x = Some(Overflow::Scroll);
        self
    }

    /// Controls the indicators on both axes without changing which axes scroll.
    pub fn scrollbar_policy(mut self, policy: ScrollbarPolicy) -> Self {
        self.scrollbar_policy = policy;
        self
    }

    pub fn overflow_scroll(self) -> Self {
        self.overflow_x_scroll().overflow_y_scroll()
    }

    /// A press released in place. With `.on_double_tap` on the same node, a single tap waits out
    /// the double-click interval first.
    pub fn on_tap(mut self, handler: impl Fn(&TapEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.tap = true;
        self.on(handler)
    }

    pub fn on_double_tap(mut self, handler: impl Fn(&DoubleTapEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.double_tap = true;
        self.on(handler)
    }

    pub fn on_long_press(mut self, handler: impl Fn(&LongPressEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.long_press = true;
        self.on(handler)
    }

    /// A pointer drag in any direction. The `Ended` event carries the release velocity.
    pub fn on_drag(mut self, handler: impl Fn(&DragEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.drag = Some(None);
        self.on(handler)
    }

    /// A drag along one axis; movement mostly across it is left to an outer recognizer.
    pub fn on_drag_axis(mut self, axis: Axis, handler: impl Fn(&DragEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.drag = Some(Some(axis));
        self.on(handler)
    }

    /// A middle-button press released in place, with the modifiers held: open a link or a row
    /// in a new tab.
    pub fn on_middle_click(mut self, handler: impl Fn(&MiddleClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.middle_click = true;
        self.on(handler)
    }

    /// Back and forward: the mouse's side buttons, a two-finger page swipe on Linux and
    /// a three-finger swipe on macOS. The innermost element listening gets it; put it on a window's root
    /// to drive that window's history.
    pub fn on_navigate(mut self, handler: impl Fn(&NavigateEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.navigate = true;
        self.on(handler)
    }

    /// A trackpad pinch: `zoom *= event.scale`.
    pub fn on_pinch(mut self, handler: impl Fn(&PinchEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.pinch = true;
        self.on(handler)
    }

    /// The wheel or two fingers scrolled over the element with the secondary key held (Control,
    /// Command on macOS): a zoom by `event.steps`, as a browser or file manager zooms there.
    /// Nothing under the pointer scrolls for it.
    pub fn on_scroll_zoom(mut self, handler: impl Fn(&ScrollZoomEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.scroll_zoom = true;
        self.on(handler)
    }

    /// A trackpad rotation on macOS and Linux.
    pub fn on_rotate(mut self, handler: impl Fn(&RotateEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.rotate = true;
        self.on(handler)
    }

    /// A two-finger horizontal swipe between pages (back and forward). On macOS it follows the
    /// user's "Swipe between pages" setting. Act on `event.end`: a gesture that was cancelled is
    /// not a short release.
    pub fn on_swipe_page(mut self, handler: impl Fn(&SwipePageEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.swipe_page = true;
        self.on(handler)
    }

    /// A deep press on a Force Touch trackpad. macOS only.
    pub fn on_force_click(mut self, handler: impl Fn(&ForceClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.force_click = true;
        self.on(handler)
    }

    /// Two-finger double tap (smart zoom). macOS only.
    pub fn on_smart_magnify(mut self, handler: impl Fn(&SmartMagnifyEvent, &mut Window, &mut App) + 'static) -> Self {
        self.gestures.smart_magnify = true;
        self.on(handler)
    }

    /// Swipe-to-reveal on a row, for lists on backends other than AppKit. The list's
    /// `row_actions` sets this; apps use that instead.
    pub fn on_row_swipe(
        mut self,
        config: RowSwipeConfig,
        handler: impl Fn(&RowSwipeEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.gestures.row_swipe = Some(config);
        self.on(handler)
    }
}

/// Drag and drop (see [`crate::drag`]).
impl Div {
    /// The element drags as `item`: a press that moves starts a drag that targets taking
    /// `item.kind` see, in this window or another of the app's. Its own `.on_drag` still sees
    /// the gesture, for a source that follows the pointer itself.
    pub fn draggable(mut self, item: crate::DragItem) -> Self {
        self.drag.item = Some(item);
        if self.gestures.drag.is_none() {
            self.gestures.drag = Some(None);
        }
        self
    }

    /// While the element drags, a picture of it lifts under the pointer (a little larger,
    /// casting a shadow) and follows it every frame, over the rest of the window, its panes
    /// and other windows, keeping the point it was grabbed by under the pointer. The element
    /// stays where it is. A drop shrinks the picture into the target; Escape or a release
    /// where nothing takes it settles it back onto the element. Under reduce motion it fades
    /// in and out where it is, still following the pointer.
    pub fn lift_on_drag(mut self) -> Self {
        self.drag.lift = true;
        self
    }

    /// A press on the element that leaves the window carries these files, whole paths, to
    /// whatever takes them: a file manager, a mail. Inside the window it does nothing, so the
    /// element can be dragged as something of the app's as well. What takes them copies them,
    /// unless the element [gives file moves](Self::gives_file_moves). Only where
    /// `nd::platform::has(Feature::DragFilesOut)`.
    pub fn drag_out_files(mut self, paths: impl IntoIterator<Item = impl Into<std::path::PathBuf>>) -> Self {
        self.files_out = paths.into_iter().map(Into::into).collect();
        self
    }

    /// Lets the files of [`Div::drag_out_files`] be moved: a file manager they are dropped on takes
    /// them away from where they are, as it does between folders of its own.
    pub fn gives_file_moves(mut self) -> Self {
        self.files_move_out = true;
        self
    }

    /// The drag this element started is over: dropped, cancelled or released outside the app.
    pub fn on_drag_end(self, handler: impl Fn(&crate::DragEnded, &mut Window, &mut App) + 'static) -> Self {
        self.on(handler)
    }

    /// The element takes drags of these kinds.
    pub fn accepts_drops(mut self, kinds: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.drag.accepts = kinds.into_iter().map(Into::into).collect();
        self
    }

    /// The element takes no drop of an item for which `f` is true, nor springs open for it: a
    /// folder is no target of itself.
    pub fn refuses_drops(mut self, f: impl Fn(&crate::DragItem) -> bool + 'static) -> Self {
        self.drag.refuses = Some(Rc::new(move |item, _| f(item)));
        self
    }

    /// What a drop of the item does here whatever keys are held, or `None` where the keys decide: a
    /// trash always moves. The pointer and the app the files come from then show it. On Linux and
    /// Windows it is read in windows that [take file moves](crate::WindowOptions::takes_file_moves).
    ///
    /// The other app has the last word: one that lets its files only be copied is dropped from as a
    /// copy, and the drop's `modifiers` hold Control then. On macOS, Option leaves nothing but a copy.
    /// [`Dropped::action`](crate::Dropped::action) says what was agreed; a trash that hears `Copy`
    /// leaves the files where they are and calls [`App::decline_drop`].
    pub fn drop_action(mut self, f: impl Fn(&crate::DragItem) -> Option<crate::DropAction> + 'static) -> Self {
        self.drag.action = Some(Rc::new(move |item, _| f(item)));
        self
    }

    /// Names where a drop here goes, such as a folder's path. The handler must drop to the name it is
    /// given in [`Dropped::destination`](crate::Dropped::destination), the one on screen, and never look
    /// up where the window is: that can have changed since the user saw it.
    ///
    /// The element, outlined or not, takes a drop only if the screen showed it at the pointer as the button
    /// went up, under the name it has now. An element whose destination can change must have a name: without
    /// one, nd takes it to lead to one place, and it gets drops while its window waits to be drawn again,
    /// unless it is outlined ([`Div::outline_drops`]). An empty name is none.
    pub fn drop_destination(mut self, id: impl Into<SharedString>) -> Self {
        self.drag.destination = Some(id.into());
        self
    }

    /// While a drag it takes is over the element, it is outlined as what the drop lands on.
    pub fn outline_drops(mut self) -> Self {
        self.drag.outline = true;
        self
    }

    /// A drag it takes entered, moved over or left the element.
    pub fn on_drag_over(self, handler: impl Fn(&crate::DragOver, &mut Window, &mut App) + 'static) -> Self {
        self.on(handler)
    }

    pub fn on_drop(self, handler: impl Fn(&crate::Dropped, &mut Window, &mut App) + 'static) -> Self {
        self.on(handler)
    }

    /// As [`on_drop`](Self::on_drop), also told of files let go before the app they come from has
    /// named them: `f` then runs at the release, and [`DropFiles::then`](crate::DropFiles::then)
    /// has the files once they are known.
    pub fn on_drop_files(
        self,
        f: impl Fn(&crate::Dropped, &crate::DropFiles, &mut Window, &mut App) + 'static,
    ) -> Self {
        let f = Rc::new(f);
        let held = f.clone();
        self.on(move |e: &crate::Dropped, window, cx| crate::drag::hear_files(e, &*f, window, cx))
            .on(move |e: &crate::DropHeld, window, cx| held(&e.drop, &e.files, window, cx))
    }

    /// A drag it takes stayed over the element for [`SPRING_LOAD_DELAY`](crate::drag::SPRING_LOAD_DELAY):
    /// open what it stands for (a folder), so the drag goes on inside, as Finder's
    /// spring-loaded folders do. Once per stay; leaving and coming back starts over.
    pub fn on_spring_load(mut self, handler: impl Fn(&crate::SpringLoaded, &mut Window, &mut App) + 'static) -> Self {
        self.drag.springs = true;
        self.on(handler)
    }
}

impl Styled for Div {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Div {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl FluentBuilder for Div {}

impl InteractiveElement for Div {
    fn dispatch_props(&mut self) -> &mut DispatchProps {
        &mut self.dispatch
    }
}

impl IntoElement for Div {
    fn into_any_element(self) -> AnyElement {
        let scrolls = |o: Option<Overflow>| o == Some(Overflow::Scroll);
        let mut gestures = self.gestures;
        gestures.scroll = Axes { horizontal: scrolls(self.style.overflow.x), vertical: scrolls(self.style.overflow.y) };
        AnyElement::node(NodeElement {
            kind: NodeKind::View,
            key: self.key,
            props: Rc::new(DivProps {
                style: self.style.clone(),
                scope: self.scope,
                drag_region: self.drag_region,
                titlebar_insets: self.titlebar_insets,
                gestures,
                scrollbar_policy: self.scrollbar_policy,
                role: self.role,
                transform: self.transform,
                hover: self.hover,
                tracks_hover: self.tracks_hover,
                tracks_pointer: self.tracks_pointer,
                group: self.group,
                group_hover: self.group_hover,
                active: self.active,
                hero: self.hero,
                hero_part: self.hero_part,
                reports_size: self.reports_size,
                inert: false,
                glides: self.motion.as_ref().is_some_and(|m| m.layout.is_some()),
                access_key: self.access_key,
                files_out: self.files_out,
                files_move_out: self.files_move_out,
            }),
            layout: self.style,
            measured: false,
            children: self.children,
            handlers: self.handlers,
            dispatch: self.dispatch,
            motion: self.motion,
            paint: None,
            drag: self.drag,
        })
    }
}

/// Props of a text run.
#[derive(Clone, Debug, PartialEq)]
pub struct TextProps {
    /// The plain text; with `rich`, its runs concatenated.
    pub text: SharedString,
    pub style: StyleRefinement,
    pub tabular_nums: bool,
    /// Runs with their own style; `None` draws `text` in `style` alone.
    pub rich: Option<RichText>,
    /// A link click opens the link with the system, besides reporting [`LinkClicked`]. Off
    /// once the app handles the click itself ([`Text::on_link`]).
    pub opens_links: bool,
}

pub struct Text {
    key: Key,
    props: TextProps,
    handlers: Vec<(TypeId, Handler)>,
}

#[track_caller]
pub fn text(text: impl Into<SharedString>) -> Text {
    Text {
        key: Key::Site(Location::caller()),
        props: TextProps {
            text: text.into(),
            style: StyleRefinement::default(),
            tabular_nums: false,
            rich: None,
            opens_links: true,
        },
        handlers: Vec::new(),
    }
}

/// Text in runs of their own style: bold, italic, monospaced, underlined, struck through,
/// links, mentions, token colours and sizes (see [`Span`]).
///
/// ```ignore
/// rich_text([span("Shipped "), span("v2").bold(), span(" see "), span("notes").link(url)])
/// ```
#[track_caller]
pub fn rich_text(spans: impl IntoIterator<Item = impl Into<Span>>) -> Text {
    let rich = RichText::new(spans);
    let mut el = text(rich.text().clone());
    el.key = Key::Site(Location::caller());
    el.props.rich = (!rich.is_plain()).then_some(rich);
    el
}

impl Text {
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.key = Key::Id(id.into());
        self
    }

    /// Tabular figures, so changing digits keep their width.
    pub fn tabular_nums(mut self) -> Self {
        self.props.tabular_nums = true;
        self
    }

    /// Handles a click on a link run. The system no longer opens the link itself.
    pub fn on_link(mut self, handler: impl Fn(&LinkClicked, &mut Window, &mut App) + 'static) -> Self {
        self.props.opens_links = false;
        let handler: Handler = Rc::new(move |event, window, cx| {
            if let Some(event) = event.downcast_ref::<LinkClicked>() {
                handler(event, window, cx);
            }
        });
        self.handlers.retain(|(t, _)| *t != TypeId::of::<LinkClicked>());
        self.handlers.push((TypeId::of::<LinkClicked>(), handler));
        self
    }
}

impl Styled for Text {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.props.style
    }
}

impl FluentBuilder for Text {}

impl IntoElement for Text {
    fn into_any_element(self) -> AnyElement {
        AnyElement::node(NodeElement {
            kind: NodeKind::Text,
            key: self.key,
            layout: self.props.style.clone(),
            props: Rc::new(self.props),
            measured: true,
            children: Vec::new(),
            handlers: self.handlers,
            dispatch: DispatchProps::default(),
            motion: None,
            paint: None,
            drag: crate::drag::DragSpec::default(),
        })
    }
}

/// A native widget leaf: `W` names the widget kind the backend maps, `P` its props. The
/// backend measures it and reports its events through the event queue.
pub struct NativeElement<P> {
    kind: WidgetKind,
    key: Key,
    props: P,
    style: StyleRefinement,
    handlers: Vec<(TypeId, Handler)>,
    dispatch: DispatchProps,
    drag: crate::drag::DragSpec,
    hosted: Vec<AnyElement>,
}

impl<P: AnyProps> NativeElement<P> {
    pub fn new<W: 'static>(key: impl Into<Key>, props: P) -> Self {
        Self {
            kind: WidgetKind::of::<W>(),
            key: key.into(),
            props,
            style: StyleRefinement::default(),
            handlers: Vec::new(),
            dispatch: DispatchProps::default(),
            drag: crate::drag::DragSpec::default(),
            hosted: Vec::new(),
        }
    }

    /// A child the widget's backend places inside the widget itself, such as a source tree's
    /// rename field over its row. While it has one, the widget is laid out by its style rather
    /// than measured.
    pub fn host(&mut self, child: impl IntoElement) {
        self.hosted.push(child.into_any_element());
    }

    /// A widget whose props describe it to the semantic tree and answer automation's actions
    /// ([`WidgetSemantics`](crate::semantics::WidgetSemantics)).
    pub fn described<W: 'static>(key: impl Into<Key>, props: P) -> Self
    where
        P: crate::semantics::WidgetSemantics,
    {
        Self { kind: WidgetKind::described::<W, P>(), ..Self::new::<W>(key, props) }
    }

    pub fn props_mut(&mut self) -> &mut P {
        &mut self.props
    }

    pub fn props(&self) -> &P {
        &self.props
    }

    pub fn key_mut(&mut self) -> &mut Key {
        &mut self.key
    }

    /// A drag it takes stayed over one place in it (the same [`DropSlot::on`](crate::DropSlot))
    /// for [`SPRING_LOAD_DELAY`](crate::drag::SPRING_LOAD_DELAY); see [`Div::on_spring_load`].
    pub fn on_spring_load(mut self, handler: impl Fn(&crate::SpringLoaded, &mut Window, &mut App) + 'static) -> Self {
        self.drag.springs = true;
        self.on(handler)
    }

    /// A drag it takes was dropped on it; see [`Div::on_drop_files`].
    pub fn on_drop_files(
        self,
        f: impl Fn(&crate::Dropped, &crate::DropFiles, &mut Window, &mut App) + 'static,
    ) -> Self {
        let f = Rc::new(f);
        let held = f.clone();
        self.on(move |e: &crate::Dropped, window, cx| crate::drag::hear_files(e, &*f, window, cx))
            .on(move |e: &crate::DropHeld, window, cx| held(&e.drop, &e.files, window, cx))
    }

    /// The widget takes no drop of the item on the slot, nor springs open there.
    pub fn refuses_drops(mut self, f: impl Fn(&crate::DragItem, Option<&crate::DropSlot>) -> bool + 'static) -> Self {
        self.drag.refuses = Some(Rc::new(f));
        self
    }

    /// What a drop of the item on the slot does whatever keys are held; see [`Div::drop_action`].
    pub fn drop_action(
        mut self,
        f: impl Fn(&crate::DragItem, Option<&crate::DropSlot>) -> Option<crate::DropAction> + 'static,
    ) -> Self {
        self.drag.action = Some(Rc::new(f));
        self
    }

    /// The widget takes drags of these kinds; where in it they land is the backend's
    /// [`drop_slot`](crate::backend::Backend::drop_slot).
    pub fn accepts_drops(mut self, kinds: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.drag.accepts = kinds.into_iter().map(Into::into).collect();
        self
    }

    /// Handles events of type `E` the widget emits. Replaces an earlier handler for `E`.
    pub fn on<E: 'static>(mut self, handler: impl Fn(&E, &mut Window, &mut App) + 'static) -> Self {
        let handler: Handler = Rc::new(move |event, window, cx| {
            if let Some(event) = event.downcast_ref::<E>() {
                handler(event, window, cx);
            }
        });
        self.handlers.retain(|(t, _)| *t != TypeId::of::<E>());
        self.handlers.push((TypeId::of::<E>(), handler));
        self
    }
}

impl<P> Styled for NativeElement<P> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<P> FluentBuilder for NativeElement<P> {}

impl<P> InteractiveElement for NativeElement<P> {
    fn dispatch_props(&mut self) -> &mut DispatchProps {
        &mut self.dispatch
    }
}

impl<P: AnyProps> IntoElement for NativeElement<P> {
    fn into_any_element(mut self) -> AnyElement {
        // An embedded editor can take a click without being a Tab stop.
        if self.dispatch.roles.input == KeyInput::Text && self.dispatch.focusable.is_none() {
            self = self.tab_stop(false);
        }
        if self.dispatch.focusable.is_some()
            && self.kind.semantics(&self.props).is_some_and(|s| {
                s.enabled == Some(false) || s.role == Some(crate::Role::Text) && self.dispatch.actions.is_empty()
            })
        {
            self.dispatch.focusable = None;
        }
        AnyElement::node(NodeElement {
            kind: NodeKind::Widget(self.kind),
            key: self.key,
            props: Rc::new(self.props),
            layout: self.style,
            measured: true,
            children: self.hosted,
            handlers: self.handlers,
            dispatch: self.dispatch,
            motion: None,
            paint: None,
            drag: self.drag,
        })
    }
}

/// Fired by a button on activation (click, Space, Return as default button).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClickEvent;

/// What a button means, which each platform draws its own way (a default button, an accent
/// fill, an outline).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonVariant {
    #[default]
    Standard,
    /// The window's default action: Return activates it.
    Primary,
    /// Filled with the accent colour.
    Accent,
    Outline,
    Destructive,
}

/// The macOS bezel a button asks for; ignored elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Bezel {
    #[default]
    Automatic,
    /// Liquid Glass on macOS 26 and later, the automatic bezel below.
    Glass,
    Bordered,
    Borderless,
    /// Borderless with the glyph in the primary label colour instead of the control grey: a
    /// media player's transport, as in Music.
    Plain,
    /// The toolbar's own button style (`NSBezelStyle.toolbar` on macOS).
    Toolbar,
    /// A round button, the size of the element's box (`NSBezelStyle.circular` on macOS): a
    /// chat bar's add button.
    Circle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ButtonProps {
    pub label: SharedString,
    /// A Lucide icon name (`"share"`), mapped per platform (SF Symbols on macOS).
    pub icon: Option<SharedString>,
    pub variant: ButtonVariant,
    pub bezel: Bezel,
    pub tooltip: Option<SharedString>,
    /// Greyed out and takes no clicks.
    pub enabled: bool,
    /// A toggle button's state: `Some(true)` draws it pressed in (an on repeat or shuffle
    /// button), `None` is a plain push button.
    pub checked: Option<bool>,
    /// The element's style: a background becomes the bezel colour, a text colour and font
    /// the title's, where the native control can express them.
    pub style: StyleRefinement,
    /// Pressed by Alt and this key, or by typing it while the key tips show (WinUI's
    /// `AccessKey`). Backends without access keys ignore it.
    pub access_key: Option<SharedString>,
}

impl ButtonProps {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            variant: ButtonVariant::Standard,
            bezel: Bezel::Automatic,
            tooltip: None,
            enabled: true,
            checked: None,
            style: StyleRefinement::default(),
            access_key: None,
        }
    }
}

/// A push button; `NSButton` on AppKit. Its widget kind is `WidgetKind::of::<Button>()`.
pub struct Button(NativeElement<ButtonProps>);

pub fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    Button(NativeElement::new::<Button>(Key::Id(id.into()), ButtonProps::new(label)))
}

impl Button {
    pub fn on_click(self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        Button(self.0.on(handler))
    }

    pub fn props_mut(&mut self) -> &mut ButtonProps {
        self.0.props_mut()
    }

    /// `Primary` makes it the default button: Return activates it when nothing on the focus
    /// path handled Return.
    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.0.props_mut().variant = variant;
        self.0.dispatch_props().roles.default_button = variant == ButtonVariant::Primary;
        self
    }

    pub fn bezel(mut self, bezel: Bezel) -> Self {
        self.0.props_mut().bezel = bezel;
        self
    }

    pub fn icon_name(mut self, icon: impl Into<SharedString>) -> Self {
        self.0.props_mut().icon = Some(icon.into());
        self
    }

    /// Greys the button out; it takes no clicks and automation reports it disabled.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.0.props_mut().enabled = !disabled;
        self
    }

    /// One or two letters or digits that press the button from the keyboard: Alt and the key,
    /// or the key while Alt's key tips show. Drawn by the Fluent look.
    pub fn access_key(mut self, key: impl Into<SharedString>) -> Self {
        self.0.props_mut().access_key = Some(key.into());
        self
    }

    /// Makes it a toggle button showing `checked`. Controlled: the click handler flips the
    /// app's state, and the next render passes it back.
    pub fn checked(mut self, checked: bool) -> Self {
        self.0.props_mut().checked = Some(checked);
        self
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl FluentBuilder for Button {}

impl InteractiveElement for Button {
    fn dispatch_props(&mut self) -> &mut DispatchProps {
        self.0.dispatch_props()
    }
}

impl IntoElement for Button {
    fn into_any_element(mut self) -> AnyElement {
        if !self.0.props.enabled {
            self.0.dispatch.focusable = None;
            self.0.dispatch.roles.default_button = false;
        }
        self.0.props.style = self.0.style.clone();
        self.0.into_any_element()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowControlsProps {
    /// Pins the OS window controls with their first button's top-left at this point, in
    /// window coordinates; `None` leaves them where the OS puts them. In a window with a
    /// toolbar only `x` applies: the controls stay centred in the toolbar's band, where its
    /// title and items are.
    pub at: Option<nd_core::Point>,
    /// A layout slot the size of the controls: the backend moves the real buttons onto the
    /// slot's rect on every layout pass, so they ride with whatever moves the slot.
    pub embedded: bool,
}

/// The window's own controls (traffic lights on macOS, ARCHITECTURE.md 5.4). The buttons stay
/// the OS's; the element only says where they go and takes no space in layout. Its widget kind
/// is `WidgetKind::of::<WindowControls>()`.
pub struct WindowControls(NativeElement<WindowControlsProps>);

#[track_caller]
pub fn window_controls() -> WindowControls {
    let props = WindowControlsProps { at: None, embedded: false };
    let element = NativeElement::new::<WindowControls>(Key::Site(Location::caller()), props);
    WindowControls(element.absolute())
}

impl WindowControls {
    /// Takes space in layout, the size of the controls, and the controls follow it.
    pub fn embedded(mut self) -> Self {
        self.0.props_mut().embedded = true;
        self.0.props_mut().at = None;
        self.0.style().position = Some(nd_gpui::gpui::Position::Relative);
        self
    }

    pub fn props(&self) -> &WindowControlsProps {
        &self.0.props
    }

    pub fn at(mut self, at: nd_gpui::gpui::Point<nd_gpui::gpui::Pixels>) -> Self {
        self.0.props_mut().at = Some(nd_core::Point { x: at.x.as_f32(), y: at.y.as_f32() });
        self.0.props_mut().embedded = false;
        self
    }
}

impl IntoElement for WindowControls {
    fn into_any_element(self) -> AnyElement {
        self.0.into_any_element()
    }
}
