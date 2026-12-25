//! The GNOME preset's header bar as a `GtkWindowHandle`: a press anywhere on it, its buttons
//! included, moves the window once the pointer passes GTK's drag threshold, and the control under
//! the press never sees a click. A release before that is an ordinary click. A control with a
//! drag of its own (text selection, a slider, a tab) keeps its press with [`keep`]. A double click
//! on the bar itself, and a secondary or middle press no control takes, do what the user's
//! desktop settings say.

use std::rc::Rc;

use nd_core::{NodeId, WindowId};
use nd_gesture::{KeyModifiers, PointerPhase};
use nd_gpui::gpui::{
    self, App, DispatchPhase, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, ScrollEvent, Styled, TitlebarGesture, canvas, point, px,
};

use crate::host::{Inner, point_of};

#[derive(Clone, Copy)]
struct Press {
    window: gpui::WindowId,
    /// The header's node, whose own draggable children keep their drags.
    node: Option<NodeId>,
    button: MouseButton,
    at: gpui::Point<Pixels>,
}

#[derive(Default)]
struct Held {
    /// The press held on a header bar, until something takes it.
    press: Option<Press>,
    /// Quick primary presses in a row on the bar itself, this one included. One on a control or
    /// one that moved the window ends the row, so the press after it can drag.
    row: usize,
    /// `row` as the press now being dispatched found it.
    before: usize,
}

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
            let under = hitbox.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let takes = matches!(event.button, MouseButton::Left | MouseButton::Right | MouseButton::Middle);
                if phase == DispatchPhase::Capture && takes && hitbox.is_hovered(window) {
                    let window = window.window_handle().window_id();
                    let press = Press { window, node, button: event.button, at: event.position };
                    cx.default_global::<Held>().press = Some(press);
                }
            });
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && finger_drags(event) && under.is_hovered(window) {
                    let window = window.window_handle().window_id();
                    let press = Press { window, node, button: MouseButton::Left, at: event.position };
                    cx.default_global::<Held>().press = Some(press);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Whether a finger has just passed GPUI's slop. A press of one is a mouse press only once it is lifted, too late for the
/// compositor to follow it.
pub(crate) fn finger_drags(event: &ScrollEvent) -> bool {
    event.source == gpui::ScrollSource::Touch && event.touch_phase == gpui::TouchPhase::Started
}

/// The control under the press takes it whole: neither a window move nor a title bar action follows.
pub(crate) fn keep(cx: &mut App) {
    cx.default_global::<Held>().press = None;
}

/// The primary press on an empty part of the bar.
pub(crate) fn press_bar(_: &MouseDownEvent, _: &mut gpui::Window, cx: &mut App) {
    cx.stop_propagation();
    let held = cx.default_global::<Held>();
    held.row = held.before + 1;
}

fn held(window: &gpui::Window, button: MouseButton, cx: &mut App) -> Option<Press> {
    let id = window.window_handle().window_id();
    cx.default_global::<Held>().press.filter(|p| p.window == id && p.button == button)
}

/// The window-wide half. It has to paint before every handle, the title bar and the tab strip
/// above the window's tree included, so a new press forgets the last one before a handle holds it.
pub(crate) fn listen(inner: &Rc<Inner>, id: WindowId) -> impl IntoElement {
    let inner = Rc::downgrade(inner);
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let (pressed, finger, lifted) = (inner.clone(), inner.clone(), inner.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                keep(cx);
                let held = cx.default_global::<Held>();
                let row = std::mem::take(&mut held.row);
                held.before = if event.button == MouseButton::Left && event.click_count > 1 { row } else { 0 };
                let (inner, button) = (pressed.clone(), event.button);
                // After the controls have seen the press: one may keep it.
                window.defer(cx, move |window, cx| {
                    if let Some(inner) = inner.upgrade() {
                        click(&inner, id, button, window, cx);
                    }
                });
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
                let Some(threshold) = inner.upgrade().map(|i| px(i.hooks.titlebar_settings().drag_threshold)) else {
                    return;
                };
                let by = event.position - press.at;
                if by.x.abs() > threshold || by.y.abs() > threshold {
                    // After the controls have seen the move: one may start a drag of its own on it.
                    let inner = inner.clone();
                    window.defer(cx, move |window, cx| {
                        if let Some(inner) = inner.upgrade() {
                            drag(&inner, id, window, cx);
                        }
                    });
                }
            });
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || !finger_drags(event) {
                    return;
                }
                keep(cx);
                // After the controls have seen it: one may scroll with the finger, and keeps it.
                let inner = finger.clone();
                window.defer(cx, move |window, cx| {
                    if let Some(inner) = inner.upgrade() {
                        drag(&inner, id, window, cx);
                    }
                });
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                    return;
                }
                let Some(press) = held(window, MouseButton::Left, cx) else { return };
                // A finger's tap is a press and its lift in one dispatch, so `click` is still to come. What
                // the press is on is known only until the gestures hear of the lift.
                if lifted.upgrade().is_some_and(|inner| on_control(&inner, id, press)) {
                    cx.default_global::<Held>().row = 0;
                    keep(cx);
                } else {
                    window.defer(cx, |_, cx| keep(cx));
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Whether something in the bar listens for the press.
fn on_control(inner: &Inner, id: WindowId, press: Press) -> bool {
    press.node.is_some_and(|node| inner.backend.press_in(id, node))
}

/// Performs the desktop's action for a press that has one.
fn click(inner: &Rc<Inner>, id: WindowId, button: MouseButton, window: &mut gpui::Window, cx: &mut App) {
    let Some(press) = held(window, button, cx) else { return };
    let taken = on_control(inner, id, press);
    let gesture = match button {
        MouseButton::Left if taken => {
            cx.default_global::<Held>().row = 0;
            return;
        }
        MouseButton::Left => match cx.default_global::<Held>().row {
            0 | 1 => return,
            2 => TitlebarGesture::DoubleClick,
            _ => return keep(cx),
        },
        MouseButton::Right => TitlebarGesture::RightClick,
        MouseButton::Middle if taken => return keep(cx),
        MouseButton::Middle => TitlebarGesture::MiddleClick,
        MouseButton::Navigate(_) => return,
    };
    keep(cx);
    let action = inner.hooks.titlebar_settings().action(gesture);
    inner.hooks.titlebar_action(action, gesture, press.at, window);
    end_press(inner, id, press, window, cx);
}

fn drag(inner: &Rc<Inner>, id: WindowId, window: &mut gpui::Window, cx: &mut App) {
    let Some(press) = held(window, MouseButton::Left, cx) else { return };
    keep(cx);
    if cx.has_active_drag() || press.node.is_some_and(|node| inner.backend.drag_in(id, node)) {
        return;
    }
    cx.default_global::<Held>().row = 0;
    inner.hooks.start_window_move(window);
    crate::render::report_window_move();
    end_press(inner, id, press, window, cx);
}

/// Lets go of the control under a press whose release the compositor may keep. A release outside
/// the window ends the press without a click, and a captured pointer would still count as over
/// the control.
fn end_press(inner: &Rc<Inner>, id: WindowId, press: Press, window: &mut gpui::Window, cx: &mut App) {
    if press.button == MouseButton::Left {
        inner.backend.gesture_input(id, window, cx, &inner.wake(), |g, tree| {
            g.pointer(id, PointerPhase::Cancel, point_of(press.at), KeyModifiers::default(), tree)
        });
    }
    window.release_pointer();
    let (position, modifiers) = (point(px(-1.), px(-1.)), window.modifiers());
    let up = MouseUpEvent { button: press.button, position, modifiers, click_count: 1 };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}
