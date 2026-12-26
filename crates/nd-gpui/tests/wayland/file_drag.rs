//! Files of another app over GPUI's Wayland windows, on gpui-pre and on gpui-fast. Needs what the tests in
//! main.rs do.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
#[path = "../../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;
mod harness;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use compositor::Compositor;
use forging_bus::{ForgingBus, STRANGER, bus_answers, member, refuses, returns};
use harness::{alone, app, run, sleep, until};
use nd_gpui::gpui::{
    App, AppContext as _, AsyncApp, Bounds, Context, DispatchPhase, Empty, ExternalDragPayload, ExternalPaths,
    FileDragPaths, FileDropAction, FileDropEvent, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement as _, PlatformInput, Render, StatefulInteractiveElement as _,
    Styled as _, Window, WindowBounds, WindowHandle, WindowOptions, canvas, div, point, px, rgb, size,
};
use wayland_server::protocol::wl_data_device_manager::DndAction;

/// What the window heard of the drag.
#[derive(Clone, Default)]
struct Target {
    /// The drop is to copy.
    copies: Rc<Cell<bool>>,
    drops: Rc<Cell<usize>>,
    dropped: Rc<RefCell<Vec<PathBuf>>>,
}

impl Render for Target {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (copies, drops, dropped) = (self.copies.clone(), self.drops.clone(), self.dropped.clone());
        let took = move |files: &ExternalPaths, _: &mut Window, _: &mut App| {
            dropped.replace(files.paths().to_vec());
            drops.set(drops.get() + 1);
        };
        div().size_full().bg(rgb(0xff0000)).on_drop(took).child(canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &FileDropEvent, phase, _, _| match event {
                    FileDropEvent::Modifiers(modifiers) if phase == DispatchPhase::Capture => {
                        copies.set(modifiers.control);
                    }
                    _ => {}
                });
            },
        ))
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

/// A press and a release in the middle of a window, as a finger or a button makes them.
fn click(window: &mut Window, cx: &mut App) {
    let (button, position, modifiers) = (MouseButton::Left, point(px(150.), px(100.)), Modifiers::default());
    let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }), cx);
}

fn files(window: &mut Window, event: FileDropEvent, cx: &mut App) {
    window.dispatch_event(PlatformInput::FileDrop(event), cx);
}

#[test]
fn files_over_a_window_drop_only_as_the_platform_drops_them() {
    app("files_over_a_window_drop_only_as_the_platform_drops_them", async |compositor, cx| {
        let target = Target::default();
        let view = target.clone();
        let window = cx.update(|cx| cx.open_window(Default::default(), |_, cx| cx.new(|_| view))).expect("a window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        let position = point(px(150.), px(100.));
        let paths = ExternalPaths([PathBuf::from("/tmp/a")].into_iter().collect());
        let over = |_: &mut Target, window: &mut Window, cx: &mut Context<Target>| {
            files(window, FileDropEvent::Entered { position, paths }, cx);
            click(window, cx);
            assert!(cx.has_platform_drag());
        };
        window.update(cx, over).expect("the window is open");
        assert_eq!(target.drops.get(), 0);
        window
            .update(cx, |_, window, cx| {
                files(window, FileDropEvent::Submit { position }, cx);
                assert!(!cx.has_active_drag());
            })
            .expect("the window is open");
        assert_eq!(target.drops.get(), 1);
    });
}

#[test]
fn a_drag_that_comes_back_drops_only_as_the_platform_drops_it() {
    app("a_drag_that_comes_back_drops_only_as_the_platform_drops_it", async |compositor, cx| {
        let window = drag_out(&compositor, cx, "/tmp/a", false).await;
        let position = point(px(150.), px(100.));
        window
            .update(cx, |_, window, cx| {
                assert!(!cx.has_platform_drag(), "it is outside");
                files(window, FileDropEvent::Entered { position, paths: ExternalPaths::default() }, cx);
                click(window, cx);
                assert!(cx.has_platform_drag());
                files(window, FileDropEvent::Submit { position }, cx);
                assert!(!cx.has_active_drag());
            })
            .expect("the window is open");
    });
}

/// A file that can be dragged out of the window.
struct Source {
    path: PathBuf,
    allows_moves: bool,
}

impl Render for Source {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (path, allows) = (self.path.clone(), self.allows_moves);
        div().size_full().bg(rgb(0xff0000)).child(
            div().id("file").size_full().on_drag((), |_, _, _, cx| cx.new(|_| Empty)).external_drag_payload(
                move |_: &(), _, _| {
                    let paths = FileDragPaths::new([(path.clone(), false)]).with_moves(allows);
                    Some(ExternalDragPayload::Files(paths))
                },
            ),
        )
    }
}

/// Drags the file at `path` out of a window.
async fn drag_out(compositor: &Compositor, cx: &mut AsyncApp, path: &str, allows_moves: bool) -> WindowHandle<Source> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Default::default(),
            size: size(px(300.), px(200.)),
        })),
        titlebar: None,
        ..Default::default()
    };
    let window = cx
        .update(|cx| cx.open_window(options, |_, cx| cx.new(|_| Source { path: path.into(), allows_moves })))
        .expect("a window");
    until(cx, "a picture", || (1..400).any(|id| compositor.surface(id).pictures > 0)).await;
    compositor.hold(500, 100., 100.);
    sleep(cx, Duration::from_millis(50)).await;
    compositor.point(120., 100.);
    sleep(cx, Duration::from_millis(50)).await;
    assert_eq!(compositor.given(), [], "still inside");
    compositor.point(-40., 100.);
    until(cx, "a drag out", || !compositor.given().is_empty()).await;
    window
}

#[test]
fn files_dragged_out_are_copied() {
    app("files_dragged_out_are_copied", async |compositor, cx| {
        drag_out(&compositor, cx, "/tmp/a", false).await;
        assert_eq!(compositor.given(), [DndAction::Copy]);
    });
}

#[test]
fn files_dragged_out_are_moved_where_the_drag_allows_it() {
    app("files_dragged_out_are_moved_where_the_drag_allows_it", async |compositor, cx| {
        drag_out(&compositor, cx, "/tmp/a", true).await;
        assert_eq!(compositor.given(), [DndAction::Copy | DndAction::Move]);
    });
}

const PORTAL: (&str, &str) = ("org.freedesktop.portal.Documents", ":1.50");
const FILE_TRANSFER: &str = "application/vnd.portal.filetransfer";

/// The address of a bus with the document portal, where a stranger answers each call first, and
/// whether the portal was asked for its version. The portal `runs` and cannot be started, or the bus
/// starts it when it is asked to.
fn portal_bus(dir: &Path, runs: bool) -> (String, Arc<AtomicBool>) {
    let probed = Arc::new(AtomicBool::new(false));
    let is_up = AtomicBool::new(runs);
    let asked = probed.clone();
    let bus = ForgingBus::start(dir, move |call| {
        let real = match member(call).as_str() {
            "Hello" => return bus_answers(call, &[]).into_iter().collect(),
            "StartServiceByName" if !runs => {
                is_up.store(true, Ordering::SeqCst);
                returns(call, forging_bus::BUS, &1u32)
            }
            "GetNameOwner" => {
                let forged = returns(call, STRANGER, &STRANGER);
                let owners: &[_] = if is_up.load(Ordering::SeqCst) { &[PORTAL] } else { &[] };
                return [forged].into_iter().chain(bus_answers(call, owners)).collect();
            }
            "Get" => {
                asked.store(true, Ordering::SeqCst);
                returns(call, PORTAL.1, &zbus::zvariant::Value::from(1u32))
            }
            "StartTransfer" => {
                return vec![returns(call, STRANGER, &"forged"), returns(call, PORTAL.1, &"real")];
            }
            "RetrieveFiles" => {
                return vec![
                    returns(call, STRANGER, &vec!["/etc/forged"]),
                    returns(call, PORTAL.1, &vec!["/etc/hosts"]),
                ];
            }
            "AddFiles" => returns(call, PORTAL.1, &()),
            _ => return bus_answers(call, &[PORTAL]).into_iter().collect(),
        };
        vec![refuses(call, STRANGER, "org.example.Forged"), real]
    });
    (bus.address, probed)
}

#[test]
fn only_the_portal_says_the_key_of_files_dragged_out() {
    alone("only_the_portal_says_the_key_of_files_dragged_out", |compositor| {
        let dir = tempfile::tempdir().expect("a directory");
        let (address, probed) = portal_bus(dir.path(), true);
        // SAFETY: the process runs this one test, and nothing reads the environment beside it.
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
        let file = dir.path().join("a");
        std::fs::write(&file, "").expect("the file dragged out");
        let file = file.display().to_string();
        run(compositor, async move |compositor, cx| {
            until(cx, "the probe", || probed.load(Ordering::SeqCst)).await;
            sleep(cx, Duration::from_millis(200)).await;
            drag_out(&compositor, cx, &file, false).await;
            let types = compositor.types();
            assert!(types.iter().any(|t| t == FILE_TRANSFER), "the portal was not found: {types:?}");
            let key = compositor.ask(FILE_TRANSFER);
            let mut got = None;
            until(cx, "the key", || {
                got = got.take().or_else(|| key.try_recv().ok());
                got.is_some()
            })
            .await;
            assert_eq!(got.as_deref(), Some("real"));
        });
    });
}

#[test]
fn only_the_portal_says_which_files_are_dropped() {
    alone("only_the_portal_says_which_files_are_dropped", |compositor| {
        let dir = tempfile::tempdir().expect("a directory");
        let (address, probed) = portal_bus(dir.path(), false);
        // SAFETY: the process runs this one test, and nothing reads the environment beside it.
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
        run(compositor, async move |compositor, cx| {
            until(cx, "the probe", || probed.load(Ordering::SeqCst)).await;
            let target = Target::default();
            let view = target.clone();
            cx.update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| view))).expect("a window");
            until(cx, "a picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
            compositor.drag_file_as(DndAction::Copy, &["text/uri-list", FILE_TRANSFER]);
            until(cx, "the target takes it", || compositor.drag_action() == Some(DndAction::Copy)).await;
            sleep(cx, Duration::from_millis(200)).await;
            compositor.drop_file();
            until(cx, "the drop", || target.drops.get() == 1).await;
            assert_eq!(*target.dropped.borrow(), [PathBuf::from("/etc/hosts")]);
        });
    });
}
