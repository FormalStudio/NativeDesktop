//! What every UIKit suite shares: one app on the UIKit backend, a window per suite on the
//! simulator's scene, node and view lookups by test id, a pump that runs the run loop and drains
//! native events the way the host does, and renders of the window in both appearances.
#![allow(dead_code)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_backend_uikit::objc2::rc::Retained;
use nd_backend_uikit::objc2::{AnyThread, MainThreadOnly};
use nd_backend_uikit::objc2_foundation::{MainThreadMarker, NSDate, NSRunLoop};
use nd_backend_uikit::objc2_ui_kit::{
    UIApplication, UIControl, UIEdgeInsets, UIGraphicsImageRenderer, UIGraphicsImageRendererContext,
    UINavigationController, UIScreen, UIUserInterfaceStyle, UIView, UIWindow, UIWindowScene,
};
use nd_backend_uikit::{Place, UiKitBackend, WindowHost};
use nd_ui::prelude::*;
use nd_ui::{App, NodeId, SemanticNode, WindowId};

pub struct Checks(pub u32);

impl Checks {
    pub fn check(&mut self, ok: bool, what: &str) {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.0 += 1;
        }
    }
}

pub struct Rig {
    pub mtm: MainThreadMarker,
    pub backend: UiKitBackend,
    pub app: Rc<RefCell<App>>,
    pub window: Retained<UIWindow>,
}

/// One suite's window; closing it is the suite's last step.
pub struct Opened<V: 'static> {
    pub handle: WindowHandle<V>,
    host: WindowHost,
}

impl<V: 'static> Opened<V> {
    pub fn id(&self) -> WindowId {
        self.handle.id()
    }
}

/// The scene UIKit connected for the process, waiting for it briefly. A process without a
/// bundle may get none, and then windows go on the main screen.
fn scene(mtm: MainThreadMarker) -> Option<Retained<UIWindowScene>> {
    for _ in 0..50 {
        let scenes = UIApplication::sharedApplication(mtm).connectedScenes();
        if let Some(scene) = scenes.iter().find_map(|s| s.downcast::<UIWindowScene>().ok()) {
            return Some(scene);
        }
        run_loop(0.02);
    }
    None
}

fn run_loop(seconds: f64) {
    NSRunLoop::mainRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

impl Rig {
    pub fn new() -> Self {
        let mtm = MainThreadMarker::new().expect("main thread");
        let window = match scene(mtm) {
            Some(scene) => UIWindow::initWithWindowScene(UIWindow::alloc(mtm), &scene),
            #[allow(deprecated)]
            None => UIWindow::initWithFrame(UIWindow::alloc(mtm), UIScreen::mainScreen(mtm).bounds()),
        };
        let backend = UiKitBackend::new(mtm);
        backend.on_wake(|| {});
        let app = App::with_backend(Box::new(backend.clone()));
        Self { mtm, backend, app: Rc::new(RefCell::new(app)), window }
    }

    pub fn open<V: Render>(&self, title: &str, build: impl FnOnce(&mut Context<V>) -> V) -> Opened<V> {
        let handle = self.app.borrow_mut().open_window(WindowOptions::main(title), |_, cx| cx.new(build));
        let id = handle.id();
        let host = WindowHost::new(&self.backend, id, title, Place::Window(&self.window));
        // A spawned process has no scene, so the window gets no insets of its own: these are an
        // iPhone 17 Pro's (status bar and Dynamic Island, home indicator).
        if let Some(root) = self.window.rootViewController() {
            root.setAdditionalSafeAreaInsets(UIEdgeInsets { top: 62., left: 0., bottom: 34., right: 0. });
        }
        let app = Rc::downgrade(&self.app);
        let scale = host.scale();
        host.on_layout(move |size| {
            let Some(app) = app.upgrade() else { return };
            let Ok(mut app) = app.try_borrow_mut() else { return };
            app.resize_window(id, size);
            app.set_window_scale(id, scale);
            app.frame();
        });
        let opened = Opened { handle, host };
        self.pump();
        opened
    }

    pub fn close<V>(&self, opened: Opened<V>) {
        self.app.borrow_mut().close_window(opened.id());
        drop(opened.host);
        self.pump();
    }

    /// Runs the main run loop briefly, then drains native events and renders, as the host does,
    /// and lays the window out.
    pub fn pump(&self) {
        run_loop(0.05);
        {
            let mut app = self.app.borrow_mut();
            app.drain_events();
            app.frame();
        }
        self.window.layoutIfNeeded();
        run_loop(0.05);
    }

    pub fn update<V: 'static, R>(&self, opened: &Opened<V>, f: impl FnOnce(&mut V, &mut Context<V>) -> R) -> R {
        let r = {
            let mut app = self.app.borrow_mut();
            let r = opened.handle.root().update(&mut app, f);
            app.frame();
            r
        };
        self.pump();
        r
    }

    pub fn read<V: 'static, R>(&self, opened: &Opened<V>, f: impl FnOnce(&V) -> R) -> R {
        let app = self.app.borrow();
        f(opened.handle.root().read(&app))
    }

    pub fn node(&self, window: WindowId, test_id: &str) -> Option<SemanticNode> {
        let app = self.app.borrow();
        let tree = app.semantic_window(window)?;
        tree.root.iter().find(|n| n.test_id.as_deref() == Some(test_id)).cloned()
    }

    pub fn node_id(&self, window: WindowId, test_id: &str) -> NodeId {
        self.node(window, test_id).unwrap_or_else(|| panic!("no node with test id {test_id}")).id
    }

    /// The UIView the backend holds for the node with `test_id`.
    pub fn view(&self, window: WindowId, test_id: &str) -> Retained<UIView> {
        let id = self.node_id(window, test_id);
        self.backend.view(id).unwrap_or_else(|| panic!("{test_id} has no view"))
    }

    /// The UIKit control a forms node shows: its view, or the control beside the label of a
    /// labelled one.
    pub fn control(&self, window: WindowId, test_id: &str) -> Retained<UIView> {
        let view = self.view(window, test_id);
        if view.downcast_ref::<UIControl>().is_some() {
            return view;
        }
        let control = view.subviews().iter().find(|v| v.downcast_ref::<UIControl>().is_some());
        control.unwrap_or(view)
    }

    /// `view`'s frame in window coordinates.
    pub fn frame_in_window(&self, view: &UIView) -> nd_backend_uikit::objc2_core_foundation::CGRect {
        view.convertRect_toView(view.bounds(), Some(&self.window))
    }

    /// The safe area the content sees, in window coordinates.
    pub fn safe_area(&self) -> nd_backend_uikit::objc2_core_foundation::CGRect {
        let nav = self.window.rootViewController().and_then(|c| c.downcast::<UINavigationController>().ok());
        let root = nav.and_then(|n| n.topViewController()).and_then(|c| c.view()).expect("content view");
        let i = root.safeAreaInsets();
        let b = root.bounds();
        let safe = nd_backend_uikit::objc2_core_foundation::CGRect::new(
            nd_backend_uikit::objc2_core_foundation::CGPoint::new(i.left, i.top),
            nd_backend_uikit::objc2_core_foundation::CGSize::new(
                b.size.width - i.left - i.right,
                b.size.height - i.top - i.bottom,
            ),
        );
        root.convertRect_toView(safe, Some(&self.window))
    }

    /// Renders the window light and dark to `target/mobile-shots/uikit/<name>-{light,dark}.png`
    /// on the host, which the simulator's processes share the file system with.
    pub fn shot(&self, name: &str) {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/mobile-shots/uikit");
        std::fs::create_dir_all(&dir).expect("shots directory");
        for (scheme, style) in [("light", UIUserInterfaceStyle::Light), ("dark", UIUserInterfaceStyle::Dark)] {
            self.window.setOverrideUserInterfaceStyle(style);
            self.pump();
            let bounds = self.window.bounds();
            let renderer = UIGraphicsImageRenderer::initWithBounds(UIGraphicsImageRenderer::alloc(), bounds);
            let layer = self.window.layer();
            // A spawned process gets no display, so `drawViewHierarchyInRect` draws nothing; the
            // layer tree renders without one.
            let draw = RcBlock::new(move |cx: NonNull<UIGraphicsImageRendererContext>| {
                layer.renderInContext(&unsafe { cx.as_ref() }.CGContext());
            });
            let png = unsafe { renderer.PNGDataWithActions(RcBlock::as_ptr(&draw)) };
            let path = dir.join(format!("{name}-{scheme}.png"));
            std::fs::write(&path, png.to_vec()).expect("write render");
            println!("render {}", path.display());
        }
        self.window.setOverrideUserInterfaceStyle(UIUserInterfaceStyle::Unspecified);
        self.pump();
    }
}
