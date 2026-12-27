//! A finger on GPUI's Wayland windows, on gpui-pre and on gpui-fast. Needs what the tests in main.rs do.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
mod harness;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use compositor::{Compositor, Finger};
use harness::{app, sleep, until};
use nd_gpui::gpui::popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity, PopupOptions};
use nd_gpui::gpui::{
    AppContext as _, AsyncApp, Bounds, Context, DispatchPhase, InteractiveElement as _, IntoElement, MouseDownEvent,
    ParentElement as _, Pixels, Point, Render, ScrollEvent, Size, StatefulInteractiveElement as _, Styled as _,
    TouchPhase, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, canvas, div, point, px, rgb, size,
};

#[derive(Default)]
struct Seen {
    presses: Vec<Point<Pixels>>,
    clicks: usize,
    scrolled: Pixels,
}

/// The start of a scroll moves the window.
#[derive(Clone, Default)]
struct Touched(Rc<RefCell<Seen>>);

impl Render for Touched {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pressed = self.0.clone();
        div()
            .id("touched")
            .size_full()
            .bg(rgb(0xff0000))
            .on_click(cx.listener(|this, _, _, _| this.0.borrow_mut().clicks += 1))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, _| {
                if event.touch_phase == TouchPhase::Started {
                    window.start_window_move();
                }
                this.0.borrow_mut().scrolled += event.delta.pixel_delta(px(16.)).y;
            }))
            // Whatever the pointer is over, which on a native surface is no element.
            .child(canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                        if phase == DispatchPhase::Capture {
                            pressed.borrow_mut().presses.push(event.position);
                        }
                    });
                },
            ))
    }
}

/// Another screen, whose button is another one. The user taps while it is drawn for the first time.
struct Next(Touched, Option<Compositor>);

impl Render for Next {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if let Some(compositor) = self.1.take() {
            tap(&compositor, 510);
            std::thread::sleep(Duration::from_millis(400));
        }
        let touched = self.0.clone();
        div().id("next").size_full().on_click(move |_, _, _| touched.0.borrow_mut().clicks += 1)
    }
}

fn tap(compositor: &Compositor, serial: u32) {
    compositor.finger(Finger::Down(serial, 20., 20.));
    compositor.finger(Finger::Up(serial + 1));
}

impl Touched {
    fn clicks(&self) -> usize {
        self.0.borrow().clicks
    }

    fn scrolled(&self) -> Pixels {
        self.0.borrow().scrolled
    }
}

fn open(cx: &mut AsyncApp, kind: WindowKind, size: Size<Pixels>, view: Touched) -> WindowHandle<Touched> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Default::default(), size })),
        kind,
        titlebar: None,
        ..Default::default()
    };
    cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| view))).expect("a window")
}

async fn window(compositor: &Compositor, cx: &mut AsyncApp) -> (Touched, WindowHandle<Touched>) {
    let touched = Touched::default();
    let window = open(cx, WindowKind::Normal, size(px(300.), px(200.)), touched.clone());
    until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
    (touched, window)
}

#[test]
fn a_finger_taps_scrolls_and_gives_its_serial_to_a_grab() {
    app("a_finger_taps_scrolls_and_gives_its_serial_to_a_grab", async |compositor, cx| {
        let (touched, window) = window(&compositor, cx).await;
        compositor.press(490);
        until(cx, "the mouse clicks", || touched.clicks() == 1).await;

        compositor.finger(Finger::Down(500, 20., 20.));
        compositor.finger(Finger::Up(501));
        until(cx, "a tap clicks", || touched.clicks() == 2).await;
        assert_eq!(touched.scrolled(), px(0.));

        // Taken by the compositor, as for a swipe of its own. The next has its id and is another touch.
        compositor.finger(Finger::Down(510, 20., 20.));
        compositor.finger(Finger::Cancel);
        compositor.finger(Finger::Down(520, 20., 150.));
        for y in [130., 100., 60.] {
            compositor.finger(Finger::Motion(20., y));
        }
        until(cx, "a drag scrolls", || touched.scrolled() < px(-40.)).await;
        until(cx, "the window moves with the finger that is still down", || compositor.grabs() == [520]).await;
        // At rest when it is lifted, or it would go on scrolling and the next touch would only stop that.
        sleep(cx, Duration::from_millis(300)).await;
        compositor.finger(Finger::Up(521));
        sleep(cx, Duration::from_millis(500)).await;
        assert_eq!(touched.clicks(), 2, "a cancelled touch or a drag clicked");

        compositor.finger(Finger::Down(530, 250., 20.));
        compositor.finger(Finger::Up(531));
        until(cx, "it taps again", || touched.clicks() == 3).await;
        let popup = PopupOptions {
            parent: window.into(),
            anchor_rect: Bounds { origin: Default::default(), size: size(px(10.), px(10.)) },
            anchor: PopupAnchor::Bottom,
            gravity: PopupGravity::Bottom,
            constraint_adjustment: PopupConstraintAdjustment::empty(),
            offset: Default::default(),
            grab: true,
        };
        open(cx, WindowKind::AnchoredPopup(popup), size(px(50.), px(50.)), Touched::default());
        until(cx, "a popup grabs with it", || compositor.grabs() == [520, 530]).await;
        assert_eq!(touched.0.borrow().presses[1..], [point(px(20.), px(20.)), point(px(250.), px(20.))]);
    });
}

/// The app is busy while the finger taps, and what it draws then is not what was tapped.
#[test]
fn a_tap_made_while_the_app_was_busy_is_not_for_what_it_drew_since() {
    app("a_tap_made_while_the_app_was_busy_is_not_for_what_it_drew_since", async |compositor, cx| {
        let (touched, window) = window(&compositor, cx).await;
        tap(&compositor, 500);
        until(cx, "a tap clicks", || touched.clicks() == 1).await;

        let next = Next(Touched::default(), Some(compositor.clone()));
        let shown = next.0.clone();
        window.update(cx, |_, window, cx| window.replace_root(cx, |_, _| next)).expect("the window is open");
        sleep(cx, Duration::from_millis(900)).await;
        assert_eq!((touched.clicks(), shown.clicks()), (1, 0), "the tap was made before this was on screen");
        tap(&compositor, 520);
        until(cx, "a tap made since clicks", || shown.clicks() == 1).await;

        // Its stamps say it waited since before the screen was drawn, but the app was not busy.
        compositor.set_back_clock(Duration::from_secs(5));
        tap(&compositor, 530);
        until(cx, "a tap stamped by another clock clicks", || shown.clicks() == 2).await;
    });
}

/// GPUI's overlay covers the window. A native surface has coordinates of its own, and hides the elements under it.
#[cfg(feature = "fast")]
#[test]
fn a_finger_on_a_composition_surface_is_the_windows() {
    use nd_gpui::gpui::DevicePixels;

    app("a_finger_on_a_composition_surface_is_the_windows", async |compositor, cx| {
        let (touched, window) = window(&compositor, cx).await;
        let _surfaces = window
            .update(cx, |_, window, _| {
                let composition = window.enable_window_composition().expect("subsurfaces");
                let native = composition.create_native_surface().expect("a native surface");
                let device = |x, y| (DevicePixels(x), DevicePixels(y));
                let ((x, y), (width, height)) = (device(40, 60), device(100, 120));
                let bounds = Bounds { origin: point(x, y), size: size(width, height) };
                native.platform_surface().expect("its surface").set_bounds(bounds).expect("a place");
                (native, composition.create_gpui_surface(None).expect("an overlay"))
            })
            .expect("the window is open");
        until(cx, "both are placed", || compositor.has_child((0, 0)) && compositor.has_child((40, 60))).await;

        compositor.finger(Finger::DownOnChild(500, (0, 0), 20., 20.));
        compositor.finger(Finger::Up(501));
        until(cx, "a tap on the overlay clicks", || touched.clicks() == 1).await;
        // Within the slop, so the press is where the finger moved to.
        compositor.finger(Finger::DownOnChild(510, (40, 60), 5., 5.));
        compositor.finger(Finger::Motion(8., 7.));
        compositor.finger(Finger::Up(511));
        until(cx, "a tap on the native surface presses", || touched.0.borrow().presses.len() == 2).await;
        assert_eq!(touched.0.borrow().presses, [point(px(20.), px(20.)), point(px(48.), px(67.))]);
    });
}
