//! Where native lists, source lists and forms meet the node tree: `nd-virtual` row roots go
//! into the collection view's cells, a form's sections and rows become its list's sections and
//! cells, and a source tree's child is the app's rename field.

use nd_components::{
    Form, FormProps, FormRow, FormRowProps, FormSection, FormSectionProps, PaneRole, SourceTreeKind, SourceTreeProps,
};
use nd_core::{NodeId, Rect, WindowId};
use nd_ui::backend::{NodeKind, Props};
use nd_ui::{ButtonProps, DivProps};
use objc2::Message;
use objc2::rc::Retained;
use objc2_ui_kit::{UICollectionView, UIView};

use super::{Native, State, UiKitBackend, is, props};
use crate::events::Wake;
use crate::form::{FormNative, RowSpec, SectionSpec, Trailing};
use crate::source_list::SourceTreeNative;
use crate::virtual_list::ListNative;

/// The native node for a list, source list or form widget; `None` for any other kind.
pub(super) fn create(
    mtm: objc2_foundation::MainThreadMarker,
    kind: NodeKind,
    p: &Props,
    emit: nd_ui::events::Emit,
    wake: Wake,
) -> Option<Native> {
    let NodeKind::Widget(w) = kind else { return None };
    let native = if is::<nd_virtual::ListWidget>(w) {
        Native::List(Box::new(ListNative::new(mtm, emit, wake, props(p, "List"))))
    } else if is::<SourceTreeKind>(w) {
        Native::SourceTree(Box::new(SourceTreeNative::new(mtm, emit, wake, props::<SourceTreeProps>(p, "SourceTree"))))
    } else if is::<Form>(w) {
        Native::Form(Box::new(FormNative::new(mtm, wake, props::<FormProps>(p, "Form"))))
    } else if is::<FormSection>(w) {
        Native::FormSection(props::<FormSectionProps>(p, "FormSection").clone(), Vec::new())
    } else if is::<FormRow>(w) {
        Native::FormRow(props::<FormRowProps>(p, "FormRow").clone(), None)
    } else {
        return None;
    };
    Some(native)
}

/// A navigation row's button: borderless, no title, a trailing chevron.
fn navigates(button: &ButtonProps) -> bool {
    button.label.is_empty() && button.icon.as_deref() == Some("chevron-right")
}

impl State {
    /// Keeps the `nd-virtual` row tag a row root's props carry.
    pub(super) fn tag_row(&mut self, node: NodeId, p: &Props) {
        let tag = p.downcast_ref::<DivProps>().and_then(|d| d.scope.as_ref()?.get::<nd_virtual::RowTag>()).cloned();
        let Some(tag) = tag else { return };
        self.row_tags.insert(node, tag.clone());
        if let Some(list) = self.parents.get(&node).copied()
            && let Some(Native::List(l)) = self.nodes.get_mut(&list)
            && l.is_row(node)
        {
            l.set_row_tag(&tag);
        }
    }

    /// After an update: a changed row tag reaches its list, a changed section, row or row
    /// control rebuilds its form.
    pub(super) fn updated(&mut self, node: NodeId, p: &Props) {
        self.tag_row(node, p);
        let parent = self.parents.get(&node).copied();
        let formish =
            matches!(self.nodes.get(&node), Some(Native::Form(_) | Native::FormSection(..) | Native::FormRow(..)))
                || parent.is_some_and(|p| matches!(self.nodes.get(&p), Some(Native::FormRow(..))));
        if formish {
            self.mark_form(node);
        }
    }

    /// Applies a node's props when it is one of these widgets. False for any other node.
    pub(super) fn update_widget(&mut self, node: NodeId, p: &Props) -> bool {
        match self.nodes.get_mut(&node) {
            Some(Native::List(l)) => l.update(props(p, "List")),
            Some(Native::SourceTree(s)) => s.update(props(p, "SourceTree")),
            Some(Native::Form(f)) => f.props = props::<FormProps>(p, "Form").clone(),
            Some(Native::FormSection(s, _)) => *s = props::<FormSectionProps>(p, "FormSection").clone(),
            Some(Native::FormRow(r, _)) => *r = props::<FormRowProps>(p, "FormRow").clone(),
            _ => return false,
        }
        true
    }

    /// The list a node belongs to as a row: `parent` is the list.
    fn list_of(&self, parent: NodeId) -> Option<NodeId> {
        matches!(self.nodes.get(&parent)?, Native::List(_)).then_some(parent)
    }

    /// Attaches `node` under a list, source tree or form. False when `parent` is none of them.
    pub(super) fn attach_widget(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) -> bool {
        if self.list_of(parent).is_some() {
            let Some(view) = self.view(node).map(|v| v.retain()) else { return false };
            let Some(tag) = self.row_tags.get(&node).cloned() else { return false };
            if let Some(Native::List(l)) = self.nodes.get_mut(&parent) {
                l.attach_row(node, tag.row, &view);
                l.set_row_tag(&tag);
            }
            return true;
        }
        let editor = self.view(node).map(|v| v.retain());
        match self.nodes.get_disjoint_mut([&parent, &node]) {
            [Some(Native::Form(form)), Some(Native::FormSection(..))] => {
                super::insert_before(&mut form.sections, node, before);
                self.forms_dirty.insert(parent);
            }
            [Some(Native::FormSection(_, rows)), Some(Native::FormRow(..))] => {
                super::insert_before(rows, node, before);
                self.mark_form(parent);
            }
            // The row's control is its cell's accessory, placed when the form rebuilds.
            [Some(Native::FormRow(_, child)), Some(control)] => {
                *child = Some(node);
                if let Native::Control(c) = control {
                    c.control.in_row(true);
                }
                self.mark_form(parent);
            }
            [Some(Native::SourceTree(tree)), Some(_)] => tree.set_editor(editor),
            _ => return false,
        }
        true
    }

    /// Detaches `node` from a list, source tree or form. False when its parent is none of them.
    pub(super) fn detach_widget(&mut self, node: NodeId, parent: Option<NodeId>) -> bool {
        let Some(parent) = parent else { return false };
        match self.nodes.get_disjoint_mut([&parent, &node]) {
            [Some(Native::List(l)), Some(_)] => {
                if l.is_row(node) {
                    l.detach_row(node);
                } else if let Some(view) = self.nodes.get(&node).and_then(Native::view) {
                    view.removeFromSuperview();
                }
            }
            [Some(Native::Form(form)), Some(_)] => {
                form.sections.retain(|n| *n != node);
                self.forms_dirty.insert(parent);
            }
            [Some(Native::FormSection(_, rows)), Some(_)] => {
                rows.retain(|n| *n != node);
                self.mark_form(parent);
            }
            [Some(Native::FormRow(_, child)), Some(control)] => {
                *child = None;
                if let Native::Control(c) = control {
                    c.control.in_row(false);
                }
                self.mark_form(parent);
                if let Some(view) = self.nodes.get(&node).and_then(Native::view) {
                    view.removeFromSuperview();
                }
            }
            [Some(Native::SourceTree(tree)), Some(_)] => tree.set_editor(None),
            _ => return false,
        }
        true
    }

    /// Frames a list or one of its rows, or records the size nd gave a form row's control.
    /// False for any other node.
    pub(super) fn frame_widget(&mut self, node: NodeId, frame: Rect) -> bool {
        if let Some(Native::List(l)) = self.nodes.get_mut(&node) {
            l.set_frame(frame);
            return true;
        }
        let Some(parent) = self.parents.get(&node).copied() else { return false };
        match self.nodes.get_mut(&parent) {
            Some(Native::List(l)) if l.is_row(node) => {
                l.set_row_frame(node, frame);
                true
            }
            Some(Native::FormRow(..)) => {
                let size = (f64::from(frame.size.width), f64::from(frame.size.height));
                if self.form_sizes.insert(node, size) != Some(size) {
                    self.mark_form(node);
                }
                true
            }
            // The source tree lays its editor over the row being renamed.
            Some(Native::SourceTree(_)) => true,
            _ => false,
        }
    }

    pub(super) fn release_widget(&mut self, node: NodeId) {
        self.row_tags.remove(&node);
        self.form_sizes.remove(&node);
        self.forms_dirty.remove(&node);
    }

    /// Marks the form `node` belongs to (a section, row or row control of it, or the form).
    pub(super) fn mark_form(&mut self, node: NodeId) {
        let mut at = Some(node);
        while let Some(n) = at {
            if matches!(self.nodes.get(&n), Some(Native::Form(_))) {
                self.forms_dirty.insert(n);
                return;
            }
            at = self.parents.get(&n).copied();
        }
    }

    fn trailing(&self, child: Option<NodeId>) -> Trailing {
        let Some(child) = child else { return Trailing::None };
        match self.nodes.get(&child) {
            Some(Native::Button(b)) if navigates(&b.props()) => Trailing::Navigate(self.events.emitter(child)),
            Some(Native::Control(c)) => {
                Trailing::View(c.control.row_view().retain(), self.form_sizes.get(&child).copied().unwrap_or_default())
            }
            Some(native) => match native.view() {
                Some(view) => Trailing::View(view.retain(), self.form_sizes.get(&child).copied().unwrap_or_default()),
                None => Trailing::None,
            },
            None => Trailing::None,
        }
    }

    /// Whether `node` sits in a scaffold's sidebar pane.
    fn in_sidebar(&self, node: NodeId) -> bool {
        let mut at = self.parents.get(&node).copied();
        while let Some(n) = at {
            if let Some(Native::Pane(p)) = self.nodes.get(&n) {
                return p.role == PaneRole::Sidebar;
            }
            at = self.parents.get(&n).copied();
        }
        false
    }

    /// Hands changed forms their sections, then applies each list's changes in one snapshot; a
    /// list whose rows must lay out at a new width asks the window for another layout pass.
    pub(super) fn commit_widgets(&mut self, window: WindowId) {
        let dirty: Vec<NodeId> = self.forms_dirty.drain().collect();
        for form in dirty {
            let Some(Native::Form(f)) = self.nodes.get(&form) else { continue };
            let sections: Vec<SectionSpec> = f
                .sections
                .iter()
                .filter_map(|s| match self.nodes.get(s)? {
                    Native::FormSection(props, rows) => Some(SectionSpec {
                        node: *s,
                        props: props.clone(),
                        rows: rows
                            .iter()
                            .filter_map(|r| match self.nodes.get(r)? {
                                Native::FormRow(props, child) => {
                                    Some(RowSpec { node: *r, props: props.clone(), trailing: self.trailing(*child) })
                                }
                                _ => None,
                            })
                            .collect(),
                    }),
                    _ => None,
                })
                .collect();
            if let Some(Native::Form(f)) = self.nodes.get_mut(&form) {
                f.apply(sections);
            }
        }
        let lists: Vec<(NodeId, bool)> = self
            .nodes
            .iter()
            .filter(|(id, n)| matches!(n, Native::List(_)) && self.node_window.get(id) == Some(&window))
            .map(|(id, _)| (*id, self.in_sidebar(*id)))
            .collect();
        let mut relayout = false;
        for (id, sidebar) in lists {
            if let Some(Native::List(l)) = self.nodes.get_mut(&id) {
                l.set_sidebar(sidebar);
                relayout |= l.commit();
            }
        }
        if relayout && let Some(record) = self.windows.get(&window) {
            let root = objc2::rc::Weak::from_retained(&record.root);
            crate::events::defer(move || {
                if let Some(root) = root.load() {
                    root.setNeedsLayout();
                }
            });
        }
    }

    pub(super) fn boundary_width(&self, node: NodeId) -> Option<f32> {
        match self.nodes.get(self.parents.get(&node)?)? {
            Native::List(l) => l.boundary_width(node),
            _ => None,
        }
    }
}

impl UiKitBackend {
    /// The `nd-virtual` lists, by node, oldest first.
    pub fn lists(&self) -> Vec<NodeId> {
        let state = self.0.borrow();
        let mut lists: Vec<NodeId> =
            state.nodes.iter().filter(|(_, n)| matches!(n, Native::List(_))).map(|(id, _)| *id).collect();
        lists.sort();
        lists
    }

    /// The collection view presenting a list, source list or form.
    pub fn collection_view(&self, node: NodeId) -> Option<Retained<UICollectionView>> {
        let state = self.0.borrow();
        let view: &UICollectionView = match state.nodes.get(&node)? {
            Native::List(l) => l.collection(),
            Native::SourceTree(s) => s.collection(),
            Native::Form(f) => f.collection(),
            _ => return None,
        };
        Some(view.retain())
    }

    /// Titles of the swipe actions the list shows for its `row`th row on one edge.
    pub fn list_row_actions(&self, list: NodeId, row: usize, leading: bool) -> Vec<String> {
        match self.0.borrow().nodes.get(&list) {
            Some(Native::List(l)) => l.row_action_titles(row, leading),
            _ => Vec::new(),
        }
    }

    /// The `nd-virtual` row a row root node shows.
    pub fn list_row(&self, node: NodeId) -> Option<nd_virtual::RowId> {
        self.0.borrow().row_tags.get(&node).map(|t| t.row)
    }
}

/// The view a list, source list or form presents.
pub(super) fn view(native: &Native) -> Option<&UIView> {
    match native {
        Native::List(l) => Some(l.view()),
        Native::SourceTree(s) => Some(s.view()),
        Native::Form(f) => Some(f.view()),
        _ => None,
    }
}
