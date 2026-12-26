//! The page's JavaScript dialogs as nd's drawn alerts on its window, and its file choosers
//! through the app's file dialogs on Linux and GPUI's path prompts (the common item dialog) on
//! Windows.

use std::path::{Path, PathBuf};

use cef::FileDialogMode;
use nd_components::{Alert, AlertResponse, services};
#[cfg(target_os = "linux")]
use nd_components::{OpenDialog, SaveDialog};
#[cfg(target_os = "linux")]
use nd_core::WindowId;
#[cfg(not(target_os = "linux"))]
use nd_gpui::gpui::{AsyncApp, PathPromptOptions};
#[cfg(target_os = "linux")]
use nd_ui::App;

use super::view::OsrView;

/// Whether the page is in a window an alert can attach to.
pub(crate) fn available(view: &OsrView) -> bool {
    view.window().is_some()
}

/// An alert, confirm or prompt; `done` gets the field's text (its initial value: drawn alerts
/// have no text field yet), or `None` when dismissed.
pub(crate) fn message(
    view: &OsrView,
    title: &str,
    message: &str,
    buttons: &[&str],
    field: Option<String>,
    done: impl FnOnce(Option<String>) + 'static,
) {
    let (Some((window, backend)), Some(accept)) = (view.window(), buttons.first()) else { return done(None) };
    let mut alert = Alert::new(title.to_owned()).message(message.to_owned()).button(accept.to_string());
    if let Some(cancel) = buttons.get(1) {
        alert = alert.cancel(cancel.to_string());
    }
    backend.defer(move |app| {
        services::alert(app, window, alert, move |response: AlertResponse, _| {
            done((response == AlertResponse::Button(0)).then(|| field.unwrap_or_default()));
        });
    });
}

/// An open or save dialog over the page's window; `done` gets the chosen paths, or `None` when
/// cancelled.
pub(crate) fn files(
    view: &OsrView,
    mode: FileDialogMode,
    default: String,
    _extensions: Vec<String>,
    done: impl FnOnce(Option<Vec<PathBuf>>) + 'static,
) {
    let Some((window, backend)) = view.window() else { return done(None) };
    let default = PathBuf::from(default);
    #[cfg(target_os = "linux")]
    backend.defer(move |app| choose(app, window, mode, &default, done));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        let Some(app) = backend.async_app() else { return done(None) };
        app.spawn(async move |cx| done(prompt(mode, &default, cx).await)).detach();
    }
}

/// Where a page's save dialog starts, and the name in it.
fn start_of(default: &Path) -> (PathBuf, Option<String>) {
    let directory = default.parent().filter(|d| !d.as_os_str().is_empty());
    let directory = directory.map_or_else(nd_webview::Page::downloads_dir, |d| d.to_owned());
    (directory, default.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// The app's own file dialogs: GPUI's prompts take the word of whoever answers first for who the
/// portal is.
#[cfg(target_os = "linux")]
fn choose(
    app: &mut App,
    window: WindowId,
    mode: FileDialogMode,
    default: &Path,
    done: impl FnOnce(Option<Vec<PathBuf>>) + 'static,
) {
    if mode == FileDialogMode::SAVE {
        let (directory, name) = start_of(default);
        let mut dialog = SaveDialog::new().starting_in(directory);
        dialog.file_name = name.map(Into::into);
        return services::save_dialog(app, window, dialog, move |path, _| done(path.map(|path| vec![path])));
    }
    let mut dialog = if mode == FileDialogMode::OPEN_FOLDER { OpenDialog::directory() } else { OpenDialog::file() };
    dialog.multiple = mode == FileDialogMode::OPEN_MULTIPLE;
    services::open_dialog(app, window, dialog, move |paths, _| done(paths));
}

#[cfg(not(target_os = "linux"))]
async fn prompt(mode: FileDialogMode, default: &Path, cx: &mut AsyncApp) -> Option<Vec<PathBuf>> {
    if mode == FileDialogMode::SAVE {
        let (directory, name) = start_of(default);
        let answer = cx.update(|cx| cx.prompt_for_new_path(&directory, name.as_deref()));
        return answer.await.ok()?.ok()?.map(|path| vec![path]);
    }
    let options = PathPromptOptions {
        files: mode != FileDialogMode::OPEN_FOLDER,
        directories: mode == FileDialogMode::OPEN_FOLDER,
        multiple: mode == FileDialogMode::OPEN_MULTIPLE,
        prompt: None,
    };
    let answer = cx.update(|cx| cx.prompt_for_paths(options));
    answer.await.ok()?.ok()?
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use nd_backend_gpui::GpuiBackend;
    use nd_components::services::{AlertCallback, Chrome, ChromeServices, OpenCallback, SaveCallback};
    use nd_components::{AboutPanel, ContextMenu, Menu};
    use nd_core::NodeId;
    use nd_ui::test_app::TestApp;

    use super::super::view;
    use super::*;

    /// The app's dialogs, whose user always picks `/tmp/a`.
    #[derive(Default)]
    struct Dialogs {
        opened: RefCell<Vec<(WindowId, OpenDialog)>>,
        saved: RefCell<Vec<(WindowId, SaveDialog)>>,
    }

    impl ChromeServices for Dialogs {
        fn set_menus(&self, _: &mut App, _: Vec<Menu>) {}
        fn show_context_menu(&self, _: &mut App, _: WindowId, _: NodeId, _: f32, _: f32, _: ContextMenu) {}
        fn alert(&self, _: &mut App, _: WindowId, _: Alert, _: AlertCallback) {}
        fn about(&self, _: &mut App, _: Option<WindowId>, _: AboutPanel) {}
        fn open_dialog(&self, cx: &mut App, window: WindowId, dialog: OpenDialog, done: OpenCallback) {
            self.opened.borrow_mut().push((window, dialog));
            done(Some(vec!["/tmp/a".into()]), cx);
        }
        fn save_dialog(&self, cx: &mut App, window: WindowId, dialog: SaveDialog, done: SaveCallback) {
            self.saved.borrow_mut().push((window, dialog));
            done(Some("/tmp/a".into()), cx);
        }
    }

    #[test]
    fn a_page_asks_for_files_through_the_apps_dialogs() {
        let mut cx = TestApp::new();
        let dialogs = Rc::new(Dialogs::default());
        cx.set_global(Chrome(dialogs.clone()));
        let window = WindowId(7);
        let backend = GpuiBackend::new();
        let page = view::shown_in(window, backend.clone());
        let picked = Rc::new(RefCell::new(0));
        for (mode, default) in [
            (FileDialogMode::OPEN, ""),
            (FileDialogMode::OPEN_MULTIPLE, ""),
            (FileDialogMode::OPEN_FOLDER, ""),
            (FileDialogMode::SAVE, "/tmp/x/n.txt"),
        ] {
            let picked = picked.clone();
            files(&page, mode, default.into(), Vec::new(), move |paths| {
                assert_eq!(paths, Some(vec!["/tmp/a".into()]));
                *picked.borrow_mut() += 1;
            });
            for job in backend.take_deferred() {
                job(&mut cx);
            }
        }
        assert_eq!(*picked.borrow(), 4);
        let opened = [OpenDialog::file(), OpenDialog::file().multiple(), OpenDialog::directory()];
        assert_eq!(*dialogs.opened.borrow(), opened.map(|dialog| (window, dialog)));
        let saved = SaveDialog::new().starting_in("/tmp/x").file_name("n.txt");
        assert_eq!(*dialogs.saved.borrow(), [(window, saved)]);
    }
}
