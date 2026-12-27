//! The menu of an open panel that shows some kinds of files first and every file if asked.

use objc2::rc::{Retained, Weak};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSButton, NSControl, NSOpenPanel, NSPopUpButton, NSResponder, NSView};
use objc2_foundation::{NSArray, NSObject, NSPoint, NSRect, NSSize, NSString, ns_string};

const PADDING: f64 = 8.;

pub struct TypeMenuIvars {
    /// The panel owns the menu.
    panel: Weak<NSOpenPanel>,
    types: Retained<NSArray<NSString>>,
}

define_class!(
    // SAFETY: the subclass only adds its own action, and does not implement Drop.
    #[unsafe(super(NSPopUpButton, NSButton, NSControl, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TypeMenuIvars]
    struct TypeMenu;

    impl TypeMenu {
        #[unsafe(method(pickTypes:))]
        fn pick_types(&self, _sender: &NSObject) {
            let Some(panel) = self.ivars().panel.load() else { return };
            allow(&panel, (self.indexOfSelectedItem() == 0).then_some(&*self.ivars().types));
        }
    }
);

fn allow(panel: &NSOpenPanel, types: Option<&NSArray<NSString>>) {
    // `allowedContentTypes` needs UTTypes; the extension list is what apps and pages have.
    let _: () = unsafe { msg_send![panel, setAllowedFileTypes: types] };
}

/// Lets `panel` pick files with these extensions, and gives it a menu to allow every file.
pub fn offer(panel: &NSOpenPanel, extensions: &[&str]) {
    if extensions.is_empty() {
        return;
    }
    // AppKit compares what follows the last dot.
    let types: Vec<_> = extensions
        .iter()
        .map(|extension| NSString::from_str(extension.rsplit('.').next().unwrap_or(extension)))
        .collect();
    let types = NSArray::from_retained_slice(&types);
    allow(panel, Some(&types));
    let mtm = panel.mtm();
    let menu = TypeMenu::alloc(mtm).set_ivars(TypeMenuIvars { panel: Weak::new(panel), types });
    let menu: Retained<TypeMenu> = unsafe { msg_send![super(menu), initWithFrame: NSRect::ZERO, pullsDown: false] };
    menu.addItemWithTitle(ns_string!("Supported Files"));
    menu.addItemWithTitle(ns_string!("All Files"));
    // SAFETY: the action takes the sender, and a control does not own its target.
    unsafe {
        menu.setTarget(Some(&menu));
        menu.setAction(Some(sel!(pickTypes:)));
    }
    menu.sizeToFit();
    let size = menu.frame().size;
    let frame = NSRect::new(NSPoint::ZERO, NSSize::new(size.width + 2. * PADDING, size.height + 2. * PADDING));
    let around = NSView::initWithFrame(NSView::alloc(mtm), frame);
    menu.setFrameOrigin(NSPoint::new(PADDING, PADDING));
    menu.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin);
    around.addSubview(&menu);
    panel.setAccessoryView(Some(&around));
    panel.setAccessoryViewDisclosed(true);
}
