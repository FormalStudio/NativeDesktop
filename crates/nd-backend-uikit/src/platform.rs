//! nd owns `UIApplicationMain`: [`NdAppDelegate`] hands every scene session [`NdSceneDelegate`],
//! whose callbacks reach the app host. UIKit creates both by class name (a restored scene's
//! delegate included), so they carry no state of their own.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIApplication, UIApplicationDelegate, UIApplicationLaunchOptionsKey, UIMenuBuilder, UIResponder, UIScene, UISceneConfiguration,
    UISceneDelegate, UISceneSession, UIWindowScene, UIWindowSceneDelegate,
};

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    // A responder, so the main menu system asks it to build the app's menus.
    #[unsafe(super(UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NdAppDelegate"]
    pub(crate) struct NdAppDelegate;

    impl NdAppDelegate {
        #[unsafe(method(buildMenuWithBuilder:))]
        fn build_menu(&self, builder: &ProtocolObject<dyn UIMenuBuilder>) {
            let _: () = unsafe { msg_send![super(self), buildMenuWithBuilder: builder] };
            crate::app_host::build_menu(builder);
        }
    }

    unsafe impl NSObjectProtocol for NdAppDelegate {}

    unsafe impl UIApplicationDelegate for NdAppDelegate {
        #[unsafe(method(application:didFinishLaunchingWithOptions:))]
        fn did_finish_launching(
            &self,
            _application: &UIApplication,
            _options: Option<&NSDictionary<UIApplicationLaunchOptionsKey, AnyObject>>,
        ) -> bool {
            if let Some(started) = LAUNCHED.take() {
                crate::events::defer(started);
            }
            true
        }

        // Set here as well as in the Info.plist, so a bundle whose scene manifest names another
        // delegate class still connects its scenes to nd.
        #[unsafe(method_id(application:configurationForConnectingSceneSession:options:))]
        fn configuration_for_scene(
            &self,
            _application: &UIApplication,
            session: &UISceneSession,
            _options: &AnyObject,
        ) -> Retained<UISceneConfiguration> {
            let configuration = UISceneConfiguration::initWithName_sessionRole(
                UISceneConfiguration::alloc(self.mtm()),
                Some(&NSString::from_str("Default Configuration")),
                &session.role(),
            );
            unsafe { configuration.setDelegateClass(Some(NdSceneDelegate::class())) };
            configuration
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _application: &UIApplication) {
            crate::app_host::app_will_quit();
        }
    }
);

define_class!(
    // SAFETY: as for NdAppDelegate.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NdSceneDelegate"]
    pub(crate) struct NdSceneDelegate;

    unsafe impl NSObjectProtocol for NdSceneDelegate {}

    unsafe impl UIWindowSceneDelegate for NdSceneDelegate {}

    unsafe impl UISceneDelegate for NdSceneDelegate {
        #[unsafe(method(scene:willConnectToSession:options:))]
        fn will_connect(&self, scene: &UIScene, _session: &UISceneSession, _options: &AnyObject) {
            if let Some(scene) = scene.downcast_ref::<UIWindowScene>() {
                crate::app_host::scene_connected(scene);
            }
        }

        #[unsafe(method(sceneDidDisconnect:))]
        fn did_disconnect(&self, scene: &UIScene) {
            crate::app_host::scene_disconnected(scene);
        }

        #[unsafe(method(sceneDidBecomeActive:))]
        fn did_become_active(&self, scene: &UIScene) {
            crate::app_host::scene_activated(scene, true);
        }

        #[unsafe(method(sceneWillResignActive:))]
        fn will_resign_active(&self, scene: &UIScene) {
            crate::app_host::scene_activated(scene, false);
        }
    }
);

thread_local! {
    static LAUNCHED: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
}

/// Runs UIKit's application main with nd's delegates and no app host, calling `started` on the
/// first run loop turn after launch: for tests that build a backend and its windows themselves.
/// Never returns.
pub fn launch(started: impl FnOnce() + 'static) -> ! {
    let mtm = MainThreadMarker::new().expect("UIKit runs on the main thread");
    LAUNCHED.set(Some(Box::new(started)));
    main(mtm)
}

/// Runs UIKit's application main with nd's delegates. Never returns.
pub(crate) fn main(mtm: MainThreadMarker) -> ! {
    // UIKit can restore a scene delegate by class name without asking for a configuration.
    let _ = NdSceneDelegate::class();
    let delegate = NSString::from_class(NdAppDelegate::class());
    UIApplication::main(None, Some(&delegate), mtm)
}
