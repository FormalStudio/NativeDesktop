use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::{StreamExt, channel::mpsc};
use nd_backend_gpui::os::{TitlebarAction, TitlebarSettings};
use nd_gpui::gpui::{self, FontHinting, FontRendering, Hsla, Rgba};
use nd_theme::color::{over, parse_hex, with_alpha};
use nd_theme::{OsTheme, PaletteRefinement, Preset, Scheme, SchemePalettes, SystemMetrics};
use notify::Watcher;
use zbus::zvariant::OwnedValue;

use crate::chrome::ButtonLayout;
use crate::gtk_css;

const INTERFACE: &str = "org.gnome.desktop.interface";
const APPEARANCE: &str = "org.freedesktop.appearance";
const WM: &str = "org.gnome.desktop.wm.preferences";
const A11Y: &str = "org.gnome.desktop.a11y.interface";
const MOUSE: &str = "org.gnome.desktop.peripherals.mouse";
const GROUPS: [&str; 5] = [INTERFACE, APPEARANCE, WM, A11Y, MOUSE];
type Settings = HashMap<String, HashMap<String, OwnedValue>>;

#[derive(Clone, Default, PartialEq)]
struct TextSettings {
    manual: bool,
    aliased: bool,
    hinting: FontHinting,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Desktop {
    pub layout: ButtonLayout,
    pub titlebar: TitlebarSettings,
    icons: String,
    body: Option<String>,
    mono: Option<String>,
    scale: Option<f32>,
    text: TextSettings,
    scheme: Option<Scheme>,
    accent: Option<Hsla>,
    high_contrast: bool,
    reduced: Option<bool>,
    primary_paste: Option<bool>,
    css: SchemePalettes,
}

impl Desktop {
    pub fn read() -> Self {
        let mut desktop = Self { icons: nd_icons::configured_theme(), ..Self::default() };
        for group in [INTERFACE, WM, A11Y, MOUSE] {
            if let Ok(out) = std::process::Command::new("gsettings").args(["list-recursively", group]).output() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let Some((key, value)) = line.strip_prefix(group).and_then(|s| s.trim().split_once(' ')) else {
                        continue;
                    };
                    desktop.setting(group, key, value.trim().trim_matches('\''));
                }
            }
        }
        desktop.css = gtk_colors().0;
        desktop
    }

    fn setting(&mut self, group: &str, key: &str, value: &str) {
        match (group, key) {
            (INTERFACE | APPEARANCE, "icon-theme") if !value.is_empty() && !value.contains('/') => {
                self.icons = value.into()
            }
            (INTERFACE, "font-name") => self.body = Some(value.into()),
            (INTERFACE, "monospace-font-name") => self.mono = Some(value.into()),
            (INTERFACE, "text-scaling-factor") => self.scale = value.parse().ok(),
            (INTERFACE, "font-rendering") => self.text.manual = value == "manual",
            (INTERFACE, "font-antialiasing") => self.text.aliased = value == "none",
            (INTERFACE, "font-hinting") => {
                self.text.hinting = match value {
                    "none" => FontHinting::None,
                    "medium" | "full" => FontHinting::Full,
                    _ => FontHinting::Slight,
                }
            }
            (INTERFACE, "accent-color") => self.accent = named_accent(value),
            (INTERFACE, "color-scheme") => {
                self.scheme = match value {
                    "prefer-dark" => Some(Scheme::Dark),
                    "prefer-light" | "default" => Some(Scheme::Light),
                    _ => None,
                }
            }
            (INTERFACE, "gtk-enable-primary-paste") => self.primary_paste = Some(value == "true"),
            (INTERFACE, "enable-animations") => self.reduced = Some(value == "false"),
            (WM, "button-layout") => self.layout = ButtonLayout::parse(value),
            (WM, "action-double-click-titlebar") => self.titlebar.double_click = titlebar_action(value),
            (WM, "action-middle-click-titlebar") => self.titlebar.middle_click = titlebar_action(value),
            (WM, "action-right-click-titlebar") => self.titlebar.right_click = titlebar_action(value),
            (MOUSE, "drag-threshold") => {
                if let Ok(threshold) = value.parse() {
                    self.titlebar.drag_threshold = threshold;
                }
            }
            (A11Y, "high-contrast") => self.high_contrast = value == "true",
            (A11Y, "reduced-motion") if value == "reduce" => self.reduced = Some(true),
            _ => {}
        }
    }

    fn portal(&mut self, mut settings: Settings) {
        for group in [INTERFACE, WM, A11Y, MOUSE, APPEARANCE] {
            let Some(values) = settings.remove(group) else { continue };
            for (key, value) in values {
                if let Ok(text) = <&str>::try_from(&value) {
                    self.setting(group, &key, text);
                } else if let Ok(flag) = bool::try_from(&value) {
                    self.setting(group, &key, if flag { "true" } else { "false" });
                } else if let Ok(number) = i32::try_from(&value) {
                    self.setting(group, &key, &number.to_string());
                } else if group == INTERFACE && key == "text-scaling-factor" {
                    self.scale = f64::try_from(value).ok().map(|s| s as f32);
                } else if group == APPEARANCE {
                    match key.as_str() {
                        "color-scheme" => {
                            self.scheme = match u32::try_from(value) {
                                Ok(1) => Some(Scheme::Dark),
                                Ok(2) => Some(Scheme::Light),
                                _ => None,
                            }
                        }
                        "contrast" => self.high_contrast |= matches!(u32::try_from(value), Ok(1)),
                        "reduced-motion" if matches!(u32::try_from(&value), Ok(1)) => self.reduced = Some(true),
                        "accent-color" => {
                            if let Ok((r, g, b)) = <(f64, f64, f64)>::try_from(value)
                                && [r, g, b].iter().all(|v| (0.0..=1.0).contains(v))
                            {
                                self.accent = Some(Rgba { r: r as f32, g: g as f32, b: b as f32, a: 1. }.into());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    pub fn apply(&self, cx: &mut gpui::App) {
        nd_icons::set_desktop_theme(&self.icons);
        cx.text_system().set_font_rendering(self.font_rendering(Preset::current() == Preset::Adwaita));
        cx.set_global(nd_backend_gpui::os::PrimaryPaste(self.primary_paste.unwrap_or(true)));
    }

    /// GTK reads the hinting and antialiasing keys only under `manual`, and then also puts advances
    /// on whole pixels. `rgba` antialiasing is grayscale in GTK 4.
    fn font_rendering(&self, scales_text: bool) -> FontRendering {
        let text_scale = if scales_text { self.scale.unwrap_or(1.) } else { 1. };
        if !self.text.manual {
            return FontRendering { text_scale, ..Default::default() };
        }
        FontRendering { antialias: !self.text.aliased, hinting: self.text.hinting, hint_metrics: true, text_scale }
    }

    pub fn theme(&self) -> OsTheme {
        let adwaita = Preset::current() == Preset::Adwaita;
        let mut palettes = SchemePalettes::default();
        if adwaita {
            for scheme in [Scheme::Light, Scheme::Dark] {
                *palettes.get_mut(scheme) = self.palette(scheme);
            }
        }
        OsTheme {
            scheme: self.scheme,
            palettes,
            fonts: nd_theme::fonts::desktop_fonts(
                self.body.as_deref(),
                self.mono.as_deref(),
                adwaita.then_some(self.scale.unwrap_or(1.)),
            ),
            metrics: SystemMetrics { reduce_motion: self.reduced, ..Default::default() },
        }
    }

    fn palette(&self, scheme: Scheme) -> PaletteRefinement {
        let dark = scheme.is_dark();
        let mut p = if self.high_contrast { PaletteRefinement::default() } else { *self.css.get(scheme) };
        if let Some(accent) = p.accent.or(self.accent) {
            let tint = with_alpha(accent, if dark { 0.4 } else { 0.25 });
            p.accent = Some(accent);
            p.on_accent.get_or_insert(gpui::white());
            p.selection = Some(tint);
            p.accent_container =
                p.surface.or_else(|| parse_hex(if dark { "#1d1d20" } else { "#ffffff" })).map(|v| over(tint, v));
            p.on_accent_container = p.text_primary.or_else(|| parse_hex(if dark { "#ffffff" } else { "#000006cc" }));
        }
        if self.high_contrast {
            let ink = if dark { gpui::white() } else { gpui::black() };
            p.text_primary = Some(ink);
            p.text_secondary = Some(ink);
            p.text_tertiary = Some(ink);
            p.separator = Some(with_alpha(ink, 0.75));
            p.border_sidebar = p.separator;
            p.border_secondary_sidebar = p.separator;
        }
        p
    }

    pub fn listen(desktop: Rc<RefCell<Self>>, cx: &gpui::App, changed: Rc<dyn Fn(&mut gpui::App)>) -> gpui::Task<()> {
        let (tx, mut rx) = mpsc::unbounded();
        // The first look at the file finds what there is to watch.
        let _ = tx.unbounded_send(None);
        let css_tx = tx.clone();
        let fallback = desktop.borrow().clone();
        let portal = cx.background_executor().spawn(async move {
            if let Ok(bus) = zbus::Connection::session().await {
                let _ = listen_portal(&bus, tx, fallback).await;
            }
        });
        cx.spawn(async move |cx| {
            let _keep_alive = portal;
            let mut watch = CssWatch::default();
            while let Some(next) = rx.next().await {
                let mut current = desktop.borrow_mut();
                let dirty = if let Some(mut next) = next {
                    next.css = current.css;
                    if *current == next {
                        continue;
                    }
                    *current = next;
                    true
                } else {
                    let (colors, files) = gtk_colors();
                    if watch.follow(files, &css_tx) {
                        // What changed before the watch began is only seen by looking again.
                        let _ = css_tx.unbounded_send(None);
                    }
                    let dirty = colors != current.css;
                    current.css = colors;
                    dirty
                };
                drop(current);
                if dirty {
                    cx.update(|cx| {
                        desktop.borrow().apply(cx);
                        changed(cx)
                    });
                }
            }
        })
    }
}

/// GDesktopTitlebarAction. GTK takes every way to maximize as the whole one, and does nothing for
/// an action it has none for, such as `toggle-shade`.
fn titlebar_action(value: &str) -> TitlebarAction {
    match value {
        "lower" => TitlebarAction::Lower,
        "minimize" => TitlebarAction::Minimize,
        "menu" => TitlebarAction::Menu,
        _ if value.starts_with("toggle-maximize") => TitlebarAction::ToggleMaximize,
        _ => TitlebarAction::None,
    }
}

async fn listen_portal(
    bus: &zbus::Connection,
    tx: mpsc::UnboundedSender<Option<Desktop>>,
    fallback: Desktop,
) -> zbus::Result<()> {
    const PORTAL: nd_dbus::Service = nd_dbus::portal("org.freedesktop.portal.Settings");
    let changes = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(PORTAL.name)?
        .interface(PORTAL.interface)?
        .member("SettingChanged")?
        .path(PORTAL.path)?
        .build();
    let mut listener = nd_dbus::listen(bus, &[PORTAL.name], &[changes]).await?;
    loop {
        let settings: Settings = PORTAL.call(bus, "ReadAll", &(GROUPS.as_slice(),)).await?.body().deserialize()?;
        let mut next = fallback.clone();
        next.portal(settings);
        if tx.unbounded_send(Some(next)).is_err() {
            break;
        }
        loop {
            let Some(heard) = listener.next().await else { return Ok(()) };
            if let Some((signal, member)) = heard.signal(PORTAL.name, PORTAL.interface)
                && member == "SettingChanged"
                && let Ok((group, _, _)) = signal.body().deserialize::<(String, String, OwnedValue)>()
                && GROUPS.contains(&group.as_str())
            {
                break;
            }
        }
    }
    Ok(())
}

fn css_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("gtk-4.0/gtk.css"))
}

/// What the colours of `files` hang on: the files, the directories that lead to them, and every
/// symbolic link on the way, each in the real directory that holds it. What is not there counts by
/// the nearest directory that is. Dotfile managers link the file or its directory, point the link
/// elsewhere to change it, and take it away and put it back.
fn with_links(files: Vec<PathBuf>) -> BTreeSet<PathBuf> {
    /// As many as the kernel follows.
    const LINKS: usize = 40;
    let (mut found, mut seen) = (BTreeSet::new(), HashSet::new());
    let mut next: Vec<_> = files.into_iter().map(|path| (path, 0)).collect();
    while let Some((path, links)) = next.pop() {
        if links > LINKS || !seen.insert(path.clone()) {
            continue;
        }
        for step in path.ancestors() {
            if let (Some(Ok(dir)), Some(name)) = (step.parent().map(std::fs::canonicalize), step.file_name()) {
                found.insert(dir.join(name));
            }
            let Ok(target) = std::fs::read_link(step) else { continue };
            let target = step.parent().unwrap_or(step).join(target);
            next.push((path.strip_prefix(step).map_or(target.clone(), |rest| target.join(rest)), links + 1));
        }
    }
    found
}

/// Says when the files behind the colours change.
#[derive(Default)]
struct CssWatch {
    paths: BTreeSet<PathBuf>,
    /// Whether a watched directory came or went. A watch stays with the directory it was made
    /// for, not with its name.
    stale: Arc<AtomicBool>,
    watcher: Option<notify::RecommendedWatcher>,
}

impl CssWatch {
    /// Watches `files`, and whether that took a new watcher.
    fn follow(&mut self, files: Vec<PathBuf>, tx: &mpsc::UnboundedSender<Option<Desktop>>) -> bool {
        let paths = with_links(files);
        if paths == self.paths && !self.stale.load(Ordering::Acquire) {
            return false;
        }
        let dirs: BTreeSet<PathBuf> = paths.iter().filter_map(|path| path.parent()).map(PathBuf::from).collect();
        let stale = Arc::new(AtomicBool::new(false));
        let (files, inside, gone, tx) = (paths.clone(), dirs.clone(), stale.clone(), tx.clone());
        self.watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if let Ok(event) = event
                && !event.kind.is_access()
                && event.paths.iter().any(|path| files.contains(path))
            {
                if event.paths.iter().any(|path| inside.contains(path)) {
                    gone.store(true, Ordering::Release);
                }
                let _ = tx.unbounded_send(None);
            }
        })
        .ok();
        if let Some(watcher) = &mut self.watcher {
            for dir in &dirs {
                let _ = watcher.watch(dir, notify::RecursiveMode::NonRecursive);
            }
        }
        (self.paths, self.stale) = (paths, stale);
        true
    }
}

fn gtk_colors() -> (SchemePalettes, Vec<PathBuf>) {
    css_file().map(|path| gtk_css::read(&path)).unwrap_or_default()
}

fn named_accent(name: &str) -> Option<Hsla> {
    let hex = match name {
        "blue" => "#3584e4",
        "teal" => "#2190a4",
        "green" => "#3a944a",
        "yellow" => "#c88800",
        "orange" => "#ed5b00",
        "red" => "#e62d42",
        "pink" => "#d56199",
        "purple" => "#9141ac",
        "slate" => "#6f8396",
        _ => return None,
    };
    parse_hex(hex)
}

#[cfg(test)]
#[path = "../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use zbus::zvariant::Str;

    #[test]
    fn gnome_accent_names_map_to_libadwaitas_colours() {
        assert_eq!(named_accent("teal"), parse_hex("#2190a4"));
        assert!(named_accent("chartreuse").is_none());
    }

    #[test]
    fn gtk_colors_win_in_the_matching_scheme() {
        let desktop = Desktop {
            css: gtk_css::parse(
                "@define-color window_bg_color #100f0f;
                @define-color window_fg_color #cecdc3;
                @define-color sidebar_bg_color #282726;
                @define-color view_bg_color #1c1b1a;
                @define-color accent_bg_color #4385be;
                @define-color accent_fg_color #100f0f;",
            ),
            accent: named_accent("blue"),
            ..Default::default()
        };
        let dark = desktop.palette(Scheme::Dark);
        assert_eq!(dark.surface, parse_hex("#100f0f"));
        assert_eq!(dark.surface_sidebar, parse_hex("#282726"));
        assert_eq!(dark.surface_view, parse_hex("#1c1b1a"));
        assert_eq!(dark.text_primary, parse_hex("#cecdc3"));
        assert_eq!(dark.accent, parse_hex("#4385be"));
        assert_eq!(dark.on_accent, dark.surface);
        assert!(dark.accent_container.is_some_and(|c| c.a > 0.99));
        let light = desktop.palette(Scheme::Light);
        assert_eq!(light.surface_sidebar, None);
        assert_eq!(light.accent, parse_hex("#4385be"));
    }

    #[test]
    fn a_linked_or_imported_file_that_changes_is_seen() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("nd-gtk-css-{}", std::process::id()));
        let at = |name: &str| root.join(name);
        for dir in ["store-a", "store-b", "config"] {
            std::fs::create_dir_all(at(dir)).unwrap();
        }
        std::fs::write(at("store-a/gtk.css"), "@import url(\"colors.css\");").unwrap();
        std::fs::write(at("store-a/colors.css"), "@define-color sidebar_bg_color #112233;").unwrap();
        std::fs::write(at("store-b/gtk.css"), "@define-color sidebar_bg_color #445566;").unwrap();
        symlink("../store-a", at("config/gtk-4.0")).unwrap();
        let file = at("config/gtk-4.0/gtk.css");
        let mut watch = Watched::new(&file);
        std::fs::write(at("store-a/colors.css"), "@define-color sidebar_bg_color #778899;").unwrap();
        watch.turns("#778899", "the imported file changed");
        symlink("../store-b", at("config/next")).unwrap();
        std::fs::rename(at("config/next"), at("config/gtk-4.0")).unwrap();
        watch.turns("#445566", "the link points elsewhere");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Follows a file as `Desktop::listen` does.
    struct Watched<'a> {
        file: &'a Path,
        watch: CssWatch,
        tx: mpsc::UnboundedSender<Option<Desktop>>,
        rx: mpsc::UnboundedReceiver<Option<Desktop>>,
        sidebar: Option<Hsla>,
    }

    impl<'a> Watched<'a> {
        fn new(file: &'a Path) -> Self {
            let (tx, rx) = mpsc::unbounded();
            let mut watched = Self { file, watch: CssWatch::default(), tx, rx, sidebar: None };
            watched.look();
            watched
        }

        fn look(&mut self) {
            loop {
                let (colors, files) = gtk_css::read(self.file);
                self.sidebar = colors.dark.surface_sidebar;
                if !self.watch.follow(files, &self.tx) {
                    break;
                }
            }
        }

        /// Waits until the sidebar has the colour `want`, or stock for "", looking only when told
        /// of a change, and then until no more changes are told of.
        #[track_caller]
        fn turns(&mut self, want: &str, what: &str) {
            let want = (!want.is_empty()).then(|| parse_hex(want).unwrap());
            let start = std::time::Instant::now();
            let mut quiet = 0;
            while (self.sidebar != want || quiet < 10) && start.elapsed().as_secs() < 20 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                quiet += 1;
                while matches!(self.rx.try_recv(), Ok(None)) {
                    quiet = 0;
                }
                if quiet == 0 {
                    self.look();
                }
            }
            assert_eq!(self.sidebar, want, "{what}");
        }
    }

    const BLUE: &str = "@define-color sidebar_bg_color #112233;";
    const GREEN: &str = "@define-color sidebar_bg_color #113322;";

    #[test]
    fn a_directory_that_goes_away_and_comes_back_is_seen() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("nd-gtk-css-stow-{}", std::process::id()));
        let at = |name: &str| root.join(name);
        std::fs::create_dir_all(at("dots/gtk-4.0")).unwrap();
        std::fs::create_dir_all(at("home/.config")).unwrap();
        std::fs::write(at("dots/gtk-4.0/gtk.css"), BLUE).unwrap();
        let link = || symlink("../../dots/gtk-4.0", at("home/.config/gtk-4.0")).unwrap();
        link();
        let file = at("home/.config/gtk-4.0/gtk.css");
        let mut watch = Watched::new(&file);
        assert_eq!(watch.sidebar, parse_hex("#112233"));

        std::fs::remove_file(at("home/.config/gtk-4.0")).unwrap();
        watch.turns("", "the link is gone");
        link();
        watch.turns("#112233", "the link is back");
        std::fs::write(at("dots/gtk-4.0/gtk.css"), GREEN).unwrap();
        watch.turns("#113322", "the file changed after that");

        std::fs::remove_dir_all(at("home/.config")).unwrap();
        watch.turns("", "the directory above it is gone");
        std::fs::create_dir(at("home/.config")).unwrap();
        std::fs::create_dir(at("home/.config/gtk-4.0")).unwrap();
        std::fs::write(&file, BLUE).unwrap();
        watch.turns("#112233", "real directories are there instead");

        std::fs::remove_dir_all(at("home/.config/gtk-4.0")).unwrap();
        link();
        watch.turns("#113322", "a link is there instead");
        std::fs::remove_dir_all(at("dots")).unwrap();
        watch.turns("", "what the link points to is gone");
        std::fs::create_dir_all(at("dots/gtk-4.0")).unwrap();
        std::fs::write(at("dots/gtk-4.0/gtk.css"), BLUE).unwrap();
        watch.turns("#112233", "what the link points to is back");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_edit_in_a_directory_that_was_replaced_is_seen() {
        let root = std::env::temp_dir().join(format!("nd-gtk-css-swap-{}", std::process::id()));
        let at = |name: &str| root.join(name);
        for dir in ["gtk-4.0", "next"] {
            std::fs::create_dir_all(at(dir)).unwrap();
            std::fs::write(at(dir).join("gtk.css"), BLUE).unwrap();
        }
        let file = at("gtk-4.0/gtk.css");
        let mut watch = Watched::new(&file);
        std::fs::rename(at("gtk-4.0"), at("old")).unwrap();
        std::fs::rename(at("next"), at("gtk-4.0")).unwrap();
        watch.turns("#112233", "the same colours are there");
        std::fs::write(&file, GREEN).unwrap();
        watch.turns("#113322", "the file in the new directory changed");

        std::fs::remove_dir_all(at("gtk-4.0")).unwrap();
        std::fs::create_dir(at("gtk-4.0")).unwrap();
        std::fs::write(&file, GREEN).unwrap();
        watch.turns("#113322", "the directory was made again");
        std::fs::write(&file, BLUE).unwrap();
        watch.turns("#112233", "the file in that one changed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn font_keys_count_only_under_manual_rendering() {
        let mut desktop = Desktop::default();
        desktop.setting(INTERFACE, "font-antialiasing", "none");
        desktop.setting(INTERFACE, "font-hinting", "full");
        desktop.setting(INTERFACE, "text-scaling-factor", "1.5");
        let automatic = FontRendering { text_scale: 1.5, ..Default::default() };
        assert_eq!(desktop.font_rendering(true), automatic);
        assert_eq!(desktop.font_rendering(false).text_scale, 1.);

        desktop.setting(INTERFACE, "font-rendering", "manual");
        let manual =
            FontRendering { antialias: false, hinting: FontHinting::Full, hint_metrics: true, text_scale: 1.5 };
        assert_eq!(desktop.font_rendering(true), manual);

        desktop.setting(INTERFACE, "font-antialiasing", "rgba");
        desktop.setting(INTERFACE, "font-hinting", "slight");
        assert_eq!(
            desktop.font_rendering(true),
            FontRendering { antialias: true, hinting: FontHinting::Slight, ..manual }
        );
    }

    #[test]
    fn only_the_portal_tells_the_settings() {
        use crate::desktop::forging_bus::{ForgingBus, STRANGER, bus_answers, member, returns, signal};

        const PORTAL: (&str, &str) = ("org.freedesktop.portal.Desktop", ":1.50");
        let settings = |font: &str| {
            let font = OwnedValue::try_from(zbus::zvariant::Value::from(font)).unwrap();
            HashMap::from([(INTERFACE, HashMap::from([("font-name", font)]))])
        };
        let dir = tempfile::tempdir().unwrap();
        let reads = std::sync::atomic::AtomicU32::new(0);
        let bus = ForgingBus::start(dir.path(), move |call| match member(call).as_str() {
            "GetNameOwner" => vec![returns(call, STRANGER, &STRANGER), bus_answers(call, &[PORTAL]).unwrap()],
            "ReadAll" => {
                let read = reads.fetch_add(1, Ordering::SeqCst);
                let changed = |from| {
                    let body = (INTERFACE, "font-name", zbus::zvariant::Value::from("x"));
                    let (path, interface) = ("/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings");
                    signal(from, path, interface, "SettingChanged", &body)
                };
                let mut messages = vec![
                    returns(call, STRANGER, &settings("Forged 11")),
                    returns(call, PORTAL.1, &settings(&format!("Real {read}"))),
                    changed(STRANGER),
                ];
                messages.extend((read == 0).then(|| changed(PORTAL.1)));
                messages
            }
            _ => bus_answers(call, &[PORTAL]).into_iter().collect(),
        });
        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            futures::executor::block_on(async {
                let conn = zbus::connection::Builder::address(bus.address.as_str()).unwrap().build().await.unwrap();
                listen_portal(&conn, tx, Desktop::default()).await
            })
        });
        let mut font = || futures::executor::block_on(rx.next()).unwrap().unwrap().body;
        assert_eq!(font().as_deref(), Some("Real 0"));
        assert_eq!(font().as_deref(), Some("Real 1"));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(rx.try_recv().is_err(), "a stranger said that a setting changed");
    }

    #[test]
    fn portal_applies_desktop_and_accessibility_settings_together() {
        let mut desktop = Desktop::default();
        let string = |v: &'static str| OwnedValue::from(Str::from(v));
        desktop.portal(HashMap::from([
            (
                INTERFACE.into(),
                HashMap::from([
                    ("font-name".into(), string("Geist 11")),
                    ("text-scaling-factor".into(), 1.25_f64.into()),
                    ("icon-theme".into(), string("Colloid-Dark")),
                    ("enable-animations".into(), true.into()),
                ]),
            ),
            (
                WM.into(),
                HashMap::from([
                    ("button-layout".into(), string("close:maximize")),
                    ("action-double-click-titlebar".into(), string("toggle-maximize-vertically")),
                    ("action-middle-click-titlebar".into(), string("lower")),
                    ("action-right-click-titlebar".into(), string("none")),
                ]),
            ),
            (MOUSE.into(), HashMap::from([("drag-threshold".into(), 12i32.into())])),
            (
                APPEARANCE.into(),
                HashMap::from([
                    ("color-scheme".into(), 1u32.into()),
                    ("contrast".into(), 1u32.into()),
                    ("reduced-motion".into(), 1u32.into()),
                ]),
            ),
        ]));
        assert_eq!(desktop.icons, "Colloid-Dark");
        assert_eq!(desktop.body.as_deref(), Some("Geist 11"));
        assert_eq!(desktop.scale, Some(1.25));
        assert_eq!(desktop.layout, ButtonLayout::parse("close:maximize"));
        assert_eq!(
            desktop.titlebar,
            TitlebarSettings {
                double_click: TitlebarAction::ToggleMaximize,
                middle_click: TitlebarAction::Lower,
                right_click: TitlebarAction::None,
                drag_threshold: 12.,
            }
        );
        desktop.portal(HashMap::from([(
            WM.into(),
            HashMap::from([("action-middle-click-titlebar".into(), string("toggle-shade"))]),
        )]));
        assert_eq!(desktop.titlebar.middle_click, TitlebarAction::None, "an action nd has none for replaces the last");
        assert_eq!(desktop.reduced, Some(true));
        assert_eq!(desktop.scheme, Some(Scheme::Dark));
        assert_eq!(desktop.palette(Scheme::Dark).text_secondary, Some(gpui::white()));
    }
}
