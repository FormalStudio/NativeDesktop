//! `form()` on UIKit: an inset grouped `UICollectionView` list, the layout of Settings. Each
//! `form_row` is a `UICollectionViewListCell` whose `UIListContentConfiguration` shows the label
//! and help text; the row's nd control is the cell's trailing accessory, so a `UISwitch`, a menu
//! button or a stepper sits where iOS puts it. A row whose control is a label is a value cell
//! (the value in secondary colour on the trailing side); a navigation row (a borderless chevron
//! button with no title) is a disclosure-indicator row the whole of which taps. Section titles and
//! footers are the system's grouped header and footer configurations. The form's title is its
//! navigation bar's (large) title when a bar shows above it, else a prominent header above the
//! first section.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_components::{FormProps, FormRowProps, FormSectionProps};
use nd_core::NodeId;
use nd_ui::ClickEvent;
use nd_ui::events::Emit;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::CGRect;
use objc2_foundation::{MainThreadMarker, NSArray, NSIndexPath, NSInteger, NSNumber, NSObject, NSString};
use objc2_ui_kit::{
    NSCollectionLayoutEnvironment, NSCollectionLayoutSection, NSDiffableDataSourceSnapshot, NSIndexPathUIKitAdditions,
    UICellAccessory, UICellAccessoryCustomView, UICellAccessoryDisclosureIndicator, UICellAccessoryPlacement,
    UICollectionElementKindSectionFooter, UICollectionElementKindSectionHeader, UICollectionLayoutListAppearance,
    UICollectionLayoutListConfiguration, UICollectionLayoutListFooterMode, UICollectionLayoutListHeaderMode,
    UICollectionReusableView, UICollectionView, UICollectionViewCell, UICollectionViewCompositionalLayout,
    UICollectionViewDelegate, UICollectionViewDiffableDataSource, UICollectionViewListCell, UILabel,
    UIListContentConfiguration, UIScrollViewDelegate, UIView,
};

use crate::events::Wake;

const CELL: &str = "nd.form.cell";
const HEADER: &str = "nd.form.header";
const FOOTER: &str = "nd.form.footer";

/// The section id of the form's title, which no node takes.
const TITLE: u64 = u64::MAX;

/// What sits on a row's trailing side.
pub(crate) enum Trailing {
    /// The row's control, at the size nd laid it out at (zero where it set none).
    View(Retained<UIView>, (f64, f64)),
    /// A navigation row: the whole row taps through to the button's click.
    Navigate(Emit),
    None,
}

pub(crate) struct RowSpec {
    pub node: NodeId,
    pub props: FormRowProps,
    pub trailing: Trailing,
}

pub(crate) struct SectionSpec {
    pub node: NodeId,
    pub props: FormSectionProps,
    pub rows: Vec<RowSpec>,
}

struct Shared {
    mtm: MainThreadMarker,
    wake: Wake,
    title: RefCell<Option<String>>,
    sections: RefCell<Vec<SectionSpec>>,
}

impl Shared {
    /// The section at native index `section`; `None` for the title's.
    fn with_section<R>(&self, section: NSInteger, f: impl FnOnce(&SectionSpec) -> R) -> Option<R> {
        let offset = usize::from(self.title.borrow().is_some());
        let index = usize::try_from(section).ok()?.checked_sub(offset)?;
        self.sections.borrow().get(index).map(f)
    }

    fn with_row<R>(&self, path: &NSIndexPath, f: impl FnOnce(&RowSpec) -> R) -> Option<R> {
        self.with_section(path.section(), |s| s.rows.get(usize::try_from(path.item()).ok()?).map(f)).flatten()
    }

    fn cell(&self, cv: &UICollectionView, path: &NSIndexPath) -> Retained<UICollectionViewCell> {
        let cell = cv.dequeueReusableCellWithReuseIdentifier_forIndexPath(&NSString::from_str(CELL), path);
        if let Some(list) = cell.downcast_ref::<UICollectionViewListCell>() {
            self.with_row(path, |row| self.configure(list, row));
        }
        cell
    }

    fn configure(&self, cell: &UICollectionViewListCell, row: &RowSpec) {
        let mtm = self.mtm;
        let value = match &row.trailing {
            Trailing::View(view, _) if row.props.help.is_none() => {
                view.downcast_ref::<UILabel>().and_then(|l| l.text())
            }
            _ => None,
        };
        let config = if value.is_some() {
            UIListContentConfiguration::valueCellConfiguration(mtm)
        } else if row.props.help.is_some() {
            UIListContentConfiguration::subtitleCellConfiguration(mtm)
        } else {
            UIListContentConfiguration::cellConfiguration(mtm)
        };
        config.setText(Some(&NSString::from_str(&row.props.label)));
        if let Some(value) = &value {
            config.setSecondaryText(Some(value));
        } else if let Some(help) = &row.props.help {
            config.setSecondaryText(Some(&NSString::from_str(help)));
        }
        cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*config)));

        let accessory: Option<Retained<UICellAccessory>> = match &row.trailing {
            Trailing::Navigate(_) => Some(Retained::into_super(UICellAccessoryDisclosureIndicator::new(mtm))),
            Trailing::View(view, _) if value.is_some() => {
                view.removeFromSuperview();
                None
            }
            Trailing::View(view, (w, h)) => {
                let size = if *w > 0. && *h > 0. {
                    objc2_core_foundation::CGSize::new(*w, *h)
                } else {
                    view.sizeThatFits(objc2_core_foundation::CGSize::new(f64::MAX, f64::MAX))
                };
                view.setFrame(CGRect::new(objc2_core_foundation::CGPoint::ZERO, size));
                let custom = UICellAccessoryCustomView::initWithCustomView_placement(
                    UICellAccessoryCustomView::alloc(mtm),
                    view,
                    UICellAccessoryPlacement::Trailing,
                );
                custom.setMaintainsFixedSize(true);
                Some(Retained::into_super(custom))
            }
            Trailing::None => None,
        };
        cell.setAccessories(&NSArray::from_retained_slice(accessory.as_slice()));
    }

    fn supplementary(
        &self,
        cv: &UICollectionView,
        kind: &NSString,
        path: &NSIndexPath,
    ) -> Retained<UICollectionReusableView> {
        let header = kind == unsafe { UICollectionElementKindSectionHeader };
        let id = NSString::from_str(if header { HEADER } else { FOOTER });
        let view = cv.dequeueReusableSupplementaryViewOfKind_withReuseIdentifier_forIndexPath(kind, &id, path);
        if let Some(cell) = view.downcast_ref::<UICollectionViewListCell>() {
            self.fill_supplementary(cell, header, path.section());
        }
        view
    }

    fn fill_supplementary(&self, cell: &UICollectionViewListCell, header: bool, section: NSInteger) {
        let mtm = self.mtm;
        let title = self.title.borrow().clone();
        let config = match (&title, section, header) {
            (Some(title), 0, true) => {
                let config = UIListContentConfiguration::prominentInsetGroupedHeaderConfiguration(mtm);
                config.setText(Some(&NSString::from_str(title)));
                config
            }
            _ => {
                let text = self
                    .with_section(section, |s| if header { s.props.title.clone() } else { s.props.footer.clone() })
                    .flatten();
                // `.header()` and `.footer()` take the grouped look only from iOS 18; nd supports 15.
                #[allow(deprecated)]
                let config = if header {
                    UIListContentConfiguration::groupedHeaderConfiguration(mtm)
                } else {
                    UIListContentConfiguration::groupedFooterConfiguration(mtm)
                };
                config.setText(text.map(|t| NSString::from_str(&t)).as_deref());
                config
            }
        };
        cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*config)));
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
    pub struct NdFormDelegate;

    unsafe impl NSObjectProtocol for NdFormDelegate {}
    unsafe impl UIScrollViewDelegate for NdFormDelegate {}

    unsafe impl UICollectionViewDelegate for NdFormDelegate {
        #[unsafe(method(collectionView:shouldHighlightItemAtIndexPath:))]
        fn should_highlight(&self, _cv: &UICollectionView, path: &NSIndexPath) -> bool {
            self.navigates(path)
        }

        #[unsafe(method(collectionView:shouldSelectItemAtIndexPath:))]
        fn should_select(&self, _cv: &UICollectionView, path: &NSIndexPath) -> bool {
            self.navigates(path)
        }

        #[unsafe(method(collectionView:didSelectItemAtIndexPath:))]
        fn did_select(&self, cv: &UICollectionView, path: &NSIndexPath) {
            cv.deselectItemAtIndexPath_animated(path, true);
            let shared = &self.ivars().shared;
            let emit = shared.with_row(path, |row| match &row.trailing {
                Trailing::Navigate(emit) => Some(emit.clone()),
                _ => None,
            });
            if let Some(emit) = emit.flatten() {
                emit.emit(ClickEvent);
                shared.wake.wake();
            }
        }
    }
);

impl NdFormDelegate {
    fn navigates(&self, path: &NSIndexPath) -> bool {
        self.ivars().shared.with_row(path, |row| matches!(row.trailing, Trailing::Navigate(_))).unwrap_or(false)
    }
}

type DataSource = UICollectionViewDiffableDataSource<NSNumber, NSNumber>;
type Items = NSDiffableDataSourceSnapshot<NSNumber, NSNumber>;

fn id(n: u64) -> Retained<NSNumber> {
    NSNumber::new_u64(n)
}

fn layout(mtm: MainThreadMarker, shared: &Rc<Shared>) -> Retained<UICollectionViewCompositionalLayout> {
    let weak = Rc::downgrade(shared);
    let provider =
        RcBlock::new(move |section: NSInteger, env: NonNull<ProtocolObject<dyn NSCollectionLayoutEnvironment>>| {
            let config = UICollectionLayoutListConfiguration::initWithAppearance(
                UICollectionLayoutListConfiguration::alloc(mtm),
                UICollectionLayoutListAppearance::InsetGrouped,
            );
            let (header, footer) = weak.upgrade().map_or((false, false), |shared| {
                if section == 0 && shared.title.borrow().is_some() {
                    return (true, false);
                }
                shared
                    .with_section(section, |s| (s.props.title.is_some(), s.props.footer.is_some()))
                    .unwrap_or((false, false))
            });
            if header {
                config.setHeaderMode(UICollectionLayoutListHeaderMode::Supplementary);
            }
            if footer {
                config.setFooterMode(UICollectionLayoutListFooterMode::Supplementary);
            }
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

pub(crate) struct FormNative {
    collection: Retained<UICollectionView>,
    source: Retained<DataSource>,
    delegate: Retained<NdFormDelegate>,
    shared: Rc<Shared>,
    /// Row ids UIKit was last shown, whose cells reconfigure on the next apply.
    shown: HashSet<u64>,
    pub sections: Vec<NodeId>,
    pub props: FormProps,
    /// A navigation bar above the form shows its title, so the form shows no header.
    titled_by_bar: bool,
}

impl FormNative {
    pub fn new(mtm: MainThreadMarker, wake: Wake, props: &FormProps) -> Self {
        let shared = Rc::new(Shared { mtm, wake, title: RefCell::new(None), sections: RefCell::new(Vec::new()) });
        let collection = UICollectionView::initWithFrame_collectionViewLayout(
            UICollectionView::alloc(mtm),
            CGRect::ZERO,
            &layout(mtm, &shared),
        );
        let list = UICollectionViewListCell::class();
        unsafe {
            collection.registerClass_forCellWithReuseIdentifier(Some(list), &NSString::from_str(CELL));
            collection.registerClass_forSupplementaryViewOfKind_withReuseIdentifier(
                Some(list),
                UICollectionElementKindSectionHeader,
                &NSString::from_str(HEADER),
            );
            collection.registerClass_forSupplementaryViewOfKind_withReuseIdentifier(
                Some(list),
                UICollectionElementKindSectionFooter,
                &NSString::from_str(FOOTER),
            );
        }
        let weak = Rc::downgrade(&shared);
        let cells = RcBlock::new(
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
                RcBlock::as_ptr(&cells),
            )
        };
        let weak = Rc::downgrade(&shared);
        let supplementary =
            RcBlock::new(move |cv: NonNull<UICollectionView>, kind: NonNull<NSString>, path: NonNull<NSIndexPath>| {
                let Some(shared) = weak.upgrade() else { return std::ptr::null_mut() };
                // SAFETY: UIKit passes live objects for the duration of the call.
                let (cv, kind, path) = unsafe { (cv.as_ref(), kind.as_ref(), path.as_ref()) };
                Retained::autorelease_return(shared.supplementary(cv, kind, path))
            });
        unsafe { source.setSupplementaryViewProvider(RcBlock::as_ptr(&supplementary)) };
        let delegate = NdFormDelegate::alloc(mtm).set_ivars(DelegateIvars { shared: shared.clone() });
        let delegate: Retained<NdFormDelegate> = unsafe { msg_send![super(delegate), init] };
        unsafe { collection.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        Self {
            collection,
            source,
            delegate,
            shared,
            shown: HashSet::new(),
            sections: Vec::new(),
            props: props.clone(),
            titled_by_bar: false,
        }
    }

    pub fn view(&self) -> &UIView {
        &self.collection
    }

    /// The collection view, for tests and automation.
    pub fn collection(&self) -> &UICollectionView {
        &self.collection
    }

    /// Shows `sections` and their controls.
    pub fn apply(&mut self, sections: Vec<SectionSpec>) {
        let first = self.shown.is_empty() && self.source.snapshot().numberOfSections() == 0;
        let items = Items::new();
        let mut rows: Vec<Retained<NSNumber>> = Vec::new();
        let title = self.props.title.as_ref().filter(|_| !self.titled_by_bar).map(|t| t.to_string());
        if title.is_some() {
            items.appendSectionsWithIdentifiers(&NSArray::from_retained_slice(&[id(TITLE)]));
        }
        let mut shown = HashSet::new();
        for section in &sections {
            let sid = id(section.node.0);
            items.appendSectionsWithIdentifiers(&NSArray::from_retained_slice(std::slice::from_ref(&sid)));
            let ids: Vec<Retained<NSNumber>> = section.rows.iter().map(|r| id(r.node.0)).collect();
            items.appendItemsWithIdentifiers_intoSectionWithIdentifier(&NSArray::from_retained_slice(&ids), &sid);
            for row in &section.rows {
                shown.insert(row.node.0);
                if self.shown.contains(&row.node.0) {
                    rows.push(id(row.node.0));
                }
            }
        }
        if !rows.is_empty() {
            items.reconfigureItemsWithIdentifiers(&NSArray::from_retained_slice(&rows));
        }
        *self.shared.title.borrow_mut() = title;
        *self.shared.sections.borrow_mut() = sections;
        self.shown = shown;
        if first {
            self.source.applySnapshotUsingReloadData(&items);
        } else {
            self.source.applySnapshot_animatingDifferences(&items, false);
            self.refresh_supplementary();
        }
    }

    pub fn titled_by_bar(&self) -> bool {
        self.titled_by_bar
    }

    /// Hands the title to the navigation bar above the form, or takes it back as a header.
    pub fn set_titled_by_bar(&mut self, titled: bool) {
        if self.titled_by_bar == titled {
            return;
        }
        self.titled_by_bar = titled;
        let sections = std::mem::take(&mut *self.shared.sections.borrow_mut());
        self.apply(sections);
    }

    /// Section titles and footers on screen show what the sections now say: a snapshot
    /// reconfigures cells, not supplementary views.
    fn refresh_supplementary(&self) {
        for (kind, header) in [
            (unsafe { UICollectionElementKindSectionHeader }, true),
            (unsafe { UICollectionElementKindSectionFooter }, false),
        ] {
            for path in self.collection.indexPathsForVisibleSupplementaryElementsOfKind(kind) {
                let view = self.collection.supplementaryViewForElementKind_atIndexPath(kind, &path);
                if let Some(cell) = view.as_deref().and_then(|v| v.downcast_ref::<UICollectionViewListCell>()) {
                    self.shared.fill_supplementary(cell, header, path.section());
                }
            }
        }
        self.collection.collectionViewLayout().invalidateLayout();
    }
}

impl Drop for FormNative {
    fn drop(&mut self) {
        unsafe { self.collection.setDelegate(None) };
        let _ = &self.delegate;
    }
}
