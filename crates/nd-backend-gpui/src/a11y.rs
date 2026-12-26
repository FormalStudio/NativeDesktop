//! What a plain element says about itself (`div().role(..)`, a [`Semantics`] scope) on GPUI's
//! accessibility tree, which AccessKit hands to AT-SPI on Linux, UI Automation on Windows and
//! NSAccessibility on macOS. Drawn controls name themselves where they are drawn.

use std::collections::HashSet;

use gpui::StatefulInteractiveElement as _;
use nd_core::{NodeId, semantic::Role};
use nd_gpui::gpui::{
    self,
    accesskit::{Action, Invalid},
};
use nd_ui::semantics::{ControlNote, SemanticAction, Semantics};

use crate::GpuiBackend;

/// Where nd's keyboard focus is and can go. Collected only while assistive technology reads the
/// window.
#[derive(Default)]
pub(crate) struct Focus {
    /// The focused element, when nd holds the focus and no drawn control or menu has the keyboard.
    pub at: Option<NodeId>,
    pub stops: HashSet<NodeId>,
}

/// AccessKit's role for one of nd's; `None` leaves the element out of the tree.
fn role(role: Role, sem: &Semantics) -> Option<gpui::Role> {
    Some(match role {
        Role::Window | Role::Generic => return None,
        Role::Group | Role::SplitGroup | Role::WindowControls => gpui::Role::Group,
        Role::Text => gpui::Role::Label,
        Role::Button => gpui::Role::Button,
        Role::Image => gpui::Role::Image,
        Role::Canvas => gpui::Role::Canvas,
        Role::TextField => gpui::Role::TextInput,
        Role::Checkbox => gpui::Role::CheckBox,
        Role::Switch => gpui::Role::Switch,
        Role::Slider => gpui::Role::Slider,
        Role::ProgressIndicator => gpui::Role::ProgressIndicator,
        Role::List => gpui::Role::List,
        Role::ListItem => gpui::Role::ListItem,
        Role::Table => gpui::Role::Table,
        Role::Row => gpui::Role::Row,
        Role::Cell => gpui::Role::Cell,
        Role::Tree => gpui::Role::Tree,
        Role::TreeItem => gpui::Role::TreeItem,
        Role::TabList => gpui::Role::TabList,
        Role::Tab => gpui::Role::Tab,
        Role::TabPanel => gpui::Role::TabPanel,
        Role::Menu => gpui::Role::Menu,
        Role::MenuItem if sem.checked.is_some() => gpui::Role::MenuItemCheckBox,
        Role::MenuItem => gpui::Role::MenuItem,
        Role::Toolbar => gpui::Role::Toolbar,
        Role::ScrollArea => gpui::Role::ScrollView,
        Role::TextArea => gpui::Role::MultilineTextInput,
        Role::RadioButton => gpui::Role::RadioButton,
        Role::RadioGroup | Role::SegmentedControl => gpui::Role::RadioGroup,
        Role::PopUpButton | Role::ComboBox => gpui::Role::ComboBox,
        Role::Incrementor => gpui::Role::SpinButton,
        Role::DatePicker => gpui::Role::DateInput,
        Role::ColorWell => gpui::Role::ColorWell,
        Role::Link => gpui::Role::Link,
        Role::Dialog => gpui::Role::Dialog,
        Role::SearchBox => gpui::Role::SearchInput,
        Role::Status => gpui::Role::Status,
    })
}

pub(crate) fn toggled(on: bool) -> gpui::Toggled {
    if on { gpui::Toggled::True } else { gpui::Toggled::False }
}

/// Marks a drawn control that takes no input. GPUI's elements have no setter for it.
pub(crate) fn disabled<E: gpui::StatefulInteractiveElement>(element: E, disabled: bool) -> E {
    noted(element, None, disabled)
}

/// Gives a drawn control what the form around it says about it, and marks it as [`disabled`] does.
/// An element keeps one `a11y_synthetic_children`, so both go through here.
pub(crate) fn noted<E: gpui::StatefulInteractiveElement>(
    mut element: E,
    note: Option<&ControlNote>,
    disabled: bool,
) -> E {
    if let Some(note) = note {
        element = element.aria_description(note.text.clone());
    }
    let invalid = note.is_some_and(|note| note.invalid);
    if !invalid && !disabled {
        return element;
    }
    element.a11y_synthetic_children(move |tree| {
        let node = tree.parent_node();
        if invalid {
            node.set_invalid(Invalid::True);
        }
        if disabled {
            node.set_disabled();
            node.remove_action(Action::Click);
        }
    })
}

/// Puts `sem` on `element`. `clicks` says a tap does something there: assistive technology may
/// then press it, which GPUI carries out as a click at its centre.
pub(crate) fn describe(
    element: gpui::Stateful<gpui::Div>,
    node: NodeId,
    sem: Semantics,
    note: Option<ControlNote>,
    clicks: bool,
    focus: Option<&Focus>,
    backend: &GpuiBackend,
) -> gpui::Stateful<gpui::Div> {
    let Some(role) = role(sem.role.unwrap_or(Role::Group), &sem) else { return element };
    let mut element = element.role(role);
    let Some(focus) = focus else { return element };
    let enabled = sem.enabled != Some(false);
    if focus.at == Some(node) {
        element = element.aria_focused();
    }
    if enabled && (focus.stops.contains(&node) || focus.at == Some(node)) {
        let backend = backend.clone();
        element = element.on_a11y_action(Action::Focus, move |_, _, _| {
            backend.defer(move |app| {
                let _ = app.perform(node, &SemanticAction::Focus);
            });
        });
    }
    element.a11y_synthetic_children(move |tree| {
        let node = tree.parent_node();
        if !sem.name.is_empty() {
            node.set_label(sem.name);
        }
        if let Some(value) = sem.value {
            node.set_value(value);
        }
        if let Some(note) = note {
            node.set_description(note.text.to_string());
            if note.invalid {
                node.set_invalid(Invalid::True);
            }
        }
        if let Some(placeholder) = sem.placeholder {
            node.set_placeholder(placeholder);
        }
        if let Some(checked) = sem.checked {
            node.set_toggled(toggled(checked));
        }
        if let Some(selected) = sem.selected {
            node.set_selected(selected);
        }
        if let Some(expanded) = sem.expanded {
            node.set_expanded(expanded);
        }
        if !enabled {
            node.set_disabled();
        } else if clicks {
            node.add_action(Action::Click);
        }
    })
}
