//! Design tokens, presets, palette sources and override layers (ARCHITECTURE.md 4).
//!
//! - [`Theme`]: the tokens apps read with `cx.theme()`, derived from one [`Palette`] and the
//!   platform [`Metrics`].
//! - [`ThemeRegistry`]: the source chain (`theme.toml`, matugen `theme.json`, OS, baked) under
//!   the app, window and subtree overrides, resolved per window.
//! - [`ThemeFileWatcher`]: live reload of `theme.json` and `theme.toml`.
//!
//! No backend code lives here: backends fill [`OsTheme`] from the OS and read [`NativeTheme`]
//! for native controls.

pub mod color;
mod fade;
pub mod fonts;
pub mod matugen;
pub mod palette;
pub mod preset;
pub mod refinement;
pub mod registry;
pub mod theme_toml;
pub mod tokens;
pub mod watcher;

use std::path::PathBuf;

pub use fonts::SystemFonts;
pub use matugen::MatugenTheme;
pub use palette::{Palette, PaletteRefinement, Scheme, SchemePalettes};
pub use preset::{
    ControlHeights, Fonts, GlassVariant, Material, Materials, Metrics, Motion, Preset, Radii, Spacing, Spring,
    SystemMetrics, TextStyle, TextStyles, TypeScale, TypeStyle, reduce_motion_or_env,
};
pub use refinement::{Appearance, ThemeOverride, ThemeRefinement};
pub use registry::{NativeTheme, OsTheme, ThemeRegistry};
pub use tokens::{
    AccentContainer, BorderTokens, FillRole, FontTokens, Ground, RoleFills, SurfaceTokens, TerminalTokens, TextTokens,
    Theme, WidgetTokens,
};
pub use watcher::ThemeFileWatcher;

/// Where an app's theme files live. `ND_THEME_JSON` / `ND_THEME_TOML` override each path (an
/// empty value turns the source off). matugen's `theme.json` is read by default on Linux
/// only; elsewhere it is opt-in through `ND_THEME_JSON` or [`ThemeFiles::matugen`]. In a Dwerg
/// session that is Dwerg's `$XDG_STATE_HOME/dwerg/theme.json`, there or not: without it the desktop
/// has GNOME's colours, and it is watched for the moment it appears. On any other Linux desktop
/// the first existing file wins: `<config>/<app>/theme.json`, then FormalShell's
/// `$XDG_STATE_HOME/formalshell/theme.json`; with neither present the app path is watched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeFiles {
    pub toml: Option<PathBuf>,
    pub matugen: Option<PathBuf>,
}

fn config_dir(app: &str) -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support").join(app)
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(app)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|d| !d.is_empty())
            .map_or_else(|| home().join(".config"), PathBuf::from)
            .join(app)
    }
}

/// The palette `shell` publishes on every change of its colours.
fn shell_theme_json(shell: &str) -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").filter(|d| !d.is_empty()).map(|h| PathBuf::from(h).join(".local/state"))
    })?;
    Some(state.join(shell).join("theme.json"))
}

/// Whether `XDG_CURRENT_DESKTOP`, a list with colons, names Dwerg.
fn in_dwerg(desktop: Option<std::ffi::OsString>) -> bool {
    desktop.is_some_and(|d| d.to_string_lossy().split(':').any(|name| name.eq_ignore_ascii_case("dwerg")))
}

/// The app's own file when it holds colours nd reads, else the shell's. An app's config dir can
/// keep a `theme.json` its pre-nd build had matugen render in that build's own keys; nd finds
/// no colour in it and would otherwise never reach the shell's palette.
fn discover(own: PathBuf, shell: Option<PathBuf>) -> PathBuf {
    let readable = |p: &PathBuf| {
        std::fs::read_to_string(p).ok().and_then(|t| MatugenTheme::parse(&t).ok()).is_some_and(|m| m.has_colours())
    };
    if own.exists() && readable(&own) {
        return own;
    }
    shell.filter(|p| p.exists()).filter(|p| !own.exists() || readable(p)).unwrap_or(own)
}

fn from_env(name: &str) -> Option<Option<PathBuf>> {
    std::env::var_os(name).map(|v| (!v.is_empty()).then(|| PathBuf::from(v)))
}

/// Whether the app runs in a Dwerg session. Its compositor fades the whole screen from the old
/// colours to the new ones, so an app there has nothing to fade itself.
pub fn dwerg_session() -> bool {
    in_dwerg(std::env::var_os("XDG_CURRENT_DESKTOP"))
}

impl ThemeFiles {
    /// The default locations for app `name`: `<config>/<name>/theme.toml` everywhere, and
    /// `~/.config/<name>/theme.json` on Linux, falling back to the shell's own palette file.
    pub fn for_app(name: &str) -> ThemeFiles {
        let dir = config_dir(name);
        let toml = from_env("ND_THEME_TOML").unwrap_or_else(|| Some(dir.join("theme.toml")));
        // A Linux build drawing another platform's look (`ND_PRESET`) leaves matugen out, as
        // that platform would.
        let matugen = from_env("ND_THEME_JSON").unwrap_or_else(|| {
            ((cfg!(target_os = "linux") || cfg!(target_os = "freebsd")) && Preset::current() == Preset::Adwaita).then(
                || {
                    let dwerg = dwerg_session().then(|| shell_theme_json("dwerg")).flatten();
                    dwerg.unwrap_or_else(|| discover(dir.join("theme.json"), shell_theme_json("formalshell")))
                },
            )
        });
        ThemeFiles { toml, matugen }
    }

    /// Reads matugen's file at `path` on any OS.
    pub fn matugen(mut self, path: impl Into<PathBuf>) -> Self {
        self.matugen = Some(path.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dwerg_is_one_name_in_the_desktops_list() {
        let named = |d: &str| in_dwerg(Some(d.into()));
        assert!(named("Dwerg") && named("dwerg:GNOME"));
        assert!(!named("GNOME") && !named("dwergish") && !in_dwerg(None));
    }

    #[test]
    fn discovery_prefers_the_app_file_then_the_shell_file() {
        let root = std::env::temp_dir().join(format!("nd-theme-discover-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (own, shell) = (root.join("own.json"), root.join("shell.json"));
        assert_eq!(discover(own.clone(), Some(shell.clone())), own);
        std::fs::write(&shell, r##"{"mode": "dark", "background": "#111318", "primary": "#adc6ff"}"##).unwrap();
        assert_eq!(discover(own.clone(), Some(shell.clone())), shell);
        // A file in some other app's keys has no colour for nd: the shell's palette wins.
        std::fs::write(&own, r##"{"canvas": "#111318", "secondary": "#c4c6d0"}"##).unwrap();
        assert_eq!(discover(own.clone(), Some(shell.clone())), shell);
        std::fs::write(&own, r##"{"colors": {"primary": {"default": "#3366ff"}}}"##).unwrap();
        assert_eq!(discover(own.clone(), Some(shell)), own);
        assert_eq!(discover(own.clone(), None), own);
    }
}
