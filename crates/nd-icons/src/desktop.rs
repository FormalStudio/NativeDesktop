use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use lookup::Icons;
pub use lookup::configured_theme;
use xdg_mime::SharedMimeInfo;

use crate::{Custom, Icon, custom};

mod gio;
mod lookup;

// ButtonProps carries only the registry key. Intern the pair once, independent of the current theme.
pub(super) fn named(name: &'static str, fallback: Icon) -> Icon {
    type Names = HashMap<(&'static str, Icon), Icon>;
    static NAMES: LazyLock<Mutex<Names>> = LazyLock::new(Mutex::default);
    let mut names = NAMES.lock().expect("symbolic icon lock");
    *names.entry((name, fallback)).or_insert_with(|| {
        let mut map = custom().write().expect("icon registry lock");
        let mut key = format!("nd-symbol/{}/{}", name, fallback.lucide());
        while map.contains_key(key.as_str()) {
            key.push('/');
        }
        let key = Box::leak(key.into_boxed_str());
        map.insert(key, Custom::Symbolic { name, fallback });
        Icon::Custom(key)
    })
}

const MAX_SYMBOL_BYTES: u64 = 1024 * 1024;

type Symbol = (Arc<str>, Arc<[u8]>);
type SymbolCache = HashMap<(&'static str, u32, u32), Option<Symbol>>;

struct Desktop {
    name: String,
    icons: Icons,
    checked: Instant,
    symbols: Mutex<SymbolCache>,
}

impl Desktop {
    fn new(name: &str) -> Self {
        Self { name: name.to_owned(), icons: Icons::load(name), checked: Instant::now(), symbols: Mutex::default() }
    }

    fn resolve(&self, mut icon: Icon, size: u32, scale: u32) -> Option<Symbol> {
        while let Some(Custom::Symbolic { name, fallback }) = icon.custom() {
            if let Some(symbol) = self.symbol(name, size, scale) {
                return Some(symbol);
            }
            icon = fallback;
        }
        self.symbol(symbolic_name(icon)?, size, scale)
    }

    fn symbol(&self, name: &'static str, size: u32, scale: u32) -> Option<Symbol> {
        let mut cache = self.symbols.lock().ok()?;
        cache
            .entry((name, size, scale))
            .or_insert_with(|| {
                let path = self.icons.svg(name, size, scale)?;
                let mut bytes = Vec::new();
                std::fs::File::open(path).ok()?.take(MAX_SYMBOL_BYTES + 1).read_to_end(&mut bytes).ok()?;
                if bytes.len() as u64 > MAX_SYMBOL_BYTES {
                    return None;
                }
                // GPUI keys the atlas by name and size even when a theme replaces a file in place.
                let mut hash = DefaultHasher::new();
                bytes.hash(&mut hash);
                Some((format!("nd-symbol/{name}/{}", hash.finish()).into(), bytes.into()))
            })
            .clone()
    }

    fn reject(&self, key: &Arc<str>) -> bool {
        let Ok(mut cache) = self.symbols.lock() else { return false };
        for entry in cache.values_mut() {
            if entry.as_ref().is_some_and(|(cached, _)| Arc::ptr_eq(cached, key)) {
                *entry = None;
                return true;
            }
        }
        false
    }
}

static DESKTOP: RwLock<Option<Desktop>> = RwLock::new(None);
static MIME: LazyLock<SharedMimeInfo> = LazyLock::new(SharedMimeInfo::new);

#[doc(hidden)]
pub fn set_desktop_theme(name: &str) {
    if let Ok(mut desktop) = DESKTOP.write()
        && desktop.as_ref().is_none_or(|d| d.name != name || d.icons.stale())
    {
        *desktop = Some(Desktop::new(name));
    }
}

fn current<T>(f: impl FnOnce(&Desktop) -> T) -> Option<T> {
    {
        let desktop = DESKTOP.read().ok()?;
        let current = desktop.as_ref()?;
        if current.checked.elapsed() < Duration::from_secs(2) {
            return Some(f(current));
        }
    }
    let mut desktop = DESKTOP.write().ok()?;
    let current = desktop.as_mut()?;
    if current.icons.stale() {
        *current = Desktop::new(&current.name);
    } else {
        current.checked = Instant::now();
    }
    Some(f(current))
}

fn desktop<T>(f: impl FnOnce(&Desktop) -> T) -> Option<T> {
    if DESKTOP.read().ok()?.is_none() {
        let theme = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "icon-theme"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_owned())
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .unwrap_or_else(configured_theme);
        DESKTOP.write().ok()?.get_or_insert_with(|| Desktop::new(&theme));
    }
    current(f)
}

/// The current freedesktop theme name, for keys in application image caches.
pub fn theme_name() -> String {
    desktop(|d| d.name.clone()).unwrap_or_default()
}

fn lookup(names: &[&str], size: u32, scale: u32) -> Option<PathBuf> {
    desktop(|d| d.icons.lookup(names, size, scale.max(1)))?
}

/// A freedesktop icon file in the current theme, for a logical pixel size and integer display scale.
/// Pass the name without an extension. Use the returned path directly with `image`.
pub fn themed(name: &str, size: u32, scale: u32) -> Option<PathBuf> {
    lookup(&[name], size, scale)
}

/// The icon of an app, from its desktop file's `Icon=`: an absolute path, or a name in the current
/// theme, `hicolor` or a Flatpak export. The theme's generic app icon when that is missing.
pub fn app_icon(icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
    desktop(|d| d.icons.app(icon, size, scale.max(1)))?
}

/// Full-colour artwork for a MIME type, including its generic icon and folder fallback.
pub fn for_mime(mime: &str, size: u32, scale: u32) -> Option<PathBuf> {
    if mime == "inode/directory" {
        return lookup(&["folder", "inode-directory"], size, scale);
    }
    let names = MIME.lookup_icon_names(&mime.parse().ok()?);
    let mut names: Vec<_> = names.iter().map(String::as_str).collect();
    names.extend(["application-octet-stream", "text-x-generic"]);
    lookup(&names, size, scale)
}

/// Full-colour artwork and freedesktop emblem names for overlays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIcon {
    pub path: PathBuf,
    pub emblems: Vec<String>,
}

/// Query GIO for GNOME Files overrides, emblems and special folders. Run on a worker thread.
pub fn file_icon(path: impl AsRef<Path>, size: u32, scale: u32) -> Option<FileIcon> {
    let (path, emblems) = load_file_icon(path.as_ref(), size, scale, Some)?;
    Some(FileIcon { path, emblems })
}

#[doc(hidden)]
pub fn load_file_icon<T>(
    path: &Path,
    size: u32,
    scale: u32,
    load: impl Fn(PathBuf) -> Option<T>,
) -> Option<(T, Vec<String>)> {
    let info = gio::query(path).unwrap_or_default();
    let artwork = from_info(&info, |names| lookup(names, size, scale), &load)
        .or_else(|| from_name(path, size, scale).and_then(load))?;
    Some((artwork, info.emblems))
}

fn from_info<T>(
    info: &gio::Info,
    find: impl Fn(&[&str]) -> Option<PathBuf>,
    load: impl Fn(PathBuf) -> Option<T>,
) -> Option<T> {
    info.custom_file
        .as_ref()
        .filter(|file| file.is_file())
        .cloned()
        .and_then(&load)
        .or_else(|| find(&[info.custom_name.as_deref()?]).and_then(&load))
        .or_else(|| {
            let names: Vec<_> =
                info.names.iter().map(String::as_str).filter(|name| !name.ends_with("-symbolic")).collect();
            find(&names).and_then(load)
        })
}

/// The base artwork from [`file_icon`], without emblems.
pub fn for_file(path: impl AsRef<Path>, size: u32, scale: u32) -> Option<PathBuf> {
    Some(file_icon(path, size, scale)?.path)
}

fn from_name(path: &Path, size: u32, scale: u32) -> Option<PathBuf> {
    if path.is_dir() {
        return for_mime("inode/directory", size, scale);
    }
    let types = MIME.get_mime_types_from_file_name(&path.file_name()?.to_string_lossy());
    for_mime(types.first().map_or("application/octet-stream", |m| m.essence_str()), size, scale)
}

#[doc(hidden)]
pub fn symbolic(icon: Icon, name: Option<&'static str>, size: u32, scale: u32) -> Option<Symbol> {
    current(|desktop| match name {
        Some(name) => desktop.symbol(name, size, scale),
        None => desktop.resolve(icon, size, scale),
    })?
}

#[doc(hidden)]
pub fn reject_symbol(key: &Arc<str>) -> bool {
    current(|desktop| desktop.reject(key)).unwrap_or(false)
}

fn symbolic_name(icon: Icon) -> Option<&'static str> {
    use Icon::*;
    Some(match icon {
        Archive => "package-x-generic-symbolic",
        ArrowLeft | ChevronLeft => "go-previous-symbolic",
        ArrowUp => "go-up-symbolic",
        BellOff => "notifications-disabled-symbolic",
        Calendar => "x-office-calendar-symbolic",
        Check => "object-select-symbolic",
        ChevronDown => "pan-down-symbolic",
        ChevronRight => "go-next-symbolic",
        ChevronUp => "pan-up-symbolic",
        Clock => "preferences-system-time-symbolic",
        Copy => "edit-copy-symbolic",
        Disc3 => "media-optical-symbolic",
        Download => "folder-download-symbolic",
        Ellipsis => "view-more-horizontal-symbolic",
        Eye => "view-reveal-symbolic",
        EyeOff => "view-conceal-symbolic",
        File => "text-x-generic-symbolic",
        FileText => "x-office-document-symbolic",
        Folder => "folder-symbolic",
        FolderPlus => "folder-new-symbolic",
        Heart => "emote-love-symbolic",
        House => "go-home-symbolic",
        Image => "image-x-generic-symbolic",
        Info => "help-about-symbolic",
        LocateFixed => "find-location-symbolic",
        Lock => "changes-prevent-symbolic",
        Mail => "mail-unread-symbolic",
        MapPin => "mark-location-symbolic",
        Maximize => "view-fullscreen-symbolic",
        Menu => "open-menu-symbolic",
        MicVocal => "audio-input-microphone-symbolic",
        Minimize => "view-restore-symbolic",
        Minus => "list-remove-symbolic",
        Moon => "weather-clear-night-symbolic",
        Music => "audio-x-generic-symbolic",
        PanelLeft => "sidebar-show-symbolic",
        PanelRight => "sidebar-show-right-symbolic",
        Paperclip => "mail-attachment-symbolic",
        Pause => "media-playback-pause-symbolic",
        Pin => "view-pin-symbolic",
        Play => "media-playback-start-symbolic",
        Plus => "list-add-symbolic",
        Repeat => "media-playlist-repeat-symbolic",
        Repeat1 => "media-playlist-repeat-song-symbolic",
        Reply => "mail-reply-sender-symbolic",
        RotateCcw => "object-rotate-left-symbolic",
        RotateCw => "object-rotate-right-symbolic",
        Search => "edit-find-symbolic",
        Send => "mail-send-symbolic",
        Settings => "preferences-system-symbolic",
        Share => "send-to-symbolic",
        Shuffle => "media-playlist-shuffle-symbolic",
        SkipBack => "media-skip-backward-symbolic",
        SkipForward => "media-skip-forward-symbolic",
        Smile => "face-smile-symbolic",
        SquarePen => "document-edit-symbolic",
        Star => "starred-symbolic",
        Trash => "user-trash-symbolic",
        TriangleAlert => "dialog-warning-symbolic",
        User => "avatar-default-symbolic",
        Video => "video-x-generic-symbolic",
        Volume => "audio-volume-low-symbolic",
        Volume1 => "audio-volume-medium-symbolic",
        Volume2 => "audio-volume-high-symbolic",
        VolumeX => "audio-volume-muted-symbolic",
        X => "window-close-symbolic",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn folder_overrides_precede_xdg_names_and_never_select_a_symbolic_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let art = tmp.path().join("Custom Art.png");
        fs::write(&art, "custom").unwrap();
        let mut info = gio::Info {
            custom_file: Some(art.clone()),
            custom_name: Some("folder-music".into()),
            names: vec!["folder-download".into(), "folder".into(), "folder-symbolic".into()],
            ..Default::default()
        };
        let find = |names: &[&str]| {
            assert!(names.iter().all(|n| !n.ends_with("-symbolic")));
            names.iter().find(|n| matches!(**n, "folder-music" | "folder-download")).map(PathBuf::from)
        };
        assert_eq!(from_info(&info, find, Some), Some(art));
        let drawable = |p: PathBuf| (p == Path::new("folder-download")).then_some(p);
        assert_eq!(from_info(&info, find, drawable), Some("folder-download".into()));
        info.custom_file = Some(tmp.path().join("missing.png"));
        assert_eq!(from_info(&info, find, Some), Some("folder-music".into()));
        info.custom_name = Some("missing".into());
        assert_eq!(from_info(&info, find, Some), Some("folder-download".into()));
    }

    #[test]
    fn subjects_do_not_turn_into_actions() {
        assert_eq!(symbolic_name(Icon::File), Some("text-x-generic-symbolic"));
        assert_eq!(symbolic_name(Icon::Download), Some("folder-download-symbolic"));
        assert_eq!(symbolic_name(Icon::Share), Some("send-to-symbolic"));
        for icon in [Icon::AppWindow, Icon::CircleX, Icon::Notebook, Icon::Inbox, Icon::CircleCheck] {
            assert_eq!(symbolic_name(icon), None);
            assert!(icon.shape().is_some());
        }
    }

    #[test]
    fn adwaita_symbols_exist() {
        let base = PathBuf::from("/usr/share/icons");
        if !base.join("Adwaita/symbolic").is_dir() {
            return;
        }
        let icons = Icons::load_from("Adwaita", &[base], &[]);
        for &icon in Icon::ALL {
            if let Some(name) = symbolic_name(icon) {
                let path = icons.lookup(&[name], 16, 1).unwrap_or_else(|| panic!("{icon:?}: {name}"));
                assert!(path.starts_with("/usr/share/icons/Adwaita") && path.extension().unwrap() == "svg", "{path:?}");
            }
        }
    }

    #[test]
    fn oversized_and_rejected_symbols_are_cached_as_misses() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("broken-symbolic.svg"), "malformed").unwrap();
        let file = fs::File::create(tmp.path().join("oversized-symbolic.svg")).unwrap();
        file.set_len(1024 * 1024 + 1).unwrap();
        let desktop = Desktop {
            name: "test".into(),
            checked: Instant::now(),
            icons: Icons::load_from("test", &[], &[tmp.path().to_owned()]),
            symbols: Mutex::default(),
        };
        let icon = Icon::symbolic("oversized-symbolic", Icon::Square);
        assert!(desktop.resolve(icon, 16, 2).is_none());
        file.set_len(0).unwrap();
        assert!(desktop.resolve(icon, 16, 2).is_none());

        let broken = Icon::symbolic("broken-symbolic", Icon::Square);
        let (key, _) = desktop.resolve(broken, 16, 2).unwrap();
        assert!(desktop.reject(&key));
        assert!(desktop.resolve(broken, 16, 2).is_none());
        assert!(!desktop.reject(&key));
    }

    #[test]
    fn size_scale_inheritance_and_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        for (theme, inherits) in
            [("child", "parent"), ("parent", "grandparent"), ("grandparent", "child"), ("hicolor", "")]
        {
            let root = base.join(theme);
            for dir in ["16", "16@2", "scalable"] {
                fs::create_dir_all(root.join(dir)).unwrap();
            }
            fs::write(
                root.join("index.theme"),
                format!(
                    "[Icon Theme]
Name={theme}
Inherits={inherits}
Directories=16,scalable
ScaledDirectories=16@2
[16]
Size=16
Type=Fixed
[16@2]
Size=16
Type=Fixed
Scale=2
[scalable]
Size=32
MinSize=24
MaxSize=512
Type=Scalable
"
                ),
            )
            .unwrap();
        }
        let search = "edit-find-symbolic.svg";
        for dir in ["child/16", "child/16@2", "child/scalable", "parent/16"] {
            fs::write(base.join(dir).join(search), dir).unwrap();
        }
        fs::write(base.join("child/16/view-grid-symbolic.png"), "raster").unwrap();
        fs::write(base.join("parent/16/view-grid-symbolic.svg"), "grid").unwrap();
        fs::write(base.join("grandparent/16/go-previous-symbolic.svg"), "ancestor").unwrap();
        fs::write(base.join("hicolor/16/open-menu-symbolic.svg"), "fallback").unwrap();
        fs::write(base.join("child/scalable/folder.png"), "artwork").unwrap();
        fs::write(base.join("child/16/preferences-system-symbolic.png"), "raster").unwrap();
        let desktop = Desktop {
            name: "child".into(),
            checked: Instant::now(),
            icons: Icons::load_from("child", &[base.to_owned()], &[]),
            symbols: Mutex::default(),
        };
        let symbol = |icon, size, scale| desktop.resolve(icon, size, scale).map(|(_, data)| data);
        let named = Icon::symbolic("edit-find-symbolic", Icon::Menu);
        assert_eq!(Icon::from_name(named.lucide()), Some(named));
        assert_eq!(named, Icon::symbolic("edit-find-symbolic", Icon::Menu));
        assert_eq!(symbol(named, 16, 2).as_deref(), Some("child/16@2".as_bytes()));
        let grid = Icon::symbolic("view-grid-symbolic", Icon::Menu);
        assert_eq!(symbol(grid, 16, 1).as_deref(), Some("grid".as_bytes()));
        assert_eq!(
            desktop.icons.lookup(&["view-grid-symbolic"], 16, 1),
            Some(base.join("child/16/view-grid-symbolic.png"))
        );
        let inherited = Icon::symbolic("go-previous-symbolic", Icon::Menu);
        assert_eq!(symbol(inherited, 16, 1).as_deref(), Some("ancestor".as_bytes()));
        let hicolor = Icon::symbolic("open-menu-symbolic", Icon::Search);
        assert_eq!(symbol(hicolor, 16, 1).as_deref(), Some("fallback".as_bytes()));
        let missing = Icon::symbolic("missing-symbolic", Icon::Search);
        assert_eq!(symbol(missing, 16, 1), symbol(Icon::Search, 16, 1));
        assert_eq!(missing.shape(), Icon::Search.shape());
        assert_eq!(symbol(Icon::Search, 16, 1).as_deref(), Some("child/16".as_bytes()));
        assert_eq!(symbol(Icon::Search, 16, 2).as_deref(), Some("child/16@2".as_bytes()));
        assert_eq!(symbol(Icon::Search, 64, 1).as_deref(), Some("child/scalable".as_bytes()));
        assert_eq!(symbol(Icon::ArrowLeft, 16, 1).as_deref(), Some("ancestor".as_bytes()));
        assert_eq!(symbol(Icon::Menu, 16, 1).as_deref(), Some("fallback".as_bytes()));
        assert!(desktop.icons.lookup(&["preferences-system-symbolic"], 16, 1).is_some());
        assert!(symbol(Icon::Settings, 16, 1).is_none());
        assert!(Icon::Settings.shape().is_some());
        assert_eq!(desktop.icons.lookup(&["folder"], 64, 1), Some(base.join("child/scalable/folder.png")));
    }
}
