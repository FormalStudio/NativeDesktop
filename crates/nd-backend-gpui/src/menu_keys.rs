//! The Menu key and Shift-F10, which open the focused element's context menu.

use std::collections::HashMap;

use nd_components::{ContextMenuRequested, SubtreeScope};
use nd_core::{NodeId, Point, Rect, WindowId};
use nd_ui::{DivProps, Keystroke, Modality, OverlayProps};
use nd_virtual::{ListProps, RowId};

use crate::backend::{GpuiBackend, Node, State};
use crate::gestures::in_hidden;
use crate::virtual_list::Presenter;

impl GpuiBackend {
    /// Asks for the context menu of `focused`, or of the nearest element around it that has one,
    /// at the bottom left of `focused`. In a list the menu belongs to the row the keyboard is on:
    /// a row out of view scrolls in, and its own menu opens once it is painted. For a key nothing
    /// else took. False when the key is no menu key or there is no menu.
    pub(crate) fn context_menu_key(&self, window: WindowId, focused: NodeId, keystroke: &Keystroke) -> bool {
        if cfg!(target_os = "macos") || !opens_menu(keystroke) || self.menu_open(window) || self.picker_open(window) {
            return false;
        }
        let mut state = self.state.borrow_mut();
        if in_hidden(&state.nodes, focused) {
            return false;
        }
        let Some(whole) = self.bounds.borrow().get(&focused).copied() else { return false };
        let mut at = Point { x: whole.origin.x, y: whole.origin.y + whole.size.height };
        let mut target = None;
        if let Some(list) = state.nodes.get(&focused).and_then(|n| n.props.downcast_ref::<ListProps>()) {
            at = whole.origin;
            let mut lists = self.lists.borrow_mut();
            if let Some(presenter) = lists.get_mut(&focused)
                && let Some(row) = presenter.menu_row(&list.selected)
            {
                let Some((node, under)) = shown(presenter, row) else {
                    list.handle.0.borrow_mut().scroll_to(row, nd_virtual::Align::Nearest, 0., false);
                    presenter.menu_due = Some((window, row));
                    return true;
                };
                at = under;
                target = menu_in(&state.nodes, node);
            }
        }
        let Some(node) = target.or_else(|| menu_around(&state.nodes, focused)) else { return false };
        self.ask_for_menu(&mut state, window, node, at);
        true
    }

    /// Opens the menu of a row that [`Self::context_menu_key`] scrolled to, now that a frame has
    /// painted it. `focused` is the window's focus: a list that lost it opens nothing.
    pub(crate) fn open_due_menus(&self, focused: impl Fn(WindowId) -> Option<NodeId>) {
        let mut state = self.state.borrow_mut();
        for (list, presenter) in self.lists.borrow_mut().iter_mut() {
            let Some((window, row)) = presenter.menu_due else { continue };
            let Some((node, at)) = shown(presenter, row) else { continue };
            presenter.menu_due = None;
            if focused(window) == Some(*list)
                && let Some(node) = menu_in(&state.nodes, node)
            {
                self.ask_for_menu(&mut state, window, node, at);
            }
        }
    }

    /// A newer key or press in the window: a menu still waiting for its row does not open.
    pub(crate) fn forget_due_menu(&self, window: WindowId) {
        for presenter in self.lists.borrow_mut().values_mut() {
            presenter.menu_due.take_if(|(w, _)| *w == window);
        }
    }

    fn ask_for_menu(&self, state: &mut State, window: WindowId, node: NodeId, at: Point) {
        let origin = self.bounds.borrow().get(&node).map_or(Point::default(), |b| b.origin);
        state.events.emitter(node).emit(ContextMenuRequested { node, x: at.x - origin.x, y: at.y - origin.y });
        state.keyed_menus.insert(window);
    }
}

/// `row`'s node and the bottom left of what shows of it, when the last frame painted it in view.
pub(crate) fn shown(list: &Presenter, row: RowId) -> Option<(NodeId, Point)> {
    let view = list.viewport;
    let (_, node, r) = list.painted.iter().find(|(id, _, r)| *id == row && meets(view, *r))?;
    let bottom = (r.origin.y + r.size.height).min(view.origin.y + view.size.height);
    Some((*node, Point { x: r.origin.x.max(view.origin.x), y: bottom }))
}

fn opens_menu(keystroke: &Keystroke) -> bool {
    let m = &keystroke.modifiers;
    match keystroke.key.as_str() {
        // The second is a browser's name for the key.
        "menu" | "contextmenu" => !m.modified(),
        "f10" => m.shift && !m.control && !m.alt && !m.platform,
        _ => false,
    }
}

fn meets(view: Rect, row: Rect) -> bool {
    row.origin.y < view.origin.y + view.size.height && row.origin.y + row.size.height > view.origin.y
}

fn has_menu(node: &Node) -> bool {
    let scope = node.props.downcast_ref::<DivProps>().and_then(|d| d.scope.as_ref());
    scope.and_then(|s| s.get::<SubtreeScope>()).is_some_and(|s| s.context_menu)
}

/// The first element with a menu in `at`'s subtree, in tree order.
fn menu_in(nodes: &HashMap<NodeId, Node>, at: NodeId) -> Option<NodeId> {
    let node = nodes.get(&at)?;
    if has_menu(node) {
        return Some(at);
    }
    node.children.iter().find_map(|child| menu_in(nodes, *child))
}

/// The nearest element with a menu from `at` outwards, short of the overlay it is in.
fn menu_around(nodes: &HashMap<NodeId, Node>, mut at: NodeId) -> Option<NodeId> {
    loop {
        let node = nodes.get(&at)?;
        if has_menu(node) {
            return Some(at);
        }
        if node.props.downcast_ref::<OverlayProps>().is_some_and(|o| o.modality != Modality::Passive) {
            return None;
        }
        at = node.parent?;
    }
}
