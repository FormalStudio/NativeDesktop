// Adapted from hyprforge-icons 0.1.15 (MIT, see LICENSE).
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// A desktop file can name any file on the disk as its icon.
const MAX_APP_ICON_BYTES: u64 = 16 * 1024 * 1024;

type Key = (Vec<String>, u32, u32);

#[derive(Default)]
pub(super) struct Icons {
    themes: Vec<Theme>,
    flat: Vec<PathBuf>,
    roots: Vec<(PathBuf, Option<SystemTime>)>,
    cache: Mutex<HashMap<Key, Option<PathBuf>>>,
}

struct Theme {
    roots: Vec<PathBuf>,
    dirs: Vec<Directory>,
}

struct Directory {
    path: String,
    scale: u32,
    min: u32,
    max: u32,
}

fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().ok()?.modified().ok()
}

fn valid_name(name: &str) -> bool {
    !name.contains('/') && !matches!(name, "" | "." | "..")
}

impl Icons {
    pub(super) fn load(name: &str) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut bases = Vec::new();
        bases.extend(home.as_ref().map(|h| h.join(".icons")));
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".local/share")));
        let exports =
            [data.as_ref().map(|d| d.join("flatpak/exports/share")), Some("/var/lib/flatpak/exports/share".into())];
        bases.extend(data.map(|d| d.join("icons")));
        let dirs = std::env::var_os("XDG_DATA_DIRS")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut dirs: Vec<_> = std::env::split_paths(&dirs).filter(|p| p.is_absolute()).collect();
        // Only a login shell puts Flatpak's exports in XDG_DATA_DIRS.
        for dir in exports.into_iter().flatten() {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        bases.extend(dirs.iter().map(|d| d.join("icons")));
        let mut flat = bases.clone();
        flat.extend(dirs.iter().map(|d| d.join("pixmaps")));
        Self::load_from(name, &bases, &flat)
    }

    pub(super) fn load_from(name: &str, bases: &[PathBuf], flat: &[PathBuf]) -> Self {
        let mut icons = Self { flat: flat.to_vec(), ..Self::default() };
        icons.roots.extend(flat.iter().map(|dir| (dir.clone(), modified(dir))));
        let mut visited = HashSet::new();
        // GTK defers hicolor until after Adwaita, even when a parent explicitly inherits it.
        if name != "hicolor" {
            icons.visit(name, bases, &mut visited);
        }
        icons.visit("Adwaita", bases, &mut visited);
        icons.visit("hicolor", bases, &mut visited);
        icons
    }

    fn visit(&mut self, name: &str, bases: &[PathBuf], visited: &mut HashSet<String>) {
        if !valid_name(name) || !visited.insert(name.to_owned()) {
            return;
        }
        let mut roots = Vec::new();
        for base in bases {
            let root = base.join(name);
            let stamp = modified(&root);
            if stamp.is_some() {
                roots.push(root.clone());
            }
            self.roots.push((root, stamp));
        }
        let Some(index) = roots.iter().find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok()) else {
            return;
        };
        let (dirs, parents) = parse_index(&index);
        self.themes.push(Theme { roots, dirs });
        for parent in parents {
            if parent != "hicolor" {
                self.visit(parent, bases, visited);
            }
        }
    }

    pub(super) fn stale(&self) -> bool {
        self.roots.iter().any(|(path, stamp)| modified(path) != *stamp)
    }

    pub(super) fn lookup(&self, names: &[&str], size: u32, scale: u32) -> Option<PathBuf> {
        if names.is_empty() || names.iter().any(|name| !valid_name(name)) {
            return None;
        }
        let key = (names.iter().map(|n| n.to_string()).collect(), size, scale);
        if let Some(found) = self.cache.lock().ok()?.get(&key) {
            return found.clone();
        }
        let found = self.find(names, size, scale, &["png", "svg"]);
        self.cache.lock().ok()?.insert(key, found.clone());
        found
    }

    pub(super) fn app(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        let own = if Path::new(icon).is_absolute() {
            Some(PathBuf::from(icon)).filter(|p| p.is_file())
        } else {
            // Some desktop files name the file, extension and all.
            let stem = [".png", ".svg", ".xpm"].iter().find_map(|ext| icon.strip_suffix(ext));
            self.lookup(&[icon], size, scale).or_else(|| self.lookup(&[stem?], size, scale))
        };
        own.filter(|path| path.metadata().is_ok_and(|file| file.len() <= MAX_APP_ICON_BYTES))
            .or_else(|| self.lookup(&["application-x-executable"], size, scale))
    }

    pub(super) fn svg(&self, name: &str, size: u32, scale: u32) -> Option<PathBuf> {
        if !valid_name(name) {
            return None;
        }
        self.find(&[name], size, scale, &["svg"])
    }

    fn find(&self, names: &[&str], size: u32, scale: u32, extensions: &[&str]) -> Option<PathBuf> {
        self.themes
            .iter()
            .find_map(|theme| names.iter().find_map(|name| theme.lookup(name, size, scale, extensions)))
            .or_else(|| names.iter().find_map(|name| self.flat.iter().find_map(|dir| file(dir, name, extensions))))
    }
}

fn file(dir: &Path, name: &str, extensions: &[&str]) -> Option<PathBuf> {
    extensions.iter().map(|ext| dir.join(format!("{name}.{ext}"))).find(|p| p.is_file())
}

impl Theme {
    fn lookup(&self, name: &str, size: u32, scale: u32, extensions: &[&str]) -> Option<PathBuf> {
        let mut best = None;
        let mut rank = (true, u64::MAX);
        for dir in &self.dirs {
            let distance = dir.distance(size, scale);
            let candidate = (dir.scale != scale || distance != 0, distance);
            if candidate < rank
                && let Some(path) = self.roots.iter().find_map(|root| file(&root.join(&dir.path), name, extensions))
            {
                if !candidate.0 {
                    return Some(path);
                }
                best = Some(path);
                rank = candidate;
            }
        }
        best
    }
}

impl Directory {
    fn distance(&self, size: u32, scale: u32) -> u64 {
        let want = u64::from(size) * u64::from(scale);
        let low = u64::from(self.min) * u64::from(self.scale);
        let high = u64::from(self.max) * u64::from(self.scale);
        want.abs_diff(want.clamp(low, high))
    }
}

fn parse_index(text: &str) -> (Vec<Directory>, Vec<&str>) {
    let mut sections: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = header;
        } else if let Some((key, value)) = line.split_once('=') {
            sections.entry(section).or_default().insert(key.trim(), value.trim());
        }
    }
    let Some(header) = sections.get("Icon Theme") else { return Default::default() };
    let list =
        |key: &str| header.get(key).into_iter().flat_map(|v| v.split(',')).map(str::trim).filter(|v| !v.is_empty());
    let dirs = list("Directories")
        .chain(list("ScaledDirectories"))
        .filter_map(|path| {
            if !Path::new(path).components().all(|c| matches!(c, Component::Normal(_))) {
                return None;
            }
            let fields = sections.get(path)?;
            let number = |key: &str| fields.get(key)?.parse::<u32>().ok();
            let size = number("Size")?;
            let scale = number("Scale").unwrap_or(1).max(1);
            let (min, max) = match fields.get("Type").copied() {
                Some("Fixed") => (size, size),
                Some("Scalable") => (number("MinSize").unwrap_or(size), number("MaxSize").unwrap_or(size)),
                _ => {
                    let tolerance = number("Threshold").unwrap_or(2);
                    (size.saturating_sub(tolerance), size.saturating_add(tolerance))
                }
            };
            (min <= max).then(|| Directory { path: path.into(), scale, min, max })
        })
        .collect();
    (dirs, list("Inherits").collect())
}

#[doc(hidden)]
pub fn configured_theme() -> String {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    config.as_deref().and_then(settings_theme).unwrap_or_else(|| "Adwaita".into())
}

fn settings_theme(config: &Path) -> Option<String> {
    ["gtk-4.0", "gtk-3.0"].iter().find_map(|dir| {
        let text = std::fs::read_to_string(config.join(dir).join("settings.ini")).ok()?;
        text.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim().trim_matches(['"', '\'']);
            (key.trim() == "gtk-icon-theme-name" && valid_name(value)).then(|| value.to_owned())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn gtk4_settings_take_precedence_without_gsettings() {
        let config = tempfile::tempdir().unwrap();
        for (dir, name) in [("gtk-3.0", "Older"), ("gtk-4.0", "Newer")] {
            let path = config.path().join(dir);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("settings.ini"), format!("[Settings]\ngtk-icon-theme-name = \"{name}\"")).unwrap();
            assert_eq!(settings_theme(config.path()).as_deref(), Some(name));
        }
    }

    #[test]
    fn adding_flat_icons_expires_cached_misses() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("icons");
        let flat = [base.clone(), tmp.path().join("pixmaps")];
        let load = || Icons::load_from("Mine", std::slice::from_ref(&base), &flat);
        for (dir, name) in flat.iter().zip(["app", "newapp"]) {
            fs::create_dir(dir).unwrap();
            fs::File::open(dir).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
            let icons = load();
            assert!(icons.lookup(&[name], 16, 1).is_none());
            assert!(!icons.stale());
            let path = dir.join(format!("{name}.png"));
            fs::write(&path, "").unwrap();
            assert!(icons.stale());
            assert_eq!(load().lookup(&[name], 16, 1), Some(path));
        }
    }

    #[test]
    fn an_apps_icon_comes_from_the_theme_a_flatpak_export_or_its_path() {
        let tmp = tempfile::tempdir().unwrap();
        let (usr, flatpak) = (tmp.path().join("usr/icons"), tmp.path().join("flatpak/exports/share/icons"));
        let index = "[Icon Theme]\nDirectories=16,48\n[16]\nSize=16\n[48]\nSize=48";
        for (base, theme) in [(&usr, "Mine"), (&usr, "Adwaita"), (&usr, "hicolor"), (&flatpak, "hicolor")] {
            let root = base.join(theme);
            fs::create_dir_all(root.join("16")).unwrap();
            fs::create_dir_all(root.join("48")).unwrap();
            // An export carries no index of its own.
            if base == &usr {
                fs::write(root.join("index.theme"), index).unwrap();
            }
        }
        let put = |path: PathBuf| {
            fs::write(&path, "").unwrap();
            path
        };
        let themed = put(usr.join("Mine/16/org.gnome.Loupe.svg"));
        put(usr.join("hicolor/16/org.gnome.Loupe.svg"));
        let exported = put(flatpak.join("hicolor/48/org.gimp.GIMP.png"));
        let named = put(usr.join("hicolor/16/viewer.png"));
        let generic = put(usr.join("Adwaita/16/application-x-executable.svg"));
        let absolute = put(tmp.path().join("My App.png"));

        let icons = Icons::load_from("Mine", &[usr.clone(), flatpak], &[]);
        assert_eq!(icons.app("org.gnome.Loupe", 16, 1), Some(themed), "the theme's own drawing first");
        assert_eq!(icons.app("org.gimp.GIMP", 16, 2), Some(exported), "a Flatpak export, in the size it has");
        assert_eq!(icons.app("viewer.png", 16, 1), Some(named), "a name written with its extension");
        assert_eq!(icons.app(absolute.to_str().unwrap(), 16, 1), Some(absolute.clone()));
        let huge = put(tmp.path().join("huge.png"));
        fs::File::create(&huge).unwrap().set_len(MAX_APP_ICON_BYTES + 1).unwrap();
        for missing in ["org.example.Gone", "/opt/gone/icon.png", huge.to_str().unwrap(), ""] {
            assert_eq!(icons.app(missing, 16, 1), Some(generic.clone()), "{missing:?}");
        }
    }

    #[test]
    fn adwaita_precedes_even_an_explicit_hicolor_and_root_changes_expire_misses() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        for name in ["Mine", "Adwaita", "hicolor"] {
            let root = base.join(name);
            fs::create_dir_all(root.join("16")).unwrap();
            fs::write(root.join("index.theme"), "[Icon Theme]\nInherits=hicolor\nDirectories=16\n[16]\nSize=16")
                .unwrap();
            if name != "Mine" {
                fs::write(root.join("16/folder.svg"), "").unwrap();
            }
        }
        let load = || Icons::load_from("Mine", &[base.to_owned()], &[]);
        let icons = load();
        assert_eq!(icons.lookup(&["folder"], 16, 1), Some(base.join("Adwaita/16/folder.svg")));
        assert!(icons.lookup(&["new"], 16, 1).is_none());
        assert!(!icons.stale());
        let root = base.join("Mine");
        fs::write(root.join("16/new.svg"), "").unwrap();
        fs::File::open(&root).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        assert!(icons.stale());
        assert_eq!(load().lookup(&["new"], 16, 1), Some(root.join("16/new.svg")));
    }
}
