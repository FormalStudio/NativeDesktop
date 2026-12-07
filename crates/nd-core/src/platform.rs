//! What the running target can do (ARCHITECTURE.md 12), asked at runtime instead of with `cfg`:
//! `if nd::platform::has(Feature::MultiWindow) { .. }`. An API that cannot work on a target
//! returns [`Unsupported`] there and carries `#[nd::unavailable(web)]`, which
//! `nd check --target web` reports at every call site that has no `has(..)` check around it.

use std::fmt;

/// The platform family a binary was built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    MacOs,
    Windows,
    Linux,
    Web,
    Ios,
    Android,
}

impl Target {
    /// A phone or tablet: one full-screen window, touch first, an on-screen keyboard.
    pub const fn is_mobile(self) -> bool {
        matches!(self, Target::Ios | Target::Android)
    }
}

/// The target this binary was built for.
pub const fn target() -> Target {
    if cfg!(target_arch = "wasm32") {
        Target::Web
    } else if cfg!(target_os = "ios") {
        Target::Ios
    } else if cfg!(target_os = "android") {
        Target::Android
    } else if cfg!(target_os = "macos") {
        Target::MacOs
    } else if cfg!(target_os = "windows") {
        Target::Windows
    } else {
        Target::Linux
    }
}

/// A capability an app may branch on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// Separate OS windows. On the web extra windows open inside the one canvas instead.
    MultiWindow,
    /// Paths the app can read and write directly. The web has file pickers and downloads only.
    FileSystem,
    /// A global menu bar. The web and GPUI desktops fold menus into the palette.
    MenuBar,
    /// The system tray or menu bar extras.
    Tray,
    /// Native notifications beyond the browser's Notification API.
    Notifications,
    /// The OS keychain or secret service.
    Credentials,
    /// The Chromium engine (`nd::cef`).
    Cef,
    /// An embedded web engine (`webview()`). Not on the web yet: the iframe host waits for the
    /// native surface seam of the overlays milestone.
    Webview,
    /// Background update checks and installs (`nd::update`).
    Updates,
    /// Sockets and named pipes to other processes (`nd::ipc`).
    Ipc,
    /// OS threads (`std::thread`). The web runs on the page's one thread.
    Threads,
    /// Reading the clipboard without a user gesture.
    ClipboardReadAnytime,
    /// Native widgets without a drawn implementation (`NativeWidget::backends`).
    NativeOnlyWidgets,
    /// App-level alerts and file dialogs that are not attached to a window (`nd::system`).
    Dialogs,
    /// Clipboard text. On the web reads may still need a user gesture.
    Clipboard,
    /// Images and file lists on the clipboard.
    ClipboardRich,
    /// The OS recent documents list.
    RecentDocuments,
    /// Opening paths and revealing them in the file manager. URLs open on every target.
    Shell,
    /// The OS media controls and media keys (Now Playing, MPRIS, SMTC).
    MediaSession,
    /// Audio playback with a spectrum (`nd::system`).
    Audio,
    /// List rows dragged out of the app's windows carry files to other apps
    /// (`List::drag_out_files`). Linux sessions under Wayland only: GPUI starts no outbound drag
    /// on X11, and the AppKit and Windows lists have no row drags yet.
    DragFilesOut,
    /// The window's toolbar shows the window's title itself (macOS's unified toolbar), so an
    /// app leaves its own title or location out of the toolbar there.
    ToolbarTitle,
    /// The OS draws the icon of a file or folder (`Shell::file_icon`): the app's own icon for a
    /// bundle, a folder's custom one, the document icon of the file's type.
    FileIcons,
}

/// Whether `feature` works on the running target.
pub const fn has(feature: Feature) -> bool {
    match target() {
        Target::Web => matches!(feature, Feature::Clipboard),
        // The app's sandbox is a file system; nd-system has no mobile services yet. UIKit mounts
        // a widget's `uikit` implementation (`nd::native::uikit`).
        Target::Ios => {
            matches!(feature, Feature::FileSystem | Feature::Threads | Feature::Clipboard | Feature::NativeOnlyWidgets)
        }
        Target::Android => matches!(feature, Feature::FileSystem | Feature::Threads | Feature::Clipboard),
        Target::MacOs => !matches!(feature, Feature::DragFilesOut),
        _ if matches!(feature, Feature::ToolbarTitle | Feature::FileIcons) => false,
        Target::Linux => !matches!(feature, Feature::MenuBar | Feature::NativeOnlyWidgets),
        // nd-system has no Windows audio player yet.
        Target::Windows => {
            !matches!(feature, Feature::MenuBar | Feature::NativeOnlyWidgets | Feature::Audio | Feature::DragFilesOut)
        }
    }
}

/// The error an API returns on a target it cannot work on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsupported {
    pub feature: Feature,
    pub target: Target,
}

impl Unsupported {
    pub const fn here(feature: Feature) -> Self {
        Self { feature, target: target() }
    }
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not available on {:?}", self.feature, self.target)
    }
}

impl std::error::Error for Unsupported {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_lacks_desktop_features() {
        if target() == Target::Web {
            assert!(!has(Feature::MultiWindow));
            assert!(!has(Feature::FileSystem));
        } else if target().is_mobile() {
            assert!(!has(Feature::MultiWindow));
            assert!(has(Feature::FileSystem));
        } else {
            assert!(has(Feature::MultiWindow));
            assert!(has(Feature::FileSystem));
        }
    }
}
