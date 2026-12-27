//! The kinds of files that a panel shows: the first of its filters, and a menu when there are more.

use objc2::rc::{Retained, Weak};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSButton, NSControl, NSPopUpButton, NSResponder, NSSavePanel, NSView};
use objc2_foundation::{NSArray, NSObject, NSRect, NSString};

use crate::FileFilter;

/// The extensions of one filter, `None` for every file.
type Allowed = Option<Retained<NSArray<NSString>>>;

pub struct TypeMenuIvars {
    /// The panel owns the menu.
    panel: Weak<NSSavePanel>,
    /// In the order of the menu.
    allowed: Vec<Allowed>,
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
            let ivars = self.ivars();
            let picked = usize::try_from(self.indexOfSelectedItem()).ok().and_then(|at| ivars.allowed.get(at));
            if let (Some(panel), Some(picked)) = (ivars.panel.load(), picked) {
                allow(&panel, picked);
            }
        }
    }
);

fn allow(panel: &NSSavePanel, types: &Allowed) {
    // `allowedContentTypes` needs UTTypes; the extension list is what apps and pages have.
    let _: () = unsafe { msg_send![panel, setAllowedFileTypes: types.as_deref()] };
}

fn allowed_by(filter: &FileFilter) -> Allowed {
    if filter.extensions.iter().any(|extension| matches!(extension.as_str(), "" | "*")) {
        return None;
    }
    // AppKit compares what follows the last dot.
    let last = |extension: &String| NSString::from_str(extension.rsplit('.').next().unwrap_or(extension));
    Some(NSArray::from_retained_slice(&filter.extensions.iter().map(last).collect::<Vec<_>>()))
}

/// Lets `panel` show the files of the first of `filters`, with a menu to pick another. A filter that has
/// only MIME types is left out, as a panel knows none.
pub fn offer(panel: &NSSavePanel, filters: &[FileFilter]) {
    let filters: Vec<&FileFilter> = filters.iter().filter(|filter| !filter.extensions.is_empty()).collect();
    let allowed: Vec<Allowed> = filters.iter().map(|filter| allowed_by(filter)).collect();
    let Some(first) = allowed.first() else { return };
    allow(panel, first);
    if allowed.len() == 1 {
        return;
    }
    let mtm = panel.mtm();
    let menu = TypeMenu::alloc(mtm).set_ivars(TypeMenuIvars { panel: Weak::new(panel), allowed });
    let menu: Retained<TypeMenu> = unsafe { msg_send![super(menu), initWithFrame: NSRect::ZERO, pullsDown: false] };
    for filter in filters {
        menu.addItemWithTitle(&NSString::from_str(&filter.name));
    }
    // SAFETY: the action takes the sender, and a control does not own its target.
    unsafe {
        menu.setTarget(Some(&menu));
        menu.setAction(Some(sel!(pickTypes:)));
    }
    let around = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    around.addSubview(&menu);
    menu.setTranslatesAutoresizingMaskIntoConstraints(false);
    let (left, right) = (menu.leadingAnchor(), around.trailingAnchor());
    let (top, bottom) = (menu.topAnchor(), around.bottomAnchor());
    for space in [
        left.constraintGreaterThanOrEqualToSystemSpacingAfterAnchor_multiplier(&around.leadingAnchor(), 1.),
        right.constraintGreaterThanOrEqualToSystemSpacingAfterAnchor_multiplier(&menu.trailingAnchor(), 1.),
        top.constraintEqualToSystemSpacingBelowAnchor_multiplier(&around.topAnchor(), 1.),
        bottom.constraintEqualToSystemSpacingBelowAnchor_multiplier(&menu.bottomAnchor(), 1.),
        menu.centerXAnchor().constraintEqualToAnchor(&around.centerXAnchor()),
    ] {
        space.setActive(true);
    }
    around.setFrameSize(around.fittingSize());
    panel.setAccessoryView(Some(&around));
}
