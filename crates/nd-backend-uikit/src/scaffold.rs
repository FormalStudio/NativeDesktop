//! `scaffold()` on UIKit: a `UISplitViewController` (ARCHITECTURE.md 3.10), the sidebar its
//! primary column, the content its secondary column and the inspector its inspector column
//! (iOS 26), so the system draws the floating sidebar, the column bars and the adaptive
//! layout: columns side by side at regular width, one navigation stack with the system back
//! button and interactive pop on an iPhone, the inspector as a sheet there. Below iOS 26 the
//! inspector is a sheet with medium and large detents at every width.
//!
//! The split view controller is a child of the window's controller, its view over the window's
//! whole bounds. Panes are layout boundaries: each column's view holds the pane's nd content,
//! nd lays it out at the column's size with the column's safe area (its bars, the home
//! indicator) as insets, and every change of either asks the window for a layout pass. Content
//! that is one scroll view (a form, a list) gets no insets: it spans the column under the bars,
//! which inset its content and track its scrolling, as a table view controller's does.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;

use nd_components::{PaneCollapsed, PaneProps, PaneResized, PaneRole};
use nd_core::{NodeId, Size};
use nd_ui::events::Emit;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_core_foundation::CGRect;
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSString};
use objc2_ui_kit::{
    NSLayoutConstraint, UIAction, UIAdaptivePresentationControllerDelegate, UIBarButtonItem, UIBarButtonSystemItem, UIColor, UIImage, UIModalPresentationStyle,
    UINavigationController, UIPresentationController, UIResponder, UIScrollView, UIScrollViewKeyboardDismissMode, UISheetPresentationControllerDetent,
    UISplitViewController, UISplitViewControllerBackgroundStyle, UISplitViewControllerColumn,
    UISplitViewControllerDelegate, UISplitViewControllerDisplayMode, UISplitViewControllerDisplayModeButtonVisibility,
    UISplitViewControllerStyle, UIView, UIViewAutoresizing, UIViewController,
};

use crate::events::Wake;
use crate::look::ViewLook;
use crate::views::NdLayerView;

pub(crate) type Hook = Rc<dyn Fn()>;

#[derive(Default)]
pub struct ColumnIvars {
    hook: RefCell<Option<Hook>>,
    /// The size, safe area and keyboard last reported, so a pass that changes none of them
    /// reports nothing.
    last: Cell<[f64; 7]>,
    /// The scroll view the column's content is, which spans the column under its bars.
    scroller: RefCell<Option<Retained<UIScrollView>>>,
}

define_class!(
    // SAFETY: UIView has no subclassing requirements beyond calling super in the overrides
    // below, and this type does not implement Drop.
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ColumnIvars]
    pub struct NdColumnView;

    impl NdColumnView {
        // The split view sizes the column, and its bars set the safe area; nd lays the pane out
        // at both (the pane is a layout boundary), so this only reports the change.
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.changed();
        }

        #[unsafe(method(safeAreaInsetsDidChange))]
        fn safe_area_changed(&self) {
            let _: () = unsafe { msg_send![super(self), safeAreaInsetsDidChange] };
            self.changed();
        }
    }
);

impl NdColumnView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ColumnIvars::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        // A view held to the keyboard's guide: the guide moving then lays the column out, which
        // is where it learns of the keyboard.
        let probe = UIView::new(mtm);
        probe.setHidden(true);
        probe.setTranslatesAutoresizingMaskIntoConstraints(false);
        this.addSubview(&probe);
        let pinned = probe.bottomAnchor().constraintEqualToAnchor(&this.keyboardLayoutGuide().topAnchor());
        let leading = probe.leadingAnchor().constraintEqualToAnchor(&this.leadingAnchor());
        if std::env::var_os("ND_Y").is_none() { NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&[pinned, leading]), mtm); }
        this
    }

    fn changed(&self) {
        let size = self.bounds().size;
        let i = self.safeAreaInsets();
        let keyboard = self.keyboard();
        let now = [size.width, size.height, i.top, i.left, i.bottom, i.right, keyboard];
        if self.ivars().last.replace(now) == now {
            return;
        }
        if let Some(scroller) = self.scroller() {
            avoid_keyboard(&scroller, (keyboard - i.bottom).max(0.));
        }
        let hook = self.ivars().hook.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub(crate) fn set_hook(&self, hook: Option<Hook>) {
        *self.ivars().hook.borrow_mut() = hook;
    }

    /// How far the keyboard reaches up into the column; nothing while it is hidden, when its
    /// guide is the bottom safe area.
    fn keyboard(&self) -> f64 {
        let height = self.bounds().size.height;
        let top = self.keyboardLayoutGuide().layoutFrame().origin.y;
        if top >= height - self.safeAreaInsets().bottom { 0. } else { (height - top).max(0.) }
    }

    pub(crate) fn scroller(&self) -> Option<Retained<UIScrollView>> {
        self.ivars().scroller.borrow().clone()
    }

    pub(crate) fn set_scroller(&self, scroller: Option<Retained<UIScrollView>>) {
        // A screen's scroll view drags the keyboard away with it, as the system's apps do.
        if let Some(scroller) = &scroller {
            scroller.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::Interactive);
        }
        *self.ivars().scroller.borrow_mut() = scroller;
    }
}

/// Insets `scroller` by the keyboard's reach past the bars it already clears, and scrolls the
/// field being edited into view: UIKit does neither for a scroll view that is not a table
/// controller's.
fn avoid_keyboard(scroller: &UIScrollView, bottom: f64) {
    let mut inset = scroller.contentInset();
    if inset.bottom != bottom {
        inset.bottom = bottom;
        scroller.setContentInset(inset);
        let mut indicators = scroller.verticalScrollIndicatorInsets();
        indicators.bottom = bottom;
        scroller.setVerticalScrollIndicatorInsets(indicators);
    }
    if bottom > 0.
        && let Some(field) = editing(scroller)
    {
        let rect = field.convertRect_toView(field.bounds(), Some(scroller));
        scroller.scrollRectToVisible_animated(rect, true);
    }
}

/// The view under `view` being edited.
fn editing(view: &UIView) -> Option<Retained<UIView>> {
    if view.isFirstResponder() {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| editing(&v))
}

/// One column: a view controller whose view holds a pane's (or a tab page's) nd content. The
/// split view controller (or tab bar controller) wraps it in a navigation controller, whose bar
/// is the column's own.
pub(crate) struct Column {
    pub controller: Retained<UIViewController>,
    pub view: Retained<NdColumnView>,
}

impl Column {
    pub fn new(mtm: MainThreadMarker, content: &UIView) -> Self {
        let view = NdColumnView::new(mtm);
        view.addSubview(content);
        let controller = UIViewController::new(mtm);
        controller.setView(Some(&view));
        Self { controller, view }
    }

    /// The size the container gives the column: nd lays the content out across all of it.
    pub fn boundary(&self) -> Size {
        let s = self.view.bounds().size;
        Size { width: s.width.max(0.) as f32, height: s.height.max(0.) as f32 }
    }

    /// The column's safe area (its bars, the home indicator, the keyboard over it), which nd
    /// adds to the content's padding so the background still reaches under them. Content that
    /// is one scroll view fills the column instead: the scroll view insets its content by the
    /// bars itself, and by the keyboard here.
    pub fn insets(&self) -> nd_ui::backend::BoundaryInsets {
        if self.view.scroller().is_some() {
            return nd_ui::backend::BoundaryInsets::default();
        }
        let i = self.view.safeAreaInsets();
        nd_ui::backend::BoundaryInsets {
            top: i.top as f32,
            right: i.right as f32,
            bottom: i.bottom.max(self.view.keyboard()) as f32,
            left: i.left as f32,
        }
    }
}

/// The inspector column exists: iOS 26 or later.
fn has_inspector_column() -> bool {
    let class = <UISplitViewController as objc2::ClassType>::class();
    unsafe { msg_send![class, instancesRespondToSelector: sel!(isShowingColumn:)] }
}

/// One pane: a column holding the node's content, or for an overlay the content alone, which
/// floats over the columns.
pub(crate) struct PaneNative {
    pub role: PaneRole,
    pub content: Retained<NdLayerView>,
    pub column: Option<Column>,
    pub props: PaneProps,
    /// The collapse state last applied or reported, so neither echoes (3.13 rule 2).
    pub collapsed: Rc<Cell<bool>>,
    /// A side pane's width last seen, so a resize reports once.
    width: Cell<Option<f32>>,
}

impl PaneNative {
    pub fn new(mtm: MainThreadMarker, props: &PaneProps) -> Self {
        let content = NdLayerView::new(mtm, &ViewLook::from_style(&props.style));
        let column = (props.role != PaneRole::Overlay).then(|| {
            let column = Column::new(mtm, &content);
            // The sidebar draws on the system's sidebar material; the other columns on the
            // system background, as the split view's own columns do.
            if props.role != PaneRole::Sidebar {
                column.view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
            }
            column
        });
        Self {
            role: props.role,
            content,
            column,
            props: props.clone(),
            collapsed: Rc::new(Cell::new(props.collapsed)),
            width: Cell::new(None),
        }
    }

    pub fn update(&mut self, props: &PaneProps, split: Option<&ScaffoldNative>) {
        self.content.set_props(&ViewLook::from_style(&props.style));
        if let Some(split) = split {
            split.apply(self, props, false);
        }
        self.props = props.clone();
    }

    pub fn boundary(&self) -> Option<Size> {
        self.column.as_ref().map(Column::boundary)
    }

    pub fn insets(&self) -> nd_ui::backend::BoundaryInsets {
        let mut insets = self.column.as_ref().map(Column::insets).unwrap_or_default();
        if self.props.under_toolbar {
            insets.top = 0.;
        }
        if self.props.bottom_bar > 0. {
            insets.bottom = 0.;
        }
        insets
    }

    /// Reports a side pane's new width once the split view settles it. The first width seen
    /// is the one it opened at, not a resize.
    pub fn take_resize(&self) -> Option<PaneResized> {
        if !matches!(self.role, PaneRole::Sidebar | PaneRole::Inspector) || self.collapsed.get() {
            return None;
        }
        let width = self.boundary()?.width.round();
        if width <= 0. {
            return None;
        }
        let last = self.width.replace(Some(width));
        last.is_some_and(|w| w != width).then_some(PaneResized { width })
    }
}

/// Where a column's collapse is reported.
struct Report {
    role: PaneRole,
    emit: Emit,
    collapsed: Rc<Cell<bool>>,
}

pub struct DelegateIvars {
    wake: Wake,
    reports: RefCell<Vec<Report>>,
    /// The top of the stack an iPhone shows when the split collapses: the sidebar while it is
    /// open, else the content.
    sidebar_on_top: Cell<bool>,
    hook: RefCell<Option<Hook>>,
    /// The inspector column's controller, which takes a close button while the split is one
    /// stack and the column shows as a sheet.
    inspector: RefCell<Option<Retained<UIViewController>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct NdSplitDelegate;

    unsafe impl NSObjectProtocol for NdSplitDelegate {}

    unsafe impl UISplitViewControllerDelegate for NdSplitDelegate {
        #[unsafe(method(splitViewController:topColumnForCollapsingToProposedTopColumn:))]
        fn top_column(
            &self,
            _split: &UISplitViewController,
            _proposed: UISplitViewControllerColumn,
        ) -> UISplitViewControllerColumn {
            if self.ivars().sidebar_on_top.get() {
                UISplitViewControllerColumn::Primary
            } else {
                UISplitViewControllerColumn::Secondary
            }
        }

        #[unsafe(method(splitViewController:willShowColumn:))]
        fn will_show(&self, split: &UISplitViewController, column: UISplitViewControllerColumn) {
            self.column_changed(split, column, true);
        }

        #[unsafe(method(splitViewController:willHideColumn:))]
        fn will_hide(&self, split: &UISplitViewController, column: UISplitViewControllerColumn) {
            self.column_changed(split, column, false);
        }

        #[unsafe(method(splitViewControllerDidCollapse:))]
        fn did_collapse(&self, split: &UISplitViewController) {
            self.close_inspector_as_sheet(split);
            self.relayout();
        }

        #[unsafe(method(splitViewControllerDidExpand:))]
        fn did_expand(&self, split: &UISplitViewController) {
            self.close_inspector_as_sheet(split);
            self.relayout();
        }
    }

    unsafe impl UIAdaptivePresentationControllerDelegate for NdSplitDelegate {
        // The inspector's sheet below iOS 26, swiped away.
        #[unsafe(method(presentationControllerDidDismiss:))]
        fn did_dismiss(&self, _controller: &UIPresentationController) {
            self.report(PaneRole::Inspector, true);
        }
    }
);

impl NdSplitDelegate {
    fn new(mtm: MainThreadMarker, wake: Wake) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            wake,
            reports: RefCell::default(),
            sidebar_on_top: Cell::new(true),
            hook: RefCell::default(),
            inspector: RefCell::default(),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// A column the user showed or hid: on an iPhone the stack's back button and swipe show
    /// the sidebar, and pushing the content hides it.
    fn column_changed(&self, split: &UISplitViewController, column: UISplitViewControllerColumn, shown: bool) {
        let (role, collapsed) = match column {
            UISplitViewControllerColumn::Primary => (PaneRole::Sidebar, !shown),
            UISplitViewControllerColumn::Secondary if split.isCollapsed() => (PaneRole::Sidebar, shown),
            UISplitViewControllerColumn::Inspector => (PaneRole::Inspector, !shown),
            _ => return,
        };
        if role == PaneRole::Sidebar && split.isCollapsed() {
            self.ivars().sidebar_on_top.set(!collapsed);
        }
        self.report(role, collapsed);
    }

    /// A collapsed split shows the inspector column as a sheet, closed with a button in its
    /// bar as the system's sheets are; beside the content it needs none.
    fn close_inspector_as_sheet(&self, split: &UISplitViewController) {
        if std::env::var_os("ND_X").is_some() { return; }
        let Some(inspector) = self.ivars().inspector.borrow().clone() else { return };
        let item = inspector.navigationItem();
        if !split.isCollapsed() {
            item.setRightBarButtonItem(None);
            return;
        }
        if item.rightBarButtonItem().is_some() {
            return;
        }
        let mtm = self.mtm();
        let weak = objc2::rc::Weak::from_retained(&split.retain());
        let handler = RcBlock::new(move |_: NonNull<UIAction>| {
            if let Some(split) = weak.load() {
                split.hideColumn(UISplitViewControllerColumn::Inspector);
            }
        });
        let action = unsafe {
            UIAction::actionWithTitle_image_identifier_handler(
                &NSString::new(),
                None,
                None,
                RcBlock::as_ptr(&handler),
                mtm,
            )
        };
        let close = UIBarButtonItem::initWithBarButtonSystemItem_primaryAction(
            UIBarButtonItem::alloc(mtm),
            UIBarButtonSystemItem::Close,
            Some(&action),
        );
        item.setRightBarButtonItem(Some(&close));
    }

    fn report(&self, role: PaneRole, collapsed: bool) {
        let mut fired = false;
        for r in self.ivars().reports.borrow().iter().filter(|r| r.role == role) {
            if r.collapsed.replace(collapsed) != collapsed {
                r.emit.emit(PaneCollapsed { collapsed });
                fired = true;
            }
        }
        if fired {
            self.ivars().wake.wake();
        }
    }

    fn relayout(&self) {
        let hook = self.ivars().hook.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// `controller` in the navigation controller the split shows as its column, made here rather
/// than by the split so the column's bar can be set up before UIKit lays the split out.
fn in_stack(controller: &UIViewController) -> Retained<UINavigationController> {
    controller.navigationController().unwrap_or_else(|| {
        let mtm = MainThreadMarker::from(controller);
        UINavigationController::initWithRootViewController(UINavigationController::alloc(mtm), controller)
    })
}

/// The scaffold: the node's view (an empty placeholder nd frames in the content) and the split
/// view controller over the window.
pub(crate) struct ScaffoldNative {
    pub host: Retained<NdLayerView>,
    pub split: Retained<UISplitViewController>,
    delegate: Retained<NdSplitDelegate>,
    /// The primary column while the scaffold has no sidebar: the split view controller needs
    /// one, and shows only the content.
    placeholder: Retained<UINavigationController>,
    /// Pane nodes with their role.
    pub panes: Vec<(NodeId, PaneRole)>,
    /// The inspector's controller below iOS 26, presented as a sheet.
    sheet: Rc<RefCell<Option<Retained<UIViewController>>>>,
}

impl ScaffoldNative {
    pub fn new(mtm: MainThreadMarker, wake: Wake) -> Self {
        let host = NdLayerView::new(mtm, &ViewLook::default());
        let split = UISplitViewController::initWithStyle(
            UISplitViewController::alloc(mtm),
            UISplitViewControllerStyle::DoubleColumn,
        );
        split.setPrimaryBackgroundStyle(UISplitViewControllerBackgroundStyle::Sidebar);
        let delegate = NdSplitDelegate::new(mtm, wake);
        split.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let placeholder = in_stack(&UIViewController::new(mtm));
        let this = Self { host, split, delegate, placeholder, panes: Vec::new(), sheet: Rc::default() };
        this.sync();
        this
    }

    /// Asks for a layout pass when the split view collapses or expands.
    pub fn set_hook(&self, hook: Hook) {
        *self.delegate.ivars().hook.borrow_mut() = Some(hook);
    }

    pub fn uninstall(&self) {
        uninstall(&self.split);
    }

    /// Adds a pane where its role puts it; `emit` reports the user's collapses of a side pane.
    pub fn insert(&mut self, node: NodeId, pane: &PaneNative, emit: Emit, hook: Hook) {
        self.panes.retain(|(n, _)| *n != node);
        self.panes.push((node, pane.role));
        if let Some(column) = &pane.column {
            column.view.set_hook(Some(hook));
        }
        match (pane.role, &pane.column) {
            (PaneRole::Overlay, _) => {
                let view = self.split.view().expect("a split view");
                view.addSubview(&pane.content);
            }
            (PaneRole::Inspector, Some(column)) if !has_inspector_column() => {
                *self.sheet.borrow_mut() = Some(column.controller.clone());
            }
            (role, Some(column)) => {
                self.split.setViewController_forColumn(Some(&in_stack(&column.controller)), column_of(role));
                if role == PaneRole::Inspector {
                    *self.delegate.ivars().inspector.borrow_mut() = Some(column.controller.clone());
                    self.delegate.close_inspector_as_sheet(&self.split);
                }
            }
            (_, None) => {}
        }
        if matches!(pane.role, PaneRole::Sidebar | PaneRole::Inspector) {
            let reports = &self.delegate.ivars().reports;
            reports.borrow_mut().retain(|r| !Rc::ptr_eq(&r.collapsed, &pane.collapsed));
            reports.borrow_mut().push(Report { role: pane.role, emit, collapsed: pane.collapsed.clone() });
        }
        self.sync();
        self.apply(pane, &pane.props, true);
    }

    pub fn remove(&mut self, node: NodeId, pane: &PaneNative) {
        self.panes.retain(|(n, _)| *n != node);
        self.delegate.ivars().reports.borrow_mut().retain(|r| !Rc::ptr_eq(&r.collapsed, &pane.collapsed));
        if let Some(column) = &pane.column {
            column.view.set_hook(None);
        }
        match (pane.role, &pane.column) {
            (PaneRole::Overlay, _) => pane.content.removeFromSuperview(),
            (PaneRole::Inspector, Some(_)) if !has_inspector_column() => {
                if let Some(sheet) = self.sheet.borrow_mut().take()
                    && sheet.presentingViewController().is_some()
                {
                    sheet.dismissViewControllerAnimated_completion(false, None);
                }
            }
            (role, Some(_)) => {
                if role == PaneRole::Inspector {
                    self.delegate.ivars().inspector.take();
                }
                self.split.setViewController_forColumn(None, column_of(role))
            }
            (_, None) => {}
        }
        self.sync();
    }

    pub fn has(&self, role: PaneRole) -> bool {
        self.panes.iter().any(|(_, r)| *r == role)
    }

    /// Without a sidebar the split shows only the content: no primary column, no button or
    /// swipe to bring one in.
    fn sync(&self) {
        let sidebar = self.has(PaneRole::Sidebar);
        if !sidebar {
            self.split.setViewController_forColumn(Some(&self.placeholder), UISplitViewControllerColumn::Primary);
            self.split.setPreferredDisplayMode(UISplitViewControllerDisplayMode::SecondaryOnly);
            self.delegate.ivars().sidebar_on_top.set(false);
            // Under the placeholder's bar, which shows the collapsed stack, the content is a
            // top-level screen: its title is large, and nothing leads back to the placeholder.
            self.placeholder.navigationBar().setPrefersLargeTitles(true);
            if let Some(pop) = self.placeholder.interactivePopGestureRecognizer() {
                pop.setEnabled(false);
            }
        }
        let content = self.split.viewControllerForColumn(UISplitViewControllerColumn::Secondary);
        if let Some(nav) = content.and_then(|c| c.downcast::<UINavigationController>().ok()) {
            if !sidebar {
                nav.navigationBar().setPrefersLargeTitles(true);
            }
            if let Some(content) = nav.viewControllers().firstObject() {
                content.navigationItem().setHidesBackButton(!sidebar);
            }
        }
        self.split.setPresentsWithGesture(sidebar);
        self.split.setDisplayModeButtonVisibility(if sidebar {
            UISplitViewControllerDisplayModeButtonVisibility::Automatic
        } else {
            UISplitViewControllerDisplayModeButtonVisibility::Never
        });
    }

    /// Applies a side pane's collapse and widths. On an iPhone, where the columns are one
    /// stack, an open sidebar is the stack's root on top and a collapsed one has the content
    /// pushed over it.
    pub fn apply(&self, pane: &PaneNative, props: &PaneProps, first: bool) {
        let changed = |a: Option<f32>, b: Option<f32>| first || a != b;
        let old = &pane.props;
        match pane.role {
            PaneRole::Sidebar => {
                let split = &self.split;
                if changed(old.width, props.width)
                    && let Some(w) = props.width
                {
                    split.setPreferredPrimaryColumnWidth(w.into());
                }
                if changed(old.min_width, props.min_width)
                    && let Some(w) = props.min_width
                {
                    split.setMinimumPrimaryColumnWidth(w.into());
                }
                if changed(old.max_width, props.max_width)
                    && let Some(w) = props.max_width
                {
                    split.setMaximumPrimaryColumnWidth(w.into());
                }
                if first {
                    self.delegate.ivars().sidebar_on_top.set(!props.collapsed);
                    split.setPreferredDisplayMode(if props.collapsed {
                        UISplitViewControllerDisplayMode::SecondaryOnly
                    } else {
                        UISplitViewControllerDisplayMode::Automatic
                    });
                } else if old.collapsed != props.collapsed && pane.collapsed.get() != props.collapsed {
                    pane.collapsed.set(props.collapsed);
                    self.delegate.ivars().sidebar_on_top.set(!props.collapsed);
                    let column = match (split.isCollapsed(), props.collapsed) {
                        (true, true) => UISplitViewControllerColumn::Secondary,
                        (_, false) => UISplitViewControllerColumn::Primary,
                        (false, true) => {
                            split.hideColumn(UISplitViewControllerColumn::Primary);
                            return;
                        }
                    };
                    split.showColumn(column);
                }
            }
            PaneRole::Inspector if has_inspector_column() => {
                let split = &self.split;
                if changed(old.width, props.width)
                    && let Some(w) = props.width
                {
                    split.setPreferredInspectorColumnWidth(w.into());
                }
                if changed(old.min_width, props.min_width)
                    && let Some(w) = props.min_width
                {
                    split.setMinimumInspectorColumnWidth(w.into());
                }
                if changed(old.max_width, props.max_width)
                    && let Some(w) = props.max_width
                {
                    split.setMaximumInspectorColumnWidth(w.into());
                }
                if (first || old.collapsed != props.collapsed) && (first || pane.collapsed.get() != props.collapsed) {
                    pane.collapsed.set(props.collapsed);
                    if props.collapsed {
                        split.hideColumn(UISplitViewControllerColumn::Inspector);
                    } else {
                        split.showColumn(UISplitViewControllerColumn::Inspector);
                    }
                }
            }
            PaneRole::Inspector => {
                if (first || old.collapsed != props.collapsed) && (first || pane.collapsed.get() != props.collapsed) {
                    pane.collapsed.set(props.collapsed);
                    let delegate = self.delegate.clone();
                    let split = self.split.clone();
                    let sheet = self.sheet.borrow().clone();
                    let collapsed = props.collapsed;
                    // Presenting runs UIKit's layout of the window, which frames this backend.
                    crate::events::defer(move || {
                        if let Some(sheet) = sheet {
                            present_inspector(&split, &sheet, &delegate, !collapsed);
                        }
                    });
                }
            }
            PaneRole::Content | PaneRole::Overlay => {}
        }
    }

    /// The inspector toggle: a bar button that shows the inspector if it is hidden and hides
    /// it if it shows, which the split view reports as the user's collapse.
    pub fn inspector_toggle(&self) -> Retained<UIBarButtonItem> {
        let mtm = MainThreadMarker::from(&*self.split);
        let split = objc2::rc::Weak::from_retained(&self.split);
        let delegate = objc2::rc::Weak::from_retained(&self.delegate);
        let sheet = Rc::downgrade(&self.sheet);
        let handler = RcBlock::new(move |_: NonNull<UIAction>| {
            let (Some(split), Some(delegate)) = (split.load(), delegate.load()) else { return };
            if has_inspector_column() {
                if split.isShowingColumn(UISplitViewControllerColumn::Inspector) {
                    split.hideColumn(UISplitViewControllerColumn::Inspector);
                } else {
                    split.showColumn(UISplitViewControllerColumn::Inspector);
                }
            } else if let Some(sheet) = sheet.upgrade().and_then(|s| s.borrow().clone()) {
                let open = sheet.presentingViewController().is_some();
                present_inspector(&split, &sheet, &delegate, !open);
                delegate.report(PaneRole::Inspector, open);
            }
        });
        let image = UIImage::systemImageNamed(&NSString::from_str("sidebar.trailing"))
            .or_else(|| UIImage::systemImageNamed(&NSString::from_str("sidebar.right")));
        let action = unsafe {
            UIAction::actionWithTitle_image_identifier_handler(
                &NSString::from_str("Inspector"),
                image.as_deref(),
                None,
                RcBlock::as_ptr(&handler),
                mtm,
            )
        };
        UIBarButtonItem::initWithPrimaryAction(UIBarButtonItem::alloc(mtm), Some(&action))
    }

    /// Where an overlay pane's content goes: `rect` is in the scaffold's coordinates, which nd
    /// lays the overlay out in, and the content sits in the split view's.
    pub fn overlay_frame(&self, rect: CGRect) -> CGRect {
        match self.split.viewIfLoaded() {
            Some(view) => self.host.convertRect_toView(rect, Some(&view)),
            None => rect,
        }
    }
}

/// Makes `child` (a split or tab bar controller) a child of the window's controller, its view
/// over the window's bounds and above nd's content view.
pub(crate) fn install(child: &UIViewController, parent: &UIViewController) {
    if child.parentViewController().is_some() {
        return;
    }
    let Some(parent_view) = parent.view() else { return };
    parent.addChildViewController(child);
    let view = child.view().expect("a controller's view");
    view.setFrame(parent_view.bounds());
    view.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
    parent_view.addSubview(&view);
    child.didMoveToParentViewController(Some(parent));
}

/// Takes `child` back out of its parent controller.
pub(crate) fn uninstall(child: &UIViewController) {
    if child.parentViewController().is_none() {
        return;
    }
    child.willMoveToParentViewController(None);
    if let Some(view) = child.viewIfLoaded() {
        view.removeFromSuperview();
    }
    child.removeFromParentViewController();
}

fn column_of(role: PaneRole) -> UISplitViewControllerColumn {
    match role {
        PaneRole::Sidebar => UISplitViewControllerColumn::Primary,
        PaneRole::Inspector => UISplitViewControllerColumn::Inspector,
        PaneRole::Content | PaneRole::Overlay => UISplitViewControllerColumn::Secondary,
    }
}

/// Presents or dismisses the inspector's sheet (below iOS 26): medium and large detents, the
/// HIG's inspector on a phone.
fn present_inspector(split: &UISplitViewController, sheet: &UIViewController, delegate: &NdSplitDelegate, show: bool) {
    let presented = sheet.presentingViewController().is_some();
    if show == presented {
        return;
    }
    if !show {
        sheet.dismissViewControllerAnimated_completion(true, None);
        return;
    }
    if split.viewIfLoaded().and_then(|v| v.window()).is_none() {
        return;
    }
    sheet.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    if let Some(presentation) = sheet.sheetPresentationController() {
        let mtm = MainThreadMarker::from(sheet);
        presentation.setDetents(&NSArray::from_retained_slice(&[
            UISheetPresentationControllerDetent::mediumDetent(mtm),
            UISheetPresentationControllerDetent::largeDetent(mtm),
        ]));
        presentation.setPrefersGrabberVisible(true);
    }
    if let Some(presentation) = sheet.presentationController() {
        unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(delegate))) };
    }
    let mut top: Retained<UIViewController> = Retained::into_super(split.retain());
    while let Some(next) = top.presentedViewController() {
        top = next;
    }
    top.presentViewController_animated_completion(sheet, true, None);
}

/// `view` is in a split collapsed to one stack (an iPhone, a narrow iPad window), where a sidebar
/// row pushes the content rather than showing beside it.
pub(crate) fn in_one_stack(view: &UIView) -> bool {
    let mut cursor = view.nextResponder();
    while let Some(responder) = cursor {
        if let Some(controller) = responder.downcast_ref::<UIViewController>()
            && let Some(split) = controller.splitViewController()
        {
            return split.isCollapsed();
        }
        cursor = responder.nextResponder();
    }
    false
}

/// Shows the content over the sidebar where the split is one stack (an iPhone, a narrow iPad
/// window), as selecting a sidebar row does in the system's apps; nothing where both show.
/// `from` is any view in the scaffold's sidebar.
pub(crate) fn show_content(from: &UIView) {
    let mut cursor = from.nextResponder();
    while let Some(responder) = cursor {
        if let Some(controller) = responder.downcast_ref::<UIViewController>()
            && let Some(split) = controller.splitViewController()
        {
            if split.isCollapsed() {
                split.showColumn(UISplitViewControllerColumn::Secondary);
            }
            return;
        }
        cursor = responder.nextResponder();
    }
}
