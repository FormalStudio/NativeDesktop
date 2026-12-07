//! `command_palette()` on UIKit: a sheet (medium and large detents, a grabber) holding a
//! navigation bar with a `UISearchController` and a `UITableView` of the app's rows. The search
//! field takes the keyboard as the sheet appears; typing reports the query, a tap or Return on
//! the highlighted row activates it, and the Close button or a swipe down cancels. Behaviour is
//! [`PaletteModel`]'s, shared with the AppKit and drawn palettes. Cmd-K or any other shortcut
//! that opens it is the app's key binding (`crate::keys`).

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use nd_components::{CommandPaletteProps, PaletteEvent, PaletteKey, PaletteModel, emit_palette_event};
use nd_ui::events::Emit;
use nd_ui::prelude::SharedString;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::CGRect;
use objc2_foundation::{MainThreadMarker, NSArray, NSIndexPath, NSInteger, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    NSIndexPathUIKitAdditions, NSObjectUIAccessibility, UIAction, UIAdaptivePresentationControllerDelegate,
    UIBarButtonItem, UIBarButtonSystemItem, UIColor, UIControlEvents, UILabel, UIListContentConfiguration,
    UINavigationController, UIPresentationController, UIScrollViewDelegate, UISearchController, UISearchTextField,
    UISheetPresentationControllerDetent, UITableView, UITableViewCell, UITableViewDataSource, UITableViewDelegate,
    UITableViewScrollPosition, UITableViewStyle, UIView, UIViewController,
};

use crate::events::Wake;

const ROW: &str = "nd.palette.row";

pub struct SourceIvars {
    inner: Weak<Inner>,
}

define_class!(
    /// The table's rows and taps, and the sheet's swipe-down dismissal.
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceIvars]
    struct NdPaletteSource;

    unsafe impl NSObjectProtocol for NdPaletteSource {}

    unsafe impl UITableViewDataSource for NdPaletteSource {
        #[unsafe(method(tableView:numberOfRowsInSection:))]
        fn rows(&self, _table: &UITableView, _section: NSInteger) -> NSInteger {
            self.ivars().inner.upgrade().map_or(0, |i| i.model.borrow().rows().len() as NSInteger)
        }

        #[unsafe(method_id(tableView:cellForRowAtIndexPath:))]
        fn cell(&self, table: &UITableView, path: &NSIndexPath) -> Retained<UITableViewCell> {
            let cell = table.dequeueReusableCellWithIdentifier_forIndexPath(&NSString::from_str(ROW), path);
            if let Some(inner) = self.ivars().inner.upgrade()
                && let Some(item) =
                    usize::try_from(path.row()).ok().and_then(|i| inner.model.borrow().rows().get(i).cloned())
            {
                fill(&cell, &item);
            }
            cell
        }
    }

    unsafe impl UIScrollViewDelegate for NdPaletteSource {}

    unsafe impl UITableViewDelegate for NdPaletteSource {
        #[unsafe(method(tableView:didSelectRowAtIndexPath:))]
        fn selected(&self, _table: &UITableView, path: &NSIndexPath) {
            let (Some(inner), Ok(index)) = (self.ivars().inner.upgrade(), usize::try_from(path.row())) else {
                return;
            };
            let events = inner.model.borrow_mut().click(index);
            inner.report(events);
        }
    }

    unsafe impl UIAdaptivePresentationControllerDelegate for NdPaletteSource {
        #[unsafe(method(presentationControllerDidDismiss:))]
        fn dismissed(&self, _controller: &UIPresentationController) {
            if let Some(inner) = self.ivars().inner.upgrade() {
                inner.user_closed();
            }
        }
    }
);

/// A row: the icon, title and subtitle as the system's subtitle cell, the hint trailing.
fn fill(cell: &UITableViewCell, item: &nd_components::PaletteItem) {
    let mtm = MainThreadMarker::from(cell);
    let config = UIListContentConfiguration::subtitleCellConfiguration(mtm);
    config.setText(Some(&NSString::from_str(&item.title)));
    config.setSecondaryText(item.subtitle.as_deref().map(NSString::from_str).as_deref());
    config.setImage(item.icon.as_ref().and_then(|i| crate::icons::symbol(i.lucide())).as_deref());
    cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*config)));
    let hint = item.hint.as_ref().map(|h| {
        let label = UILabel::new(mtm);
        label.setText(Some(&NSString::from_str(h)));
        unsafe { label.setTextColor(Some(&UIColor::secondaryLabelColor())) };
        label.sizeToFit();
        label
    });
    cell.setAccessoryView(hint.as_deref().map(|l| -> &UIView { l }));
    cell.setAccessibilityLabel(Some(&NSString::from_str(&item.accessible_label())), mtm);
}

struct Sheet {
    nav: Retained<UINavigationController>,
    table: Retained<UITableView>,
    field: Retained<UISearchTextField>,
    _search: Retained<UISearchController>,
    _source: Retained<NdPaletteSource>,
}

struct Inner {
    mtm: MainThreadMarker,
    emit: Emit,
    wake: Wake,
    handle: Retained<UIView>,
    model: RefCell<PaletteModel>,
    placeholder: RefCell<Option<SharedString>>,
    sheet: RefCell<Option<Sheet>>,
    /// The app's `open`, which a present waiting for the window follows.
    open: Cell<bool>,
    retrying: Cell<bool>,
    weak: Weak<Inner>,
}

pub(crate) struct PaletteNative(Rc<Inner>);

impl PaletteNative {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &CommandPaletteProps) -> Self {
        let handle = UIView::new(mtm);
        handle.setHidden(true);
        handle.setUserInteractionEnabled(false);
        let inner = Rc::new_cyclic(|weak| Inner {
            mtm,
            emit,
            wake,
            handle,
            model: RefCell::default(),
            placeholder: RefCell::default(),
            sheet: RefCell::default(),
            open: Cell::new(false),
            retrying: Cell::new(false),
            weak: weak.clone(),
        });
        let this = Self(inner);
        this.update(props);
        this
    }

    pub fn view(&self) -> &UIView {
        &self.0.handle
    }

    pub fn update(&self, props: &CommandPaletteProps) {
        let inner = &self.0;
        *inner.placeholder.borrow_mut() = props.placeholder.clone();
        let reseed = inner.model.borrow_mut().set_query(&props.query);
        let reload = inner.model.borrow_mut().set_items(&props.items);
        if let Some(sheet) = inner.sheet.borrow().as_ref() {
            let placeholder = props.placeholder.as_deref().map(NSString::from_str);
            sheet.field.setPlaceholder(placeholder.as_deref());
            if reseed {
                sheet.field.setText(Some(&NSString::from_str(inner.model.borrow().typed())));
            }
            if reload {
                sheet.table.reloadData();
            }
            inner.show_highlight(sheet);
        }
        inner.open.set(props.open);
        let presented = inner.model.borrow().is_presented();
        if props.open && !presented {
            inner.present_later();
        } else if !props.open && presented {
            inner.model.borrow_mut().dismiss(true);
            inner.close_sheet();
        }
    }
}

impl Drop for PaletteNative {
    fn drop(&mut self) {
        self.0.model.borrow_mut().dismiss(true);
        self.0.close_sheet();
    }
}

impl Inner {
    fn report(&self, events: Vec<PaletteEvent>) {
        if events.is_empty() {
            return;
        }
        for event in events {
            emit_palette_event(&self.emit, event);
        }
        self.wake.wake();
    }

    fn user_closed(&self) {
        let cancelled = self.model.borrow_mut().dismiss(false);
        self.sheet.borrow_mut().take();
        self.report(cancelled.into_iter().collect());
    }

    fn close_sheet(&self) {
        if let Some(sheet) = self.sheet.borrow_mut().take()
            && sheet.nav.presentingViewController().is_some()
        {
            sheet.nav.dismissViewControllerAnimated_completion(true, None);
        }
    }

    fn show_highlight(&self, sheet: &Sheet) {
        let highlight = self.model.borrow().highlight();
        let path = highlight.map(|i| NSIndexPath::indexPathForRow_inSection(i as NSInteger, 0));
        sheet.table.selectRowAtIndexPath_animated_scrollPosition(
            path.as_deref(),
            false,
            UITableViewScrollPosition::None,
        );
    }

    /// Presents once the node is in a window, never inside the transaction.
    fn present_later(&self) {
        if self.retrying.replace(true) {
            return;
        }
        let weak = self.weak.clone();
        crate::events::defer(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.retrying.set(false);
            if !inner.open.get() || inner.model.borrow().is_presented() {
                return;
            }
            if inner.handle.window().is_none() {
                inner.retrying.set(true);
                let weak = inner.weak.clone();
                crate::toast::after(0.05, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.retrying.set(false);
                        inner.present_later();
                    }
                });
                return;
            }
            inner.present();
        });
    }

    fn present(&self) {
        let Some(window) = self.handle.window() else { return };
        let Some(mut over) = window.rootViewController() else { return };
        while let Some(next) = over.presentedViewController() {
            over = next;
        }
        self.model.borrow_mut().present();
        let mtm = self.mtm;
        let source = NdPaletteSource::alloc(mtm).set_ivars(SourceIvars { inner: self.weak.clone() });
        let source: Retained<NdPaletteSource> = unsafe { msg_send![super(source), init] };

        let table = UITableView::initWithFrame_style(UITableView::alloc(mtm), CGRect::ZERO, UITableViewStyle::Plain);
        unsafe {
            table.registerClass_forCellReuseIdentifier(Some(UITableViewCell::class()), &NSString::from_str(ROW));
            table.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        }
        table.setDataSource(Some(ProtocolObject::from_ref(&*source)));
        let list = UIViewController::new(mtm);
        list.setView(Some(&table));

        let search = UISearchController::initWithSearchResultsController(UISearchController::alloc(mtm), None);
        search.setObscuresBackgroundDuringPresentation(false);
        search.setAutomaticallyShowsCancelButton(false);
        let item = list.navigationItem();
        item.setSearchController(Some(&search));
        item.setHidesSearchBarWhenScrolling(false);
        let close = self.weak.clone();
        let handler = RcBlock::new(move |_: NonNull<UIAction>| {
            if let Some(inner) = close.upgrade() {
                inner.close_sheet_by_user();
            }
        });
        let action = unsafe { UIAction::actionWithHandler(RcBlock::as_ptr(&handler), mtm) };
        let button = UIBarButtonItem::initWithBarButtonSystemItem_primaryAction(
            UIBarButtonItem::alloc(mtm),
            UIBarButtonSystemItem::Close,
            Some(&action),
        );
        item.setRightBarButtonItem(Some(&button));

        let field = search.searchBar().searchTextField();
        let placeholder = self.placeholder.borrow().as_deref().map(NSString::from_str);
        field.setPlaceholder(placeholder.as_deref());
        field.setText(Some(&NSString::from_str(self.model.borrow().typed())));
        let weak = self.weak.clone();
        crate::forms::on(&field, UIControlEvents::EditingChanged, move |f: &UISearchTextField| {
            let Some(inner) = weak.upgrade() else { return };
            let text = f.text().map(|t| t.to_string()).unwrap_or_default();
            let events = inner.model.borrow_mut().edited(&text);
            inner.report(events);
        });
        let weak = self.weak.clone();
        crate::forms::on(&field, UIControlEvents::PrimaryActionTriggered, move |_: &UISearchTextField| {
            let Some(inner) = weak.upgrade() else { return };
            let events = inner.model.borrow_mut().key(PaletteKey::Return).unwrap_or_default();
            inner.report(events);
        });

        let nav = UINavigationController::initWithRootViewController(UINavigationController::alloc(mtm), &list);
        if let Some(sheet) = nav.sheetPresentationController() {
            let detents = [
                UISheetPresentationControllerDetent::mediumDetent(mtm),
                UISheetPresentationControllerDetent::largeDetent(mtm),
            ];
            sheet.setDetents(&NSArray::from_retained_slice(&detents));
            sheet.setPrefersGrabberVisible(true);
        }
        if let Some(presentation) = nav.presentationController() {
            unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(&*source))) };
        }
        let sheet = Sheet { nav: nav.clone(), table, field: field.clone(), _search: search, _source: source };
        self.show_highlight(&sheet);
        *self.sheet.borrow_mut() = Some(sheet);
        // The field takes the keyboard once the sheet is up, its text selected so typing
        // replaces the last query.
        let focus = RcBlock::new(move || {
            field.becomeFirstResponder();
            let _: () = unsafe { msg_send![&*field, selectAll: None::<&AnyObject>] };
        });
        over.presentViewController_animated_completion(&nav, true, Some(&focus));
    }

    fn close_sheet_by_user(&self) {
        let cancelled = self.model.borrow_mut().dismiss(false);
        self.close_sheet();
        self.report(cancelled.into_iter().collect());
    }
}
