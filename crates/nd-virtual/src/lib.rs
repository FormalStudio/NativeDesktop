//! Virtualization (ARCHITECTURE.md 7): one list, table, grid and tree API over a backend-neutral
//! model. [`Core`] owns the height tree, the anchor, follow mode and jump targets; [`ListState`]
//! holds an app's keys and the row cache; presenters in the backends (an `NSTableView` family on
//! macOS, a GPUI element elsewhere) lay rows out from the model and report what they measure.

mod core;
mod heights;
mod list;
pub mod selection;

#[cfg(feature = "conformance")]
pub mod conformance;

pub use crate::core::{Align, Alignment, Core, Diff, Follow, GridSpec, Layout, Placed, RowId, RowMeta, diff_rows};
pub use crate::list::{
    ActivateEvent, CellTag, Column, ColumnResized, ExpandEvent, List, ListHandle, ListKind, ListProps, ListState,
    ListWidget, ROW_ACTION_WIDTH, RowAction, RowActionInvoked, RowActionSpec, RowActions, RowActionsSpec, RowActivated,
    RowDisclosed, RowDropped, RowEdge, RowKey, RowTag, RowView, RowsSelected, SelectEvent, Selection, SelectionChanged,
    SelectionTarget, SortChanged, SortDirection, TreeNode, ViewportChanged, column, drop_slot, grid, list,
    list_selection_target, row_action, table, tree,
};
