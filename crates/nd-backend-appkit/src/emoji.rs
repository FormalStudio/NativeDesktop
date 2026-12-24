//! [`nd_components::emoji_picker`] on AppKit: the system Character Viewer. It types into the
//! first responder, so an invisible text view stands at the anchor while it is up, hands the
//! character that arrives to the app, and gives focus back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nd_components::emoji::{EmojiCallback, is_emoji};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSColor, NSControl, NSResponder, NSText, NSTextView, NSView, NSWindow};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSAttributedString, NSDictionary, NSNotFound, NSNumber, NSObjectProtocol, NSRange,
    NSRect, NSString,
};

use crate::app_host::defer_with_app;
use crate::events::defer;
use crate::media::Ticker;

pub struct CatcherIvars {
    done: Cell<Option<EmojiCallback>>,
    previous: RefCell<Option<Previous>>,
    watch: Rc<Ticker>,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: &'static NSString;
    static kTISPropertyInputSourceIsSelected: &'static NSString;
    fn TISCreateInputSourceList(properties: *const NSDictionary<NSString, NSString>, all: u8) -> *mut NSArray;
    fn TISGetInputSourceProperty(source: *const AnyObject, key: *const NSString) -> *const NSNumber;
}

/// Whether the Character Viewer is up. Nothing reports that it closed, but it shows in one of two
/// ways: as CharacterPicker.framework's panel or popover in this process, or in the input method's
/// own window, while its input source counts as selected.
struct Viewer {
    source: Option<Retained<AnyObject>>,
    seen: Cell<bool>,
    gone: Cell<u32>,
}

impl Viewer {
    fn new() -> Self {
        // SAFETY: Core Foundation's dictionary, array and string are toll-free bridged to these,
        // and a "Create" function hands over its reference.
        let source = unsafe {
            let id = NSString::from_str("com.apple.CharacterPaletteIM");
            let only = NSDictionary::from_slices(&[kTISPropertyInputSourceID], &[&*id]);
            Retained::from_raw(TISCreateInputSourceList(&*only, 1)).and_then(|list| list.firstObject())
        };
        Self { source, seen: Cell::default(), gone: Cell::default() }
    }

    fn showing(&self, mtm: MainThreadMarker) -> bool {
        // SAFETY: the property is a CFBoolean, which is an NSNumber, borrowed from the source.
        let selected = self.source.as_ref().is_some_and(|source| unsafe {
            TISGetInputSourceProperty(&**source, kTISPropertyInputSourceIsSelected)
                .as_ref()
                .is_some_and(|selected| selected.boolValue())
        });
        let windows = NSApplication::sharedApplication(mtm).windows();
        selected || windows.iter().any(|w| w.isVisible() && is_viewer(&w))
    }

    /// Whether it was up and has closed. Two looks have to agree, so that a character it sends as
    /// it closes still arrives, and so does one picked after the popover grew into the window.
    fn closed(&self, mtm: MainThreadMarker) -> bool {
        if self.showing(mtm) {
            self.seen.set(true);
            self.gone.set(0);
        } else if self.seen.get() {
            self.gone.set(self.gone.get() + 1);
        }
        self.gone.get() >= 2
    }
}

/// Whether `class` or one it inherits from has a name that `is` accepts. An object under key-value
/// observing has a subclass of its own, `NSKVONotifying_` and the name.
fn inherits(class: &AnyClass, is: impl Fn(&[u8]) -> bool) -> bool {
    std::iter::successors(Some(class), |class| class.superclass()).any(|class| is(class.name().to_bytes()))
}

/// Whether `window` is the viewer's `CPKWindow`, or a popover around one of its `CPK` views.
fn is_viewer(window: &NSWindow) -> bool {
    fn draws(view: &NSView) -> bool {
        inherits(view.class(), |name| name.starts_with(b"CPK")) || view.subviews().iter().any(|v| draws(&v))
    }
    inherits(window.class(), |name| name == b"CPKWindow")
        || inherits(window.class(), |name| name == b"_NSPopoverWindow")
            && window.contentView().is_some_and(|v| draws(&v))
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
        self.ivars().watch.stop();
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

/// Ends the wait for a character in `window`, with no pick. The viewer itself stays: it is the
/// system's, and AppKit has no call that closes it.
pub(crate) fn dismiss(window: &NSWindow) {
    let Some(content) = window.contentView() else { return };
    for view in content.subviews() {
        if let Some(catcher) = view.downcast_ref::<NdEmojiCatcher>() {
            catcher.finish(None, true, None);
        }
    }
}

/// Opens the Character Viewer at `anchor`, in the coordinates of `window`'s content view.
pub(crate) fn open(mtm: MainThreadMarker, window: &NSWindow, anchor: NSRect, done: EmojiCallback) {
    let previous = Previous::of(window);
    let this = NdEmojiCatcher::alloc(mtm).set_ivars(CatcherIvars {
        done: Cell::new(Some(done)),
        previous: RefCell::new(previous),
        watch: Rc::default(),
    });
    let view: Retained<NdEmojiCatcher> = unsafe { msg_send![super(this), initWithFrame: anchor] };
    view.setDrawsBackground(false);
    view.setInsertionPointColor(Some(&NSColor::clearColor()));
    let Some(content) = window.contentView() else { return view.finish(None, false, None) };
    content.addSubview(&view);
    window.makeFirstResponder(Some(&view));
    let viewer = Viewer::new();
    NSApplication::sharedApplication(mtm).orderFrontCharacterPalette(None);
    let catcher = Weak::from_retained(&view);
    view.ivars().watch.start(4., move || {
        let Some(catcher) = catcher.load() else { return false };
        let closed = viewer.closed(mtm);
        if closed {
            catcher.finish(None, true, None);
        }
        !closed
    });
}
