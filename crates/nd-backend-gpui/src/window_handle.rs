//! The GNOME preset's header bar as a `GtkWindowHandle`: a press anywhere on it, its buttons
//! included, moves the window once the pointer passes GTK's drag threshold, and the control under
//! the press never sees a click. A release before that is an ordinary click. A control with a
//! drag of its own (text selection, a slider, a tab) keeps its press with [`keep`]. A secondary
//! press no control takes opens the compositor's window menu.

use std::rc::{Rc, Weak};

use nd_core::{NodeId, WindowId};
use nd_gesture::{KeyModifiers, PointerPhase};
use nd_gpui::gpui::{
    self, App, DispatchPhase, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, Styled, canvas, point, px,
};

use crate::host::{Inner, point_of};

/// `gtk-dnd-drag-threshold`, past which on either axis a press is a drag.
const DRAG_THRESHOLD: f32 = 8.;

#[derive(Clone, Copy)]
struct Press {
    window: gpui::WindowId,
    /// The header's node, whose own draggable children keep their drags.
    node: Option<NodeId>,
    button: MouseButton,
    at: gpui::Point<Pixels>,
}

/// The press held on a header bar, until something takes it.
#[derive(Default)]
struct Held(Option<Press>);

impl gpui::Global for Held {}

/// Whether header bars drag as GTK's do under `preset`.
pub(crate) fn applies(preset: nd_theme::Preset) -> bool {
    cfg!(target_os = "linux") && preset == nd_theme::Preset::Adwaita
}

/// Makes the element it is the last child of part of the window's handle. Its hitbox lies over the
/// element's other children without blocking them, so a press on an occluding button counts and
/// one on a popover above does not.
pub fn window_handle() -> impl IntoElement {
    handle_of(None)
}

pub(crate) fn handle_of(node: Option<NodeId>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let takes = match event.button {
                    // The second press of a double click is the title bar action's.
                    MouseButton::Left => event.click_count == 1,
                    MouseButton::Right => true,
                    _ => false,
                };
                if phase == DispatchPhase::Capture && takes && hitbox.is_hovered(window) {
                    let window = window.window_handle().window_id();
                    let press = Press { window, node, button: event.button, at: event.position };
                    cx.default_global::<Held>().0 = Some(press);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// The control under the press takes it whole: neither a window move nor the window menu follows.
pub(crate) fn keep(cx: &mut App) {
    cx.default_global::<Held>().0 = None;
}

/// The primary press on an empty part of the bar.
pub(crate) fn press_bar(event: &MouseDownEvent, window: &mut gpui::Window, cx: &mut App) {
    cx.stop_propagation();
    if event.click_count == 2 {
        window.zoom_window();
    }
}

fn held(window: &gpui::Window, button: MouseButton, cx: &mut App) -> Option<Press> {
    let id = window.window_handle().window_id();
    cx.default_global::<Held>().0.filter(|p| p.window == id && p.button == button)
}

/// The window-wide half. It has to paint before every handle, so a new press forgets the last one
/// before a handle holds it.
pub(crate) fn listen(inner: &Rc<Inner>, id: WindowId) -> impl IntoElement {
    let inner = Rc::downgrade(inner);
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let menu: Weak<Inner> = inner.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                keep(cx);
                if event.button == MouseButton::Right {
                    let menu = menu.clone();
                    window.defer(cx, move |window, cx| {
                        if let (Some(press), Some(inner)) = (held(window, MouseButton::Right, cx), menu.upgrade()) {
                            keep(cx);
                            inner.hooks.show_window_menu(press.at, window);
                        }
                    });
                }
            });
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let Some(press) = held(window, MouseButton::Left, cx) else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    keep(cx);
                    return;
                }
                let by = event.position - press.at;
                if by.x.abs() > px(DRAG_THRESHOLD) || by.y.abs() > px(DRAG_THRESHOLD) {
                    // After the controls have seen the move: one may start a drag of its own on it.
                    let inner = inner.clone();
                    window.defer(cx, move |window, cx| {
                        if let Some(inner) = inner.upgrade() {
                            drag(&inner, id, window, cx);
                        }
                    });
                }
            });
            window.on_mouse_event(|_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    keep(cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

fn drag(inner: &Rc<Inner>, id: WindowId, window: &mut gpui::Window, cx: &mut App) {
    let Some(press) = held(window, MouseButton::Left, cx) else { return };
    keep(cx);
    if cx.has_active_drag() || press.node.is_some_and(|node| inner.backend.drag_in(id, node)) {
        return;
    }
    inner.hooks.start_window_move(window);
    crate::render::report_window_move();
    // The compositor keeps the release. One outside the window ends the control's press without a
    // click, and a captured pointer would still count as over the control.
    let at = point(px(-1.), px(-1.));
    let modifiers = window.modifiers();
    inner.backend.gesture_input(id, window, cx, &inner.wake(), |g, tree| {
        g.pointer(id, PointerPhase::Cancel, point_of(press.at), KeyModifiers::default(), tree)
    });
    window.release_pointer();
    let up = MouseUpEvent { button: MouseButton::Left, position: at, modifiers, click_count: 1 };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}
