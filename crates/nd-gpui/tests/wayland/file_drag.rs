//! Files of another app over GPUI's Wayland windows, on gpui-pre and on gpui-fast. Needs what the tests in
//! main.rs do.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
mod harness;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use harness::{app, sleep, until};
use nd_gpui::gpui::{
    AppContext as _, Bounds, Context, DispatchPhase, Empty, ExternalDragPayload, ExternalPaths, FileDragPaths,
    FileDropAction, FileDropEvent, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Window, WindowBounds, WindowOptions, canvas, div, px, rgb, size,
};
use wayland_server::protocol::wl_data_device_manager::DndAction;

/// What the window heard of the drag.
#[derive(Clone, Default)]
struct Target {
    /// The drop is to copy.
    copies: Rc<Cell<bool>>,
    drops: Rc<Cell<usize>>,
}

impl Render for Target {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (copies, drops) = (self.copies.clone(), self.drops.clone());
        div().size_full().bg(rgb(0xff0000)).on_drop(move |_: &ExternalPaths, _, _| drops.set(drops.get() + 1)).child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &FileDropEvent, phase, _, _| match event {
                        FileDropEvent::Modifiers(modifiers) if phase == DispatchPhase::Capture => {
                            copies.set(modifiers.control);
                        }
                        _ => {}
                    });
                },
            ),
        )
    }
}

#[test]
fn a_target_that_moves_says_so_under_control() {
    app("a_target_that_moves_says_so_under_control", async |compositor, cx| {
        let target = Target::default();
        let size = size(px(300.), px(200.));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Default::default(), size })),
            titlebar: None,
            ..Default::default()
        };
        let view = target.clone();
        let window = cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| view))).expect("a window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        let mut on = cx.clone();
        let mut does = move |action| {
            window.update(&mut on, |_, window, _| window.set_file_drop_action(action)).expect("the window is open")
        };
        let mut settle = cx.clone();
        let mut taken = move |taken| {
            window.update(&mut settle, |_, window, _| window.settle_file_drop(taken)).expect("the window is open")
        };
        window.update(cx, |_, window, _| window.set_takes_file_moves(true)).expect("the window is open");
        let agreed = |action| compositor.drag_action() == Some(action);

        compositor.hold_control(true);
        compositor.drag_file(DndAction::Copy | DndAction::Move);
        until(cx, "the keys ask for a copy", || agreed(DndAction::Copy) && target.copies.get()).await;
        does(Some(FileDropAction::Move));
        until(cx, "the target only moves", || agreed(DndAction::Move) && !target.copies.get()).await;
        does(None);
        until(cx, "the keys decide again", || agreed(DndAction::Copy) && target.copies.get()).await;
        compositor.hold_control(false);
        until(cx, "without them it moves", || agreed(DndAction::Move) && !target.copies.get()).await;
        does(Some(FileDropAction::Copy));
        until(cx, "the target only copies", || agreed(DndAction::Copy) && target.copies.get()).await;
        does(Some(FileDropAction::Move));
        compositor.hold_control(true);
        until(cx, "the target only moves again", || agreed(DndAction::Move) && !target.copies.get()).await;
        compositor.drop_file();
        until(cx, "the drop", || target.drops.get() == 1).await;
        assert_eq!(compositor.take_finished(), None, "the source hears of the move once it is done");
        // An action for a drag that is over changes nothing of its drop.
        does(None);
        taken(true);
        let mut finished = None;
        until(cx, "the source hears of the move", || {
            finished = finished.or(compositor.take_finished());
            finished.is_some()
        })
        .await;
        assert_eq!(finished, Some(DndAction::Move));

        // The source lets its files be copied alone, which a target that moves cannot change.
        compositor.drag_file(DndAction::Copy);
        until(cx, "the next drag", || agreed(DndAction::Copy) && target.copies.get()).await;
        does(Some(FileDropAction::Move));
        sleep(cx, Duration::from_millis(200)).await;
        assert!(agreed(DndAction::Copy) && target.copies.get(), "still a copy: {:?}", compositor.drag_action());
        compositor.drop_file();
        until(cx, "the drop of a copy", || target.drops.get() == 2).await;
    });
}

/// A file that can be dragged out of the window.
struct Source {
    allows_moves: bool,
}

impl Render for Source {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let allows = self.allows_moves;
        div().size_full().bg(rgb(0xff0000)).child(
            div().id("file").size_full().on_drag((), |_, _, _, cx| cx.new(|_| Empty)).external_drag_payload(
                move |_: &(), _, _| {
                    let paths = FileDragPaths::new([("/tmp/a".into(), false)]).with_moves(allows);
                    Some(ExternalDragPayload::Files(paths))
                },
            ),
        )
    }
}

fn drag_out(name: &str, allows_moves: bool, given: DndAction) {
    app(name, async move |compositor, cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Default::default(),
                size: size(px(300.), px(200.)),
            })),
            titlebar: None,
            ..Default::default()
        };
        cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| Source { allows_moves }))).expect("a window");
        until(cx, "a picture", || (1..400).any(|id| compositor.surface(id).pictures > 0)).await;
        compositor.hold(500, 100., 100.);
        sleep(cx, Duration::from_millis(50)).await;
        compositor.point(120., 100.);
        sleep(cx, Duration::from_millis(50)).await;
        assert_eq!(compositor.given(), [], "still inside");
        compositor.point(-40., 100.);
        until(cx, "a drag out", || !compositor.given().is_empty()).await;
        assert_eq!(compositor.given(), [given]);
    });
}

#[test]
fn files_dragged_out_are_copied() {
    drag_out("files_dragged_out_are_copied", false, DndAction::Copy);
}

#[test]
fn files_dragged_out_are_moved_where_the_drag_allows_it() {
    let given = DndAction::Copy | DndAction::Move;
    drag_out("files_dragged_out_are_moved_where_the_drag_allows_it", true, given);
}
