//! The clipboard, on every target: `NSPasteboard` on AppKit, GPUI's platform clipboard on
//! the GPUI backend, which on the web is the async Clipboard API. Reads answer through a
//! callback, since the browser resolves them later and may ask the user first.

use std::path::PathBuf;

pub use nd_components::forms::PastedImage;
use nd_ui::App;

/// What one copy put on the clipboard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub text: Option<String>,
    pub image: Option<PastedImage>,
    /// The copied files. Those that were cut are named the same, and are the app's to read, not to
    /// move.
    pub files: Vec<PathBuf>,
}

/// Some of what the clipboard has could not be read: the application it was copied in did not hand it
/// over, something else was copied meanwhile, or a file is not one of this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unread;

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the clipboard could not be read")
    }
}

impl std::error::Error for Unread {}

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

/// Reads all that the clipboard has, of one copy: another made meanwhile is not mixed in. A part that
/// cannot be read makes the whole an error. Pasting is for the fields themselves
/// ([`TextArea::on_paste_files`](nd_components::forms::TextArea::on_paste_files)).
pub fn read(cx: &mut App, done: impl FnOnce(Result<Contents, Unread>, &mut App) + 'static) {
    #[cfg(not(target_os = "macos"))]
    if let Some(backend) = cx.backend_as::<crate::gpui_backend::GpuiBackend>() {
        backend.read_clipboard(move |read, cx| done(read.map_err(|_| Unread).and_then(contents), cx));
        return;
    }
    #[cfg(target_os = "macos")]
    return done(mac::contents(), cx);
    #[cfg(not(target_os = "macos"))]
    done(Ok(Contents::default()), cx)
}

#[cfg(not(target_os = "macos"))]
fn contents(item: Option<nd_gpui::gpui::ClipboardItem>) -> Result<Contents, Unread> {
    use nd_gpui::gpui::ClipboardEntry;

    let Some(item) = item else { return Ok(Contents::default()) };
    let mut contents = Contents { text: nd_gpui::clipboard_text(&item), ..Contents::default() };
    for entry in item.into_entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                contents.image = Some(PastedImage { mime: image.format.mime_type().into(), bytes: image.bytes.into() });
            }
            ClipboardEntry::ExternalPaths(files) if files.paths().is_empty() => return Err(Unread),
            ClipboardEntry::ExternalPaths(files) => contents.files = files.paths().to_vec(),
            ClipboardEntry::String(_) => {}
        }
    }
    Ok(contents)
}

/// GPUI's fields on macOS: its own clipboard leaves out a file that it cannot read, and asks for files when only a
/// text is wanted.
#[cfg(all(target_os = "macos", feature = "gpui"))]
pub(crate) struct MacHooks;

#[cfg(all(target_os = "macos", feature = "gpui"))]
impl crate::gpui_backend::OsHooks for MacHooks {
    fn app_started(&self, cx: &mut nd_gpui::gpui::App) {
        use nd_backend_appkit::objc2_app_kit::NSPasteboard;
        let read = || nd_backend_appkit::pasteboard_files(&NSPasteboard::generalPasteboard());
        cx.set_global(crate::gpui_backend::ClipboardFiles(read));
        cx.set_global(nd_gpui::PlainClipboard(|| plain(&NSPasteboard::generalPasteboard())));
    }
}

#[cfg(all(target_os = "macos", feature = "gpui"))]
fn plain(board: &nd_backend_appkit::objc2_app_kit::NSPasteboard) -> Option<nd_gpui::gpui::ClipboardItem> {
    use nd_backend_appkit::objc2_foundation::NSString;
    use nd_gpui::gpui::{ClipboardEntry, ClipboardItem, Image};

    if let Some(text) = mac::text(board) {
        return Some(ClipboardItem::new_string(text));
    }
    let types = board.types()?;
    let image = IMAGES.iter().find_map(|(kind, format)| {
        let kind = NSString::from_str(kind);
        // A board with an icon says that it has a TIFF too, and gives an empty one.
        let bytes =
            types.containsObject(&kind).then(|| board.dataForType(&kind)).flatten().filter(|b| !b.is_empty())?;
        Some(Image::from_bytes(*format, bytes.to_vec()))
    })?;
    Some(ClipboardItem { entries: vec![ClipboardEntry::Image(image)] })
}

/// The pictures GPUI's own reader takes, in its order.
#[cfg(all(target_os = "macos", feature = "gpui"))]
const IMAGES: [(&str, nd_gpui::gpui::ImageFormat); 9] = {
    use nd_gpui::gpui::ImageFormat::*;
    [
        ("public.png", Png),
        ("public.jpeg", Jpeg),
        ("org.webmproject.webp", Webp),
        ("com.compuserve.gif", Gif),
        ("public.svg-image", Svg),
        ("com.microsoft.bmp", Bmp),
        ("public.tiff", Tiff),
        ("com.microsoft.ico", Ico),
        ("public.pbm", Pnm),
    ]
};

#[cfg(target_os = "macos")]
mod mac {
    use nd_backend_appkit::objc2_app_kit::{
        NSPasteboard, NSPasteboardType, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    };
    use nd_backend_appkit::objc2_foundation::NSString;

    pub fn write(text: &str) {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: a framework constant, valid for the life of the process.
        let kind = unsafe { NSPasteboardTypeString };
        board.setString_forType(&NSString::from_str(text), kind);
    }

    pub fn contents() -> Result<super::Contents, super::Unread> {
        contents_of(&NSPasteboard::generalPasteboard())
    }

    /// Another copy made during the read has it begin again. An application that copies all the time
    /// does not hold this one up.
    pub(super) fn contents_of(board: &NSPasteboard) -> Result<super::Contents, super::Unread> {
        for _ in 0..3 {
            let count = board.changeCount();
            let contents = read_all(board);
            if board.changeCount() == count {
                return contents;
            }
        }
        Err(super::Unread)
    }

    fn read_all(board: &NSPasteboard) -> Result<super::Contents, super::Unread> {
        // SAFETY: framework constants, valid for the life of the process.
        let (text, png, tiff) = unsafe { (NSPasteboardTypeString, NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        let types = board.types();
        let has = |kind: &NSPasteboardType| types.as_ref().is_some_and(|types| types.containsObject(kind));
        let contents = super::Contents {
            text: board.stringForType(text).map(|text| text.to_string()),
            image: nd_backend_appkit::pasteboard_image(board),
            files: nd_backend_appkit::pasteboard_files(board).unwrap_or(Ok(Vec::new())).map_err(|_| super::Unread)?,
        };
        let no_image = contents.image.as_ref().is_none_or(|image| image.bytes.is_empty());
        let missed = has(text) && contents.text.is_none() || (has(png) || has(tiff)) && no_image;
        if missed { Err(super::Unread) } else { Ok(contents) }
    }

    pub fn read() -> Option<String> {
        text(&NSPasteboard::generalPasteboard())
    }

    pub(super) fn text(board: &NSPasteboard) -> Option<String> {
        // SAFETY: as above.
        let kind = unsafe { NSPasteboardTypeString };
        board.stringForType(kind).map(|s| s.to_string())
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use nd_gpui::gpui::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat};

    use super::*;

    #[test]
    fn contents_have_all_kinds_of_a_copy() {
        let files =
            |paths: &[&str]| ClipboardEntry::ExternalPaths(ExternalPaths(paths.iter().map(PathBuf::from).collect()));
        let text = ClipboardEntry::String(ClipboardString::new("a".into()));
        let picture = ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1, 2]));
        let all = contents(Some(ClipboardItem { entries: vec![files(&["/tmp/a"]), text, picture] })).expect("all");
        assert_eq!((all.text.as_deref(), all.files), (Some("a"), vec!["/tmp/a".into()]));
        let image = all.image.expect("the picture");
        assert_eq!((&*image.bytes, image.mime.as_ref()), (&[1, 2][..], "image/png"));
        assert_eq!(contents(Some(ClipboardItem { entries: vec![files(&[])] })), Err(Unread));
        assert_eq!(contents(None), Ok(Contents::default()));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mac_tests {
    use nd_backend_appkit::objc2::rc::Retained;
    use nd_backend_appkit::objc2::runtime::{AnyObject, NSObject};
    use nd_backend_appkit::objc2::{AllocAnyThread as _, define_class, msg_send};
    use nd_backend_appkit::objc2_app_kit::{
        NSPasteboard, NSPasteboardType, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString,
    };
    use nd_backend_appkit::objc2_foundation::{NSArray, NSData, NSString};

    use super::mac::contents_of;
    use super::*;

    define_class!(
        /// Another application that copies while its picture is asked for.
        #[unsafe(super(NSObject))]
        struct Copies;

        impl Copies {
            #[unsafe(method(pasteboard:provideDataForType:))]
            fn provide(&self, board: &NSPasteboard, _kind: &NSPasteboardType) {
                board.clearContents();
                // SAFETY: a framework constant, valid for the life of the process.
                board.setString_forType(&NSString::from_str("second"), unsafe { NSPasteboardTypeString });
            }
        }
    );

    #[cfg(feature = "gpui")]
    thread_local! {
        static ASKED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    #[cfg(feature = "gpui")]
    define_class!(
        /// Another application, which hands over what it has copied when it is asked for that.
        #[unsafe(super(NSObject))]
        struct Offers;

        impl Offers {
            #[unsafe(method(pasteboard:provideDataForType:))]
            fn provide(&self, board: &NSPasteboard, kind: &NSPasteboardType) {
                ASKED.with_borrow_mut(|asked| asked.push(kind.to_string()));
                board.setString_forType(&NSString::from_str("offered"), kind);
            }
        }
    );

    #[cfg(feature = "gpui")]
    #[test]
    fn a_paste_without_files_asks_for_none() {
        // SAFETY: framework constants, and an owner that answers what the board asks of it.
        unsafe {
            let owner: Retained<Offers> = msg_send![Offers::alloc(), init];
            let owner: &AnyObject = &owner;
            let filenames = NSString::from_str("NSFilenamesPboardType");
            let offer = |types: &[&NSPasteboardType]| {
                let board = NSPasteboard::pasteboardWithUniqueName();
                board.declareTypes_owner(&NSArray::from_slice(types), Some(owner));
                let text = plain(&board).and_then(|item| item.text());
                (text, ASKED.take())
            };
            let text = NSPasteboardTypeString;
            let copied = offer(&[&filenames, NSPasteboardTypeFileURL, text]);
            assert_eq!(copied, (Some("offered".into()), vec![text.to_string()]));
            assert_eq!(offer(&[&filenames, NSPasteboardTypeFileURL]), (None, vec![]));
        }
    }

    /// A picture that is copied in one format only, as a browser or a camera gives it.
    #[cfg(feature = "gpui")]
    #[test]
    fn a_paste_without_files_takes_every_kind_of_picture() {
        use nd_gpui::gpui::ClipboardEntry;
        // SAFETY: framework constants, and an owner that answers what the board asks of it.
        unsafe {
            let owner: Retained<Offers> = msg_send![Offers::alloc(), init];
            let owner: &AnyObject = &owner;
            for (kind, format) in IMAGES {
                let kind = NSString::from_str(kind);
                let board = NSPasteboard::pasteboardWithUniqueName();
                board.declareTypes_owner(&NSArray::from_slice(&[NSPasteboardTypeFileURL, &*kind]), Some(owner));
                let item = plain(&board).unwrap_or_else(|| panic!("no {format:?}"));
                let [ClipboardEntry::Image(image)] = &item.entries[..] else { panic!("{item:?}") };
                assert_eq!((image.format, &*image.bytes), (format, &b"offered"[..]));
                assert_eq!(ASKED.take(), [kind.to_string()]);
            }
            // One whose bytes are on the board already.
            let jpeg =
                [0xff, 0xd8, 0xff, 0xe0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0xff, 0xd9];
            let board = NSPasteboard::pasteboardWithUniqueName();
            let kind = NSString::from_str("public.jpeg");
            board.declareTypes_owner(&NSArray::from_slice(&[&*kind]), None);
            board.setData_forType(Some(&NSData::with_bytes(&jpeg)), &kind);
            let item = plain(&board).expect("the picture");
            let [ClipboardEntry::Image(image)] = &item.entries[..] else { panic!("{item:?}") };
            assert_eq!((image.format.mime_type(), &*image.bytes), ("image/jpeg", &jpeg[..]));
        }
    }

    #[test]
    fn a_copy_made_during_a_read_is_not_mixed_in() {
        // SAFETY: framework constants, and an owner that answers what the board asks of it.
        unsafe {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let owner: Retained<Copies> = msg_send![Copies::alloc(), init];
            let owner: &AnyObject = &owner;
            let types = [NSPasteboardTypeString, NSPasteboardTypePNG, NSPasteboardTypeFileURL];
            board.declareTypes_owner(&NSArray::from_slice(&types), Some(owner));
            board.setString_forType(&NSString::from_str("first"), NSPasteboardTypeString);
            board.setString_forType(&NSString::from_str("file:///tmp/first"), NSPasteboardTypeFileURL);
            let read = contents_of(&board);
            assert_eq!(read, Ok(Contents { text: Some("second".into()), ..Contents::default() }));
        }
    }

    #[test]
    fn what_cannot_be_read_is_not_left_out() {
        // SAFETY: framework constants.
        unsafe {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let copy = |kind: &'static NSPasteboardType, data: &[u8]| {
                board.declareTypes_owner(&NSArray::from_slice(&[NSPasteboardTypeString, kind]), None);
                board.setString_forType(&NSString::from_str("text"), NSPasteboardTypeString);
                board.setData_forType(Some(&NSData::with_bytes(data)), kind);
                contents_of(&board)
            };
            assert_eq!(copy(NSPasteboardTypePNG, b""), Err(Unread));
            assert_eq!(copy(NSPasteboardTypeFileURL, b"https://example.org"), Err(Unread));
            let files = copy(NSPasteboardTypeFileURL, b"file:///tmp/a%20b").expect("all");
            assert_eq!((files.text.as_deref(), files.files), (Some("text"), vec!["/tmp/a b".into()]));
        }
    }
}
