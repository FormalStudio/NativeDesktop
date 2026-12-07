//! `nd-virtual` lists on UIKit (ARCHITECTURE.md 7): a `UICollectionView` on a compositional list
//! layout (`UICollectionLayoutListConfiguration`) for lists, tables and trees, and on a
//! compositional grid for grids. The collection view keeps its own momentum, bounce, separators,
//! selection look and cell reuse; a diffable data source holds the model's rows as item
//! identifiers, so inserts and removals animate as the system's do.
//!
//! The appearance follows the list's place and style: a list in a sidebar is `.sidebar` (inset)
//! or `.sidebarPlain`, an inset list elsewhere `.insetGrouped`, any other `.plain`.
//!
//! `nd-virtual` owns the height tree. Each cell takes its height from a snapshot of the model
//! (measured, or the model's estimate) and hosts the row's nd view, laid out by Taffy at the width
//! the cell's content view has ([`ListNative::boundary_width`]); the row's frame carries the
//! measured height back. The cell provider answers from the snapshot and the rows already
//! rendered, never app code (3.13): a row UIKit shows before the app rendered it gets an empty
//! cell, filled when the row arrives.
//!
//! Trees indent with the cell's indentation level and disclose with the outline accessory, whose
//! tap reports [`RowDisclosed`]; the rows under it come and go as the app lists them. Swipe
//! actions are the list configuration's leading and trailing providers (`UIContextualAction`),
//! row menus the collection view's context menu, with the cell lifted as its preview.
//!
//! A multi-column table has no system component on iOS: its rows are list cells whose
//! `UIListContentConfiguration` shows the first column's text, and the other columns' as
//! secondary text (trailing for two columns, under the first for more).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use nd_core::{NodeId, Rect, Size};
use nd_ui::events::Emit;
use nd_virtual::{
    ListHandle, ListKind, ListProps, RowActivated, RowDisclosed, RowId, RowMeta, RowsSelected, Selection,
    ViewportChanged, diff_rows,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{MainThreadMarker, NSArray, NSIndexPath, NSInteger, NSNumber, NSObject, NSString};
use objc2_ui_kit::{
    NSCollectionLayoutDimension, NSCollectionLayoutEnvironment, NSCollectionLayoutGroup, NSCollectionLayoutItem,
    NSCollectionLayoutSection, NSCollectionLayoutSize, NSCollectionLayoutSpacing, NSDiffableDataSourceSnapshot,
    NSIndexPathUIKitAdditions, NSObjectUIAccessibility, UICellAccessory, UICellAccessoryOutlineDisclosure,
    UICellConfigurationState, UICollectionLayoutListAppearance, UICollectionLayoutListConfiguration, UICollectionView,
    UICollectionViewCell, UICollectionViewCompositionalLayout, UICollectionViewDelegate,
    UICollectionViewDiffableDataSource, UICollectionViewLayoutAttributes, UICollectionViewListCell,
    UICollectionViewScrollPosition, UICollectionViewSelfSizingInvalidation, UIColor, UIContextMenuConfiguration,
    UIContextMenuInteraction, UIListContentConfiguration, UIResponder, UIScrollView,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate, UIView, UIViewAutoresizing,
};

use crate::events::Wake;
use crate::look::ViewLook;
use crate::views::{NdLayerView, NdRootView};

mod swipe;

const CELL: &str = "nd.list.cell";

/// The rows as UIKit was last told about them. The cell provider and delegate answer only from
/// this, so they stay consistent between the model changing and the commit that applies it.
#[derive(Default)]
struct Snapshot {
    ids: Vec<RowId>,
    index: HashMap<RowId, usize>,
    heights: Vec<f64>,
    meta: Vec<RowMeta>,
}

impl Snapshot {
    fn read(core: &nd_virtual::Core) -> Self {
        let ids = core.ids().to_vec();
        let index = ids.iter().enumerate().map(|(i, r)| (*r, i)).collect();
        let heights = (0..ids.len()).map(|i| core.height(i)).collect();
        let meta = (0..ids.len()).map(|i| core.meta(i)).collect();
        Self { ids, index, heights, meta }
    }
}

/// A rendered row's view's context menu, kept by the list so the collection view shows it: the
/// row's own interaction is taken off its view, which would otherwise answer the press first.
struct RowMenu {
    view: objc2::rc::Weak<UIView>,
    interaction: Retained<UIContextMenuInteraction>,
}

pub(crate) struct Shared {
    mtm: MainThreadMarker,
    kind: RefCell<ListKind>,
    handle: ListHandle,
    snap: RefCell<Snapshot>,
    collection: OnceCell<objc2::rc::Weak<UICollectionView>>,
    /// The rendered rows' views.
    rows: RefCell<HashMap<RowId, Retained<UIView>>>,
    /// Each rendered row's swipe actions, from its tag; the swipe providers answer from it.
    actions: RefCell<HashMap<RowId, nd_virtual::RowActionsSpec>>,
    /// Rendered rows whose tag says the list may not select them.
    unselectable: RefCell<HashSet<RowId>>,
    /// The width each row's cell gives its content, as last laid out.
    widths: RefCell<HashMap<RowId, f64>>,
    /// Table rows' column texts, as their cells show them.
    texts: RefCell<HashMap<RowId, Vec<String>>>,
    menus: RefCell<HashMap<RowId, Vec<RowMenu>>>,
    emit: Emit,
    wake: Wake,
    /// Above zero while nd drives the collection view; delegate callbacks then report nothing.
    programmatic: Cell<u32>,
    /// The model's offset after the last user scroll: a commit leaves the collection view alone
    /// while the model still agrees, so a bounce or deceleration is never fought.
    user_top: Cell<Option<f64>>,
    /// Rows the model wanted rendered when the presenter last asked the app.
    asked: RefCell<Vec<RowId>>,
    edges: Cell<(bool, bool)>,
    selection: Cell<Selection>,
    /// A cell gave a row a width it was not laid out at: rows lay out again.
    relayout: Cell<bool>,
    /// Row widths nd last laid rows out at.
    laid: RefCell<HashMap<RowId, f32>>,
}

impl Shared {
    fn programmatic<R>(&self, f: impl FnOnce() -> R) -> R {
        self.programmatic.set(self.programmatic.get() + 1);
        let r = f();
        self.programmatic.set(self.programmatic.get() - 1);
        r
    }

    fn is_table(&self) -> bool {
        matches!(*self.kind.borrow(), ListKind::Table(_))
    }

    fn row_at(&self, path: &NSIndexPath) -> Option<RowId> {
        self.snap.borrow().ids.get(usize::try_from(path.item()).ok()?).copied()
    }

    fn send<E: 'static>(&self, event: E) {
        self.emit.emit(event);
        self.wake.wake();
    }

    /// The cell for the item at `path`, showing its row.
    fn cell(self: &Rc<Self>, cv: &UICollectionView, path: &NSIndexPath) -> Retained<UICollectionViewCell> {
        let cell = cv.dequeueReusableCellWithReuseIdentifier_forIndexPath(&NSString::from_str(CELL), path);
        let Some(list_cell) = cell.downcast_ref::<NdListCell>() else { return cell };
        let index = path.item().max(0) as usize;
        let (row, height, meta) = {
            let snap = self.snap.borrow();
            let Some(&row) = snap.ids.get(index) else { return cell };
            (row, snap.heights.get(index).copied().unwrap_or(0.), snap.meta.get(index).copied().unwrap_or_default())
        };
        list_cell.show(self, row, height, meta);
        cell
    }

    /// Puts a rendered row's view into the cell on screen showing it, if any.
    fn show_row(&self, row: RowId) {
        let Some(cv) = self.collection.get().and_then(objc2::rc::Weak::load) else { return };
        for cell in cv.visibleCells().iter() {
            if let Some(cell) = cell.downcast_ref::<NdListCell>()
                && cell.ivars().row.get() == Some(row)
            {
                cell.fill(self);
            }
        }
    }

    /// A cell laid its content out `width` wide for `row`: a row laid out at another width lays
    /// out again.
    fn cell_width(&self, row: RowId, width: f64) {
        let old = self.widths.borrow_mut().insert(row, width);
        if old.is_some_and(|w| (w - width).abs() < 0.5) {
            return;
        }
        let laid = self.laid.borrow().get(&row).copied();
        if laid.is_some_and(|w| (f64::from(w) - width).abs() > 0.5) && !self.relayout.replace(true) {
            let collection = self.collection.get().cloned();
            crate::events::defer(move || {
                if let Some(cv) = collection.as_ref().and_then(objc2::rc::Weak::load) {
                    relayout(&cv);
                }
            });
        }
    }

    /// Asks the app for the rows the model wants when they are not the ones rendered, and
    /// reports edges crossed. Queues; the app handles it on a later turn.
    fn ask_for_rows(&self) {
        let (wanted, edges) = {
            let core = self.handle.0.borrow();
            let wanted: Vec<RowId> = core.render_range().filter_map(|i| core.row(i)).collect();
            (wanted, (core.at_start(), core.at_end()))
        };
        let rendered = self.rows.borrow();
        let missing = wanted.len() != rendered.len() || wanted.iter().any(|r| !rendered.contains_key(r));
        drop(rendered);
        let edges_changed = self.edges.replace(edges) != edges;
        if (missing && *self.asked.borrow() != wanted) || edges_changed {
            *self.asked.borrow_mut() = wanted;
            self.send(ViewportChanged { at_start: edges.0, at_end: edges.1 });
        }
    }

    /// The user scrolled: the row at the viewport's top edge and how far into it the edge sits
    /// is the model's position, so rows UIKit sized differently from the model's estimate never
    /// move what is on screen.
    fn user_scrolled(&self, cv: &UICollectionView) {
        let offset = cv.contentOffset().y;
        let inset = cv.adjustedContentInset();
        let top = offset + inset.top;
        let max = cv.contentSize().height + inset.bottom - cv.bounds().size.height;
        let y = if offset >= max - 1. && max > -inset.top {
            f64::MAX / 4.
        } else if offset <= -inset.top {
            0.
        } else {
            match self.top_row(cv, top) {
                Some((index, frame_top)) => self.handle.0.borrow().top(index) + (top - frame_top),
                None => top,
            }
        };
        let top = {
            let mut core = self.handle.0.borrow_mut();
            core.scroll_to_offset(y);
            core.scroll_top()
        };
        self.user_top.set(Some(top));
        self.ask_for_rows();
    }

    /// The first row whose frame reaches below `y`, with the frame's top.
    fn top_row(&self, cv: &UICollectionView, y: f64) -> Option<(usize, f64)> {
        cv.indexPathsForVisibleItems()
            .iter()
            .filter_map(|p| {
                let frame = cv.layoutAttributesForItemAtIndexPath(&p)?.frame();
                (frame.origin.y + frame.size.height > y).then(|| (p.item().max(0) as usize, frame.origin.y))
            })
            .min_by_key(|(i, _)| *i)
    }

    fn report_selection(&self, cv: &UICollectionView, cursor: Option<RowId>) {
        if self.programmatic.get() > 0 {
            return;
        }
        let mut indices: Vec<usize> = cv
            .indexPathsForSelectedItems()
            .map(|paths| paths.iter().filter_map(|p| usize::try_from(p.item()).ok()).collect())
            .unwrap_or_default();
        indices.sort_unstable();
        let rows: Vec<RowId> = {
            let snap = self.snap.borrow();
            indices.iter().filter_map(|i| snap.ids.get(*i).copied()).collect()
        };
        self.send(RowsSelected { rows, cursor });
    }

    /// The menu of the row view under `point` (collection view coordinates) in the item at
    /// `path`, asked of the view's own interaction delegate.
    fn menu(
        &self,
        cv: &UICollectionView,
        path: &NSIndexPath,
        point: CGPoint,
    ) -> Option<Retained<UIContextMenuConfiguration>> {
        let row = self.row_at(path)?;
        let cell = cv.cellForItemAtIndexPath(path)?;
        let at = cell.convertPoint_fromView(point, Some(cv));
        let mut view = cell.hitTest_withEvent(at, None);
        let menus = self.menus.borrow();
        let menus = menus.get(&row)?;
        while let Some(v) = view {
            if let Some(m) = menus.iter().find(|m| m.view.load().is_some_and(|mv| std::ptr::eq(&*mv, &*v))) {
                let delegate = m.interaction.delegate()?;
                let location = v.convertPoint_fromView(point, Some(cv));
                return unsafe {
                    msg_send![&*delegate, contextMenuInteraction: &*m.interaction, configurationForMenuAtLocation: location]
                };
            }
            if std::ptr::eq(&*v, cell.as_ref()) {
                break;
            }
            view = v.superview();
        }
        None
    }

    /// Takes the context menu interactions off `row`'s views and keeps them for the collection
    /// view's own menu.
    fn adopt_menus(&self, row: RowId) {
        let Some(view) = self.rows.borrow().get(&row).cloned() else {
            self.menus.borrow_mut().remove(&row);
            return;
        };
        let mut found = Vec::new();
        collect_menus(&view, &mut found);
        let mut menus = self.menus.borrow_mut();
        let kept = menus.entry(row).or_default();
        kept.retain(|m| m.view.load().is_some());
        for (view, interaction) in found {
            view.removeInteraction(ProtocolObject::from_ref(&*interaction));
            kept.retain(|m| !m.view.load().is_some_and(|v| std::ptr::eq(&*v, &*view)));
            kept.push(RowMenu { view: objc2::rc::Weak::from_retained(&view), interaction });
        }
    }
}

fn collect_menus(view: &UIView, out: &mut Vec<(Retained<UIView>, Retained<UIContextMenuInteraction>)>) {
    for interaction in view.interactions().iter() {
        let object: &AnyObject = interaction.as_ref();
        if let Some(menu) = object.downcast_ref::<UIContextMenuInteraction>() {
            out.push((objc2::Message::retain(view), objc2::Message::retain(menu)));
        }
    }
    for child in view.subviews().iter() {
        collect_menus(&child, out);
    }
}

/// Asks the window `view` is in to lay its content out again on the next pass.
fn relayout(view: &UIView) {
    let mut at = view.superview();
    while let Some(v) = at {
        if v.downcast_ref::<NdRootView>().is_some() {
            v.setNeedsLayout();
            return;
        }
        at = v.superview();
    }
}

/// The texts a view's subtree shows, in order: what its leaf views read to assistive tech.
fn texts_of(view: &UIView, out: &mut Vec<String>) {
    let children = view.subviews();
    if children.is_empty() {
        if let Some(label) = view.accessibilityLabel(view.mtm()) {
            let label = label.to_string();
            if !label.is_empty() {
                out.push(label);
            }
        }
        return;
    }
    for child in children.iter() {
        texts_of(&child, out);
    }
}

pub struct CellIvars {
    shared: RefCell<Weak<Shared>>,
    row: Cell<Option<RowId>>,
    /// The model's height for the row; zero lets the cell size itself (a table's text cells).
    height: Cell<f64>,
    expanded: Cell<bool>,
    host: RefCell<Option<Retained<NdLayerView>>>,
}

define_class!(
    // SAFETY: UICollectionViewListCell may be subclassed; every override calls super.
    #[unsafe(super(UICollectionViewListCell, UICollectionViewCell, objc2_ui_kit::UICollectionReusableView, UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CellIvars]
    pub struct NdListCell;

    impl NdListCell {
        #[unsafe(method_id(initWithFrame:))]
        fn init_with_frame(this: objc2::rc::Allocated<Self>, frame: CGRect) -> Option<Retained<Self>> {
            let this = this.set_ivars(CellIvars {
                shared: RefCell::new(Weak::new()),
                row: Cell::new(None),
                height: Cell::new(0.),
                expanded: Cell::new(false),
                host: RefCell::new(None),
            });
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        // The model sizes the row; the content view has no constraints to fit.
        #[unsafe(method_id(preferredLayoutAttributesFittingAttributes:))]
        fn preferred(&self, attributes: &UICollectionViewLayoutAttributes) -> Retained<UICollectionViewLayoutAttributes> {
            let height = self.ivars().height.get();
            if height > 0. {
                let fitted: Retained<UICollectionViewLayoutAttributes> = unsafe { msg_send![attributes, copy] };
                let mut frame = fitted.frame();
                frame.size.height = height;
                fitted.setFrame(frame);
                fitted
            } else {
                let fitted: Retained<UICollectionViewLayoutAttributes> =
                    unsafe { msg_send![super(self), preferredLayoutAttributesFittingAttributes: attributes] };
                if let (Some(shared), Some(row)) = (self.ivars().shared.borrow().upgrade(), self.ivars().row.get())
                    && shared.is_table()
                {
                    shared.handle.0.borrow_mut().report_height(row, fitted.frame().size.height);
                }
                fitted
            }
        }

        // The outline accessory turns with the state's `expanded`, which only a section
        // snapshot sets; the model's tree rows carry their own.
        #[unsafe(method_id(configurationState))]
        fn configuration_state(&self) -> Retained<UICellConfigurationState> {
            let state: Retained<UICellConfigurationState> = unsafe { msg_send![super(self), configurationState] };
            state.setExpanded(self.ivars().expanded.get());
            state
        }

        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            let (Some(shared), Some(row)) = (self.ivars().shared.borrow().upgrade(), self.ivars().row.get()) else {
                return;
            };
            shared.cell_width(row, self.contentView().bounds().size.width);
        }

        #[unsafe(method(prepareForReuse))]
        fn prepare_for_reuse(&self) {
            let _: () = unsafe { msg_send![super(self), prepareForReuse] };
            self.ivars().row.set(None);
            if let Some(host) = self.ivars().host.borrow().as_ref() {
                for child in host.subviews().iter() {
                    child.removeFromSuperview();
                }
            }
        }
    }
);

impl NdListCell {
    /// The view the row's content goes in, filling the content view.
    fn host(&self) -> Retained<NdLayerView> {
        if let Some(host) = self.ivars().host.borrow().as_ref() {
            return host.clone();
        }
        let content = self.contentView();
        let host = NdLayerView::new(self.mtm(), &ViewLook::default());
        host.setFrame(content.bounds());
        host.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
        content.addSubview(&host);
        *self.ivars().host.borrow_mut() = Some(host.clone());
        host
    }

    /// Shows `row`: its height, depth and disclosure, and its view once it is rendered.
    fn show(&self, shared: &Rc<Shared>, row: RowId, height: f64, meta: RowMeta) {
        let ivars = self.ivars();
        *ivars.shared.borrow_mut() = Rc::downgrade(shared);
        let same = ivars.row.replace(Some(row)) == Some(row);
        let table = shared.is_table();
        let height = if table { 0. } else { height.max(1.) };
        let resized = (ivars.height.replace(height) - height).abs() > 0.01;
        ivars.expanded.set(meta.expanded);
        if *shared.kind.borrow() == ListKind::Tree {
            self.setIndentationLevel(meta.depth as NSInteger);
            let accessories: Vec<Retained<UICellAccessory>> = if meta.expandable {
                let disclosure = UICellAccessoryOutlineDisclosure::new(self.mtm());
                let weak = Rc::downgrade(shared);
                let expanded = meta.expanded;
                let handler = RcBlock::new(move || {
                    if let Some(shared) = weak.upgrade() {
                        shared.send(RowDisclosed { row, expanded: !expanded });
                    }
                });
                disclosure.setActionHandler(Some(&handler));
                vec![Retained::into_super(disclosure)]
            } else {
                Vec::new()
            };
            self.setAccessories(&NSArray::from_retained_slice(&accessories));
            self.setNeedsUpdateConfiguration();
        }
        if table {
            self.show_texts(shared, row);
        }
        self.fill(shared);
        if same && resized {
            self.invalidateIntrinsicContentSize();
        }
    }

    /// The row's view in the host, or nothing while the row is not rendered.
    fn fill(&self, shared: &Shared) {
        let host = self.host();
        let Some(row) = self.ivars().row.get() else { return };
        if shared.is_table() {
            host.setHidden(true);
            return;
        }
        host.setHidden(false);
        let view = shared.rows.borrow().get(&row).cloned();
        for child in host.subviews().iter() {
            if view.as_ref().is_none_or(|v| !std::ptr::eq(&**v, &*child)) {
                child.removeFromSuperview();
            }
        }
        if let Some(view) = view
            && view.superview().is_none_or(|s| !std::ptr::eq(&*s, host.as_ref()))
        {
            host.addSubview(&view);
        }
    }

    /// A table row: the first column's text, the others' as secondary text.
    fn show_texts(&self, shared: &Shared, row: RowId) {
        let texts = shared.texts.borrow().get(&row).cloned().unwrap_or_default();
        let mtm = self.mtm();
        let config = if texts.len() > 2 {
            UIListContentConfiguration::subtitleCellConfiguration(mtm)
        } else {
            UIListContentConfiguration::valueCellConfiguration(mtm)
        };
        let first = texts.first().cloned().unwrap_or_default();
        config.setText(Some(&NSString::from_str(&first)));
        let rest = texts.get(1..).unwrap_or_default().join(" \u{b7} ");
        config.setSecondaryText((!rest.is_empty()).then(|| NSString::from_str(&rest)).as_deref());
        self.setContentConfiguration(Some(ProtocolObject::from_ref(&*config)));
    }
}

pub struct DelegateIvars {
    shared: Rc<Shared>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    pub struct NdListDelegate;

    unsafe impl NSObjectProtocol for NdListDelegate {}

    unsafe impl UIScrollViewDelegate for NdListDelegate {
        #[unsafe(method(scrollViewDidScroll:))]
        fn did_scroll(&self, scroll: &UIScrollView) {
            let shared = &self.ivars().shared;
            if shared.programmatic.get() > 0 {
                return;
            }
            if let Some(cv) = scroll.downcast_ref::<UICollectionView>() {
                shared.user_scrolled(cv);
            }
        }
    }

    unsafe impl UICollectionViewDelegate for NdListDelegate {
        #[unsafe(method(collectionView:shouldSelectItemAtIndexPath:))]
        fn should_select(&self, _cv: &UICollectionView, path: &NSIndexPath) -> bool {
            let shared = &self.ivars().shared;
            shared.selection.get() != Selection::None
                && shared.row_at(path).is_none_or(|row| !shared.unselectable.borrow().contains(&row))
        }

        #[unsafe(method(collectionView:didSelectItemAtIndexPath:))]
        fn did_select(&self, cv: &UICollectionView, path: &NSIndexPath) {
            let shared = &self.ivars().shared;
            shared.report_selection(cv, shared.row_at(path));
        }

        #[unsafe(method(collectionView:didDeselectItemAtIndexPath:))]
        fn did_deselect(&self, cv: &UICollectionView, _path: &NSIndexPath) {
            let shared = &self.ivars().shared;
            shared.report_selection(cv, None);
        }

        // A tap on a row is its activation, what a double click is on macOS; UIKit calls this
        // after the selection, whether or not the row could be selected.
        #[unsafe(method(collectionView:performPrimaryActionForItemAtIndexPath:))]
        fn primary_action(&self, _cv: &UICollectionView, path: &NSIndexPath) {
            let shared = &self.ivars().shared;
            if let Some(row) = shared.row_at(path) {
                shared.send(RowActivated(row));
            }
        }

        #[unsafe(method_id(collectionView:contextMenuConfigurationForItemsAtIndexPaths:point:))]
        fn menu(
            &self,
            cv: &UICollectionView,
            paths: &NSArray<NSIndexPath>,
            point: CGPoint,
        ) -> Option<Retained<UIContextMenuConfiguration>> {
            paths.firstObject().and_then(|path| self.ivars().shared.menu(cv, &path, point))
        }
    }
);

/// How a list lays out, from its kind, its style and whether it sits in a sidebar.
fn appearance(props: &ListProps, sidebar: bool) -> UICollectionLayoutListAppearance {
    match (props.inset, sidebar) {
        (true, true) => UICollectionLayoutListAppearance::Sidebar,
        (false, true) => UICollectionLayoutListAppearance::SidebarPlain,
        (true, false) => UICollectionLayoutListAppearance::InsetGrouped,
        (false, false) => UICollectionLayoutListAppearance::Plain,
    }
}

fn list_layout(
    mtm: MainThreadMarker,
    shared: &Rc<Shared>,
    appearance: UICollectionLayoutListAppearance,
) -> Retained<UICollectionViewCompositionalLayout> {
    let config = UICollectionLayoutListConfiguration::initWithAppearance(
        UICollectionLayoutListConfiguration::alloc(mtm),
        appearance,
    );
    // The list draws on the background of the view it sits in, as nd's own content does.
    config.setBackgroundColor(Some(&UIColor::clearColor()));
    swipe::install(&config, shared);
    UICollectionViewCompositionalLayout::layoutWithListConfiguration(&config)
}

/// Fixed-size cells in as many lanes as fit, the gap between them: the model's own lane rule.
fn grid_layout(mtm: MainThreadMarker, handle: &ListHandle) -> Retained<UICollectionViewCompositionalLayout> {
    let handle = handle.clone();
    let provider =
        RcBlock::new(move |_section: NSInteger, _env: NonNull<ProtocolObject<dyn NSCollectionLayoutEnvironment>>| {
            let g = handle.0.borrow().grid().unwrap_or(nd_virtual::GridSpec {
                item_width: 100.,
                item_height: 100.,
                gap: 8.,
            });
            let item_size = NSCollectionLayoutSize::sizeWithWidthDimension_heightDimension(
                &NSCollectionLayoutDimension::absoluteDimension(g.item_width, mtm),
                &NSCollectionLayoutDimension::absoluteDimension(g.item_height, mtm),
            );
            let item = NSCollectionLayoutItem::itemWithLayoutSize(&item_size);
            let group_size = NSCollectionLayoutSize::sizeWithWidthDimension_heightDimension(
                &NSCollectionLayoutDimension::fractionalWidthDimension(1., mtm),
                &NSCollectionLayoutDimension::absoluteDimension(g.item_height, mtm),
            );
            let group = NSCollectionLayoutGroup::horizontalGroupWithLayoutSize_subitems(
                &group_size,
                &NSArray::from_retained_slice(&[item]),
            );
            group.setInterItemSpacing(Some(&NSCollectionLayoutSpacing::fixedSpacing(g.gap, mtm)));
            let section = NSCollectionLayoutSection::sectionWithGroup(&group);
            section.setInterGroupSpacing(g.gap);
            Retained::autorelease_return(section)
        });
    unsafe {
        UICollectionViewCompositionalLayout::initWithSectionProvider(
            UICollectionViewCompositionalLayout::alloc(mtm),
            RcBlock::as_ptr(&provider),
        )
    }
}

type DataSource = UICollectionViewDiffableDataSource<NSNumber, NSNumber>;
type Items = NSDiffableDataSourceSnapshot<NSNumber, NSNumber>;

fn item(row: RowId) -> Retained<NSNumber> {
    NSNumber::new_u64(row.0)
}

pub(crate) struct ListNative {
    collection: Retained<UICollectionView>,
    source: Retained<DataSource>,
    delegate: Retained<NdListDelegate>,
    shared: Rc<Shared>,
    props: ListProps,
    /// The model generation UIKit last saw.
    generation: Option<u64>,
    /// Rows whose measured height changed since the last commit.
    heights_dirty: HashSet<RowId>,
    /// Row root nodes, to their row.
    node_rows: HashMap<NodeId, RowId>,
    size: Size,
    /// The list sits in a sidebar, from the backend at the last commit.
    sidebar: bool,
}

impl ListNative {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &ListProps) -> Self {
        let shared = Rc::new(Shared {
            mtm,
            kind: RefCell::new(props.kind.clone()),
            handle: props.handle.clone(),
            snap: RefCell::default(),
            collection: OnceCell::new(),
            rows: RefCell::default(),
            actions: RefCell::default(),
            unselectable: RefCell::default(),
            widths: RefCell::default(),
            texts: RefCell::default(),
            menus: RefCell::default(),
            emit,
            wake,
            programmatic: Cell::new(0),
            user_top: Cell::new(None),
            asked: RefCell::default(),
            edges: Cell::new((false, false)),
            selection: Cell::new(props.selection),
            relayout: Cell::new(false),
            laid: RefCell::default(),
        });
        let layout = match props.kind {
            ListKind::Grid => grid_layout(mtm, &props.handle),
            _ => list_layout(mtm, &shared, appearance(props, false)),
        };
        let collection =
            UICollectionView::initWithFrame_collectionViewLayout(UICollectionView::alloc(mtm), CGRect::ZERO, &layout);
        let _ = shared.collection.set(objc2::rc::Weak::from_retained(&collection));
        // The window's content already sits inside the safe area.
        collection.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
        collection.setBackgroundColor(Some(&UIColor::clearColor()));
        collection.setSelfSizingInvalidation(UICollectionViewSelfSizingInvalidation::Enabled);
        collection.setAllowsMultipleSelection(props.selection == Selection::Multiple);
        unsafe {
            collection.registerClass_forCellWithReuseIdentifier(Some(NdListCell::class()), &NSString::from_str(CELL))
        };
        let weak = Rc::downgrade(&shared);
        let provider = RcBlock::new(
            move |cv: NonNull<UICollectionView>, path: NonNull<NSIndexPath>, _item: NonNull<AnyObject>| {
                let Some(shared) = weak.upgrade() else { return std::ptr::null_mut() };
                // SAFETY: UIKit passes live objects for the duration of the call.
                let (cv, path) = unsafe { (cv.as_ref(), path.as_ref()) };
                Retained::autorelease_return(shared.cell(cv, path))
            },
        );
        let source = unsafe {
            DataSource::initWithCollectionView_cellProvider(
                DataSource::alloc(mtm),
                &collection,
                RcBlock::as_ptr(&provider),
            )
        };
        let delegate = NdListDelegate::alloc(mtm).set_ivars(DelegateIvars { shared: shared.clone() });
        let delegate: Retained<NdListDelegate> = unsafe { msg_send![super(delegate), init] };
        unsafe { collection.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        Self {
            collection,
            source,
            delegate,
            shared,
            props: props.clone(),
            generation: None,
            heights_dirty: HashSet::new(),
            node_rows: HashMap::new(),
            size: Size::default(),
            sidebar: false,
        }
    }

    pub fn view(&self) -> &UIView {
        &self.collection
    }

    /// The collection view, for tests and automation.
    pub fn collection(&self) -> &UICollectionView {
        &self.collection
    }

    pub fn update(&mut self, props: &ListProps) {
        let old = std::mem::replace(&mut self.props, props.clone());
        *self.shared.kind.borrow_mut() = props.kind.clone();
        self.shared.selection.set(props.selection);
        self.collection.setAllowsMultipleSelection(props.selection == Selection::Multiple);
        if old.inset != props.inset && props.kind != ListKind::Grid {
            self.set_layout();
        }
        if old.kind != props.kind {
            if props.kind == ListKind::Grid {
                self.collection.setCollectionViewLayout(&grid_layout(self.shared.mtm, &props.handle));
            } else {
                self.set_layout();
            }
            self.generation = None;
        }
        if old.selected != props.selected || old.selection != props.selection {
            self.select();
        }
    }

    fn set_layout(&self) {
        let layout = list_layout(self.shared.mtm, &self.shared, appearance(&self.props, self.sidebar));
        self.shared.programmatic(|| self.collection.setCollectionViewLayout(&layout));
    }

    /// Whether the list sits in a scaffold's sidebar, which lays it out as the sidebar's list.
    pub fn set_sidebar(&mut self, sidebar: bool) {
        if self.sidebar != sidebar {
            self.sidebar = sidebar;
            if self.props.kind != ListKind::Grid {
                self.set_layout();
            }
        }
    }

    fn select(&self) {
        let snap = self.shared.snap.borrow();
        let wanted: HashSet<usize> = self.props.selected.iter().filter_map(|r| snap.index.get(r).copied()).collect();
        drop(snap);
        let current: HashSet<usize> = self
            .collection
            .indexPathsForSelectedItems()
            .map(|paths| paths.iter().filter_map(|p| usize::try_from(p.item()).ok()).collect())
            .unwrap_or_default();
        if current == wanted {
            return;
        }
        self.shared.programmatic(|| {
            for i in current.difference(&wanted) {
                let path = NSIndexPath::indexPathForItem_inSection(*i as NSInteger, 0);
                self.collection.deselectItemAtIndexPath_animated(&path, false);
            }
            for i in wanted.difference(&current) {
                let path = NSIndexPath::indexPathForItem_inSection(*i as NSInteger, 0);
                self.collection.selectItemAtIndexPath_animated_scrollPosition(
                    Some(&path),
                    false,
                    UICollectionViewScrollPosition::None,
                );
            }
        });
    }

    /// A row the owner rendered: its root node and view. Lands in its cell if UIKit already
    /// shows that row.
    pub fn attach_row(&mut self, node: NodeId, row: RowId, view: &UIView) {
        self.node_rows.insert(node, row);
        self.shared.rows.borrow_mut().insert(row, objc2::Message::retain(view));
        self.heights_dirty.insert(row);
        self.shared.show_row(row);
    }

    pub fn detach_row(&mut self, node: NodeId) {
        let Some(row) = self.node_rows.remove(&node) else { return };
        self.shared.actions.borrow_mut().remove(&row);
        self.shared.unselectable.borrow_mut().remove(&row);
        self.shared.menus.borrow_mut().remove(&row);
        self.shared.laid.borrow_mut().remove(&row);
        if let Some(view) = self.shared.rows.borrow_mut().remove(&row) {
            view.removeFromSuperview();
        }
    }

    pub fn is_row(&self, node: NodeId) -> bool {
        self.node_rows.contains_key(&node)
    }

    pub fn set_row_tag(&mut self, tag: &nd_virtual::RowTag) {
        let mut map = self.shared.actions.borrow_mut();
        match tag.actions.clone() {
            Some(a) => map.insert(tag.row, a),
            None => map.remove(&tag.row),
        };
        let mut unselectable = self.shared.unselectable.borrow_mut();
        if tag.selectable {
            unselectable.remove(&tag.row);
        } else {
            unselectable.insert(tag.row);
        }
    }

    /// Titles of the swipe actions the list shows for its `row`th row on one edge.
    pub fn row_action_titles(&self, row: usize, leading: bool) -> Vec<String> {
        let Some(id) = self.shared.snap.borrow().ids.get(row).copied() else { return Vec::new() };
        swipe::configuration(&self.shared, id, leading)
            .map(|c| c.actions().iter().filter_map(|a| a.title()).map(|t| t.to_string()).collect())
            .unwrap_or_default()
    }

    /// The width a row lays out at: its cell's content width once a cell has shown it, else the
    /// list's width less what the appearance insets cells by.
    pub fn boundary_width(&self, node: NodeId) -> Option<f32> {
        let row = *self.node_rows.get(&node)?;
        if let Some(g) = (self.props.kind == ListKind::Grid).then(|| self.props.handle.0.borrow().grid()).flatten() {
            return Some(g.item_width as f32);
        }
        if let Some(w) = self.shared.widths.borrow().get(&row) {
            return Some((*w as f32).max(1.));
        }
        let width = self.collection.bounds().size.width;
        let inset = matches!(
            appearance(&self.props, self.sidebar),
            UICollectionLayoutListAppearance::InsetGrouped | UICollectionLayoutListAppearance::Sidebar
        );
        let margins = self.collection.layoutMargins();
        let width = if inset { width - margins.left - margins.right } else { width };
        let width = if width > 0. { width } else { f64::from(self.size.width) };
        Some((width as f32).max(1.))
    }

    /// A row's frame: its measured height goes to the model, its view sits at its cell's origin.
    pub fn set_row_frame(&mut self, node: NodeId, frame: Rect) {
        let Some(&row) = self.node_rows.get(&node) else { return };
        if self.props.kind != ListKind::Grid
            && !self.shared.is_table()
            && self.props.handle.0.borrow_mut().report_height(row, f64::from(frame.size.height))
        {
            self.heights_dirty.insert(row);
        }
        self.shared.laid.borrow_mut().insert(row, frame.size.width);
        let rows = self.shared.rows.borrow();
        let Some(view) = rows.get(&row) else { return };
        crate::views::place(view, crate::views::cg_rect(Rect::new(0., 0., frame.size.width, frame.size.height)));
    }

    pub fn set_frame(&mut self, frame: Rect) {
        // A new size moves the content offset, and that is not the user scrolling.
        self.shared.programmatic(|| crate::views::place(&self.collection, crate::views::cg_rect(frame)));
        self.size = frame.size;
    }

    /// Applies what changed since the last commit: the rows as a diffable snapshot, the heights
    /// that changed as reconfigured items, then the offset the model's anchor asks for. Returns
    /// true when rows need laying out again (a cell gives them a new width).
    pub fn commit(&mut self) -> bool {
        let shared = self.shared.clone();
        let bounds = self.collection.bounds().size;
        self.props.handle.0.borrow_mut().set_viewport(bounds.width, bounds.height.max(0.));
        let generation = self.props.handle.0.borrow().generation();
        shared.programmatic(|| {
            if self.generation != Some(generation) {
                self.generation = Some(generation);
                let next = Snapshot::read(&self.props.handle.0.borrow());
                let old_ids = std::mem::take(&mut shared.snap.borrow_mut().ids);
                let diff = diff_rows(&old_ids, &next.ids);
                *shared.snap.borrow_mut() = next;
                let items = Items::new();
                items.appendSectionsWithIdentifiers(&NSArray::from_retained_slice(&[NSNumber::new_u64(0)]));
                let ids: Vec<Retained<NSNumber>> = shared.snap.borrow().ids.iter().map(|r| item(*r)).collect();
                items.appendItemsWithIdentifiers(&NSArray::from_retained_slice(&ids));
                if old_ids.is_empty() || diff.removed.len() + diff.inserted.len() > 2000 {
                    self.source.applySnapshotUsingReloadData(&items);
                } else {
                    // Rows that stayed may have a new height or depth too.
                    let stayed = self.visible_rows();
                    items.reconfigureItemsWithIdentifiers(&NSArray::from_retained_slice(&stayed));
                    self.source.applySnapshot_animatingDifferences(&items, !diff.is_empty());
                }
                self.heights_dirty.clear();
                self.select();
            } else if !self.heights_dirty.is_empty() {
                let mut changed = Vec::new();
                {
                    let core = self.props.handle.0.borrow();
                    let mut snap = shared.snap.borrow_mut();
                    for row in self.heights_dirty.drain() {
                        if let (Some(&i), Some(ci)) = (snap.index.get(&row), core.index_of(row)) {
                            let h = core.height(ci);
                            if (snap.heights[i] - h).abs() > 0.01 {
                                snap.heights[i] = h;
                                changed.push(item(row));
                            }
                        }
                    }
                }
                if !changed.is_empty() {
                    let items = self.source.snapshot();
                    items.reconfigureItemsWithIdentifiers(&NSArray::from_retained_slice(&changed));
                    self.source.applySnapshot_animatingDifferences(&items, false);
                }
            }
            self.refresh_tables();
            let rendered: Vec<RowId> = shared.rows.borrow().keys().copied().collect();
            for row in rendered {
                shared.adopt_menus(row);
            }
            self.collection.layoutIfNeeded();
            self.place();
        });
        shared.ask_for_rows();
        shared.relayout.replace(false)
    }

    /// The rows of the items on screen, as identifiers.
    fn visible_rows(&self) -> Vec<Retained<NSNumber>> {
        let snap = self.shared.snap.borrow();
        self.collection
            .indexPathsForVisibleItems()
            .iter()
            .filter_map(|p| snap.ids.get(usize::try_from(p.item()).ok()?).copied())
            .map(item)
            .collect()
    }

    /// A table's rendered rows whose column texts changed show them.
    fn refresh_tables(&self) {
        if !self.shared.is_table() {
            return;
        }
        let rows: Vec<(RowId, Retained<UIView>)> =
            self.shared.rows.borrow().iter().map(|(r, v)| (*r, v.clone())).collect();
        let mut changed = Vec::new();
        for (row, view) in rows {
            let texts: Vec<String> = view
                .subviews()
                .iter()
                .map(|column| {
                    let mut parts = Vec::new();
                    texts_of(&column, &mut parts);
                    parts.join(" ")
                })
                .collect();
            if self.shared.texts.borrow().get(&row) != Some(&texts) {
                self.shared.texts.borrow_mut().insert(row, texts);
                if self.shared.snap.borrow().index.contains_key(&row) {
                    changed.push(item(row));
                }
            }
        }
        if !changed.is_empty() {
            let items = self.source.snapshot();
            items.reconfigureItemsWithIdentifiers(&NSArray::from_retained_slice(&changed));
            self.source.applySnapshot_animatingDifferences(&items, false);
        }
    }

    /// Lays the model out and moves the content offset to it, unless the user's own scroll put
    /// it there. The model's position is a row and an offset into it, which is where that row's
    /// cell sits now, whatever UIKit sized the rows above it at.
    fn place(&self) {
        let layout = self.props.handle.0.borrow_mut().layout();
        let following = self.props.handle.0.borrow().following();
        let shared = &self.shared;
        let model_moved = match shared.user_top.take() {
            Some(user) => (user - layout.scroll_top).abs() > 0.25,
            None => true,
        };
        if !model_moved {
            shared.user_top.set(Some(layout.scroll_top));
            return;
        }
        let cv = &self.collection;
        let inset = cv.adjustedContentInset();
        let lo = -inset.top;
        let hi = (cv.contentSize().height + inset.bottom - cv.bounds().size.height).max(lo);
        let target = if following || (layout.at_end && !layout.at_start) {
            hi
        } else if layout.at_start {
            lo
        } else {
            match layout.visible.first() {
                Some(p) => {
                    let path = NSIndexPath::indexPathForItem_inSection(p.index as NSInteger, 0);
                    match cv.layoutAttributesForItemAtIndexPath(&path) {
                        Some(a) => a.frame().origin.y - p.y - inset.top,
                        None => layout.scroll_top - inset.top,
                    }
                }
                None => layout.scroll_top - inset.top,
            }
        };
        let target = target.clamp(lo, hi);
        let offset = cv.contentOffset();
        if (offset.y - target).abs() > 0.25 {
            cv.setContentOffset(CGPoint::new(offset.x, target));
        }
    }
}

impl Drop for ListNative {
    fn drop(&mut self) {
        unsafe { self.collection.setDelegate(None) };
        let _ = &self.delegate;
    }
}
