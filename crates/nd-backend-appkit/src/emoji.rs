//! [`nd_components::emoji_picker`] on AppKit: the system Character Viewer. It types into the
//! first responder, so an invisible text view stands at the anchor while it is up, hands the
//! character that arrives to the app, and gives focus back.

use std::cell::{Cell, RefCell};

use nd_components::emoji::EmojiCallback;
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSColor, NSResponder, NSText, NSTextView, NSView, NSWindow};
use objc2_foundation::{MainThreadMarker, NSAttributedString, NSRange, NSRect, NSString};

use crate::app_host::defer_with_app;
use crate::events::defer;

pub struct CatcherIvars {
    done: Cell<Option<EmojiCallback>>,
    previous: RefCell<Option<Weak<NSResponder>>>,
}

define_class!(
    // SAFETY: NSTextView has no subclassing requirements beyond calling super in the overrides
    // below, and this type does not implement Drop.
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CatcherIvars]
    struct NdEmojiCatcher;

    impl NdEmojiCatcher {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert(&self, text: &AnyObject, _range: NSRange) {
            let text = text
                .downcast_ref::<NSString>()
                .map(ToString::to_string)
                .or_else(|| text.downcast_ref::<NSAttributedString>().map(|a| a.string().to_string()));
            // Plain text is the keyboard's: the viewer closed and the user typed on.
            self.finish(text.filter(|t| !t.is_ascii()), true);
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel(&self, _sender: Option<&AnyObject>) {
            self.finish(None, true);
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign(&self) -> bool {
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned {
                self.finish(None, false);
            }
            resigned
        }

        #[unsafe(method(viewWillMoveToWindow:))]
        fn will_move(&self, window: Option<&NSWindow>) {
            let _: () = unsafe { msg_send![super(self), viewWillMoveToWindow: window] };
            if window.is_none() {
                self.finish(None, false);
            }
        }
    }
);

impl NdEmojiCatcher {
    /// Answers the app once and goes away on a later turn: AppKit is still inside the call that
    /// ended it. `restore` hands first responder back to what had it.
    fn finish(&self, picked: Option<String>, restore: bool) {
        let Some(done) = self.ivars().done.take() else { return };
        defer_with_app(move |cx| done(picked.map(Into::into), cx));
        let this = objc2::Message::retain(self);
        defer(move || {
            let previous = this.ivars().previous.take().and_then(|p| p.load());
            if restore && let Some(window) = this.window() {
                window.makeFirstResponder(previous.as_deref());
            }
            this.removeFromSuperview();
        });
    }
}

/// Opens the Character Viewer at `anchor`, in the coordinates of `window`'s content view.
pub(crate) fn open(mtm: MainThreadMarker, window: &NSWindow, anchor: NSRect, done: EmojiCallback) {
    let previous = window.firstResponder().map(|r| Weak::from_retained(&r));
    let this = NdEmojiCatcher::alloc(mtm)
        .set_ivars(CatcherIvars { done: Cell::new(Some(done)), previous: RefCell::new(previous) });
    let view: Retained<NdEmojiCatcher> = unsafe { msg_send![super(this), initWithFrame: anchor] };
    view.setDrawsBackground(false);
    view.setInsertionPointColor(Some(&NSColor::clearColor()));
    let Some(content) = window.contentView() else { return view.finish(None, false) };
    content.addSubview(&view);
    window.makeFirstResponder(Some(&view));
    NSApplication::sharedApplication(mtm).orderFrontCharacterPalette(None);
}
