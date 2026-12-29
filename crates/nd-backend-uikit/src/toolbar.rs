//! `toolbar()` as the window's `UINavigationBar`: its title is the navigation item's, and its
//! items become bar button items. A button item is a `UIBarButtonItem` with the button's
//! title or SF Symbol and its click as the primary action, so the bar draws it as iOS draws
//! its own (Liquid Glass on 26); any other item is the bar button item's custom view. Leading
//! and navigation items go on the left, a centred item replaces the title, the rest go on the
//! right, the first item at the trailing edge as on the Mac. The bar shows only while a
//! toolbar is in the window's tree. iOS has no toolbar tabs or system items (the sidebar
//! toggle, tracking separators); those entries show nothing.
//!
//! Under a `scaffold()` each column has its own bar ([`apply_columns`]): leading items, which
//! sit over the sidebar on the Mac, go in the sidebar's bar under the window's title as a large
//! title; the toolbar's title and the rest go in the content's bar, whose system sidebar button
//! and back button stay; the inspector toggle shows or hides the inspector column. A top-level
//! screen (the window's, a tab's root, a scaffold's content with no sidebar) has a large title.

use std::cell::{Cell, RefCell};

use nd_components::{ToolbarItemProps, ToolbarProps};
use nd_core::NodeId;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_foundation::{MainThreadMarker, NSArray, NSString};
use objc2_ui_kit::{
    UIBarButtonItem, UINavigationController, UINavigationItem, UINavigationItemLargeTitleDisplayMode, UISearchController,
    UIView,
    UIViewController,
};

pub(crate) struct ToolbarNative {
    pub props: ToolbarProps,
    /// Item nodes in order.
    pub children: Vec<NodeId>,
    pub dirty: Cell<bool>,
}

impl ToolbarNative {
    pub fn new(props: &ToolbarProps) -> Self {
        Self { props: props.clone(), children: Vec::new(), dirty: Cell::new(true) }
    }
}

pub(crate) struct ToolbarItemNative {
    pub props: ToolbarItemProps,
    pub child: Option<NodeId>,
    /// The bar's item for a button child, kept across rebuilds: a new item object in the bar
    /// makes UIKit transition it in again.
    pub bar: RefCell<Option<Retained<UIBarButtonItem>>>,
}

impl ToolbarItemNative {
    pub fn new(props: &ToolbarItemProps) -> Self {
        Self { props: props.clone(), child: None, bar: RefCell::default() }
    }
}

/// Whether the bar already shows exactly `items`, the same objects in the same order.
fn shows(current: Option<Retained<NSArray<UIBarButtonItem>>>, items: &[Retained<UIBarButtonItem>]) -> bool {
    let current = current.map_or_else(Vec::new, |c| c.to_vec());
    current.len() == items.len() && current.iter().zip(items).all(|(a, b)| std::ptr::eq(&**a, &**b))
}

/// What one item shows in the bar.
pub(crate) enum Entry {
    Item(Retained<UIBarButtonItem>, Placement),
    /// The title view: a centred item's content.
    Title(Retained<UIView>),
    /// A search field: the bar's own search bar.
    Search(Retained<UISearchController>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// Over the sidebar when there is one, else leading.
    Sidebar,
    Leading,
    Trailing,
}

pub(crate) fn placement(props: &ToolbarItemProps) -> Placement {
    if props.leading {
        Placement::Sidebar
    } else if props.navigation {
        Placement::Leading
    } else {
        Placement::Trailing
    }
}

/// A bar button item hosting `view`, at the size nd laid the view out at.
pub(crate) fn custom(mtm: MainThreadMarker, view: &UIView) -> Retained<UIBarButtonItem> {
    UIBarButtonItem::initWithCustomView(UIBarButtonItem::alloc(mtm), view)
}

/// Shows the bar with `entries` and the toolbar's title; `None` hides it.
pub(crate) fn apply(
    nav: &UINavigationController,
    controller: &UIViewController,
    toolbar: Option<(&ToolbarProps, Vec<Entry>)>,
) {
    let item = controller.navigationItem();
    let Some((props, entries)) = toolbar else {
        clear(&item);
        nav.setNavigationBarHidden_animated(true, false);
        return;
    };
    fill(&item, None, props, entries);
    top_level(nav, &item);
    if nav.isNavigationBarHidden() {
        nav.setNavigationBarHidden_animated(false, false);
    }
}

/// The controllers of a scaffold's columns, whose navigation items take the toolbar.
pub(crate) struct Columns {
    pub sidebar: Option<Retained<UIViewController>>,
    pub content: Option<Retained<UIViewController>>,
    /// The window's title, the sidebar's large title.
    pub title: Option<Retained<NSString>>,
    /// The content column is a top-level screen (a tab's root, a scaffold without a sidebar),
    /// whose title is large until its content scrolls; beside a sidebar it is a detail, inline.
    pub large: bool,
}

/// A top-level screen's title: large at the top, collapsing into the bar as its tracked scroll
/// view scrolls, as Settings, Mail and Files show theirs.
fn top_level(nav: &UINavigationController, item: &UINavigationItem) {
    item.setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Automatic);
    let bar = nav.navigationBar();
    if !bar.prefersLargeTitles() {
        bar.setPrefersLargeTitles(true);
    }
}

/// Shows the toolbar in the scaffold's column bars; `None` leaves them with titles alone.
pub(crate) fn apply_columns(columns: &Columns, toolbar: Option<(&ToolbarProps, Vec<Entry>)>) {
    let sidebar = columns.sidebar.as_ref().map(|c| c.navigationItem());
    if let (Some(controller), Some(item)) = (&columns.sidebar, &sidebar) {
        item.setTitle(columns.title.as_deref());
        item.setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Always);
        if let Some(nav) = controller.navigationController() {
            nav.navigationBar().setPrefersLargeTitles(true);
        }
    }
    let Some(controller) = columns.content.as_ref() else { return };
    let content = controller.navigationItem();
    match controller.navigationController() {
        Some(nav) if columns.large => top_level(&nav, &content),
        // Not in its stack yet: the column's navigation controller prefers large titles itself.
        None if columns.large => content.setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Automatic),
        _ => content.setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Never),
    }
    // The column's own buttons (the sidebar button, the back button on an iPhone) stay
    // beside the app's leading items.
    content.setLeftItemsSupplementBackButton(true);
    match toolbar {
        Some((props, entries)) => {
            if props.title.is_none() && !props.hide_title {
                content.setTitle(columns.title.as_deref());
            }
            fill(&content, sidebar.as_deref(), props, entries);
        }
        None => {
            clear(&content);
            if let Some(sidebar) = &sidebar {
                sidebar.setRightBarButtonItems(None);
            }
            content.setTitle(columns.title.as_deref());
        }
    }
}

fn clear(item: &UINavigationItem) {
    item.setLeftBarButtonItems(None);
    item.setRightBarButtonItems(None);
    item.setTitleView(None);
    item.setSearchController(None);
}

/// Puts `entries` in `item`, and leading ones in `sidebar` when there is one.
fn fill(item: &UINavigationItem, sidebar: Option<&UINavigationItem>, props: &ToolbarProps, entries: Vec<Entry>) {
    let (mut left, mut right, mut over, mut title_view, mut search) = (Vec::new(), Vec::new(), Vec::new(), None, None);
    for entry in entries {
        match entry {
            Entry::Item(i, Placement::Sidebar) if sidebar.is_some() => over.push(i),
            Entry::Item(i, Placement::Sidebar | Placement::Leading) => left.push(i),
            Entry::Item(i, Placement::Trailing) => right.push(i),
            Entry::Title(v) => title_view = Some(v),
            Entry::Search(s) => search = Some(s),
        }
    }
    // UIKit lays right items out from the trailing edge inwards; nd lists them in reading order.
    right.reverse();
    over.reverse();
    if !shows(item.leftBarButtonItems(), &left) {
        item.setLeftBarButtonItems(Some(&NSArray::from_retained_slice(&left)));
    }
    if !shows(item.rightBarButtonItems(), &right) {
        item.setRightBarButtonItems(Some(&NSArray::from_retained_slice(&right)));
    }
    if let Some(sidebar) = sidebar
        && !shows(sidebar.rightBarButtonItems(), &over)
    {
        sidebar.setRightBarButtonItems(Some(&NSArray::from_retained_slice(&over)));
    }
    item.setTitleView(title_view.as_deref());
    if !std::ptr::eq(
        item.searchController().as_deref().map_or(std::ptr::null(), |s| s as *const _),
        search.as_deref().map_or(std::ptr::null(), |s| s as *const _),
    ) {
        item.setSearchController(search.as_deref());
    }
    let title = if props.hide_title { None } else { props.title.as_deref().map(NSString::from_str) };
    if let Some(title) = &title {
        item.setTitle(Some(title));
    } else if props.hide_title {
        item.setTitle(Some(&NSString::new()));
    }
}
