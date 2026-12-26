//! `form()`: settings rows, as intent. On macOS a SwiftUI `Form` in the grouped style, so rows
//! take System Settings' metrics and restyle with the OS (ARCHITECTURE.md 3.6, 3.9); each
//! `form_row` holds one control, which the form places. GPUI backends draw grouped rows with
//! the skin's tokens.

use std::panic::Location;

use nd_ui::prelude::*;
use nd_ui::semantics::{ActionError, ControlNote, Response, SemanticAction, Semantics, WidgetSemantics};
use nd_ui::{ContainerElement, Key, Role, StyleRefinement};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormProps {
    /// The page's title, set large above the first section.
    pub title: Option<SharedString>,
    /// The title stays put while the rows scroll; by default it scrolls away with them.
    pub title_pinned: bool,
    /// The widest the column of sections grows, centred in a wider form. `None` is the platform's:
    /// 600 px on libadwaita (`AdwPreferencesPage`), the whole form elsewhere.
    pub width: Option<Pixels>,
    /// Rows fade into the ground at an edge they scroll past.
    pub fade_edges: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormSectionProps {
    pub title: Option<SharedString>,
    pub footer: Option<SharedString>,
}

/// What pressing a row outside the controls in it does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowAction {
    #[default]
    None,
    /// The row is one button, which fires [`RowActivated`].
    Activate,
    /// The row presses the control in it (a switch row), where the platform's rows do.
    Control,
    /// The row is an expander's header, which fires [`RowExpanded`]. Holds whether it is open.
    Expand(bool),
}

/// The user activated a row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowActivated;

/// The user asked an expander to open (`true`) or close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowExpanded {
    pub expanded: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormRowProps {
    pub label: SharedString,
    /// Secondary text under the label, and the control's accessible description.
    pub help: Option<SharedString>,
    /// What the row is set to, at its trailing side or under the label when it has no room there.
    pub value: Option<SharedString>,
    pub action: RowAction,
    pub enabled: bool,
}

impl FormRowProps {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), help: None, value: None, action: RowAction::None, enabled: true }
    }

    /// The row is itself a button.
    pub fn is_button(&self) -> bool {
        matches!(self.action, RowAction::Activate | RowAction::Expand(_))
    }
}

impl WidgetSemantics for FormRowProps {
    fn semantics(&self) -> Semantics {
        if !self.is_button() {
            return Semantics::default();
        }
        let mut s = Semantics::new(Role::Button, self.label.to_string()).enabled(self.enabled);
        s.value = self.value.as_ref().map(ToString::to_string);
        if let RowAction::Expand(open) = self.action {
            s.expanded = Some(open);
        }
        s
    }

    fn note(&self) -> Option<ControlNote> {
        Some(ControlNote { text: self.help.clone()?, invalid: false })
    }

    fn respond(&self, action: &SemanticAction) -> Option<Response> {
        if *action != SemanticAction::Click || !self.is_button() {
            return None;
        }
        if !self.enabled {
            return Some(Err(ActionError::NotActionable("the row is disabled".into())));
        }
        Some(Ok(match self.action {
            RowAction::Expand(open) => Box::new(RowExpanded { expanded: !open }),
            _ => Box::new(RowActivated),
        }))
    }
}

/// Where in a row an element other than its control sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowSlot {
    /// Before the label.
    Leading,
    /// Right after the label.
    Accessory,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowSlotProps {
    pub slot: RowSlot,
}

pub struct Form(ContainerElement<FormProps>);
pub struct FormSection(ContainerElement<FormSectionProps>);
pub struct FormRow {
    root: ContainerElement<FormRowProps>,
    leading: Option<AnyElement>,
    accessory: Option<AnyElement>,
}

/// An expander: its header row, then the rows it holds while it is open. The children of its
/// container are [`FormRow`]s.
pub struct ExpanderRow {
    header: FormRow,
    rows: Vec<AnyElement>,
}

/// A grouped form. Children are [`form_section`]s.
#[track_caller]
pub fn form() -> Form {
    Form(ContainerElement::new::<Form>(Key::Site(Location::caller()), FormProps::default()).size_full())
}

/// A group of rows under an optional title.
#[track_caller]
pub fn form_section() -> FormSection {
    FormSection(ContainerElement::new::<FormSection>(Key::Site(Location::caller()), FormSectionProps::default()))
}

/// One row: `label` on the leading side, its single child control on the trailing side.
#[track_caller]
pub fn form_row(label: impl Into<SharedString>) -> FormRow {
    // A row, so the control keeps its natural size unless its own style sets one.
    let row = ContainerElement::described::<FormRow>(Key::Site(Location::caller()), FormRowProps::new(label));
    FormRow { root: row.flex().flex_row().items_start(), leading: None, accessory: None }
}

/// A row that opens and closes the rows under it (`.child(..)`). The app keeps whether it is
/// open; closed, its rows are not mounted.
#[track_caller]
pub fn expander_row(id: impl Into<SharedString>, title: impl Into<SharedString>) -> ExpanderRow {
    let mut header = form_row(title).id(id);
    header.root.props_mut().action = RowAction::Expand(false);
    ExpanderRow { header, rows: Vec::new() }
}

impl Form {
    /// A page title above the sections, scrolling with them unless [`Form::pin_title`].
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.0.props_mut().title = Some(title.into());
        self
    }

    /// Keeps the title in place while the rows scroll under it.
    pub fn pin_title(mut self) -> Self {
        self.0.props_mut().title_pinned = true;
        self
    }

    /// The widest the column of sections grows. A wider form centres it and keeps its scroll bar at
    /// its own edge. SwiftUI's form on macOS is never wider than 704 pt.
    pub fn clamp(mut self, width: Pixels) -> Self {
        self.0.props_mut().width = Some(width);
        self
    }

    /// Fades the rows into the ground at an edge they scroll past, instead of cutting them off.
    pub fn fade_edges(mut self) -> Self {
        self.0.props_mut().fade_edges = true;
        self
    }
}

impl FormSection {
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.0.props_mut().title = Some(title.into());
        self
    }

    pub fn footer(mut self, footer: impl Into<SharedString>) -> Self {
        self.0.props_mut().footer = Some(footer.into());
        self
    }
}

impl FormRow {
    pub fn help(mut self, help: impl Into<SharedString>) -> Self {
        self.root.props_mut().help = Some(help.into());
        self
    }

    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        *self.root.key_mut() = Key::Id(id.into());
        self
    }

    /// What the row is set to, as text. It moves under the label when the row is too narrow for both.
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.root.props_mut().value = Some(value.into());
        self
    }

    /// An element before the label, such as a thumbnail.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    /// A control of its own right after the label, such as a menu button. Pressing it does not
    /// activate the row.
    pub fn accessory(mut self, element: impl IntoElement) -> Self {
        self.accessory = Some(element.into_any_element());
        self
    }

    /// Makes the whole row one button with a chevron at its end.
    pub fn on_activate(mut self, handler: impl Fn(&RowActivated, &mut Window, &mut App) + 'static) -> Self {
        self.root = self.root.on(handler);
        self.action(RowAction::Activate)
    }

    /// Greys the row out; its action takes no input.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.root.props_mut().enabled = !disabled;
        self
    }

    pub(crate) fn action(mut self, action: RowAction) -> Self {
        self.root.props_mut().action = action;
        self
    }
}

impl Styled for FormRow {
    fn style(&mut self) -> &mut StyleRefinement {
        self.root.style()
    }
}

impl ParentElement for FormRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.root.extend(elements);
    }
}

impl FluentBuilder for FormRow {}

impl IntoElement for FormRow {
    fn into_any_element(self) -> AnyElement {
        let FormRow { mut root, leading, accessory } = self;
        let slot = |key: Key, slot: RowSlot, element: AnyElement| {
            ContainerElement::new::<RowSlot>(key, RowSlotProps { slot }).flex().flex_none().child(element)
        };
        if let Some(element) = accessory {
            root.prepend(slot(Key::Site(Location::caller()), RowSlot::Accessory, element));
        }
        if let Some(element) = leading {
            root.prepend(slot(Key::Site(Location::caller()), RowSlot::Leading, element));
        }
        // SwiftUI's rows are in AppKit's own key view loop.
        if root.props().is_button() && root.props().enabled && !cfg!(target_os = "macos") {
            root = root.focusable().takes_return();
        }
        root.into_any_element()
    }
}

impl ExpanderRow {
    pub fn help(mut self, help: impl Into<SharedString>) -> Self {
        self.header = self.header.help(help);
        self
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.header = self.header.action(RowAction::Expand(expanded));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.header = self.header.disabled(disabled);
        self
    }

    pub fn on_expand(mut self, handler: impl Fn(&RowExpanded, &mut Window, &mut App) + 'static) -> Self {
        self.header.root = self.header.root.on(handler);
        self
    }
}

impl ParentElement for ExpanderRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.rows.extend(elements);
    }
}

impl FluentBuilder for ExpanderRow {}

impl IntoElement for ExpanderRow {
    fn into_any_element(self) -> AnyElement {
        let open = self.header.root.props().action == RowAction::Expand(true);
        let mut header = self.header;
        let key = match header.root.key_mut().clone() {
            Key::Id(id) => Key::Id(format!("{id}-group").into()),
            key => key,
        };
        let mut group = ContainerElement::new::<ExpanderRow>(key, ());
        group.dispatch_props().keep_focus();
        group.flex().flex_col().child(header).children(self.rows.into_iter().filter(|_| open)).into_any_element()
    }
}

macro_rules! container {
    ($ty:ident) => {
        impl $ty {
            pub fn id(mut self, id: impl Into<SharedString>) -> Self {
                *self.0.key_mut() = Key::Id(id.into());
                self
            }
        }

        impl Styled for $ty {
            fn style(&mut self) -> &mut StyleRefinement {
                self.0.style()
            }
        }

        impl ParentElement for $ty {
            fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
                self.0.extend(elements);
            }
        }

        impl FluentBuilder for $ty {}

        impl IntoElement for $ty {
            fn into_any_element(self) -> AnyElement {
                self.0.into_any_element()
            }
        }
    };
}

container!(Form);
container!(FormSection);
