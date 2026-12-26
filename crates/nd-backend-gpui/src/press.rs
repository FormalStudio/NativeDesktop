//! Tells nd-ui of the press of the primary button (`EventQueue::press_down` and what follows it),
//! from each GPUI window before anything in the window hears of the input, and lets go of what a
//! press that is over left behind: rows about to drag or dragging, and gestures.

use nd_ui::events::{Emit, EventQueue};
use nd_ui::press::HeldButton;

use gpui::{AnyElement, App, DispatchPhase, IntoElement as _, MouseButton, Styled as _, Window};
use nd_gpui::gpui;

use crate::backend::GpuiBackend;
use crate::nav::Drawn;

/// Whether the drag of `source` can go to the platform. GPUI can carry one of an element whose own
/// press is long over. It asks the platform right after, and tells nobody what that said, only that it
/// carries the drag no more.
pub(crate) fn offer(source: &Emit, events: &EventQueue, cx: &mut App) -> bool {
    let offered = source.offer();
    if offered {
        let events = events.clone();
        cx.defer(move |cx| answer(&events, cx));
    }
    offered
}

fn answer(events: &EventQueue, cx: &App) {
    events.press_taken(!cx.has_active_drag());
}

/// Window-wide listeners. They have to be painted before all else in the window.
pub(crate) fn listener(backend: &GpuiBackend, id: nd_core::WindowId) -> AnyElement {
    let backend = backend.clone();
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let own = backend.clone();
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if event.button != MouseButton::Left {
                    own.press_input(window, cx, |events, _| events.other_button(true));
                    return;
                }
                own.press_input(window, cx, |events, _| events.press_lost());
                let platforms = cx.has_platform_drag();
                if !platforms {
                    // GPUI still carries the drag of a press whose release it never saw.
                    cx.stop_active_drag(window);
                }
                own.press_input(window, cx, |events, window| events.press_down(window, platforms));
            });
            let own = backend.clone();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let held = match event.pressed_button {
                        Some(MouseButton::Left) => HeldButton::Primary,
                        Some(_) => HeldButton::Other,
                        None => HeldButton::None,
                    };
                    own.press_input(window, cx, |events, _| events.press_moved(held));
                }
            });
            let own = backend.clone();
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let primary = event.button == MouseButton::Left;
                    let release = own.next_release();
                    if window.is_platform_drag_event() {
                        let at = crate::host::point_of(event.position);
                        let modifiers = crate::gestures::key_modifiers(&event.modifiers);
                        own.press_input(window, cx, |events, window| {
                            events.platform_dropped(window, id, at, modifiers, release);
                        });
                    } else {
                        own.press_input(window, cx, |events, window| {
                            if primary { events.press_up(window, release) } else { events.other_button(false) }
                        });
                    }
                    if primary {
                        own.wake_now(cx);
                    }
                }
            });
            let own = backend.clone();
            window.on_mouse_event(move |event: &gpui::FileDropEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                match event {
                    gpui::FileDropEvent::Ended => {
                        let at = crate::host::point_of(window.mouse_position());
                        own.press_input(window, cx, |events, _| events.platform_drag_over(at));
                    }
                    // GPUI carries no drag of files that have no name yet.
                    gpui::FileDropEvent::Awaited(Some(_)) | gpui::FileDropEvent::Held { .. } => {
                        own.next_release();
                        own.press_input(window, cx, |events, _| events.press_lost());
                    }
                    _ => {}
                }
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

impl GpuiBackend {
    pub(crate) fn events(&self) -> EventQueue {
        self.state.borrow().events.clone()
    }

    /// Numbers a release, before the roots of the window say what the screen shows at it.
    fn next_release(&self) -> u64 {
        self.release_number.set(self.release_number.get() + 1);
        self.release_number.get()
    }

    /// Tells the press of one input. `change` gets the number of `window`.
    pub(crate) fn press_input(&self, window: &mut Window, cx: &mut App, change: impl FnOnce(&EventQueue, u64)) {
        let events = self.events();
        self.settle_press(cx);
        change(&events, window.window_handle().window_id().as_u64());
        self.let_go(Some(window), cx);
        if !events.is_empty() {
            self.wake_now(cx);
        }
    }

    /// Everything has heard of the last input: a release is over, and so is a press in a window whose
    /// menu, picker, palette or dialog has the input now.
    pub(crate) fn settle_press(&self, cx: &App) {
        let events = self.events();
        answer(&events, cx);
        events.settle_press();
        if events.press_window().is_some_and(|window| self.input_taken(window)) {
            events.press_lost();
        }
    }

    fn input_taken(&self, window: u64) -> bool {
        let ids: Vec<nd_core::WindowId> = {
            let state = self.state.borrow();
            let shown =
                |handle: Option<gpui::AnyWindowHandle>| handle.is_some_and(|h| h.window_id().as_u64() == window);
            state.windows.iter().filter(|(_, w)| shown(w.handle)).map(|(id, _)| *id).collect()
        };
        ids.into_iter().any(|id| self.menu_open(id) || self.picker_open(id) || self.palette_covers(id))
    }

    /// Whether a list or a source list draws rows under the pointer or gave them to the platform, for
    /// tests.
    #[doc(hidden)]
    pub fn carries_rows(&self) -> bool {
        let dragging = |tree: &crate::nav::TreeDrawn| tree.press.as_ref().is_some_and(|press| press.dragging);
        self.lists.borrow().values().any(|list| list.is_dragging())
            || self.drawn.borrow().values().any(|d| matches!(&*d.borrow(), Drawn::Tree(tree) if dragging(tree)))
    }

    /// Whether nd's frames wait for the app to hear of a release, for tests.
    #[doc(hidden)]
    pub fn waits_for_release(&self) -> bool {
        !self.laid.borrow().releases.is_empty()
    }

    /// The window `id` is in lost the keyboard focus.
    pub(crate) fn press_window_inactive(&self, id: nd_core::WindowId, cx: &mut App) {
        let window = self.window_handle(id).map(|h| h.window_id().as_u64());
        self.settle_press(cx);
        let events = self.events();
        if window.is_some() && events.press_window() == window {
            events.press_lost();
        }
        self.let_go(None, cx);
    }

    /// Lets go of what the presses that ended left in lists, source lists and gestures.
    pub(crate) fn let_go(&self, mut window: Option<&mut Window>, cx: &mut App) {
        let Some(sources) = self.events().take_let_go() else { return };
        for node in &sources {
            if let Some(presenter) = self.lists.borrow_mut().get_mut(node) {
                presenter.let_go(window.as_deref_mut(), cx);
            }
            if let Some(drawn) = self.drawn.borrow().get(node)
                && let Drawn::Tree(tree) = &mut *drawn.borrow_mut()
            {
                tree.press = None;
                tree.drop = None;
            }
        }
        let windows: Vec<nd_core::WindowId> = sources.into_iter().filter_map(|node| self.window_of(node)).collect();
        self.state.borrow_mut().dirty.extend(windows);

        let at = window.as_ref().map_or_else(Default::default, |w| crate::host::point_of(w.mouse_position()));
        let outputs = self.gestures.cancel_drags(at);
        let (queued, scrolled) = crate::gestures::deliver(self, outputs);
        if queued {
            self.wake_now(cx);
        }
        if let Some(window) = window.filter(|_| scrolled) {
            window.refresh();
        }
    }

    fn wake_now(&self, cx: &mut App) {
        if let Some(wake) = self.wake_fn() {
            wake(cx);
        }
    }
}
