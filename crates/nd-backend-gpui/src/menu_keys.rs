//! The Menu key and Shift-F10, which open the focused element's context menu.

use std::collections::HashMap;

use nd_components::{ContextMenuRequested, SubtreeScope};
use nd_core::{NodeId, Point, Rect, WindowId};
use nd_ui::{DivProps, Keystroke, Modality, OverlayProps};
use nd_virtual::ListProps;

use crate::backend::{GpuiBackend, Node};
use crate::gestures::in_hidden;

impl GpuiBackend {
    /// Asks for the context menu of `focused`, or of the nearest element around it that has one,
    /// at the bottom left of `focused`. In a list the menu belongs to the row the keyboard is on.
    /// For a key nothing else took. False when the key is no menu key or there is no menu.
    pub(crate) fn context_menu_key(&self, window: WindowId, focused: NodeId, keystroke: &Keystroke) -> bool {
        if cfg!(target_os = "macos") || !opens_menu(keystroke) || self.menu_open(window) || self.picker_open(window) {
            return false;
        }
        let mut state = self.state.borrow_mut();
        if in_hidden(&state.nodes, focused) {
            return false;
        }
        let bounds = self.bounds.borrow();
        let Some(whole) = bounds.get(&focused).copied() else { return false };
        let mut at = Point { x: whole.origin.x, y: whole.origin.y + whole.size.height };
        let mut target = None;
        if let Some(list) = state.nodes.get(&focused).and_then(|n| n.props.downcast_ref::<ListProps>()) {
            at = whole.origin;
            let lists = self.lists.borrow();
            let presenter = lists.get(&focused);
            if let Some((row, view)) = presenter.and_then(|p| Some((p.menu_row(&list.selected)?, p.viewport))) {
                let painted = presenter.and_then(|p| p.painted.iter().find(|(id, _, r)| *id == row && meets(view, *r)));
                if let Some((_, node, r)) = painted {
                    let bottom = (r.origin.y + r.size.height).min(view.origin.y + view.size.height);
                    at = Point { x: r.origin.x.max(view.origin.x), y: bottom };
                    target = menu_in(&state.nodes, *node);
                } else {
                    list.handle.0.borrow_mut().scroll_to(row, nd_virtual::Align::Nearest, 0., false);
                }
            }
        }
        let Some(node) = target.or_else(|| menu_around(&state.nodes, focused)) else { return false };
        let origin = bounds.get(&node).map_or(Point::default(), |b| b.origin);
        state.events.emitter(node).emit(ContextMenuRequested { node, x: at.x - origin.x, y: at.y - origin.y });
        state.keyed_menus.insert(window);
        true
    }
}

fn opens_menu(keystroke: &Keystroke) -> bool {
    let m = &keystroke.modifiers;
    match keystroke.key.as_str() {
        "menu" => !m.modified(),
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
