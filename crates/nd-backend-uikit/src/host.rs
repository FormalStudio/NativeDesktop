//! One window's host: a `UINavigationController` whose root view controller's view is the
//! window's [`NdRootView`], its display clock, and where it shows: a `UIWindow` of its own on a
//! window scene, or presented as a page sheet over another window's controller (a
//! `WindowKind::Sheet`, or a window opened when every scene already hosts one). The navigation
//! bar shows only while the window's tree has a toolbar (`crate::toolbar`).

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use nd_core::{Size, WindowId};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{MainThreadMarker, NSArray, NSNumber, NSObjectProtocol};
use objc2_ui_kit::{
    UIAdaptivePresentationControllerDelegate, UICommand, UIKeyCommand, UIModalPresentationStyle, UINavigationController,
    UIPresentationController, UIResponder, UITraitCollection, UITraitEnvironment, UIViewController, UIWindow,
    UIWindowScene,
};

use crate::backend::{UiKitBackend, WindowRecord};
use crate::frame_clock::FrameClock;
use crate::views::NdRootView;

#[derive(Default)]
pub struct ControllerIvars {
    root: OnceCell<Retained<NdRootView>>,
    window: Cell<Option<WindowId>>,
}

define_class!(
    // SAFETY: UIViewController has no subclassing requirements beyond calling super in the
    // overrides below, and this type does not implement Drop.
    #[unsafe(super(UIViewController, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ControllerIvars]
    pub(crate) struct NdViewController;

    impl NdViewController {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            self.setView(Some(self.root()));
        }

        // Light and dark switch through the traits of views and controllers; no notification
        // carries them.
        #[unsafe(method(traitCollectionDidChange:))]
        fn trait_collection_did_change(&self, previous: Option<&UITraitCollection>) {
            let _: () = unsafe { msg_send![super(self), traitCollectionDidChange: previous] };
            let now = self.traitCollection();
            let changed = previous.is_none_or(|p| unsafe {
                p.userInterfaceStyle() != now.userInterfaceStyle()
                    || p.preferredContentSizeCategory() != now.preferredContentSizeCategory()
            });
            if changed {
                crate::system_colors::appearance_changed();
            }
        }

        // First responder whenever no text field is, so the window's key commands reach it.
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(viewDidAppear:))]
        fn view_did_appear(&self, animated: bool) {
            let _: () = unsafe { msg_send![super(self), viewDidAppear: animated] };
            self.becomeFirstResponder();
        }

        #[unsafe(method_id(keyCommands))]
        fn key_commands(&self) -> Option<Retained<NSArray<UIKeyCommand>>> {
            crate::app_host::key_commands(self.mtm())
        }

        #[unsafe(method(ndKeyCommand:))]
        fn nd_key_command(&self, command: &UIKeyCommand) {
            if let (Some(id), Some(keystroke)) = (self.ivars().window.get(), crate::keys::keystroke(command)) {
                crate::app_host::key_down(id, &keystroke);
            }
        }

        #[unsafe(method(ndMenuCommand:))]
        fn nd_menu_command(&self, command: &UICommand) {
            let index = command.propertyList().and_then(|p| p.downcast::<NSNumber>().ok()).map(|n| n.as_usize());
            if let (Some(id), Some(action)) = (self.ivars().window.get(), index.and_then(crate::keys::menu_action)) {
                crate::services::dispatch(id, action);
            }
        }
    }

    unsafe impl NSObjectProtocol for NdViewController {}

    unsafe impl UIAdaptivePresentationControllerDelegate for NdViewController {
        // A swipe down on a presented window asks the app, as a close button would on the Mac;
        // a close it allows comes back as the host's drop, which dismisses the sheet.
        #[unsafe(method(presentationControllerShouldDismiss:))]
        fn should_dismiss(&self, _controller: &UIPresentationController) -> bool {
            if let Some(id) = self.ivars().window.get() {
                crate::defer_with_app(move |app| {
                    app.request_close(id);
                });
            }
            false
        }
    }
);

impl NdViewController {
    fn new(mtm: MainThreadMarker, root: &NdRootView, window: WindowId) -> Retained<Self> {
        let ivars = ControllerIvars { root: OnceCell::from(root.retain()), window: Cell::new(Some(window)) };
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe {
            msg_send![super(this), initWithNibName: std::ptr::null::<objc2_foundation::NSString>(), bundle: std::ptr::null::<objc2_foundation::NSBundle>()]
        }
    }

    fn root(&self) -> &NdRootView {
        self.ivars().root.get().expect("root view")
    }
}

/// Where a window shows.
pub enum Place<'a> {
    Scene(&'a UIWindowScene),
    /// A window the caller made: an app without scenes, or a test.
    Window(&'a UIWindow),
    /// Presented as a page sheet over this controller.
    Over(&'a UIViewController),
}

struct Inner {
    id: WindowId,
    window: Option<Retained<UIWindow>>,
    nav: Retained<UINavigationController>,
    root: Retained<NdRootView>,
    backend: UiKitBackend,
    clock: FrameClock,
}

/// Owns the window's nd side. Dropping it closes the window (or dismisses its sheet) and
/// detaches it from the backend.
pub struct WindowHost {
    inner: Rc<Inner>,
}

impl WindowHost {
    pub fn new(backend: &UiKitBackend, id: WindowId, title: &str, place: Place<'_>) -> Self {
        let mtm = MainThreadMarker::new().expect("main thread");
        let root = NdRootView::new(mtm);
        let controller = NdViewController::new(mtm, &root, id);
        controller.setTitle(Some(&objc2_foundation::NSString::from_str(title)));
        let nav = UINavigationController::initWithRootViewController(UINavigationController::alloc(mtm), &controller);
        nav.setNavigationBarHidden(true);
        let window = match place {
            Place::Scene(scene) => {
                let window = UIWindow::initWithWindowScene(UIWindow::alloc(mtm), scene);
                window.setRootViewController(Some(&nav));
                window.makeKeyAndVisible();
                Some(window)
            }
            Place::Window(window) => {
                window.setRootViewController(Some(&nav));
                window.makeKeyAndVisible();
                None
            }
            Place::Over(parent) => {
                nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
                if let Some(presentation) = nav.presentationController() {
                    unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(&*controller))) };
                }
                parent.presentViewController_animated_completion(&nav, true, None);
                None
            }
        };
        let clock = FrameClock::new(mtm);
        backend.add_window(
            id,
            WindowRecord { root: root.clone(), nav: nav.clone(), controller: Retained::into_super(controller.clone()) },
        );
        Self { inner: Rc::new(Inner { id, window, nav, root, backend: backend.clone(), clock }) }
    }

    pub fn id(&self) -> WindowId {
        self.inner.id
    }

    /// The controller other windows present over: this window's topmost presented one.
    pub(crate) fn top_controller(&self) -> Retained<UIViewController> {
        let mut top: Retained<UIViewController> = Retained::into_super(self.inner.nav.clone());
        while let Some(next) = top.presentedViewController() {
            top = next;
        }
        top
    }

    /// The scene the window shows on, its own or its presenter's.
    pub(crate) fn scene(&self) -> Option<Retained<UIWindowScene>> {
        let view = self.inner.root.window()?;
        view.windowScene()
    }

    pub(crate) fn has_own_window(&self) -> bool {
        self.inner.window.is_some()
    }

    pub fn clock(&self) -> &FrameClock {
        &self.inner.clock
    }

    /// Points per pixel of the screen the window shows on.
    pub fn scale(&self) -> f32 {
        self.inner.root.contentScaleFactor() as f32
    }

    /// Runs `layout` with the content size inside UIKit's layout pass: on every display cycle
    /// that needs it, a rotation and the keyboard moving alike. It is where the transaction
    /// carrying frames for this window commits.
    pub fn on_layout(&self, layout: impl Fn(Size) + 'static) {
        self.inner.root.set_layout_hook(Some(Rc::new(layout)));
    }

    /// Asks UIKit for a layout pass on the next display cycle.
    pub fn request_layout(&self) {
        self.inner.root.setNeedsLayout();
    }
}

impl Drop for WindowHost {
    fn drop(&mut self) {
        let inner = &self.inner;
        inner.root.set_layout_hook(None);
        match &inner.window {
            Some(window) => {
                window.setHidden(true);
                window.setRootViewController(None);
            }
            None => {
                if inner.nav.presentingViewController().is_some() {
                    inner.nav.dismissViewControllerAnimated_completion(true, None);
                }
            }
        }
        inner.backend.remove_window(inner.id);
    }
}
