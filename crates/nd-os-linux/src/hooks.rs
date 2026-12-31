//! [`LinuxHooks`]: nd-os-linux behind the GPUI backend's seam (`nd_backend_gpui::OsHooks`).
//!
//! - A window whose app draws the title row asks for client-side decorations, any other for
//!   server-side ones, on Wayland (xdg-decoration) and on X11 (Motif hints).
//! - Windows carry the app id, so compositors that match rules on it (Hyprland's `class`) see the
//!   app's name.
//! - The titlebar insets and the drawn controls follow [`crate::chrome::plan`]: nothing at all
//!   under server-side decorations (Hyprland), and under client-side ones only the controls
//!   `wm_capabilities` offers, on the sides the desktop's `button-layout` puts them.
//! - Under client-side decorations every window has the frame libadwaita gives its own: rounded
//!   corners, a shadow and resize edges (GPUI's `ClientFrame`), and a header bar when the app
//!   draws no title row. GPUI draws no `ClientFrame` on X11: a window there is square, with a line
//!   around it and its resize edges just inside.
//! - Frame times come from `wp_presentation` (the fork's `Window::last_presentation`): the
//!   timestamp is when the previous frame turned into light and the target is the next refresh
//!   after now on the compositor's predicted cadence, rather than "now plus one interval".
//!   XWayland and X11 windows have no presentation feedback and keep the backend's estimate.
//!
//! `ND_DIAG_WINDOW=1` prints `nd: chrome window=<id> <chrome::describe>` whenever a window's
//! chrome changes.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use nd_backend_gpui::occlusion::Occluding;
use nd_backend_gpui::os::TitlebarSettings;
use nd_backend_gpui::{ChromeContext, FrameRequest, Look, OsHooks, icon_glyph, window_handle};
use nd_core::{FrameTime, WindowId};
use nd_gpui::gpui::prelude::FluentBuilder as _;
use nd_gpui::gpui::{
    self, AnyElement, InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement, Styled,
    div, point, px,
};
use nd_icons::Icon;
use nd_theme::color::with_alpha;
use nd_ui::TitlebarInsets;

use crate::chrome::{self, Control, ControlMetrics, Decorations, Frame};
use crate::desktop::Desktop;
use crate::window::{chrome_state, perform, requested_decorations};

/// The least height the controls centre in: libadwaita's header bar without the line under it.
pub const TITLEBAR_HEIGHT: f32 = 46.;

/// libadwaita's header bar.
const TITLE_BAR_HEIGHT: f32 = 47.;

/// libadwaita's `--window-radius`.
const CORNER_RADIUS: f32 = 15.;

/// GTK's `RESIZE_HANDLE_SIZE` and `RESIZE_HANDLE_CORNER_SIZE`.
const RESIZE_EDGE: f32 = 12.;
const RESIZE_CORNER: f32 = 24.;

/// Narrow, as they cover the content under them.
const X11_RESIZE_EDGE: f32 = 4.;
const X11_RESIZE_CORNER: f32 = 8.;

pub struct LinuxHooks {
    app_id: String,
    metrics: ControlMetrics,
    diag: bool,
    desktop: Rc<RefCell<Desktop>>,
    listener: RefCell<Option<gpui::Task<()>>>,
    /// Flyouts, which take no controls and no frame.
    popups: RefCell<HashSet<WindowId>>,
    reported: RefCell<HashMap<WindowId, String>>,
    on_x11: OnceCell<bool>,
}

impl LinuxHooks {
    pub fn new(app_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            metrics: ControlMetrics::default(),
            diag: std::env::var_os("ND_DIAG_WINDOW").is_some_and(|v| v == "1"),
            desktop: Rc::default(),
            listener: RefCell::default(),
            popups: RefCell::default(),
            reported: RefCell::default(),
            on_x11: OnceCell::new(),
        }
    }

    fn plan(&self, window: WindowId, gpui_window: &gpui::Window) -> chrome::ChromePlan {
        let state = chrome_state(gpui_window, &self.desktop.borrow().layout);
        let popup = self.popups.borrow().contains(&window);
        let plan = if popup { chrome::ChromePlan::default() } else { chrome::plan(&state, self.metrics) };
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
    fn controls(&self, controls: &[Control], look: Look, cx: &ChromeContext, gpui_window: &gpui::Window) -> gpui::Div {
        let m = self.metrics;
        let maximized = gpui_window.is_maximized();
        let tint = |share: f32| with_alpha(look.text, look.text.a * share);
        let button = |control: Control| {
            let (icon, name) = match control {
                Control::Minimize => (Icon::Minus, "window-minimize-symbolic"),
                Control::Maximize if maximized => (Icon::Copy, "window-restore-symbolic"),
                Control::Maximize => (Icon::Square, "window-maximize-symbolic"),
                Control::Close => (Icon::X, "window-close-symbolic"),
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
                .child(icon_glyph(icon, name, px(16.), look.text, px(2.)));
            div()
                .id(control.name())
                .group(control.name())
                .role(gpui::Role::Button)
                .aria_label(control.label())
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
            .px(px(m.edge - m.margin))
            .gap(px(m.spacing - 2. * m.margin))
            .opacity(control_opacity(gpui_window.is_window_active(), cx.in_title_row))
            .children(controls.iter().map(|c| button(*c)))
            .child(window_handle())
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

/// The frame of a client-decorated X11 window, inside its own size.
fn x11_frame(look: Look, resizable: bool) -> AnyElement {
    use gpui::{CursorStyle, ResizeEdge};
    let edge = |name: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div().id(name).absolute().cursor(cursor).occlude().on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
    };
    let (thick, corner) = (px(X11_RESIZE_EDGE), px(X11_RESIZE_CORNER));
    let (across, down) = (CursorStyle::ResizeLeftRight, CursorStyle::ResizeUpDown);
    let (falling, rising) = (CursorStyle::ResizeUpLeftDownRight, CursorStyle::ResizeUpRightDownLeft);
    let edges = || {
        [
            edge("top", ResizeEdge::Top, down).top_0().left_0().right_0().h(thick),
            edge("bottom", ResizeEdge::Bottom, down).bottom_0().left_0().right_0().h(thick),
            edge("left", ResizeEdge::Left, across).left_0().top_0().bottom_0().w(thick),
            edge("right", ResizeEdge::Right, across).right_0().top_0().bottom_0().w(thick),
            edge("top-left", ResizeEdge::TopLeft, falling).top_0().left_0().size(corner),
            edge("top-right", ResizeEdge::TopRight, rising).top_0().right_0().size(corner),
            edge("bottom-left", ResizeEdge::BottomLeft, rising).bottom_0().left_0().size(corner),
            edge("bottom-right", ResizeEdge::BottomRight, falling).bottom_0().right_0().size(corner),
        ]
    };
    // The edges lie beside the hairline: within its box they would start a pixel in from the window's.
    let hairline = div().absolute().size_full().border_1().border_color(with_alpha(look.text, look.text.a * 0.15));
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(hairline)
        .children(resizable.then(edges).into_iter().flatten())
        .into_any_element()
}

fn control_opacity(active: bool, in_title_row: bool) -> f32 {
    if active || in_title_row { 1. } else { 0.5 }
}

impl OsHooks for LinuxHooks {
    fn window_options(&self, window: WindowId, options: &mut gpui::WindowOptions) {
        if options.kind == gpui::WindowKind::PopUp {
            self.popups.borrow_mut().insert(window);
        }
        if options.app_id.is_none() {
            options.app_id = Some(self.app_id.clone());
        }
    }

    fn decorations(&self, _: WindowId, own_title_row: bool) -> Option<gpui::WindowDecorations> {
        Some(requested_decorations(own_title_row))
    }

    fn app_started(&self, cx: &mut gpui::App) {
        let desktop = Desktop::read();
        desktop.apply(cx);
        *self.desktop.borrow_mut() = desktop;
    }

    fn os_theme(&self) -> nd_theme::OsTheme {
        self.desktop.borrow().theme()
    }

    fn on_os_settings_changed(&self, cx: &mut gpui::App, changed: Rc<dyn Fn(&mut gpui::App)>) {
        *self.listener.borrow_mut() = Some(Desktop::listen(self.desktop.clone(), cx, changed));
    }

    fn titlebar_settings(&self) -> TitlebarSettings {
        self.desktop.borrow().titlebar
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
        let row = |controls: &[Control], look: Look| self.controls(controls, look, cx, gpui_window);
        let element = match cx.at {
            None if cx.embedded => {
                let all: Vec<Control> = plan.controls().collect();
                row(&all, cx.look).flex_none().into_any_element()
            }
            Some(at) => {
                let all: Vec<Control> = plan.controls().collect();
                row(&all, cx.look).absolute().left(px(at.x)).top(px(at.y)).h(px(TITLEBAR_HEIGHT)).into_any_element()
            }
            None => {
                let leading = (!plan.leading.is_empty())
                    .then(|| Occluding::chrome(row(&plan.leading, cx.leading).absolute().top_0().bottom_0().left_0()));
                let trailing = (!plan.trailing.is_empty())
                    .then(|| Occluding::chrome(row(&plan.trailing, cx.look).absolute().top_0().bottom_0().right_0()));
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .map(|d| if cx.fills_title_row { d.bottom(px(1.)) } else { d.h(px(TITLEBAR_HEIGHT)) })
                    .children(leading)
                    .children(trailing)
                    .into_any_element()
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
        if *self.on_x11.get_or_init(nd_backend_gpui::on_x11) {
            return (frame != Frame::None).then(|| x11_frame(look, gpui_window.is_resizable()));
        }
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
