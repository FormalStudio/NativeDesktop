//! Row swipe actions as UIKit's own: the list configuration's leading and trailing providers
//! answer with a `UISwipeActionsConfiguration` of `UIContextualAction`s built from the row's tag,
//! so the row slides, rubber bands, reveals and full-swipes as every iOS list does. Picking an
//! action reports [`RowActionInvoked`] with its edge and index; the app runs it.

use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_virtual::{RowActionInvoked, RowActionSpec, RowEdge, RowId};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{MainThreadMarker, NSArray, NSIndexPath, NSString};
use objc2_ui_kit::{
    UICollectionLayoutListConfiguration, UIContextualAction, UIContextualActionStyle, UISwipeActionsConfiguration,
    UIView,
};

use super::Shared;
use crate::look::Color;

/// Sets the configuration's providers to answer from `shared`'s row tags.
pub(super) fn install(config: &UICollectionLayoutListConfiguration, shared: &Rc<Shared>) {
    let provider = |leading: bool| {
        let weak = Rc::downgrade(shared);
        RcBlock::new(move |path: NonNull<NSIndexPath>| -> *mut UISwipeActionsConfiguration {
            let Some(shared) = weak.upgrade() else { return std::ptr::null_mut() };
            // SAFETY: UIKit passes a live index path for the duration of the call.
            let Some(row) = shared.row_at(unsafe { path.as_ref() }) else { return std::ptr::null_mut() };
            match configuration(&shared, row, leading) {
                Some(c) => Retained::autorelease_return(c),
                None => std::ptr::null_mut(),
            }
        })
    };
    let (leading, trailing) = (provider(true), provider(false));
    unsafe {
        config.setLeadingSwipeActionsConfigurationProvider(RcBlock::as_ptr(&leading));
        config.setTrailingSwipeActionsConfigurationProvider(RcBlock::as_ptr(&trailing));
    }
}

/// The actions a swipe on `row` reveals on one edge, nearest the edge first; `None` when it has
/// none there.
pub(super) fn configuration(
    shared: &Rc<Shared>,
    row: RowId,
    leading: bool,
) -> Option<Retained<UISwipeActionsConfiguration>> {
    let spec = shared.actions.borrow().get(&row).cloned()?;
    let (edge, specs) = if leading { (RowEdge::Leading, &spec.leading) } else { (RowEdge::Trailing, &spec.trailing) };
    if specs.is_empty() {
        return None;
    }
    let actions: Vec<Retained<UIContextualAction>> =
        specs.iter().enumerate().map(|(index, s)| action(shared, row, edge, index, s)).collect();
    let config =
        UISwipeActionsConfiguration::configurationWithActions(&NSArray::from_retained_slice(&actions), shared.mtm);
    config.setPerformsFirstActionWithFullSwipe(spec.full_swipe == Some(edge));
    Some(config)
}

fn action(
    shared: &Rc<Shared>,
    row: RowId,
    edge: RowEdge,
    index: usize,
    spec: &RowActionSpec,
) -> Retained<UIContextualAction> {
    let mtm: MainThreadMarker = shared.mtm;
    let weak = Rc::downgrade(shared);
    let handler = RcBlock::new(
        move |_: NonNull<UIContextualAction>, _: NonNull<UIView>, done: NonNull<block2::DynBlock<dyn Fn(Bool)>>| {
            if let Some(shared) = weak.upgrade() {
                shared.send(RowActionInvoked { row, edge, index });
            }
            // SAFETY: UIKit passes a live completion block for the duration of the call.
            unsafe { done.as_ref() }.call((Bool::YES,));
        },
    );
    let style = if spec.destructive { UIContextualActionStyle::Destructive } else { UIContextualActionStyle::Normal };
    let action = unsafe {
        UIContextualAction::contextualActionWithStyle_title_handler(
            style,
            Some(&NSString::from_str(&spec.title)),
            RcBlock::as_ptr(&handler),
            mtm,
        )
    };
    if let Some(image) = spec.icon.as_deref().and_then(crate::icons::symbol) {
        action.setImage(Some(&image));
    }
    if let Some(tint) = spec.tint {
        action.setBackgroundColor(Some(&Color::from(tint).ui_color()));
    }
    action
}
