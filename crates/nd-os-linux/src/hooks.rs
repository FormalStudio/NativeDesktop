//! [`LinuxHooks`]: nd-os-linux behind the GPUI backend's seam (`nd_backend_gpui::OsHooks`).
//!
//! - Windows ask for server-side decorations and carry the app id, so compositors that match
//!   rules on it (Hyprland's `class`) see the app's name.
//! - The titlebar insets and the drawn controls follow [`crate::chrome::plan`]: nothing at all
//!   under server-side decorations (Hyprland), and under client-side ones only the controls
//!   `wm_capabilities` offers, on the sides the desktop's `button-layout` puts them.
//! - Under client-side decorations every window has the frame libadwaita gives its own: rounded
//!   corners, a shadow and resize edges (GPUI's `ClientFrame`), and a header bar when the app
//!   draws no title row.
//! - Frame times come from `wp_presentation` (the fork's `Window::last_presentation`): the
//!   timestamp is when the previous frame turned into light and the target is the next refresh
//!   after now on the compositor's predicted cadence, rather than "now plus one interval".
//!   XWayland and X11 windows have no presentation feedback and keep the backend's estimate.
//!
//! `ND_DIAG_WINDOW=1` prints `nd: chrome window=<id> <chrome::describe>` whenever a window's
//! chrome changes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use nd_backend_gpui::occlusion::Occluding;
use nd_backend_gpui::{ChromeContext, FrameRequest, Look, OsHooks, icon_glyph};
use nd_core::{FrameTime, WindowId};
use nd_gpui::gpui::{
    self, AnyElement, InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement, Styled,
    div, point, px,
};
use nd_icons::Icon;
use nd_theme::color::with_alpha;
use nd_ui::TitlebarInsets;

use crate::chrome::{self, ButtonLayout, Control, ControlMetrics, Decorations, Frame};
use crate::window::{REQUESTED_DECORATIONS, button_layout, chrome_state, perform};

/// The height the controls centre in: libadwaita's header bar without the line under it.
pub const TITLEBAR_HEIGHT: f32 = 46.;

/// libadwaita's header bar.
const TITLE_BAR_HEIGHT: f32 = 47.;

/// libadwaita's `--window-radius`.
const CORNER_RADIUS: f32 = 15.;

/// GTK's `RESIZE_HANDLE_SIZE` and `RESIZE_HANDLE_CORNER_SIZE`.
const RESIZE_EDGE: f32 = 12.;
const RESIZE_CORNER: f32 = 24.;

pub struct LinuxHooks {
    app_id: String,
    metrics: ControlMetrics,
    diag: bool,
    /// Read when a window opens and when the desktop changes it; the hooks that draw are not
    /// handed GPUI's app.
    layout: Rc<RefCell<ButtonLayout>>,
    /// Flyouts, which take no controls and no frame.
    popups: RefCell<HashSet<WindowId>>,
    reported: RefCell<HashMap<WindowId, String>>,
}

impl LinuxHooks {
    pub fn new(app_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            metrics: ControlMetrics::default(),
            diag: std::env::var_os("ND_DIAG_WINDOW").is_some_and(|v| v == "1"),
            layout: Rc::default(),
            popups: RefCell::default(),
            reported: RefCell::default(),
        }
    }

    fn plan(&self, window: WindowId, gpui_window: &gpui::Window) -> chrome::ChromePlan {
        let state = chrome_state(gpui_window, &self.layout.borrow());
        let plan = chrome::plan(&state, self.metrics);
        if self.diag {
            let line = chrome::describe(&state, &plan);
            let mut reported = self.reported.borrow_mut();
            if reported.get(&window) != Some(&line) {
                eprintln!("nd: chrome window={} {line}", window.0);
                reported.insert(window, line);
            }
        }
        plan
    }

    /// libadwaita's window buttons: a circle of the text colour at 10% (15% hovered, 30%
    /// pressed) behind a symbolic icon, close included, at half opacity in an inactive window.
    fn controls(&self, controls: &[Control], cx: &ChromeContext, gpui_window: &gpui::Window) -> gpui::Div {
        let look = cx.look;
        let m = self.metrics;
        let maximized = gpui_window.is_maximized();
        let tint = |share: f32| with_alpha(look.text, look.text.a * share);
        let button = |control: Control| {
            let icon = match control {
                Control::Minimize => Icon::Minus,
                Control::Maximize if maximized => Icon::Copy,
                Control::Maximize => Icon::Square,
                Control::Close => Icon::X,
            };
            let (hover, active) = (tint(0.15), tint(0.3));
            let circle = div()
                .id("circle")
                .size(px(m.size))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(tint(0.1))
                .group_hover(control.name(), move |s| s.bg(hover))
                .group_active(control.name(), move |s| s.bg(active))
                .child(icon_glyph(icon, px(12.), look.text, px(2.)));
            div()
                .id(control.name())
                .group(control.name())
                .role(gpui::Role::Button)
                .aria_label(control.name())
                .p(px(m.margin))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| perform(control, window, cx))
                .child(circle)
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TITLEBAR_HEIGHT))
            .px(px(m.edge - m.margin))
            .gap(px(m.spacing - 2. * m.margin))
            .opacity(control_opacity(gpui_window.is_window_active(), cx.in_title_row))
            .children(controls.iter().map(|c| button(*c)))
    }
}

fn window_frame(window: &gpui::Window) -> Frame {
    let (decorations, tiled) = match window.window_decorations() {
        gpui::Decorations::Server => (Decorations::Server, false),
        gpui::Decorations::Client { tiling } => (Decorations::Client, tiling.is_tiled()),
    };
    chrome::frame(decorations, tiled, window.is_maximized(), window.is_fullscreen())
}

/// libadwaita's `window.csd` shadows, `:backdrop` ones in an inactive window.
fn client_frame(frame: Frame, look: Look, window: &gpui::Window) -> Option<gpui::ClientFrame> {
    let shadow = |blur: f32, spread: f32, color: gpui::Hsla| gpui::BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    let black = |alpha: f32| gpui::black().opacity(alpha);
    let (corner_radius, shadow) = match frame {
        Frame::None => return None,
        Frame::Tiled => (0., vec![shadow(0., 1., with_alpha(look.text, look.text.a * 0.15))]),
        Frame::Floating if window.is_window_active() => {
            (CORNER_RADIUS, vec![shadow(14., 5., black(0.15)), shadow(5., 2., black(0.1)), shadow(0., 1., black(0.05))])
        }
        Frame::Floating => (CORNER_RADIUS, vec![shadow(10., 5., black(0.08)), shadow(0., 1., black(0.05))]),
    };
    let resizable = window.is_resizable();
    Some(gpui::ClientFrame {
        corner_radius: px(corner_radius),
        shadow,
        resize_edge: px(if resizable { RESIZE_EDGE } else { 0. }),
        resize_corner: px(RESIZE_CORNER),
    })
}

fn control_opacity(active: bool, in_title_row: bool) -> f32 {
    if active || in_title_row { 1. } else { 0.5 }
}

impl OsHooks for LinuxHooks {
    fn window_options(&self, window: WindowId, options: &mut gpui::WindowOptions) {
        if options.kind == gpui::WindowKind::PopUp {
            self.popups.borrow_mut().insert(window);
        }
        options.window_decorations = Some(REQUESTED_DECORATIONS);
        if options.app_id.is_none() {
            options.app_id = Some(self.app_id.clone());
        }
    }

    /// GNOME's "Animations" switch (`org.gnome.desktop.interface enable-animations`), which
    /// libadwaita honours; a desktop without the schema gives no answer.
    fn reduce_motion(&self) -> Option<bool> {
        match interface_setting("enable-animations")?.as_str() {
            "false" => Some(true),
            "true" => Some(false),
            _ => None,
        }
    }

    /// GNOME's accent colour (`org.gnome.desktop.interface accent-color`), which libadwaita
    /// apps take; a matugen palette or `theme.toml` above it in the chain still wins.
    fn os_palettes(&self) -> nd_theme::SchemePalettes {
        interface_setting("accent-color").and_then(|name| accent_palettes(&name)).unwrap_or_default()
    }

    fn window_opened(&self, _window: WindowId, gpui_window: &mut gpui::Window, cx: &mut gpui::App) {
        *self.layout.borrow_mut() = button_layout(cx);
        let layout = self.layout.clone();
        gpui_window
            .observe_button_layout_changed(move |window, cx| {
                *layout.borrow_mut() = button_layout(cx);
                window.refresh();
            })
            .detach();
    }

    fn titlebar_insets(&self, window: WindowId, gpui_window: &gpui::Window) -> Option<TitlebarInsets> {
        let plan = self.plan(window, gpui_window);
        if plan.is_empty() {
            return Some(TitlebarInsets::default());
        }
        Some(TitlebarInsets { leading: plan.leading_inset, trailing: plan.trailing_inset, height: TITLEBAR_HEIGHT })
    }

    fn window_controls(&self, cx: &ChromeContext, gpui_window: &mut gpui::Window) -> Option<AnyElement> {
        let plan = self.plan(cx.window, gpui_window);
        if plan.is_empty() {
            return Some(div().absolute().into_any_element());
        }
        let row = |controls: &[Control]| self.controls(controls, cx, gpui_window);
        let element = match cx.at {
            None if cx.embedded => {
                let all: Vec<Control> = plan.controls().collect();
                row(&all).h_auto().flex_none().into_any_element()
            }
            Some(at) => {
                let all: Vec<Control> = plan.controls().collect();
                row(&all).absolute().left(px(at.x)).top(px(at.y)).into_any_element()
            }
            None => {
                let leading = (!plan.leading.is_empty())
                    .then(|| Occluding::chrome(row(&plan.leading).absolute().top_0().left_0()));
                let trailing = (!plan.trailing.is_empty())
                    .then(|| Occluding::chrome(row(&plan.trailing).absolute().top_0().right_0()));
                div().absolute().top_0().left_0().right_0().children(leading).children(trailing).into_any_element()
            }
        };
        Some(element)
    }

    fn title_bar(&self, window: WindowId, gpui_window: &gpui::Window) -> Option<f32> {
        let client = matches!(gpui_window.window_decorations(), gpui::Decorations::Client { .. });
        let wanted = client && !gpui_window.is_fullscreen() && !self.popups.borrow().contains(&window);
        wanted.then_some(TITLE_BAR_HEIGHT)
    }

    fn window_overlay(
        &self,
        window: WindowId,
        look: Look,
        _title_height: f32,
        gpui_window: &mut gpui::Window,
    ) -> Option<AnyElement> {
        if self.popups.borrow().contains(&window) {
            return None;
        }
        let frame = window_frame(gpui_window);
        gpui_window.set_client_frame(client_frame(frame, look, gpui_window));
        (frame == Frame::Floating && look.background.l < 0.5).then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(CORNER_RADIUS))
                .border_1()
                .border_color(gpui::white().opacity(0.07))
                .into_any_element()
        })
    }

    fn frame_time(&self, frame: &FrameRequest, gpui_window: &gpui::Window) -> Option<FrameTime> {
        let presentation = gpui_window.last_presentation()?;
        let since = frame.now.checked_duration_since(presentation.presented)?.as_secs_f64();
        let timestamp = frame.now_seconds - since;
        let interval = presentation.refresh.map_or(frame.interval, |r| r.as_secs_f64()).max(1e-4);
        // The first refresh after now on the compositor's cadence.
        let target = timestamp + interval * ((since / interval).floor() + 1.);
        Some(FrameTime { frame: 0, timestamp, target })
    }

    fn window_closed(&self, window: WindowId) {
        self.reported.borrow_mut().remove(&window);
        self.popups.borrow_mut().remove(&window);
    }
}

/// One key of `org.gnome.desktop.interface`, unquoted; `None` without the schema.
fn interface_setting(key: &str) -> Option<String> {
    let out = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", key])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let value = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_owned();
    (out.status.success() && !value.is_empty()).then_some(value)
}

/// libadwaita's accent for GNOME's accent name (`_colors.scss`), as the accent fill with white
/// on it, and its 25% over the view as the selection and the container (40% on dark).
fn accent_palettes(name: &str) -> Option<nd_theme::SchemePalettes> {
    use nd_theme::color::{over, parse_hex};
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
    let accent = parse_hex(hex)?;
    let scheme = |view: &str, share: f32, ink: &str| {
        let tint = with_alpha(accent, share);
        nd_theme::PaletteRefinement {
            accent: Some(accent),
            on_accent: parse_hex("#ffffff"),
            selection: Some(tint),
            accent_container: parse_hex(view).map(|v| over(tint, v)),
            on_accent_container: parse_hex(ink),
            ..Default::default()
        }
    };
    Some(nd_theme::SchemePalettes {
        light: scheme("#ffffff", 0.25, "#000006cc"),
        dark: scheme("#1d1d20", 0.4, "#ffffff"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_controls_dim_once() {
        for active in [true, false] {
            let row = if active { 1. } else { 0.5 };
            assert_eq!(control_opacity(active, false), row);
            assert_eq!(control_opacity(active, true) * row, row);
        }
    }

    #[test]
    fn gnome_accent_names_map_to_libadwaitas_colours() {
        let teal = accent_palettes("teal").expect("teal");
        assert_eq!(teal.light.accent, nd_theme::color::parse_hex("#2190a4"));
        assert_eq!(teal.dark.accent, teal.light.accent);
        assert!(teal.light.accent_container.is_some_and(|c| c.a > 0.99), "the container is opaque");
        assert!(accent_palettes("chartreuse").is_none());
    }

    #[test]
    fn windows_carry_the_hooks_app_id() {
        let hooks = LinuxHooks::new("dev.example.app");
        let mut options = gpui::WindowOptions::default();
        hooks.window_options(WindowId(1), &mut options);
        assert_eq!(options.app_id.as_deref(), Some("dev.example.app"));
    }

    #[test]
    fn an_app_id_already_on_the_window_wins() {
        let hooks = LinuxHooks::new("dev.example.app");
        let mut options = gpui::WindowOptions { app_id: Some("other".into()), ..Default::default() };
        hooks.window_options(WindowId(1), &mut options);
        assert_eq!(options.app_id.as_deref(), Some("other"));
    }
}
