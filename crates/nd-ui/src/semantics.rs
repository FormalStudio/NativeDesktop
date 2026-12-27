//! The semantic tree on the `nd-ui` side (ARCHITECTURE.md 10.1): what each node kind means to a
//! user, what a backend may add from the native object ([`Probe`]), and the semantic actions and
//! synthetic input automation drives through the backend.
//!
//! The one entry point for readers (automation, diagnostics, MCP) is
//! [`App::semantic_tree`](crate::App::semantic_tree); actions go through
//! [`App::perform`](crate::App::perform) and [`App::synthesize`](crate::App::synthesize).

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use nd_core::semantic::Role;
use nd_core::{NodeId, Point, Rect};
use nd_gpui::gpui::{Display, Hsla, Keystroke, SharedString, StyleRefinement, Visibility};

use crate::backend::{NodeKind, Props};
use crate::element::{ButtonProps, Scope, TextProps};
use crate::{Button, WindowControls};

/// What a backend reads from a node's native object, overriding what the retained tree says.
/// `None` fields keep the retained tree's answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    /// In the window content's coordinates, top-left origin.
    pub bounds: Option<Rect>,
    pub name: Option<String>,
    pub value: Option<String>,
    pub enabled: Option<bool>,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub placeholder: Option<String>,
    /// The backend's own verdict on whether any of the node shows: false when an ancestor clips
    /// it out (a row scrolled out of its list) or hides it (a collapsed pane). `None` leaves it
    /// to the bounds. A native item outside the content can report visibility without a frame.
    pub visible: Option<bool>,
    /// Where the widget lays out its [`SemanticPart`]s, by key path (`row`, `row.close`), in the
    /// same coordinates as `bounds`. Empty leaves every part at the widget's bounds; once a
    /// backend gives any, a part it leaves out is not laid out (a hover-only button at rest).
    pub parts: Vec<(String, Rect)>,
}

/// A window as the OS has it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowState {
    pub key: bool,
    pub main: bool,
    pub visible: bool,
    /// Global screen points, top-left origin.
    pub frame: Option<Rect>,
    /// In the OS's fullscreen, however it got there.
    pub fullscreen: bool,
    /// Still animating into fullscreen, and taking no input until it is done. Only AppKit tells.
    pub entering_fullscreen: bool,
}

/// An action on one node, carried out the way the platform's accessibility action would: through
/// the control's own target/action, never by moving the cursor.
#[derive(Clone, Debug, PartialEq)]
pub enum SemanticAction {
    Click,
    DoubleClick,
    RightClick,
    Hover,
    Focus,
    /// Replaces the control's value.
    SetValue(String),
    /// Appends text, as typing would.
    Type(String),
    Scroll {
        dx: f32,
        dy: f32,
    },
    ScrollIntoView,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerPhase {
    Down,
    Up,
    Move,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// Input events posted into the app's own event queue (NSEvents on AppKit): no cursor moves, no
/// focus stolen from other apps, so these need no machine lock.
#[derive(Clone, Debug, PartialEq)]
pub enum SyntheticInput {
    /// `at` is in the window content's coordinates.
    Pointer {
        phase: PointerPhase,
        at: Point,
        button: MouseButton,
        click_count: u32,
    },
    /// Press, `steps` drags and release, posted as one batch: AppKit tracking loops block the
    /// main thread mid-gesture, so a gesture split across calls would deadlock.
    Drag {
        from: Point,
        to: Point,
        steps: u32,
    },
    Key(Keystroke),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionError {
    /// The node is gone or cannot take the action now; the reason says which.
    NotActionable(String),
    /// The backend does not implement this action for this kind of node.
    Unsupported(String),
    /// The backend cannot synthesize input events.
    InputUnsupported,
    /// The window is closed.
    WindowGone,
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActionError::NotActionable(why) => write!(f, "not actionable: {why}"),
            ActionError::Unsupported(what) => write!(f, "unsupported: {what}"),
            ActionError::InputUnsupported => f.write_str("input synthesis unsupported on this backend"),
            ActionError::WindowGone => f.write_str("window closed"),
        }
    }
}

impl std::error::Error for ActionError {}

/// A PNG of a window's content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

/// What a widget's props say about it: role, name and the state a control holds. A backend's
/// [`Probe`] of the live native object wins over each field it sets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Semantics {
    pub role: Option<Role>,
    pub name: String,
    pub value: Option<String>,
    pub placeholder: Option<String>,
    pub enabled: Option<bool>,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    /// Parts of the one native control a user perceives as nodes of their own (a palette's
    /// search box). They appear as its children; actions on one go to the control.
    pub parts: Vec<SemanticPart>,
}

/// A node inside a widget, without a retained node of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticPart {
    /// Joined to the widget's test id with a dot (`palette.search`), and to its parent part's
    /// key the same way (`places.home.eject`).
    pub key: String,
    pub role: Role,
    pub name: String,
    pub value: Option<String>,
    pub placeholder: Option<String>,
    /// Has keyboard focus while the widget does.
    pub focused: bool,
    /// `None` takes the widget's.
    pub enabled: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub children: Vec<SemanticPart>,
}

impl SemanticPart {
    pub fn new(key: impl Into<String>, role: Role, name: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            role,
            name: name.into(),
            value: None,
            placeholder: None,
            focused: false,
            enabled: None,
            selected: None,
            expanded: None,
            children: Vec::new(),
        }
    }
}

const PART_BIT: u64 = 1 << 63;
/// Parts are numbered depth first across a widget's whole part tree: a sidebar of hundreds of
/// rows, each with its buttons, stays under this.
const PART_BITS: u32 = 24;

/// The id of the `index`th part of `owner` in the semantic tree, counting depth first.
pub fn part_id(owner: NodeId, index: usize) -> NodeId {
    NodeId(PART_BIT | (owner.0 << PART_BITS) | index as u64)
}

/// The widget a part id belongs to; `None` for an ordinary node.
pub fn part_owner(id: NodeId) -> Option<NodeId> {
    (id.0 & PART_BIT != 0).then_some(NodeId((id.0 & !PART_BIT) >> PART_BITS))
}

/// Which part a part id names, counting depth first; `None` for an ordinary node.
pub fn part_index(id: NodeId) -> Option<usize> {
    (id.0 & PART_BIT != 0).then_some((id.0 & ((1 << PART_BITS) - 1)) as usize)
}

/// The key path (`row.close`) of the `index`th part of `parts`, counting depth first.
pub fn part_path(parts: &[SemanticPart], index: usize) -> Option<String> {
    fn walk(parts: &[SemanticPart], prefix: &str, index: &mut usize) -> Option<String> {
        for part in parts {
            let path = if prefix.is_empty() { part.key.clone() } else { format!("{prefix}.{}", part.key) };
            if *index == 0 {
                return Some(path);
            }
            *index -= 1;
            if let Some(found) = walk(&part.children, &path, index) {
                return Some(found);
            }
        }
        None
    }
    walk(parts, "", &mut { index })
}

impl Semantics {
    pub fn new(role: Role, name: impl Into<String>) -> Self {
        Self { role: Some(role), name: name.into(), ..Self::default() }
    }

    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    pub fn placeholder(mut self, placeholder: Option<impl Into<String>>) -> Self {
        self.placeholder = placeholder.map(Into::into);
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = Some(enabled);
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }
}

/// A control's answer to a semantic action: the event its native control would emit, or why
/// it cannot take the action.
pub type Response = Result<Box<dyn Any>, ActionError>;

/// Props of a widget that describe it to the semantic tree and automation. Kinds built with
/// [`WidgetKind::described`](crate::backend::WidgetKind::described) use it.
pub trait WidgetSemantics: crate::backend::AnyProps + Sized {
    fn semantics(&self) -> Semantics;

    /// The style the widget draws with, which can hide it.
    fn style(&self) -> Option<&StyleRefinement> {
        None
    }

    /// What the widget shows about the control in it (a form row's help text).
    fn note(&self) -> Option<ControlNote> {
        None
    }

    /// The event the control emits when automation performs `action` on it, as the user doing
    /// the same would (`SetValue("0.5")` on a slider is a `SliderChanged`). `None` when the
    /// control does not take the action. Backends that draw the control themselves emit it;
    /// AppKit drives the real control instead.
    fn respond(&self, _action: &SemanticAction) -> Option<Response> {
        None
    }

    /// The event the control emits when automation performs `action` on its part at key path
    /// `part` (`row.close`), as the user doing the same would. `None` when the part does not
    /// take the action; the action then goes to the widget as a whole.
    fn respond_part(&self, _part: &str, _action: &SemanticAction) -> Option<Response> {
        None
    }
}

/// Text a form shows beside a control about it. The control has it as its accessible description.
/// An element says it of the control in it with a `Scope`, a widget with [`WidgetSemantics::note`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlNote {
    pub text: SharedString,
    /// The text is an error in what the control holds.
    pub invalid: bool,
}

/// A node tree as [`note_on`] reads it.
pub trait NoteTree {
    fn parent(&self, node: NodeId) -> Option<NodeId>;
    fn children(&self, node: NodeId) -> &[NodeId];
    fn role(&self, node: NodeId) -> Role;
    /// What the node itself says of the control in it, see [`note_of`].
    fn note(&self, node: NodeId) -> Option<ControlNote>;
    /// Whether nothing in the node's subtree shows.
    fn hidden(&self, node: NodeId) -> bool;
}

/// What a node says of the control in it, from its kind and props.
pub fn note_of(kind: NodeKind, props: &Props) -> Option<ControlNote> {
    match kind {
        NodeKind::Widget(w) => w.note(&**props),
        NodeKind::View => props.downcast_ref::<crate::DivProps>()?.scope.as_ref()?.get().cloned(),
        _ => None,
    }
}

/// Whether nothing in a node's subtree shows, from its kind and props: it is `invisible()`, which
/// keeps its layout box, or `hidden()`, which has none.
pub fn shows_nothing(kind: NodeKind, props: &Props) -> bool {
    let style = match kind {
        NodeKind::Widget(w) => w.style(&**props),
        _ => None,
    };
    style
        .or_else(|| Some(&props.downcast_ref::<crate::DivProps>()?.style))
        .or_else(|| Some(&props.downcast_ref::<ButtonProps>()?.style))
        .is_some_and(hides)
}

/// Whether what has this style does not show.
pub fn hides(style: &StyleRefinement) -> bool {
    style.visibility == Some(Visibility::Hidden) || style.display == Some(Display::None)
}

/// A node's role, from its kind and props.
pub fn role_of(kind: NodeKind, props: &Props) -> Role {
    describe(kind, props).role
}

/// Whether the user gives a node of this role a value.
fn takes_value(role: Role) -> bool {
    matches!(
        role,
        Role::TextField
            | Role::TextArea
            | Role::SearchBox
            | Role::ComboBox
            | Role::Checkbox
            | Role::Switch
            | Role::Slider
            | Role::RadioButton
            | Role::RadioGroup
            | Role::PopUpButton
            | Role::SegmentedControl
            | Role::Incrementor
            | Role::DatePicker
            | Role::ColorWell
    )
}

/// The control the note of `holder` is about: the first in it that takes a value, or else its
/// first button or link. One with a note of its own in between is not it, nor one that does not
/// show. A holder that is a button (a form row with an action) is that control itself.
pub fn noted_control(tree: &impl NoteTree, holder: NodeId) -> Option<NodeId> {
    if tree.role(holder) == Role::Button {
        return Some(holder);
    }
    let mut stack: Vec<NodeId> = tree.children(holder).iter().rev().copied().collect();
    let mut pressed = None;
    while let Some(node) = stack.pop() {
        if tree.note(node).is_some() || tree.hidden(node) {
            continue;
        }
        match tree.role(node) {
            role if takes_value(role) => return Some(node),
            Role::Button | Role::Link => pressed = pressed.or(Some(node)),
            _ => {}
        }
        stack.extend(tree.children(node).iter().rev());
    }
    pressed
}

/// What the form around `node`, a control, says about it.
pub fn note_on(tree: &impl NoteTree, node: NodeId) -> Option<ControlNote> {
    let mut above = std::iter::successors(Some(node), |at| tree.parent(*at));
    let (holder, note) = above.find_map(|at| Some((at, tree.note(at)?)))?;
    (noted_control(tree, holder) == Some(node)).then_some(note)
}

/// One colour a backend painted at rest, read back by the appearance audit.
#[derive(Clone, Debug)]
pub struct Paint {
    /// The node it belongs to, when the painted object maps to one.
    pub node: Option<NodeId>,
    pub kind: PaintKind,
    /// As handed to the renderer, alpha included.
    pub color: Hsla,
    /// What it is painted over, composited down to opaque.
    pub background: Hsla,
    /// The subtree scopes in effect, outermost first, so a reader can resolve the theme the
    /// colour should come from.
    pub scopes: Vec<Scope>,
    /// The text, or what the fill is for.
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaintKind {
    /// A text run at `size` points and CSS `weight`.
    Text {
        size: f32,
        weight: f32,
    },
    Fill,
}

/// What a plain element says about itself: its [`Semantics`] scope, or the role and name of
/// [`Div::role`](crate::Div::role). `None` for one that is only layout.
pub fn of_view(props: &crate::DivProps) -> Option<Semantics> {
    let scoped = props.scope.as_ref().and_then(|scope| scope.get::<Semantics>());
    scoped.cloned().or_else(|| props.role.clone().map(|(role, name)| Semantics::new(role, name.to_string())))
}

/// What the retained tree says about a node from its kind and props alone.
pub(crate) struct Described {
    pub role: Role,
    pub kind: String,
    pub name: String,
    pub extra: Semantics,
}

/// The short type name of a widget kind: `nd_ui::element::Button` is `Button`.
fn short_name(name: &str) -> &str {
    let base = name.split('<').next().unwrap_or(name);
    base.rsplit("::").next().unwrap_or(base)
}

pub(crate) fn describe(kind: NodeKind, props: &Props) -> Described {
    if let NodeKind::Widget(w) = kind
        && let Some(extra) = w.semantics(&**props)
    {
        return Described {
            role: extra.role.unwrap_or(Role::Generic),
            kind: short_name(w.name).to_owned(),
            name: extra.name.clone(),
            extra,
        };
    }
    if let NodeKind::View = kind
        && let Some(extra) = props.downcast_ref::<crate::DivProps>().and_then(of_view)
    {
        return Described {
            role: extra.role.unwrap_or(Role::Group),
            kind: "view".to_owned(),
            name: extra.name.clone(),
            extra,
        };
    }
    let (role, kind_name, name) = match kind {
        NodeKind::Root => (Role::Window, "root".to_owned(), String::new()),
        NodeKind::View => (Role::Group, "view".to_owned(), String::new()),
        NodeKind::Text => {
            let text = props.downcast_ref::<TextProps>().map(|p| p.text.to_string()).unwrap_or_default();
            (Role::Text, "text".to_owned(), text)
        }
        NodeKind::Canvas => (Role::Canvas, "canvas".to_owned(), String::new()),
        NodeKind::Image => (Role::Image, "image".to_owned(), String::new()),
        NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<Button>() => {
            // An icon-only button is named by its tooltip, as VoiceOver and Orca read it.
            let label = props
                .downcast_ref::<ButtonProps>()
                .map(|p| match (&p.label, &p.tooltip) {
                    (label, Some(tip)) if label.is_empty() => tip.to_string(),
                    (label, _) => label.to_string(),
                })
                .unwrap_or_default();
            (Role::Button, "Button".to_owned(), label)
        }
        NodeKind::Widget(w) if w.type_id == std::any::TypeId::of::<WindowControls>() => {
            (Role::WindowControls, "WindowControls".to_owned(), String::new())
        }
        NodeKind::Widget(w) => {
            let (role, name) = WIDGETS
                .with(|m| m.borrow().get(&w.type_id).map(|d| d(props)))
                .unwrap_or((Role::Generic, String::new()));
            (role, short_name(w.name).to_owned(), name)
        }
    };
    let mut extra = Semantics::default();
    if let Some(button) = props.downcast_ref::<ButtonProps>() {
        extra.enabled = Some(button.enabled);
        extra.checked = button.checked;
    }
    Described { role, kind: kind_name, name, extra }
}

/// A widget kind's role and accessible name, read from its props.
pub type DescribeWidget = fn(&Props) -> (Role, String);

thread_local! {
    static WIDGETS: RefCell<HashMap<TypeId, DescribeWidget>> = RefCell::new(HashMap::new());
}

/// Gives widget kind `W` a role and name in the semantic tree. Widgets defined outside `nd-ui`
/// call it from their constructor; a kind nobody describes is `Role::Generic`.
pub fn describe_widget<W: 'static>(describe: DescribeWidget) {
    WIDGETS.with(|m| {
        m.borrow_mut().entry(TypeId::of::<W>()).or_insert(describe);
    });
}
