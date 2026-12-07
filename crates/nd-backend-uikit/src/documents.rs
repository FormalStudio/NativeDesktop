//! Open and save dialogs as the system's document picker (`UIDocumentPickerViewController`).
//! Opening files picks copies the app can read without asking again; opening a folder hands
//! back the folder itself, with security-scoped access held for the session. Saving exports an
//! empty placeholder under the suggested name and answers the place the user chose, which the
//! app then writes.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use nd_components::{OpenDialog, SaveDialog};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_ui_kit::{UIDocumentPickerDelegate, UIDocumentPickerViewController, UIViewController};

type Done = Box<dyn FnOnce(Option<Vec<PathBuf>>)>;

thread_local! {
    /// The delegate of the picker on screen: the picker holds it weakly.
    static SHOWING: RefCell<Option<Retained<NdPickerDelegate>>> = const { RefCell::new(None) };
}

pub struct PickerIvars {
    done: Cell<Option<Done>>,
    /// Folders stay security-scoped; picked files arrive as the app's own copies.
    scoped: bool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PickerIvars]
    struct NdPickerDelegate;

    unsafe impl NSObjectProtocol for NdPickerDelegate {}

    unsafe impl UIDocumentPickerDelegate for NdPickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked(&self, _picker: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            let paths = urls
                .iter()
                .filter_map(|url| {
                    if self.ivars().scoped {
                        unsafe { url.startAccessingSecurityScopedResource() };
                    }
                    url.path().map(|p| PathBuf::from(p.to_string()))
                })
                .collect();
            self.finish(Some(paths));
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn cancelled(&self, _picker: &UIDocumentPickerViewController) {
            self.finish(None);
        }
    }
);

impl NdPickerDelegate {
    fn finish(&self, paths: Option<Vec<PathBuf>>) {
        if let Some(done) = self.ivars().done.take() {
            done(paths);
        }
        SHOWING.set(None);
    }
}

/// The `UTType` named `identifier`, or the one for files ending in `extension`.
fn content_type(identifier: Option<&str>, extension: Option<&str>) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"UTType")?;
    match (identifier, extension) {
        (Some(id), _) => unsafe { msg_send![class, typeWithIdentifier: &*NSString::from_str(id)] },
        (None, Some(ext)) => unsafe { msg_send![class, typeWithFilenameExtension: &*NSString::from_str(ext)] },
        (None, None) => None,
    }
}

fn present(over: &UIViewController, picker: Retained<UIDocumentPickerViewController>, scoped: bool, done: Done) {
    let mtm = MainThreadMarker::from(over);
    let delegate = NdPickerDelegate::alloc(mtm).set_ivars(PickerIvars { done: Cell::new(Some(done)), scoped });
    let delegate: Retained<NdPickerDelegate> = unsafe { msg_send![super(delegate), init] };
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // A picker still on screen answers nothing more: its caller hears it was cancelled.
    if let Some(old) = SHOWING.replace(Some(delegate))
        && let Some(done) = old.ivars().done.take()
    {
        done(None);
    }
    let over = over.retain();
    crate::events::defer(move || over.presentViewController_animated_completion(&picker, true, None));
}

pub(crate) fn open(over: &UIViewController, dialog: &OpenDialog, done: Done) {
    let mtm = MainThreadMarker::from(over);
    let mut types: Vec<Retained<AnyObject>> = Vec::new();
    if dialog.directories {
        types.extend(content_type(Some("public.folder"), None));
    }
    if dialog.files || !dialog.directories {
        if dialog.extensions.is_empty() {
            types.extend(content_type(Some("public.item"), None));
        } else {
            types.extend(dialog.extensions.iter().filter_map(|e| content_type(None, Some(e))));
        }
    }
    let types = NSArray::from_retained_slice(&types);
    // Folders cannot be copied in; they come back security-scoped instead.
    let copy = !dialog.directories;
    let picker: Retained<UIDocumentPickerViewController> = unsafe {
        msg_send![UIDocumentPickerViewController::alloc(mtm), initForOpeningContentTypes: &*types, asCopy: copy]
    };
    picker.setAllowsMultipleSelection(dialog.multiple);
    if let Some(dir) = &dialog.directory {
        picker.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()))));
    }
    present(over, picker, !copy, done);
}

pub(crate) fn save(over: &UIViewController, dialog: &SaveDialog, done: Box<dyn FnOnce(Option<PathBuf>)>) {
    let mtm = MainThreadMarker::from(over);
    let mut name = dialog.file_name.as_deref().unwrap_or("Untitled").to_owned();
    if let Some(ext) = dialog.extensions.first()
        && !name.ends_with(&format!(".{ext}"))
    {
        name = format!("{name}.{ext}");
    }
    let folder = std::env::temp_dir().join(format!("nd-export-{}", std::process::id()));
    let placeholder = folder.join(&name);
    if std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&placeholder, [])).is_err() {
        crate::events::defer(move || done(None));
        return;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&placeholder.to_string_lossy()));
    let urls = NSArray::from_retained_slice(&[url]);
    let picker = UIDocumentPickerViewController::initForExportingURLs_asCopy(
        UIDocumentPickerViewController::alloc(mtm),
        &urls,
        false,
    );
    if let Some(dir) = &dialog.directory {
        picker.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()))));
    }
    present(over, picker, true, Box::new(move |paths| done(paths.and_then(|p| p.into_iter().next()))));
}
