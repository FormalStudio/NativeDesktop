//! [`nd_components::emoji_picker`] on AppKit: the system Character Viewer. It types into the
//! first responder, so an invisible text view stands at the anchor while it is up, hands the
//! character that arrives to the app, and gives focus back.

use std::cell::{Cell, RefCell};

use nd_components::emoji::{EmojiCallback, is_emoji};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSColor, NSControl, NSResponder, NSText, NSTextView, NSView, NSWindow};
use objc2_foundation::{MainThreadMarker, NSAttributedString, NSNotFound, NSObjectProtocol, NSRange, NSRect, NSString};

use crate::app_host::defer_with_app;
use crate::events::defer;

pub struct CatcherIvars {
    done: Cell<Option<EmojiCallback>>,
    previous: RefCell<Option<Previous>>,
}

/// What had first responder. The window's field editor leaves with it, so for a text field this
/// is the field, with the selection its editor had.
struct Previous {
    responder: Weak<NSResponder>,
    selection: Option<NSRange>,
}

impl Previous {
    fn of(window: &NSWindow) -> Option<Self> {
        let responder = window.firstResponder()?;
        if let Some(editor) = responder.downcast_ref::<NSTextView>()
            && editor.isFieldEditor()
            && let Some(delegate) = editor.delegate()
        {
            let delegate: &AnyObject = (*delegate).as_ref();
            let field = delegate.downcast_ref::<NSControl>()?;
            let field: &NSResponder = field;
            let selection = Some(editor.selectedRange());
            return Some(Self { responder: Weak::from(field), selection });
        }
        Some(Self { responder: Weak::from_retained(&responder), selection: None })
    }

    fn restore(self, window: &NSWindow) {
        window.makeFirstResponder(self.responder.load().as_deref());
        if let Some(selection) = self.selection
            && let Some(editor) = window.firstResponder()
            && let Some(editor) = editor.downcast_ref::<NSTextView>()
        {
            editor.setSelectedRange(selection);
        }
    }
}

/// Typing that was not the viewer's: the user closed it and went on. It goes to what gets focus
/// back.
enum Typed {
    Text(Retained<NSString>),
    Command(Sel),
}

impl Typed {
    fn send(self, window: &NSWindow) {
        let Some(responder) = window.firstResponder() else { return };
        match self {
            Typed::Text(text) if responder.respondsToSelector(sel!(insertText:replacementRange:)) => {
                let end = NSRange::new(NSNotFound as usize, 0);
                let _: () = unsafe { msg_send![&*responder, insertText: &*text, replacementRange: end] };
            }
            Typed::Text(text) => {
                let _: () = unsafe { msg_send![&*responder, insertText: &*text] };
            }
            Typed::Command(command) => {
                let _: () = unsafe { msg_send![&*responder, doCommandBySelector: command] };
            }
        }
    }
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
            match text {
                Some(emoji) if is_emoji(&emoji) => self.finish(Some(emoji), true, None),
                text => self.finish(None, true, text.map(|t| Typed::Text(NSString::from_str(&t)))),
            }
        }

        #[unsafe(method(doCommandBySelector:))]
        fn command(&self, command: Sel) {
            self.finish(None, true, (command != sel!(cancelOperation:)).then_some(Typed::Command(command)));
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign(&self) -> bool {
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned {
                self.finish(None, false, None);
            }
            resigned
        }

        #[unsafe(method(viewWillMoveToWindow:))]
        fn will_move(&self, window: Option<&NSWindow>) {
            let _: () = unsafe { msg_send![super(self), viewWillMoveToWindow: window] };
            if window.is_none() {
                self.finish(None, false, None);
            }
        }
    }
);

impl NdEmojiCatcher {
    /// Answers the app once and goes away on a later turn: AppKit is still inside the call that
    /// ended it. `restore` hands first responder back to what had it, and `typed` after it.
    fn finish(&self, picked: Option<String>, restore: bool, typed: Option<Typed>) {
        let Some(done) = self.ivars().done.take() else { return };
        defer_with_app(move |cx| done(picked.map(Into::into), cx));
        let this = objc2::Message::retain(self);
        defer(move || {
            let previous = this.ivars().previous.take();
            if restore && let Some(window) = this.window() {
                match previous {
                    Some(previous) => previous.restore(&window),
                    None => {
                        window.makeFirstResponder(None);
                    }
                }
                if let Some(typed) = typed {
                    typed.send(&window);
                }
            }
            this.removeFromSuperview();
        });
    }
}

/// Opens the Character Viewer at `anchor`, in the coordinates of `window`'s content view.
pub(crate) fn open(mtm: MainThreadMarker, window: &NSWindow, anchor: NSRect, done: EmojiCallback) {
    let previous = Previous::of(window);
    let this = NdEmojiCatcher::alloc(mtm)
        .set_ivars(CatcherIvars { done: Cell::new(Some(done)), previous: RefCell::new(previous) });
    let view: Retained<NdEmojiCatcher> = unsafe { msg_send![super(this), initWithFrame: anchor] };
    view.setDrawsBackground(false);
    view.setInsertionPointColor(Some(&NSColor::clearColor()));
    let Some(content) = window.contentView() else { return view.finish(None, false, None) };
    content.addSubview(&view);
    window.makeFirstResponder(Some(&view));
    NSApplication::sharedApplication(mtm).orderFrontCharacterPalette(None);
}
