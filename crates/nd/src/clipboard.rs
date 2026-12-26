//! The clipboard, on every target: `NSPasteboard` on AppKit, GPUI's platform clipboard on
//! the GPUI backend, which on the web is the async Clipboard API. Reads answer through a
//! callback, since the browser resolves them later and may ask the user first.

use std::path::PathBuf;

pub use nd_components::forms::{FilesUnread, PastedImage};
use nd_ui::App;

/// What one copy put on the clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub text: Option<String>,
    pub image: Option<PastedImage>,
    /// The copied files. Those that were cut are named the same, and are the app's to read, not to
    /// move. Without any it is an empty list.
    pub files: Result<Vec<PathBuf>, FilesUnread>,
}

impl Default for Contents {
    fn default() -> Self {
        Self { text: None, image: None, files: Ok(Vec::new()) }
    }
}

pub fn write_text(cx: &mut App, text: impl Into<String>) {
    let text = text.into();
    #[cfg(any(not(target_os = "macos"), feature = "gpui"))]
    if let Some(backend) = cx.backend_as::<crate::gpui_backend::GpuiBackend>() {
        backend.write_clipboard_text(text);
        return;
    }
    #[cfg(target_os = "macos")]
    mac::write(&text);
    let _ = (cx, text);
}

pub fn read_text(cx: &mut App, done: impl FnOnce(Option<String>, &mut App) + 'static) {
    #[cfg(any(not(target_os = "macos"), feature = "gpui"))]
    if let Some(backend) = cx.backend_as::<crate::gpui_backend::GpuiBackend>() {
        backend.read_clipboard_text(done);
        return;
    }
    #[cfg(target_os = "macos")]
    return done(mac::read(), cx);
    #[cfg(not(target_os = "macos"))]
    done(None, cx)
}

/// Reads all that the clipboard has, of one copy: another made meanwhile is not mixed in.
pub fn read(cx: &mut App, done: impl FnOnce(Contents, &mut App) + 'static) {
    #[cfg(any(not(target_os = "macos"), feature = "gpui"))]
    if let Some(backend) = cx.backend_as::<crate::gpui_backend::GpuiBackend>() {
        backend.read_clipboard(move |item, cx| done(contents(item), cx));
        return;
    }
    #[cfg(target_os = "macos")]
    return done(mac::contents(), cx);
    #[cfg(not(target_os = "macos"))]
    done(Contents::default(), cx)
}

#[cfg(any(not(target_os = "macos"), feature = "gpui"))]
fn contents(item: Option<nd_gpui::gpui::ClipboardItem>) -> Contents {
    use nd_gpui::gpui::ClipboardEntry;

    let Some(item) = item else { return Contents::default() };
    let mut contents = Contents { text: nd_gpui::clipboard_text(&item), ..Contents::default() };
    for entry in item.into_entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                contents.image = Some(PastedImage { mime: image.format.mime_type().into(), bytes: image.bytes.into() });
            }
            ClipboardEntry::ExternalPaths(files) if files.paths().is_empty() => contents.files = Err(FilesUnread),
            ClipboardEntry::ExternalPaths(files) => contents.files = Ok(files.paths().to_vec()),
            ClipboardEntry::String(_) => {}
        }
    }
    contents
}

#[cfg(target_os = "macos")]
mod mac {
    use nd_backend_appkit::objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use nd_backend_appkit::objc2_foundation::NSString;

    pub fn write(text: &str) {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: a framework constant, valid for the life of the process.
        let kind = unsafe { NSPasteboardTypeString };
        board.setString_forType(&NSString::from_str(text), kind);
    }

    pub fn contents() -> super::Contents {
        let board = NSPasteboard::generalPasteboard();
        super::Contents {
            text: read(),
            image: nd_backend_appkit::pasteboard_image(&board),
            files: nd_backend_appkit::pasteboard_files(&board).unwrap_or(Ok(Vec::new())),
        }
    }

    pub fn read() -> Option<String> {
        // SAFETY: as above.
        let kind = unsafe { NSPasteboardTypeString };
        NSPasteboard::generalPasteboard().stringForType(kind).map(|s| s.to_string())
    }
}

#[cfg(all(test, any(not(target_os = "macos"), feature = "gpui")))]
mod tests {
    use nd_gpui::gpui::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat};

    use super::*;

    #[test]
    fn contents_have_all_kinds_of_a_copy() {
        let files =
            |paths: &[&str]| ClipboardEntry::ExternalPaths(ExternalPaths(paths.iter().map(PathBuf::from).collect()));
        let text = ClipboardEntry::String(ClipboardString::new("a".into()));
        let picture = ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1, 2]));
        let all = contents(Some(ClipboardItem { entries: vec![files(&["/tmp/a"]), text, picture] }));
        assert_eq!((all.text.as_deref(), all.files), (Some("a"), Ok(vec!["/tmp/a".into()])));
        let image = all.image.expect("the picture");
        assert_eq!((&*image.bytes, image.mime.as_ref()), (&[1, 2][..], "image/png"));
        assert_eq!(contents(Some(ClipboardItem { entries: vec![files(&[])] })).files, Err(FilesUnread));
        assert_eq!(contents(None), Contents::default());
    }
}
