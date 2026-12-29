//! The UIKit chrome services: alerts as `UIAlertController`, context menus as the system's
//! context menu (`UIContextMenuInteraction`) on a long press, or an action sheet anchored to
//! the node when the app opens a menu from a tap. The app's menus go to the main menu system
//! (`crate::keys`), open and save dialogs to the document picker (`crate::documents`). iOS has
//! no about panel: that call shows nothing.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use nd_components::services::{AlertCallback, ChromeServices, OpenCallback, SaveCallback};
use nd_components::{
    Alert, AlertResponse, ButtonRole, ContextMenu, ContextMenuRequested, Menu, MenuItem, OpenDialog, SaveDialog,
};
use nd_core::{NodeId, WindowId};
use nd_gpui::gpui::Action;
use nd_ui::App;
use nd_ui::events::Emit;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIAction, UIAlertAction, UIAlertActionStyle, UIAlertController, UIAlertControllerStyle, UIContextMenuConfiguration,
    UIContextMenuInteraction, UIContextMenuInteractionDelegate, UIMenu, UIMenuElement, UIMenuElementAttributes,
    UIMenuElementState, UIMenuOptions, UIView,
};

use crate::UiKitBackend;
use crate::app_host::defer_with_app;

thread_local! {
    /// The node a long press is asking for its menu, while the app answers.
    static ASKING: Cell<Option<NodeId>> = const { Cell::new(None) };
    /// The app's answer: the menu `show_context_menu` was handed for the asking node.
    static ANSWER: RefCell<Option<(WindowId, ContextMenu)>> = const { RefCell::new(None) };
}

/// Runs `f` once from a block UIKit may only declare as `Fn`.
fn once<A>(f: impl FnOnce(A) + 'static) -> impl Fn(A) + 'static {
    let f = Cell::new(Some(f));
    move |a| {
        if let Some(f) = f.take() {
            f(a);
        }
    }
}

pub(crate) fn dispatch(window: WindowId, action: Box<dyn Action>) {
    defer_with_app(move |app| {
        app.dispatch_action(window, &*action);
    });
}

/// `items` as UIKit menu elements; separators split them into inline groups.
fn elements(mtm: MainThreadMarker, window: WindowId, items: Vec<MenuItem>) -> Retained<NSArray<UIMenuElement>> {
    let mut groups: Vec<Vec<Retained<UIMenuElement>>> = vec![Vec::new()];
    for item in items {
        match item {
            MenuItem::Separator => groups.push(Vec::new()),
            MenuItem::Submenu(menu) => {
                let Menu { title, items, .. } = menu;
                let children = elements(mtm, window, items);
                let sub = UIMenu::menuWithTitle_children(&NSString::from_str(&title), &children, mtm);
                groups.last_mut().expect("a group").push(Retained::into_super(sub));
            }
            MenuItem::Action { label, action, icon, destructive, enabled, checked } => {
                let image = icon.and_then(|i| crate::icons::symbol(i.lucide()));
                let handler = RcBlock::new(move |_: NonNull<UIAction>| dispatch(window, action.boxed_clone()));
                let ui = unsafe {
                    UIAction::actionWithTitle_image_identifier_handler(
                        &NSString::from_str(&label),
                        image.as_deref(),
                        None,
                        RcBlock::as_ptr(&handler),
                        mtm,
                    )
                };
                let mut attributes = UIMenuElementAttributes::empty();
                if destructive {
                    attributes |= UIMenuElementAttributes::Destructive;
                }
                if !enabled {
                    attributes |= UIMenuElementAttributes::Disabled;
                }
                ui.setAttributes(attributes);
                if checked {
                    ui.setState(UIMenuElementState::On);
                }
                groups.last_mut().expect("a group").push(Retained::into_super(ui));
            }
            _ => {}
        }
    }
    groups.retain(|g| !g.is_empty());
    if groups.len() == 1 {
        return NSArray::from_retained_slice(&groups.pop().expect("one group"));
    }
    let inline: Vec<Retained<UIMenuElement>> = groups
        .into_iter()
        .map(|g| {
            let menu = UIMenu::menuWithTitle_image_identifier_options_children(
                &NSString::new(),
                None,
                None,
                UIMenuOptions::DisplayInline,
                &NSArray::from_retained_slice(&g),
                mtm,
            );
            Retained::into_super(menu)
        })
        .collect();
    NSArray::from_retained_slice(&inline)
}

pub struct MenuIvars {
    emit: Emit,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuIvars]
    struct NdMenuDelegate;

    unsafe impl NSObjectProtocol for NdMenuDelegate {}

    unsafe impl UIContextMenuInteractionDelegate for NdMenuDelegate {
        // UIKit wants the menu before this returns, so the request runs through the app now
        // rather than on a later turn: the handler's `show_context_menu` is the answer.
        #[unsafe(method_id(contextMenuInteraction:configurationForMenuAtLocation:))]
        fn configuration(
            &self,
            _interaction: &UIContextMenuInteraction,
            location: CGPoint,
        ) -> Option<Retained<UIContextMenuConfiguration>> {
            self.ask(location)
        }
    }
);

impl NdMenuDelegate {
    fn ask(&self, location: CGPoint) -> Option<Retained<UIContextMenuConfiguration>> {
        let emit = &self.ivars().emit;
        let node = emit.node();
        ask_menu(self.mtm(), node, || {
            emit.emit(ContextMenuRequested { node, x: location.x as f32, y: location.y as f32 })
        })
    }
}

/// The menu the app answers `request` with for `node`, run through the app now: UIKit wants it
/// before the delegate call returns.
pub(crate) fn ask_menu(
    mtm: MainThreadMarker,
    node: NodeId,
    request: impl FnOnce(),
) -> Option<Retained<UIContextMenuConfiguration>> {
    request();
    ASKING.set(Some(node));
    crate::app_host::drain_now();
    ASKING.set(None);
    let (window, menu) = ANSWER.take()?;
    let children = elements(mtm, window, menu.items);
    let provider = RcBlock::new(move |_: NonNull<NSArray<UIMenuElement>>| -> *mut UIMenu {
        let menu = UIMenu::menuWithTitle_children(&NSString::new(), &children, mtm);
        Retained::autorelease_return(menu)
    });
    Some(unsafe {
        UIContextMenuConfiguration::configurationWithIdentifier_previewProvider_actionProvider(
            None,
            std::ptr::null_mut(),
            RcBlock::as_ptr(&provider),
            mtm,
        )
    })
}

/// A view's long-press menu: the interaction and its delegate, which UIKit holds weakly.
pub(crate) struct MenuHost {
    delegate: Retained<NdMenuDelegate>,
    interaction: Retained<UIContextMenuInteraction>,
}

impl MenuHost {
    pub fn attach(view: &UIView, emit: Emit) -> Self {
        let mtm = MainThreadMarker::from(view);
        let delegate = NdMenuDelegate::alloc(mtm).set_ivars(MenuIvars { emit });
        let delegate: Retained<NdMenuDelegate> = unsafe { msg_send![super(delegate), init] };
        let interaction = UIContextMenuInteraction::initWithDelegate(
            UIContextMenuInteraction::alloc(mtm),
            ProtocolObject::from_ref(&*delegate),
        );
        view.addInteraction(ProtocolObject::from_ref(&*interaction));
        Self { delegate, interaction }
    }

    pub fn detach(self, view: &UIView) {
        view.removeInteraction(ProtocolObject::from_ref(&*self.interaction));
        drop(self.delegate);
    }
}

/// The UIKit chrome services, installed as the `Chrome` global by `nd`.
pub struct UiKitChrome {
    backend: UiKitBackend,
}

impl UiKitChrome {
    pub fn new(backend: UiKitBackend) -> Self {
        Self { backend }
    }
}

impl ChromeServices for UiKitChrome {
    fn set_menus(&self, _cx: &mut App, menus: Vec<Menu>) {
        if let Some(mtm) = MainThreadMarker::new() {
            crate::keys::set_menus(mtm, menus);
        }
    }

    fn show_context_menu(&self, _cx: &mut App, window: WindowId, node: NodeId, x: f32, y: f32, menu: ContextMenu) {
        if ASKING.get() == Some(node) {
            ANSWER.set(Some((window, menu)));
            return;
        }
        // A menu the app opens from a tap: UIKit shows menus only from a button or a long
        // press, so it is an action sheet, a popover from the node on iPad.
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(over) = self.backend.top_controller(window) else { return };
        let view = self.backend.view(node);
        let sheet = UIAlertController::alertControllerWithTitle_message_preferredStyle(
            None,
            None,
            UIAlertControllerStyle::ActionSheet,
            mtm,
        );
        for item in menu.items {
            if let MenuItem::Action { label, action, destructive, enabled, .. } = item {
                let handler = RcBlock::new(move |_: NonNull<UIAlertAction>| dispatch(window, action.boxed_clone()));
                let style = if destructive { UIAlertActionStyle::Destructive } else { UIAlertActionStyle::Default };
                let button = UIAlertAction::actionWithTitle_style_handler(
                    Some(&NSString::from_str(&label)),
                    style,
                    Some(&handler),
                    mtm,
                );
                button.setEnabled(enabled);
                sheet.addAction(&button);
            }
        }
        let cancel = UIAlertAction::actionWithTitle_style_handler(
            Some(&NSString::from_str("Cancel")),
            UIAlertActionStyle::Cancel,
            None,
            mtm,
        );
        sheet.addAction(&cancel);
        if let Some(popover) = sheet.popoverPresentationController() {
            if let Some(item) = self.backend.bar_item(node) {
                popover.setSourceItem(Some(ProtocolObject::from_ref(&*item)));
            } else if let Some(view) = view {
                popover.setSourceView(Some(&view));
                popover.setSourceRect(CGRect::new(CGPoint::new(x.into(), y.into()), CGSize::ZERO));
            }
        }
        crate::events::defer(move || over.presentViewController_animated_completion(&sheet, true, None));
    }

    fn alert(&self, _cx: &mut App, window: WindowId, alert: Alert, done: AlertCallback) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(over) = self.backend.top_controller(window) else { return };
        let message = alert.message.as_deref().map(NSString::from_str);
        let controller = UIAlertController::alertControllerWithTitle_message_preferredStyle(
            Some(&NSString::from_str(&alert.title)),
            message.as_deref(),
            UIAlertControllerStyle::Alert,
            mtm,
        );
        let done =
            std::rc::Rc::new(once(move |index: usize| defer_with_app(move |app| done(AlertResponse(index), app))));
        let buttons: Vec<(String, ButtonRole)> = if alert.buttons.is_empty() {
            vec![("OK".to_owned(), ButtonRole::Default)]
        } else {
            alert.buttons.iter().map(|b| (b.label.to_string(), b.role)).collect()
        };
        for (index, (label, role)) in buttons.into_iter().enumerate() {
            let done = done.clone();
            let handler = RcBlock::new(move |_: NonNull<UIAlertAction>| done(index));
            let style = match role {
                ButtonRole::Default => UIAlertActionStyle::Default,
                ButtonRole::Cancel => UIAlertActionStyle::Cancel,
                ButtonRole::Destructive => UIAlertActionStyle::Destructive,
            };
            let action = UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str(&label)),
                style,
                Some(&handler),
                mtm,
            );
            controller.addAction(&action);
            // The first button is the default: bold, and Return on a hardware keyboard.
            if index == 0 && role != ButtonRole::Cancel {
                controller.setPreferredAction(Some(&action));
            }
        }
        crate::events::defer(move || over.presentViewController_animated_completion(&controller, true, None));
    }

    fn open_dialog(&self, _cx: &mut App, window: WindowId, dialog: OpenDialog, done: OpenCallback) {
        let Some(over) = self.backend.top_controller(window) else {
            defer_with_app(move |app| done(None, app));
            return;
        };
        crate::documents::open(&over, &dialog, Box::new(move |paths| defer_with_app(move |app| done(paths, app))));
    }

    fn save_dialog(&self, _cx: &mut App, window: WindowId, dialog: SaveDialog, done: SaveCallback) {
        let Some(over) = self.backend.top_controller(window) else {
            defer_with_app(move |app| done(None, app));
            return;
        };
        crate::documents::save(&over, &dialog, Box::new(move |path| defer_with_app(move |app| done(path, app))));
    }
}
