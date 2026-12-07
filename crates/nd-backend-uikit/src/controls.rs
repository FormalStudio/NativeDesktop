//! Small native controls that need no module of their own.

use objc2::rc::Retained;
use objc2_foundation::MainThreadMarker;
use objc2_ui_kit::{UIColor, UIView};

/// A separator line: a view filled with `separatorColor`, one pixel thick as UIKit's own
/// separators are (the thickness comes from layout, which measures it).
pub(crate) fn separator(mtm: MainThreadMarker) -> Retained<UIView> {
    let view = UIView::new(mtm);
    view.setBackgroundColor(Some(&UIColor::separatorColor()));
    view.setUserInteractionEnabled(false);
    view
}

/// One pixel of `view`'s screen, in points.
pub(crate) fn hairline(view: &UIView) -> f32 {
    let scale = view.contentScaleFactor();
    (1. / if scale > 0. { scale } else { 1. }) as f32
}
