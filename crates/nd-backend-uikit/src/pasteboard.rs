//! The clipboard's text through `UIPasteboard`. iOS shows its paste banner on the read.

use objc2_foundation::{MainThreadMarker, NSString};
use objc2_ui_kit::UIPasteboard;

pub fn write_text(_mtm: MainThreadMarker, text: &str) {
    // SAFETY: on the main thread, which the marker proves.
    unsafe { UIPasteboard::generalPasteboard().setString(Some(&NSString::from_str(text))) };
}

pub fn read_text(_mtm: MainThreadMarker) -> Option<String> {
    // SAFETY: as above.
    unsafe { UIPasteboard::generalPasteboard().string() }.map(|s| s.to_string())
}
