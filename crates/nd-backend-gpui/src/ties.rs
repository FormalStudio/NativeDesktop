//! What an open context menu, or the emoji picker opened in its place, was opened for. Either
//! closes with it, so that no action runs for something the user can no longer see.

use std::cell::Cell;

use nd_components::{MenuTie, SourceIndex, SourceTreeProps, TabStripProps};
use nd_core::{NodeId, WindowId};
use nd_ui::DivProps;
use nd_virtual::{ListHandle, ListProps, RowId, RowTag};

use crate::backend::{GpuiBackend, Node, State};

#[derive(Clone)]
pub(crate) struct Tie {
    node: NodeId,
    to: MenuTie,
    /// The list rows the element is in, from the inside out.
    rows: Vec<TiedRow>,
}

/// A list drops a row's elements, a list in it included, when the row scrolls away. Then the row's
/// own key counts.
#[derive(Clone)]
struct TiedRow {
    list: NodeId,
    row: RowId,
    scrolled_away: Cell<bool>,
}

fn row_of(node: &Node) -> Option<RowId> {
    Some(node.props.downcast_ref::<DivProps>()?.scope.as_ref()?.get::<RowTag>()?.row)
}

impl State {
    /// `node` and what it is in, from the inside out.
    fn lineage(&self, node: NodeId) -> impl Iterator<Item = (NodeId, &Node)> {
        let mut at = Some(node);
        std::iter::from_fn(move || {
            let id = at?;
            let node = self.nodes.get(&id)?;
            at = node.parent;
            Some((id, node))
        })
    }

    /// Whether `node` is in `window`, and not only playing its exit there.
    fn stands(&self, node: NodeId, window: WindowId) -> bool {
        let mut top = None;
        for (id, n) in self.lineage(node) {
            if n.props.downcast_ref::<DivProps>().is_some_and(|d| d.inert) {
                return false;
            }
            top = Some(id);
        }
        top.is_some() && self.windows.get(&window).is_some_and(|w| w.root == top)
    }

    fn list(&self, node: NodeId) -> Option<&ListHandle> {
        Some(&self.nodes.get(&node)?.props.downcast_ref::<ListProps>()?.handle)
    }

    fn renders(&self, list: NodeId, row: RowId) -> bool {
        let mut rest = self.nodes.get(&list).map(|n| n.children.clone()).unwrap_or_default();
        while let Some(node) = rest.pop().and_then(|id| self.nodes.get(&id)) {
            match row_of(node) {
                Some(found) if found == row => return true,
                Some(_) => {}
                None => rest.extend(&node.children),
            }
        }
        false
    }

    fn tie(&self, node: NodeId, to: MenuTie) -> Tie {
        let mut row = None;
        let mut rows = Vec::new();
        for (list, n) in self.lineage(node) {
            row = row.or_else(|| row_of(n));
            if self.list(list).is_some()
                && let Some(row) = row.take()
            {
                rows.push(TiedRow { list, row, scrolled_away: Cell::new(false) });
            }
        }
        Tie { node, to, rows }
    }

    fn holds(&self, tie: &Tie, window: WindowId) -> bool {
        if self.stands(tie.node, window) {
            return match &tie.to {
                MenuTie::Element => true,
                MenuTie::Part(part) => self.nodes.get(&tie.node).is_some_and(|n| {
                    let row = n.props.downcast_ref::<SourceTreeProps>().map(|p| {
                        let shown = SourceIndex::new(&p.nodes).visible(&p.nodes);
                        shown.iter().any(|&(i, _)| p.nodes[i].id == *part)
                    });
                    let tab = n.props.downcast_ref::<TabStripProps>().map(|p| p.tabs.iter().any(|t| t.id == *part));
                    row.or(tab).unwrap_or(true)
                }),
            };
        }
        let Some(TiedRow { list, row, scrolled_away }) = tie.rows.iter().find(|r| self.stands(r.list, window)) else {
            return false;
        };
        if !self.list(*list).is_some_and(|l| l.0.borrow().index_of(*row).is_some()) {
            return false;
        }
        if !scrolled_away.get() && !self.renders(*list, *row) {
            scrolled_away.set(true);
        }
        scrolled_away.get()
    }
}

impl GpuiBackend {
    pub(crate) fn tie(&self, node: NodeId, to: MenuTie) -> Tie {
        self.state.borrow().tie(node, to)
    }

    /// Closes what `window` still shows for something that is gone.
    pub(crate) fn close_untied(&self, window: WindowId) {
        let (menu, picker) = {
            let state = self.state.borrow();
            let gone = |tie: &Tie| !state.holds(tie, window);
            self.forget_menu_if(window, &gone);
            let menu = state.menus.get(&window).and_then(|m| m.tie.as_ref()).is_some_and(gone);
            (menu, self.picker_owner_is(window, &gone))
        };
        if menu {
            self.close_menu(window);
        }
        if picker {
            self.close_picker(window);
        }
    }
}
