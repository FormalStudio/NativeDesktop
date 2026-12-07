//! `tab_view()` and `tab_strip()` on UIKit. A tab view that is the window (its view fills the
//! window's content) is a `UITabBarController`: the floating Liquid Glass tab bar on an iPhone,
//! the tab bar at the top that turns into a sidebar on an iPad, both the system's. Each tab is a
//! column ([`Column`]) in its own navigation controller, whose bar carries the toolbar inside
//! that tab's page; the pages are layout boundaries laid out at their column's size. iOS 18 and
//! later get `UITab`s, earlier releases the tab bar's view controllers.
//!
//! A tab strip anywhere else switches views within a screen, which iOS does with a
//! `UISegmentedControl` (the HIG's segmented control). Document tabs (`TabStyle::Strip`) have no
//! iOS idiom; the backend leaves them unmapped.
//!
//! Selection is controlled: a tap reports [`TabChanged`], and the app's id comes back as the
//! selected tab.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_components::{TabChanged, TabStripProps};
use nd_core::{NodeId, Size};
use nd_ui::events::Emit;
use nd_ui::prelude::SharedString;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::CGRect;
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSString};
use objc2_ui_kit::{
    UIControlEvents, UINavigationController, UISegmentedControl, UITab, UITabBarController, UITabBarControllerDelegate,
    UITabBarItem, UIView, UIViewController,
};

use crate::events::Wake;
use crate::scaffold::Column;

/// `UITab` exists: iOS 18 or later.
fn has_tabs() -> bool {
    AnyClass::get(c"UITab").is_some()
}

pub struct DelegateIvars {
    emit: Emit,
    wake: Wake,
    ids: Rc<RefCell<Vec<SharedString>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct NdTabsDelegate;

    unsafe impl NSObjectProtocol for NdTabsDelegate {}

    unsafe impl UITabBarControllerDelegate for NdTabsDelegate {
        #[unsafe(method(tabBarController:shouldSelectTab:))]
        fn should_select_tab(&self, _controller: &UITabBarController, tab: &UITab) -> bool {
            self.picked(tab.identifier().to_string().into());
            true
        }

        #[unsafe(method(tabBarController:shouldSelectViewController:))]
        fn should_select(&self, controller: &UITabBarController, picked: &UIViewController) -> bool {
            let index = controller.viewControllers().and_then(|all| all.iter().position(|c| std::ptr::eq(&*c, picked)));
            let id = index.and_then(|i| self.ivars().ids.borrow().get(i).cloned());
            if let Some(id) = id {
                self.picked(id);
            }
            true
        }
    }
);

impl NdTabsDelegate {
    fn picked(&self, id: SharedString) {
        self.ivars().emit.emit(TabChanged { id });
        self.ivars().wake.wake();
    }
}

/// A window-level tab view's tab bar controller.
pub(crate) struct TabBar {
    pub controller: Retained<UITabBarController>,
    _delegate: Retained<NdTabsDelegate>,
    /// One per tab, in order.
    pub columns: Vec<Column>,
    /// Page nodes in order, as nd mounts them in the page stack.
    pub pages: Vec<NodeId>,
    /// The page stack, whose children are the pages.
    pub stack: NodeId,
}

pub(crate) struct TabsNative {
    pub props: TabStripProps,
    /// The node's view: the segmented control, hidden while the tab bar shows the tabs.
    segmented: Retained<UISegmentedControl>,
    emit: Emit,
    wake: Wake,
    ids: Rc<RefCell<Vec<SharedString>>>,
    pub bar: Option<TabBar>,
}

impl TabsNative {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &TabStripProps) -> Self {
        let segmented = UISegmentedControl::initWithFrame(UISegmentedControl::alloc(mtm), CGRect::ZERO);
        let ids: Rc<RefCell<Vec<SharedString>>> = Rc::default();
        let (send, wake2, ids2) = (emit.clone(), wake.clone(), ids.clone());
        crate::forms::on(&segmented, UIControlEvents::ValueChanged, move |s: &UISegmentedControl| {
            let index = s.selectedSegmentIndex();
            if let Some(id) = usize::try_from(index).ok().and_then(|i| ids2.borrow().get(i).cloned()) {
                send.emit(TabChanged { id });
                wake2.wake();
            }
        });
        let this = Self { props: props.clone(), segmented, emit, wake, ids, bar: None };
        this.apply_segments(None);
        this
    }

    pub fn view(&self) -> &UIView {
        &self.segmented
    }

    pub fn update(&mut self, props: &TabStripProps) {
        let old = std::mem::replace(&mut self.props, props.clone());
        self.apply_segments(Some(&old));
        if let Some(bar) = &self.bar {
            apply_tabs(bar, &self.props, old.tabs != props.tabs);
        }
    }

    /// The strip's own size: none once the tab bar shows the tabs.
    pub fn measure(&self) -> Size {
        if self.bar.is_some() {
            return Size::default();
        }
        crate::forms::fitting(&self.segmented, None)
    }

    fn apply_segments(&self, old: Option<&TabStripProps>) {
        let s = &self.segmented;
        let new = &self.props;
        *self.ids.borrow_mut() = new.tabs.iter().map(|t| t.id.clone()).collect();
        if old.is_none_or(|o| o.tabs != new.tabs) {
            s.removeAllSegments();
            for (i, tab) in new.tabs.iter().enumerate() {
                s.insertSegmentWithTitle_atIndex_animated(Some(&NSString::from_str(&tab.title)), i, false);
            }
        }
        s.setEnabled(new.enabled);
        let selected = new.selected_index().map_or(-1, |i| i as isize);
        if s.selectedSegmentIndex() != selected {
            s.setSelectedSegmentIndex(selected);
        }
        crate::forms::set_accessibility_label(s, new.label.as_ref());
    }

    /// Hosts the tabs in a tab bar controller over `parent`, each page's view in its tab's
    /// column. `pages` are the page nodes and views in order; `hook` asks for a layout pass when
    /// a column's size or bars change.
    pub fn promote(
        &mut self,
        parent: &UIViewController,
        stack: NodeId,
        pages: Vec<(NodeId, Retained<UIView>)>,
        hook: crate::scaffold::Hook,
    ) {
        let mtm = MainThreadMarker::from(parent);
        let controller = UITabBarController::new(mtm);
        let delegate = NdTabsDelegate::alloc(mtm).set_ivars(DelegateIvars {
            emit: self.emit.clone(),
            wake: self.wake.clone(),
            ids: self.ids.clone(),
        });
        let delegate: Retained<NdTabsDelegate> = unsafe { msg_send![super(delegate), init] };
        controller.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let columns: Vec<Column> = self
            .props
            .tabs
            .iter()
            .map(|_| {
                let column = Column::new(mtm, &UIView::new(mtm));
                column.view.setBackgroundColor(Some(&objc2_ui_kit::UIColor::systemBackgroundColor()));
                column.view.set_hook(Some(hook.clone()));
                column
            })
            .collect();
        let bar =
            TabBar { controller, _delegate: delegate, columns, pages: pages.iter().map(|(n, _)| *n).collect(), stack };
        apply_tabs(&bar, &self.props, true);
        for (i, (_, view)) in pages.iter().enumerate() {
            if let Some(column) = bar.column_for(i, self.props.selected_index()) {
                column.view.addSubview(view);
            }
        }
        self.segmented.setHidden(true);
        crate::scaffold::install(&bar.controller, parent);
        self.bar = Some(bar);
    }

    /// The column page `node` shows in, while the tab bar hosts the pages.
    pub fn column_of(&self, node: NodeId) -> Option<&Column> {
        let bar = self.bar.as_ref()?;
        let index = bar.pages.iter().position(|p| *p == node)?;
        bar.column_for(index, self.props.selected_index())
    }
}

impl TabBar {
    /// The column of the page at `index`: its own tab while every page is mounted, the
    /// selected tab while only the selected page is.
    fn column_for(&self, index: usize, selected: Option<usize>) -> Option<&Column> {
        let tab = if self.pages.len() == self.columns.len() { Some(index) } else { selected };
        self.columns.get(tab?)
    }
}

/// Builds the tab bar's tabs when they changed, and selects the app's tab.
fn apply_tabs(bar: &TabBar, props: &TabStripProps, rebuild: bool) {
    let c = &bar.controller;
    let mtm = MainThreadMarker::from(&**c);
    if rebuild {
        let navs: Vec<Retained<UINavigationController>> = bar
            .columns
            .iter()
            .zip(&props.tabs)
            .map(|(column, tab)| {
                let title = NSString::from_str(&tab.title);
                column.controller.setTitle(Some(&title));
                column.controller.navigationItem().setTitle(Some(&title));
                match column.controller.navigationController() {
                    Some(nav) => nav,
                    None => {
                        let nav = UINavigationController::initWithRootViewController(
                            UINavigationController::alloc(mtm),
                            &column.controller,
                        );
                        nav.navigationBar().setPrefersLargeTitles(true);
                        nav
                    }
                }
            })
            .collect();
        if has_tabs() {
            let tabs: Vec<Retained<UITab>> = navs
                .iter()
                .zip(&props.tabs)
                .map(|(nav, tab)| {
                    let image = tab.icon.as_ref().and_then(|i| crate::icons::symbol(i.lucide()));
                    let nav = nav.clone();
                    let provider = RcBlock::new(move |_: NonNull<UITab>| -> NonNull<UIViewController> {
                        let controller: &UIViewController = &nav;
                        NonNull::from(controller)
                    });
                    unsafe {
                        UITab::initWithTitle_image_identifier_viewControllerProvider(
                            UITab::alloc(mtm),
                            &NSString::from_str(&tab.title),
                            image.as_deref(),
                            &NSString::from_str(&tab.id),
                            Some(&provider),
                        )
                    }
                })
                .collect();
            c.setTabs(&NSArray::from_retained_slice(&tabs));
        } else {
            for (nav, tab) in navs.iter().zip(&props.tabs) {
                let image = tab.icon.as_ref().and_then(|i| crate::icons::symbol(i.lucide()));
                let item = UITabBarItem::initWithTitle_image_tag(
                    UITabBarItem::alloc(mtm),
                    Some(&NSString::from_str(&tab.title)),
                    image.as_deref(),
                    0,
                );
                unsafe { nav.setTabBarItem(Some(&item)) };
            }
            let controllers: Vec<Retained<UIViewController>> = navs.into_iter().map(Retained::into_super).collect();
            c.setViewControllers_animated(Some(&NSArray::from_retained_slice(&controllers)), false);
        }
    }
    let Some(selected) = props.selected_index() else { return };
    if has_tabs() {
        let tabs = c.tabs();
        if let Some(tab) = tabs.iter().nth(selected)
            && c.selectedTab().is_none_or(|t| !std::ptr::eq(&*t, &*tab))
        {
            c.setSelectedTab(Some(&tab));
        }
    } else if c.selectedIndex() != selected {
        c.setSelectedIndex(selected);
    }
}
