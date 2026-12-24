//! [`ChromeServices`] on the web. Menus are drawn by the single canvas (`GpuiBackend::
//! set_menu_bar`), pickers are the browser's ([`crate::files`]). Context menus, the emoji picker,
//! alerts and the about panel are the GPUI backend's drawn ones, reached through the chrome this one wraps.

use std::rc::Rc;

use nd_backend_gpui::GpuiBackend;
use nd_components::emoji::EmojiCallback;
use nd_components::services::{AlertCallback, OpenCallback, SaveCallback};
use nd_components::{AboutPanel, Alert, AlertResponse, ChromeServices, ContextMenu, Menu, OpenDialog, SaveDialog};
use nd_core::{NodeId, WindowId};
use nd_ui::App;

pub struct WebChrome {
    backend: GpuiBackend,
    /// The GPUI backend's own chrome, for what the web draws the same way.
    inner: Option<Rc<dyn ChromeServices>>,
}

impl WebChrome {
    pub fn new(backend: GpuiBackend, inner: Option<Rc<dyn ChromeServices>>) -> Rc<Self> {
        Rc::new(Self { backend, inner })
    }
}

impl ChromeServices for WebChrome {
    fn set_menus(&self, _cx: &mut App, menus: Vec<Menu>) {
        self.backend.set_menu_bar(menus);
    }

    fn show_context_menu(&self, cx: &mut App, window: WindowId, node: NodeId, x: f32, y: f32, menu: ContextMenu) {
        if let Some(inner) = &self.inner {
            inner.show_context_menu(cx, window, node, x, y, menu);
        }
    }

    fn emoji_picker(&self, cx: &mut App, window: WindowId, picker: nd_components::EmojiPicker, done: EmojiCallback) {
        match &self.inner {
            Some(inner) => inner.emoji_picker(cx, window, picker, done),
            None => done(None, cx),
        }
    }

    fn dismiss_menus(&self, cx: &mut App, window: WindowId) {
        if let Some(inner) = &self.inner {
            inner.dismiss_menus(cx, window);
        }
    }

    fn alert(&self, cx: &mut App, window: WindowId, alert: Alert, done: AlertCallback) {
        match &self.inner {
            Some(inner) => inner.alert(cx, window, alert, done),
            None => done(AlertResponse(alert.cancel_index()), cx),
        }
    }

    fn about(&self, cx: &mut App, window: Option<WindowId>, about: AboutPanel) {
        if let Some(inner) = &self.inner {
            inner.about(cx, window, about);
        }
    }

    fn open_dialog(&self, _cx: &mut App, _window: WindowId, dialog: OpenDialog, done: OpenCallback) {
        crate::files::open(&self.backend, &dialog, done);
    }

    fn save_dialog(&self, _cx: &mut App, _window: WindowId, dialog: SaveDialog, done: SaveCallback) {
        crate::files::save(&self.backend, &dialog, done);
    }
}
