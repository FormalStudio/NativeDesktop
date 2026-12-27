use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nd_ui::Keystroke;
use nd_ui::dispatch::KeyDispatch;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSDragOperation, NSDraggingInfo, NSEvent, NSEventType, NSPasteboardTypeFileURL, NSResponder,
    NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSRect, NSString, NSURL};

/// What the source of files over a target that does `action` is told, of what it `allowed` with the
/// keys held now. AppKit refuses a drop for any other: Option leaves the copy alone, and Command
/// leaves `Generic`, which is the target's to choose.
fn file_operation(action: Option<nd_ui::DropAction>, allowed: NSDragOperation) -> NSDragOperation {
    let moves = [NSDragOperation::Move, NSDragOperation::Generic].into_iter().find(|o| allowed.contains(*o));
    moves.filter(|_| action == Some(nd_ui::DropAction::Move)).unwrap_or(NSDragOperation::Copy)
}

/// An nd drag from this process (a source list row): its pasteboard carries the nd type.
fn nd_drag(info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    let kind = NSString::from_str(crate::source_list::DRAG_TYPE);
    info.draggingPasteboard().availableTypeFromArray(&NSArray::from_slice(&[&*kind])).is_some()
        && info.draggingSource().is_some()
}

thread_local! {
    static HELD: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether the button of a drag over a window is still down. AppKit tells of a drag that waited
/// for the app when the app is back, and says no time for it.
pub(crate) fn drag_held() -> bool {
    HELD.get().unwrap_or_else(|| NSEvent::pressedMouseButtons() & 1 != 0)
}

/// Says for a drag that a test plays whether its button is down.
#[doc(hidden)]
pub fn play_drag_held(held: Option<bool>) {
    HELD.set(held);
}

/// The file paths on a drag's pasteboard.
fn dropped_files(info: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<std::path::PathBuf> {
    let classes: Retained<NSArray<AnyClass>> = NSArray::from_slice(&[NSURL::class()]);
    // SAFETY: NSURL is a pasteboard-readable class; no options.
    let Some(objects) = (unsafe { info.draggingPasteboard().readObjectsForClasses_options(&classes, None) }) else {
        return Vec::new();
    };
    objects
        .iter()
        .filter_map(|o| o.downcast::<NSURL>().ok())
        .filter(|u| u.isFileURL())
        .filter_map(|u| u.path())
        .map(|p| std::path::PathBuf::from(p.to_string()))
        .collect()
}

/// What an [`NdWindow`] calls into. Implemented by [`crate::AppKitDispatch`].
pub trait KeyRouter {
    /// A key-down, before AppKit's key equivalents and first responder see it.
    fn key_down(&self, keystroke: &Keystroke) -> KeyDispatch;
    /// What Return, Space or Delete would act on now.
    fn key_targets(&self) -> Vec<nd_core::NodeId> {
        Vec::new()
    }
    /// [`KeyNodes::generations`](nd_ui::dispatch::KeyNodes::generations), unless the app is busy.
    fn generations(&self) -> Option<std::collections::HashMap<nd_core::NodeId, u64>> {
        None
    }
    /// The key being delivered is only text for the editor that has the focus.
    fn key_only_types(&self) -> bool {
        false
    }
    /// The window's first responder changed, by nd's request or AppKit's own.
    fn responder_changed(&self, window: &NdWindow);
    /// AppKit's per-event `update` pass: the window may have re-linked views behind nd's back.
    fn window_updated(&self, _window: &NdWindow) {}
    /// A primary press anywhere in the window: focus rings hide until the keyboard moves focus.
    fn pointer_down(&self) {}
    /// Files from another app entered the window. [`drag_over`](Self::drag_over) follows them.
    fn files_entered(&self, _paths: Vec<std::path::PathBuf>, _at: (f32, f32)) {}
    /// What a drop where they are now does, where the target there says it.
    fn drop_action(&self) -> Option<nd_ui::DropAction> {
        None
    }
    /// They left it again.
    fn files_left(&self) {}
    /// Files dropped onto the window, at `at` in window points from the top left. `agreed` is what
    /// AppKit told the app they come from.
    fn files_dropped(&self, _paths: Vec<std::path::PathBuf>, _at: (f32, f32), _agreed: nd_ui::DropAction) {}
    /// An nd drag is over the window at `at` (window points from the top left), or left it.
    /// Returns whether a target there takes it.
    fn drag_over(&self, _at: Option<(f32, f32)>) -> bool {
        false
    }
    /// An nd drag was released over the window. Returns whether a target took it.
    fn drag_drop(&self, _at: (f32, f32)) -> bool {
        false
    }
    /// The primary button moved held (`released` false) or went up, at `at` in window points
    /// from the top left: `App::drag_pointer`.
    fn drag_pointer(&self, _at: (f32, f32), _released: bool) {}
}

/// Run loop turns a focused view gets to join the window before nd gives up on it.
const FOCUS_RETRIES: u32 = 10;

#[derive(Default)]
pub struct NdWindowIvars {
    router: RefCell<Option<Rc<dyn KeyRouter>>>,
    /// The last key-down routed to nd. AppKit offers one key-down to both
    /// `performKeyEquivalent:` and `sendEvent:`; nd must see it once.
    last_key: RefCell<Option<Retained<NSEvent>>>,
    /// Set while nd's own focus op moves the first responder, so it is not reported back.
    nd_focus: Cell<bool>,
    /// The view nd focused before it was in the window, which takes first responder once it is.
    pending_focus: RefCell<Option<Retained<NSView>>>,
    /// Counts nd's focus ops, so a panel that hands focus back on close can tell nd moved it.
    nd_focus_moves: Cell<u64>,
}

define_class!(
    // SAFETY: NSWindow has no subclassing requirements beyond calling super in the overrides
    // below, and this type does not implement Drop.
    #[unsafe(super(NSWindow, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NdWindowIvars]
    pub struct NdWindow;

    impl NdWindow {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            crate::diag::record_event(self, event);
            if event.r#type() == NSEventType::KeyDown && self.route_key(event) {
                return;
            }
            if event.r#type() == NSEventType::ScrollWheel && crate::gestures::scroll_zoom(self, event) {
                return;
            }
            if event.r#type() == NSEventType::LeftMouseDown {
                if let Some(router) = self.router() {
                    router.pointer_down();
                }
                if crate::virtual_list::window_press(self, event) {
                    return;
                }
                if crate::gestures::double_click_on_text(self, event) {
                    return;
                }
            }
            let kind = event.r#type();
            let pointer = (kind == NSEventType::LeftMouseDragged || kind == NSEventType::LeftMouseUp)
                .then(|| self.router())
                .flatten()
                .map(|router| (router, self.event_point(event)));
            unsafe { msg_send![super(self), sendEvent: event] }
            // After AppKit's own delivery, so a source still on screen reports first.
            if let Some((router, at)) = pointer {
                router.drag_pointer(at, kind == NSEventType::LeftMouseUp);
            }
        }

        // Declared accelerators pre-empt embedded views (ARCHITECTURE.md 6.2): AppKit asks the
        // window's views before the main menu, and a WKWebView claims every key equivalent to
        // offer it to the page first, handing unclaimed ones back to the menu late or not at all.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let key = event.r#type() == NSEventType::KeyDown;
            let menu = || objc2_app_kit::NSApplication::sharedApplication(self.mtm()).mainMenu();
            if key && self.router().is_some_and(|router| router.key_only_types()) {
                false
            } else if key && (self.route_key(event) || menu().is_some_and(|m| m.performKeyEquivalent(event))) {
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }

        #[unsafe(method(makeFirstResponder:))]
        fn make_first_responder(&self, responder: Option<&NSResponder>) -> bool {
            let changed: bool = unsafe { msg_send![super(self), makeFirstResponder: responder] };
            if changed && !self.ivars().nd_focus.get() && let Some(router) = self.router() {
                router.responder_changed(self);
            }
            changed
        }

        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if nd_drag(sender) {
                return self.nd_drag_over(sender);
            }
            let files = dropped_files(sender);
            if files.is_empty() {
                return NSDragOperation::None;
            }
            let Some(router) = self.router() else { return NSDragOperation::Copy };
            router.files_entered(files, self.drag_point(sender));
            file_operation(router.drop_action(), sender.draggingSourceOperationMask())
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if nd_drag(sender) {
                return self.nd_drag_over(sender);
            }
            let router = self.router();
            if let Some(router) = &router {
                router.drag_over(Some(self.drag_point(sender)));
            }
            if dropped_files(sender).is_empty() {
                return NSDragOperation::None;
            }
            file_operation(router.and_then(|r| r.drop_action()), sender.draggingSourceOperationMask())
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            let Some(router) = self.router() else { return };
            if sender.is_some_and(nd_drag) {
                router.drag_over(None);
            } else {
                router.files_left();
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            if nd_drag(sender) {
                let at = self.drag_point(sender);
                self.router().is_some_and(|r| r.drag_drop(at))
            } else {
                self.drop_files(sender)
            }
        }

        #[unsafe(method(update))]
        fn update(&self) {
            let _: () = unsafe { msg_send![super(self), update] };
            if let Some(router) = self.router() {
                router.window_updated(self);
            }
        }
    }
);

impl NdWindow {
    pub fn new(mtm: MainThreadMarker, content_rect: NSRect, style: NSWindowStyleMask) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(NdWindowIvars::default());
        let this: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: content_rect,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        // The Rust side owns the window; AppKit releasing it on close would double free.
        unsafe { this.setReleasedWhenClosed(false) };
        // Files dropped anywhere no view claims reach `files_dropped`.
        // SAFETY: a framework constant.
        let nd = NSString::from_str(crate::source_list::DRAG_TYPE);
        this.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }, &*nd]));
        this
    }

    pub fn set_router(&self, router: Option<Rc<dyn KeyRouter>>) {
        *self.ivars().router.borrow_mut() = router;
    }

    /// A key event an overlay window's own views left: offered to nd dispatch as if this window
    /// had it, then to the main menu, so accelerators hold while an overlay field has focus.
    pub(crate) fn route_key_from_overlay(&self, event: &NSEvent) -> bool {
        let menu = || objc2_app_kit::NSApplication::sharedApplication(self.mtm()).mainMenu();
        event.r#type() == NSEventType::KeyDown
            && !self.router().is_some_and(|router| router.key_only_types())
            && (self.route_key(event) || menu().is_some_and(|m| m.performKeyEquivalent(event)))
    }

    /// The backend's focus op: moves AppKit's first responder to `view` (the window itself for
    /// `None`) without reporting it back to nd as a platform focus change.
    pub(crate) fn make_first_responder_from_nd(&self, view: Option<&NSView>) {
        self.ivars().nd_focus_moves.set(self.ivars().nd_focus_moves.get() + 1);
        self.ivars().nd_focus.set(true);
        self.makeFirstResponder(view.map(|v| &**v));
        self.ivars().nd_focus.set(false);
        // AppKit picks the first key view when a window first becomes key; nd's focus, set
        // while the window was still being built, is the one it should pick.
        if let Some(view) = view {
            self.setInitialFirstResponder(Some(view));
        }
        // A view in a list row the table has not asked for yet (a row just added) joins the
        // window during the table's next layout, and AppKit refuses first responder until then.
        let outside = view.filter(|v| v.window().is_none_or(|w| !std::ptr::eq(&*w, self.as_super())));
        *self.ivars().pending_focus.borrow_mut() = outside.map(|v| v.retain());
        if outside.is_some() {
            self.retry_focus(FOCUS_RETRIES);
        }
    }

    pub(crate) fn nd_focus_moves(&self) -> u64 {
        self.ivars().nd_focus_moves.get()
    }

    fn retry_focus(&self, left: u32) {
        let this = self.retain();
        crate::events::defer(move || {
            let Some(view) = this.ivars().pending_focus.borrow().clone() else { return };
            if view.window().is_some_and(|w| std::ptr::eq(&*w, this.as_super())) {
                this.ivars().pending_focus.borrow_mut().take();
                this.ivars().nd_focus.set(true);
                this.makeFirstResponder(Some(&view));
                this.ivars().nd_focus.set(false);
            } else if left > 0 {
                this.retry_focus(left - 1);
            } else {
                this.ivars().pending_focus.borrow_mut().take();
            }
        });
    }

    /// Hands a drop's files to the router; false when the drag carried none.
    fn drop_files(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
        let paths = dropped_files(sender);
        let Some(router) = self.router().filter(|_| !paths.is_empty()) else { return false };
        let agreed = match file_operation(router.drop_action(), sender.draggingSourceOperationMask()) {
            NSDragOperation::Copy => nd_ui::DropAction::Copy,
            _ => nd_ui::DropAction::Move,
        };
        router.files_dropped(paths, self.drag_point(sender), agreed);
        true
    }

    /// Where the drag is, in window points from the top left.
    fn event_point(&self, event: &NSEvent) -> (f32, f32) {
        let at = event.locationInWindow();
        let height = self.contentView().map_or(0., |v| v.frame().size.height);
        (at.x as f32, (height - at.y) as f32)
    }

    fn drag_point(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> (f32, f32) {
        let at = sender.draggingLocation();
        let height = self.contentView().map_or(0., |v| v.frame().size.height);
        (at.x as f32, (height - at.y) as f32)
    }

    /// Reports the running nd drag where the pointer rests now, as a `draggingUpdated:` would:
    /// AppKit sends one only when the pointer moves.
    pub(crate) fn drag_rested(&self) {
        let at = self.mouseLocationOutsideOfEventStream();
        let height = self.contentView().map_or(0., |v| v.frame().size.height);
        if let Some(router) = self.router() {
            router.drag_over(Some((at.x as f32, (height - at.y) as f32)));
        }
    }

    fn nd_drag_over(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        let at = self.drag_point(sender);
        if self.router().is_some_and(|r| r.drag_over(Some(at))) { NSDragOperation::Move } else { NSDragOperation::None }
    }

    pub(crate) fn router(&self) -> Option<Rc<dyn KeyRouter>> {
        self.ivars().router.borrow().clone()
    }

    /// Offers a key-down to nd once. True when nd consumed it.
    fn route_key(&self, event: &NSEvent) -> bool {
        {
            let mut last = self.ivars().last_key.borrow_mut();
            if last.as_deref().is_some_and(|l| std::ptr::eq(l, event)) {
                return false;
            }
            *last = Some(event.retain());
        }
        let (Some(router), Some(keystroke)) = (self.router(), crate::keystroke(event)) else {
            return false;
        };
        router.key_down(&keystroke) != KeyDispatch::Unhandled
    }
}
