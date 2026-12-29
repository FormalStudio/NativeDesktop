//! `source_tree()` / `source_list()` as the iOS sidebar: a `UICollectionView` on a list layout in
//! the `.sidebar` appearance, so selection, row metrics, section headers, disclosure, swipe and
//! the material behind it are the system's.
//!
//! Each section node starts a collection section whose first item is its header
//! (`sidebarHeaderConfiguration`, with the header disclosure that folds it); rows before the first
//! section form a section of their own with no header. Rows are `sidebarCellConfiguration` cells:
//! the icon is the SF Symbol nd's icon maps to, the caption the secondary text, the badge a label
//! accessory, children an outline disclosure at the row's indentation level. A busy row shows a
//! spinner accessory, a row's actions are its trailing swipe actions.
//!
//! The data source answers from the props it was last given (3.13: no app code in a data
//! source). Expansion and selection are the app's: a disclosure tap reports [`SourceExpanded`] or
//! [`SourceCollapsed`] and a tap reports [`SourceSelected`], and the list shows what the app feeds
//! back. Programmatic selection never reports.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use nd_components::{
    SOURCE_DIMMED, SourceActionClicked, SourceCollapsed, SourceExpanded, SourceIndex, SourceMenuRequested, SourceNode,
    SourceSelected, SourceTreeProps,
};
use nd_core::Size;
use nd_ui::events::Emit;
use nd_ui::prelude::SharedString;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{MainThreadMarker, NSArray, NSIndexPath, NSInteger, NSObject, NSString};
use objc2_ui_kit::{
    NSCollectionLayoutEnvironment, NSCollectionLayoutSection, NSDiffableDataSourceSnapshot, NSIndexPathUIKitAdditions,
    UIActivityIndicatorView, UIActivityIndicatorViewStyle, UICellAccessory, UICellAccessoryCustomView,
    UICellAccessoryDisclosureIndicator, UITraitEnvironment, UIUserInterfaceSizeClass,
    UICellAccessoryLabel, UICellAccessoryOutlineDisclosure, UICellAccessoryOutlineDisclosureStyle,
    UICellAccessoryPlacement, UICellConfigurationState, UICollectionLayoutListAppearance,
    UICollectionLayoutListConfiguration, UICollectionLayoutListHeaderMode, UICollectionView, UICollectionViewCell,
    UICollectionViewCompositionalLayout, UICollectionViewDelegate, UICollectionViewDiffableDataSource,
    UICollectionViewListCell, UICollectionViewScrollPosition, UIColor, UIContentUnavailableConfiguration,
    UIContentUnavailableView, UIContextMenuConfiguration, UIContextualAction, UIContextualActionStyle,
    UIListContentConfiguration, UIResponder, UIScrollViewDelegate, UISwipeActionsConfiguration, UIView,
    UIViewAutoresizing,
};

use crate::events::Wake;

const CELL: &str = "nd.source.cell";

/// The section rows before any section node sit in.
const TOP: &str = "\u{1}top";

/// One collection section: its header node, if any, and its rows with their depth.
struct Section {
    id: SharedString,
    header: Option<usize>,
    rows: Vec<(usize, usize)>,
}

/// The props as UIKit was last told about them, with the tree they make.
#[derive(Default)]
struct Model {
    props: Option<SourceTreeProps>,
    index: SourceIndex,
    sections: Vec<Section>,
}

impl Model {
    fn new(props: &SourceTreeProps) -> Self {
        let index = SourceIndex::new(&props.nodes);
        let mut sections: Vec<Section> = Vec::new();
        for (i, depth) in index.visible(&props.nodes) {
            let node = &props.nodes[i];
            if node.section && depth == 0 {
                sections.push(Section { id: node.id.clone(), header: Some(i), rows: Vec::new() });
                continue;
            }
            if sections.is_empty() {
                sections.push(Section { id: TOP.into(), header: None, rows: Vec::new() });
            }
            sections.last_mut().expect("a section").rows.push((i, depth));
        }
        Self { props: Some(props.clone()), index, sections }
    }

    fn props(&self) -> &SourceTreeProps {
        self.props.as_ref().expect("set at creation")
    }

    /// The node at `path` and its depth.
    fn at(&self, section: usize, item: usize) -> Option<(usize, usize)> {
        let s = self.sections.get(section)?;
        match (s.header, item) {
            (Some(h), 0) => Some((h, 0)),
            (Some(_), i) => s.rows.get(i - 1).copied(),
            (None, i) => s.rows.get(i).copied(),
        }
    }

    fn node_at(&self, path: &NSIndexPath) -> Option<&SourceNode> {
        let (i, _) = self.at(usize::try_from(path.section()).ok()?, usize::try_from(path.item()).ok()?)?;
        self.props().nodes.get(i)
    }

    fn path_of(&self, id: &str) -> Option<Retained<NSIndexPath>> {
        let i = *self.index.by_id.get(id)?;
        self.sections.iter().enumerate().find_map(|(s, section)| {
            let offset = usize::from(section.header.is_some());
            let item = if section.header == Some(i) {
                Some(0)
            } else {
                section.rows.iter().position(|(r, _)| *r == i).map(|p| p + offset)
            }?;
            Some(NSIndexPath::indexPathForItem_inSection(item as NSInteger, s as NSInteger))
        })
    }
}

pub(crate) struct Shared {
    mtm: MainThreadMarker,
    model: RefCell<Model>,
    emit: Emit,
    wake: Wake,
    /// Above zero while nd drives the collection view; delegate callbacks then report nothing.
    programmatic: Cell<u32>,
    /// The app's rename field, laid over the row being edited.
    editor: RefCell<Option<Retained<UIView>>>,
}

impl Shared {
    fn send<E: 'static>(&self, event: E) {
        self.emit.emit(event);
        self.wake.wake();
    }

    fn programmatic<R>(&self, f: impl FnOnce() -> R) -> R {
        self.programmatic.set(self.programmatic.get() + 1);
        let r = f();
        self.programmatic.set(self.programmatic.get() - 1);
        r
    }

    fn cell(self: &Rc<Self>, cv: &UICollectionView, path: &NSIndexPath) -> Retained<UICollectionViewCell> {
        let cell = cv.dequeueReusableCellWithReuseIdentifier_forIndexPath(&NSString::from_str(CELL), path);
        if let Some(source_cell) = cell.downcast_ref::<NdSourceCell>() {
            self.configure(source_cell, path);
        }
        cell
    }

    fn configure(self: &Rc<Self>, cell: &NdSourceCell, path: &NSIndexPath) {
        let mtm = self.mtm;
        let model = self.model.borrow();
        let Some((i, depth)) = model.at(path.section().max(0) as usize, path.item().max(0) as usize) else { return };
        let props = model.props();
        let node = &props.nodes[i];
        let expandable = node.section || model.index.expandable(&props.nodes, i);
        cell.ivars().expanded.set(node.expanded);
        *cell.ivars().id.borrow_mut() = Some(node.id.clone());

        let compact = compact(cell);
        // `.header()` and `.cell()` take the list's look only from iOS 18; nd supports 15.
        #[allow(deprecated)]
        let config = match (node.section, node.caption.is_some(), compact) {
            (true, _, false) => UIListContentConfiguration::sidebarHeaderConfiguration(mtm),
            (true, _, true) => UIListContentConfiguration::prominentInsetGroupedHeaderConfiguration(mtm),
            (false, true, false) => UIListContentConfiguration::sidebarSubtitleCellConfiguration(mtm),
            (false, true, true) => UIListContentConfiguration::subtitleCellConfiguration(mtm),
            (false, false, false) => UIListContentConfiguration::sidebarCellConfiguration(mtm),
            (false, false, true) => UIListContentConfiguration::cellConfiguration(mtm),
        };
        config.setText(Some(&NSString::from_str(&node.title)));
        if let Some(caption) = &node.caption {
            config.setSecondaryText(Some(&NSString::from_str(caption)));
        }
        if let Some(image) = node.icon.as_ref().and_then(|icon| crate::icons::symbol(icon.lucide())) {
            config.setImage(Some(&image));
        }
        if node.separator {
            config.textProperties().setColor(&UIColor::secondaryLabelColor());
        }
        if node.dims() {
            config.setAlpha(f64::from(SOURCE_DIMMED));
        }
        cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*config)));
        cell.setIndentationLevel(depth as NSInteger);

        let mut accessories: Vec<Retained<UICellAccessory>> = Vec::new();
        if node.busy {
            let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
                UIActivityIndicatorView::alloc(mtm),
                UIActivityIndicatorViewStyle::Medium,
            );
            spinner.startAnimating();
            let accessory = UICellAccessoryCustomView::initWithCustomView_placement(
                UICellAccessoryCustomView::alloc(mtm),
                &spinner,
                UICellAccessoryPlacement::Trailing,
            );
            accessories.push(Retained::into_super(accessory));
        }
        if let Some(badge) = &node.badge {
            let label =
                UICellAccessoryLabel::initWithText(UICellAccessoryLabel::alloc(mtm), &NSString::from_str(badge));
            accessories.push(Retained::into_super(label));
        }
        if expandable {
            let disclosure = UICellAccessoryOutlineDisclosure::new(mtm);
            disclosure.setStyle(if node.section {
                UICellAccessoryOutlineDisclosureStyle::Header
            } else {
                UICellAccessoryOutlineDisclosureStyle::Cell
            });
            let weak = Rc::downgrade(self);
            let (id, expanded) = (node.id.clone(), node.expanded);
            let handler = RcBlock::new(move || {
                let Some(shared) = weak.upgrade() else { return };
                if expanded {
                    shared.send(SourceCollapsed { id: id.clone() });
                } else {
                    shared.send(SourceExpanded { id: id.clone() });
                }
            });
            disclosure.setActionHandler(Some(&handler));
            accessories.push(Retained::into_super(disclosure));
        } else if compact && node.selectable && !node.separator {
            accessories.push(Retained::into_super(UICellAccessoryDisclosureIndicator::new(mtm)));
        }
        cell.setAccessories(&NSArray::from_retained_slice(&accessories));
        cell.setNeedsUpdateConfiguration();

        let editing = props.editing.as_ref() == Some(&node.id);
        let editor = self.editor.borrow().clone();
        match editor {
            Some(editor) if editing => {
                let content = cell.contentView();
                editor.setFrame(content.bounds());
                editor.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
                content.addSubview(&editor);
            }
            Some(editor) if editor.superview().is_some_and(|s| std::ptr::eq(&*s, &*cell.contentView())) => {
                editor.removeFromSuperview();
            }
            _ => {}
        }
    }

    /// The app's menu for the row at `path`, when the tree has row menus.
    fn menu(
        &self,
        cv: &UICollectionView,
        path: &NSIndexPath,
        point: CGPoint,
    ) -> Option<Retained<UIContextMenuConfiguration>> {
        let id = {
            let model = self.model.borrow();
            let node = model.node_at(path)?;
            (model.props().row_menus && !node.section).then(|| node.id.clone())?
        };
        let node = self.emit.node();
        let offset = cv.contentOffset();
        let (x, y) = ((point.x - offset.x) as f32, (point.y - offset.y) as f32);
        crate::services::ask_menu(self.mtm, node, || self.emit.emit(SourceMenuRequested { node, id, x, y }))
    }

    /// The trailing swipe actions of the row at `path`: the node's actions from the catalog.
    fn swipe(self: &Rc<Self>, path: &NSIndexPath) -> Option<Retained<UISwipeActionsConfiguration>> {
        let model = self.model.borrow();
        let node = model.node_at(path)?;
        let props = model.props();
        let actions: Vec<Retained<UIContextualAction>> = node
            .actions
            .iter()
            .filter_map(|id| props.actions.iter().find(|a| a.id == *id))
            .map(|a| {
                let weak: Weak<Shared> = Rc::downgrade(self);
                let (row, action) = (node.id.clone(), a.id.clone());
                let handler = RcBlock::new(
                    move |_: NonNull<UIContextualAction>,
                          _: NonNull<UIView>,
                          done: NonNull<block2::DynBlock<dyn Fn(Bool)>>| {
                        if let Some(shared) = weak.upgrade() {
                            shared.send(SourceActionClicked { id: row.clone(), action: action.clone() });
                        }
                        // SAFETY: UIKit passes a live completion block for the duration of the call.
                        unsafe { done.as_ref() }.call((Bool::YES,));
                    },
                );
                let style =
                    if a.destructive { UIContextualActionStyle::Destructive } else { UIContextualActionStyle::Normal };
                let title = a.accessible_label();
                let ui = unsafe {
                    UIContextualAction::contextualActionWithStyle_title_handler(
                        style,
                        Some(&NSString::from_str(&title)),
                        RcBlock::as_ptr(&handler),
                        self.mtm,
                    )
                };
                if a.label.is_none()
                    && let Some(image) = crate::icons::symbol(a.icon.lucide())
                {
                    ui.setImage(Some(&image));
                }
                ui
            })
            .collect();
        if actions.is_empty() {
            return None;
        }
        let config =
            UISwipeActionsConfiguration::configurationWithActions(&NSArray::from_retained_slice(&actions), self.mtm);
        config.setPerformsFirstActionWithFullSwipe(false);
        Some(config)
    }
}

pub struct CellIvars {
    expanded: Cell<bool>,
    id: RefCell<Option<SharedString>>,
}

define_class!(
    // SAFETY: UICollectionViewListCell may be subclassed; every override calls super.
    #[unsafe(super(UICollectionViewListCell, UICollectionViewCell, objc2_ui_kit::UICollectionReusableView, UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CellIvars]
    pub struct NdSourceCell;

    impl NdSourceCell {
        #[unsafe(method_id(initWithFrame:))]
        fn init_with_frame(this: objc2::rc::Allocated<Self>, frame: CGRect) -> Option<Retained<Self>> {
            let this = this.set_ivars(CellIvars { expanded: Cell::new(false), id: RefCell::new(None) });
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        // The outline accessory turns with the state's `expanded`, which only a section
        // snapshot sets; the app's nodes carry their own.
        #[unsafe(method_id(configurationState))]
        fn configuration_state(&self) -> Retained<UICellConfigurationState> {
            let state: Retained<UICellConfigurationState> = unsafe { msg_send![super(self), configurationState] };
            state.setExpanded(self.ivars().expanded.get());
            state
        }
    }
);

pub struct DelegateIvars {
    shared: Rc<Shared>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    pub struct NdSourceDelegate;

    unsafe impl NSObjectProtocol for NdSourceDelegate {}
    unsafe impl UIScrollViewDelegate for NdSourceDelegate {}

    unsafe impl UICollectionViewDelegate for NdSourceDelegate {
        #[unsafe(method(collectionView:shouldSelectItemAtIndexPath:))]
        fn should_select(&self, _cv: &UICollectionView, path: &NSIndexPath) -> bool {
            let model = self.ivars().shared.model.borrow();
            model.node_at(path).is_some_and(|n| n.selectable && !n.section && !n.separator)
        }

        #[unsafe(method(collectionView:didSelectItemAtIndexPath:))]
        fn did_select(&self, cv: &UICollectionView, path: &NSIndexPath) {
            let shared = &self.ivars().shared;
            if shared.programmatic.get() > 0 {
                return;
            }
            let id = shared.model.borrow().node_at(path).map(|n| n.id.clone());
            if let Some(id) = id {
                shared.send(SourceSelected { id });
                crate::scaffold::show_content(cv);
                // A row that pushes keeps no selection once the screen it opened is gone.
                if crate::scaffold::in_one_stack(cv) {
                    cv.deselectItemAtIndexPath_animated(path, true);
                }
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

/// The list is the screen a one-stack split shows first, not a sidebar beside the content.
fn compact(view: &UIView) -> bool {
    let class = unsafe { view.traitCollection().horizontalSizeClass() };
    class == UIUserInterfaceSizeClass::Compact
}

type DataSource = UICollectionViewDiffableDataSource<NSString, NSString>;
type Items = NSDiffableDataSourceSnapshot<NSString, NSString>;

fn layout(mtm: MainThreadMarker, shared: &Rc<Shared>) -> Retained<UICollectionViewCompositionalLayout> {
    let weak = Rc::downgrade(shared);
    let swipe = RcBlock::new(move |path: NonNull<NSIndexPath>| -> *mut UISwipeActionsConfiguration {
        let Some(shared) = weak.upgrade() else { return std::ptr::null_mut() };
        // SAFETY: UIKit passes a live index path for the duration of the call.
        match shared.swipe(unsafe { path.as_ref() }) {
            Some(c) => Retained::autorelease_return(c),
            None => std::ptr::null_mut(),
        }
    });
    let weak = Rc::downgrade(shared);
    let provider =
        RcBlock::new(move |section: NSInteger, env: NonNull<ProtocolObject<dyn NSCollectionLayoutEnvironment>>| {
            // SAFETY: UIKit passes a live environment for the duration of the call.
            let traits = unsafe { env.as_ref() }.traitCollection();
            // Where the split is one stack the sidebar is a screen of its own, an inset grouped
            // list of rows that push, as Files and Mail show theirs on an iPhone.
            let appearance = if unsafe { traits.horizontalSizeClass() } == UIUserInterfaceSizeClass::Compact {
                UICollectionLayoutListAppearance::InsetGrouped
            } else {
                UICollectionLayoutListAppearance::Sidebar
            };
            let config = UICollectionLayoutListConfiguration::initWithAppearance(
                UICollectionLayoutListConfiguration::alloc(mtm),
                appearance,
            );
            let header = weak.upgrade().is_some_and(|s| {
                s.model.borrow().sections.get(section.max(0) as usize).is_some_and(|s| s.header.is_some())
            });
            if header {
                config.setHeaderMode(UICollectionLayoutListHeaderMode::FirstItemInSection);
            }
            unsafe { config.setTrailingSwipeActionsConfigurationProvider(RcBlock::as_ptr(&swipe)) };
            // SAFETY: UIKit passes a live environment for the duration of the call.
            let section = NSCollectionLayoutSection::sectionWithListConfiguration_layoutEnvironment(&config, unsafe {
                env.as_ref()
            });
            Retained::autorelease_return(section)
        });
    unsafe {
        UICollectionViewCompositionalLayout::initWithSectionProvider(
            UICollectionViewCompositionalLayout::alloc(mtm),
            RcBlock::as_ptr(&provider),
        )
    }
}

pub(crate) struct SourceTreeNative {
    collection: Retained<UICollectionView>,
    source: Retained<DataSource>,
    delegate: Retained<NdSourceDelegate>,
    shared: Rc<Shared>,
}

impl SourceTreeNative {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &SourceTreeProps) -> Self {
        let shared = Rc::new(Shared {
            mtm,
            model: RefCell::default(),
            emit,
            wake,
            programmatic: Cell::new(0),
            editor: RefCell::new(None),
        });
        let collection = UICollectionView::initWithFrame_collectionViewLayout(
            UICollectionView::alloc(mtm),
            CGRect::ZERO,
            &layout(mtm, &shared),
        );
        collection.setBackgroundColor(Some(&UIColor::clearColor()));
        unsafe {
            collection.registerClass_forCellWithReuseIdentifier(Some(NdSourceCell::class()), &NSString::from_str(CELL))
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
        let delegate = NdSourceDelegate::alloc(mtm).set_ivars(DelegateIvars { shared: shared.clone() });
        let delegate: Retained<NdSourceDelegate> = unsafe { msg_send![super(delegate), init] };
        unsafe { collection.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        let mut this = Self { collection, source, delegate, shared };
        this.update(props);
        this
    }

    pub fn view(&self) -> &UIView {
        &self.collection
    }

    /// The collection view, for tests and automation.
    pub fn collection(&self) -> &UICollectionView {
        &self.collection
    }

    /// As tall as its rows, for a tree that fits them (`fit_rows`).
    pub fn measure(&self) -> Size {
        let fits = self.shared.model.borrow().props().fit_rows;
        if !fits {
            return Size::default();
        }
        self.collection.layoutIfNeeded();
        let size = self.collection.collectionViewLayout().collectionViewContentSize();
        Size { width: 0., height: size.height.ceil() as f32 }
    }

    /// The app's editor for the row being renamed, laid over that row.
    pub fn set_editor(&self, editor: Option<Retained<UIView>>) {
        if let Some(old) = self.shared.editor.borrow().as_ref() {
            old.removeFromSuperview();
        }
        *self.shared.editor.borrow_mut() = editor;
        let editing = self.shared.model.borrow().props().editing.clone();
        if let Some(id) = editing {
            self.reconfigure(&[id]);
        }
    }

    pub fn update(&mut self, props: &SourceTreeProps) {
        let next = Model::new(props);
        let first = self.shared.model.borrow().props.is_none();
        let changed: Vec<SharedString> = {
            let model = self.shared.model.borrow();
            match &model.props {
                Some(old) => props
                    .nodes
                    .iter()
                    .filter(|n| {
                        let was = model.index.by_id.get(&n.id).map(|i| &old.nodes[*i]);
                        was.is_some_and(|w| w != *n) || old.editing != props.editing || old.actions != props.actions
                    })
                    .map(|n| n.id.clone())
                    .collect(),
                None => Vec::new(),
            }
        };
        let items = Items::new();
        for section in &next.sections {
            let id = NSString::from_str(&section.id);
            items.appendSectionsWithIdentifiers(&NSArray::from_retained_slice(std::slice::from_ref(&id)));
            let ids: Vec<Retained<NSString>> = section
                .header
                .iter()
                .chain(section.rows.iter().map(|(i, _)| i))
                .map(|i| NSString::from_str(&props.nodes[*i].id))
                .collect();
            items.appendItemsWithIdentifiers_intoSectionWithIdentifier(&NSArray::from_retained_slice(&ids), &id);
        }
        let present: Vec<Retained<NSString>> =
            changed.iter().filter(|id| next.path_of(id).is_some()).map(|id| NSString::from_str(id)).collect();
        if !present.is_empty() {
            items.reconfigureItemsWithIdentifiers(&NSArray::from_retained_slice(&present));
        }
        let empty = next.sections.is_empty();
        *self.shared.model.borrow_mut() = next;
        self.shared.programmatic(|| {
            if first {
                self.source.applySnapshotUsingReloadData(&items);
            } else {
                self.source.applySnapshot_animatingDifferences(&items, true);
            }
        });
        self.collection.setScrollEnabled(!props.fit_rows);
        self.show_empty(empty);
        self.select();
    }

    fn reconfigure(&self, ids: &[SharedString]) {
        let present: Vec<Retained<NSString>> = {
            let model = self.shared.model.borrow();
            ids.iter().filter(|id| model.path_of(id).is_some()).map(|id| NSString::from_str(id)).collect()
        };
        if present.is_empty() {
            return;
        }
        let items = self.source.snapshot();
        items.reconfigureItemsWithIdentifiers(&NSArray::from_retained_slice(&present));
        self.shared.programmatic(|| self.source.applySnapshot_animatingDifferences(&items, false));
    }

    /// The app's empty state, as the system's content-unavailable view behind the list.
    fn show_empty(&self, empty: bool) {
        let state = self.shared.model.borrow().props().empty.clone();
        // `UIContentUnavailableView` is iOS 17's; before it an empty tree shows nothing.
        let available = objc2::runtime::AnyClass::get(c"UIContentUnavailableView").is_some();
        let Some(state) = state.filter(|_| empty && available) else {
            self.collection.setBackgroundView(None);
            return;
        };
        let mtm = self.shared.mtm;
        let config = UIContentUnavailableConfiguration::emptyConfiguration(mtm);
        config.setText(Some(&NSString::from_str(&state.title)));
        if let Some(description) = &state.description {
            config.setSecondaryText(Some(&NSString::from_str(description)));
        }
        if let Some(image) = state.icon.as_ref().and_then(|icon| crate::icons::symbol(icon.lucide())) {
            config.setImage(Some(&image));
        }
        let view = UIContentUnavailableView::initWithConfiguration(UIContentUnavailableView::alloc(mtm), &config);
        self.collection.setBackgroundView(Some(&view));
    }

    fn select(&self) {
        let wanted = {
            let model = self.shared.model.borrow();
            model
                .props()
                .selected
                .as_ref()
                .and_then(|id| model.path_of(id))
                .filter(|_| !crate::scaffold::in_one_stack(&self.collection))
        };
        let current = self.collection.indexPathsForSelectedItems().and_then(|p| p.firstObject());
        let same = match (&wanted, &current) {
            (Some(w), Some(c)) => w.section() == c.section() && w.item() == c.item(),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.shared.programmatic(|| match wanted {
            Some(path) => self.collection.selectItemAtIndexPath_animated_scrollPosition(
                Some(&path),
                false,
                UICollectionViewScrollPosition::None,
            ),
            None => {
                if let Some(current) = current {
                    self.collection.deselectItemAtIndexPath_animated(&current, false);
                }
            }
        });
    }
}

impl Drop for SourceTreeNative {
    fn drop(&mut self) {
        unsafe { self.collection.setDelegate(None) };
        let _ = &self.delegate;
    }
}
