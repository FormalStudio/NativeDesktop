//! GPUI windows on a compositor of the test's own: surface roles, hidden windows, and renderers
//! that outlive their GPU context. Needs a Vulkan driver that draws into `wl_shm`, as Mesa's
//! lavapipe does (`VK_DRIVER_FILES`), so it shows nothing and needs no GPU.
#![cfg(all(target_os = "linux", not(feature = "fast")))]

mod compositor;

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use compositor::{Compositor, Finger};
use nd_gpui::gpui::popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity, PopupOptions};
use nd_gpui::gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, InteractiveElement as _, IntoElement, Pixels,
    QuitMode, Render, Rgba, ScrollEvent, Size, StatefulInteractiveElement as _, Styled as _, Window, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, WindowVisibility, div, px, rgb, size,
};
use nd_gpui::gpui_linux::{SurfaceRoleEvents, SurfaceRoleObject, surface_role};
use wayland_client::Proxy as _;

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
/// Past the 10 seconds a hidden window keeps its swapchain.
const PAST_RELEASE: Duration = Duration::from_millis(11_500);

/// Runs `test` in a process of its own, as an application has one connection, named by the
/// environment, and one main thread.
fn alone(name: &str, test: impl FnOnce(Compositor)) {
    const CHILD: &str = "ND_WAYLAND_TEST_SOCKET";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new(std::env::current_exe().expect("this test"))
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .expect("the test's process");
        let text = [output.stdout, output.stderr].concat();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&text));
        return;
    }
    let (compositor, socket) = Compositor::start();
    let socket = std::os::fd::IntoRawFd::into_raw_fd(socket);
    // SAFETY: the process runs this one test, and nothing reads the environment beside it.
    unsafe {
        std::env::set_var("WAYLAND_SOCKET", socket.to_string());
        std::env::set_var("WAYLAND_DISPLAY", "the-socket-counts");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
        std::env::remove_var("DISPLAY");
    }
    test(compositor);
}

fn app(name: &str, test: impl AsyncFnOnce(Compositor, &mut AsyncApp) + 'static) {
    alone(name, |compositor| {
        let finished = Rc::new(Cell::new(false));
        let done = finished.clone();
        nd_gpui::gpui_platform::application().run(move |cx: &mut App| {
            cx.set_quit_mode(QuitMode::Explicit);
            cx.spawn(async move |cx| {
                test(compositor, cx).await;
                done.set(true);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        assert!(finished.get(), "the application quit before the test was done");
    });
}

async fn sleep(cx: &AsyncApp, time: Duration) {
    cx.background_executor().timer(time).await;
}

async fn until(cx: &AsyncApp, what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "never happened: {what}");
        sleep(cx, Duration::from_millis(5)).await;
    }
}

struct Fill(Rgba);

impl Render for Fill {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(self.0)
    }
}

fn open(cx: &mut AsyncApp, kind: WindowKind, size: Size<Pixels>) -> WindowHandle<Fill> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Default::default(), size })),
        kind,
        titlebar: None,
        ..Default::default()
    };
    cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| Fill(rgb(0xff0000))))).expect("a window")
}

fn fill(cx: &mut AsyncApp, window: WindowHandle<Fill>, color: u32) {
    window
        .update(cx, |view, _, cx| {
            view.0 = rgb(color);
            cx.notify();
        })
        .expect("the window is open");
}

fn prewarm(cx: &mut AsyncApp, window: WindowHandle<Fill>) {
    window.update(cx, |_, window, _| window.set_prewarmed(true)).expect("the window is open");
}

/// Whether the surface's last picture has this size and color.
fn shows(compositor: &Compositor, surface: u32, (width, height): (u32, u32), color: [u8; 3]) -> bool {
    compositor.surface(surface).last.is_some_and(|picture| {
        (picture.width, picture.height) == (width, height) && picture.at(width / 2, height / 2) == color
    })
}

/// A role without a protocol: the test is its compositor.
#[derive(Clone, Default)]
struct Role(Rc<RoleLog>);

#[derive(Default)]
struct RoleLog {
    surface: Cell<u32>,
    events: RefCell<Option<SurfaceRoleEvents>>,
    press_in_constructor: Cell<Option<u32>>,
    sizes: RefCell<Vec<Size<Pixels>>>,
    acked: RefCell<Vec<u32>>,
    destroyed: Cell<bool>,
}

impl SurfaceRoleObject for Role {
    fn set_size(&self, size: Size<Pixels>) {
        self.0.sizes.borrow_mut().push(size);
    }

    fn ack_configure(&self, serial: u32) {
        self.0.acked.borrow_mut().push(serial);
    }

    fn destroy(&self) {
        self.0.destroyed.set(true);
    }
}

impl Role {
    /// The window kind, which sends its first configure from inside the constructor.
    fn kind(&self, visibility: WindowVisibility) -> WindowKind {
        let role = self.clone();
        surface_role("test", move |context| {
            role.0.surface.set(context.surface.id().protocol_id());
            role.0.press_in_constructor.set(context.events.press_serial());
            context.events.visibility(visibility);
            context.events.configure(7, Some(context.size));
            *role.0.events.borrow_mut() = Some(context.events);
            Ok(Box::new(role.clone()))
        })
    }

    fn events(&self) -> SurfaceRoleEvents {
        self.0.events.borrow().clone().expect("the constructor ran")
    }

    fn surface(&self) -> u32 {
        self.0.surface.get()
    }
}

#[test]
fn a_role_window_takes_its_protocol_objects_events() {
    app("a_role_window_takes_its_protocol_objects_events", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        until(cx, "the configure made in the constructor draws the window", || {
            shows(&compositor, role.surface(), (300, 200), RED)
        })
        .await;
        assert_eq!(*role.0.acked.borrow(), [7]);
        assert!(role.0.sizes.borrow().is_empty(), "a configure's size goes back to the role");

        role.events().configure(8, Some(size(px(340.), px(220.))));
        until(cx, "a configure resizes the window", || shows(&compositor, role.surface(), (340, 220), RED)).await;
        assert_eq!(*role.0.acked.borrow(), [7, 8]);

        window.update(cx, |_, window, _| window.resize(size(px(320.), px(210.)))).expect("the window is open");
        until(cx, "the role hears of a resize", || *role.0.sizes.borrow() == [size(px(320.), px(210.))]).await;

        role.events().closed();
        until(cx, "the window closes with its role", || role.0.destroyed.get()).await;
        let window: AnyWindowHandle = window.into();
        assert!(window.update(cx, |_, _, _| ()).is_err());
    });
}

#[test]
fn a_role_constructor_can_read_the_last_press() {
    app("a_role_constructor_can_read_the_last_press", async |compositor, cx| {
        let first = Role::default();
        open(cx, WindowKind::Normal, size(px(200.), px(100.)));
        until(cx, "the toplevel is up", || compositor.buffers(200, 100) > 0).await;
        open(cx, first.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        assert_eq!(first.0.press_in_constructor.get(), None);

        compositor.press(500);
        until(cx, "the press arrives", || first.events().press_serial() == Some(500)).await;
        let second = Role::default();
        open(cx, second.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        assert_eq!(second.0.press_in_constructor.get(), Some(500));
    });
}

#[test]
fn a_hidden_role_gives_its_swapchain_back_and_draws_at_the_size_set_meanwhile() {
    app("a_hidden_role_gives_its_swapchain_back_and_draws_at_the_size_set_meanwhile", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        until(cx, "the first picture", || shows(&compositor, role.surface(), (300, 200), RED)).await;

        // A short absence costs nothing.
        role.events().visibility(WindowVisibility::Hidden);
        sleep(cx, Duration::from_secs(1)).await;
        role.events().visibility(WindowVisibility::Visible);
        sleep(cx, PAST_RELEASE).await;
        assert!(compositor.buffers(300, 200) > 0, "a window that came back lost its swapchain");

        role.events().visibility(WindowVisibility::Hidden);
        sleep(cx, PAST_RELEASE).await;
        assert_eq!(compositor.buffers(300, 200), 0, "the swapchain stayed");
        let pictures = compositor.surface(role.surface()).pictures;

        fill(cx, window, 0x00ff00);
        role.events().configure(8, Some(size(px(340.), px(220.))));
        until(cx, "a hidden window answers a configure", || role.0.acked.borrow().last() == Some(&8)).await;
        sleep(cx, Duration::from_millis(300)).await;
        assert_eq!(compositor.surface(role.surface()).pictures, pictures, "it drew while hidden");

        role.events().visibility(WindowVisibility::Visible);
        until(cx, "it draws what changed, at its new size", || shows(&compositor, role.surface(), (340, 220), GREEN))
            .await;
    });
}

#[test]
fn a_role_hidden_from_the_start_draws_once_it_is_prewarmed() {
    app("a_role_hidden_from_the_start_draws_once_it_is_prewarmed", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Hidden), size(px(300.), px(200.)));
        until(cx, "the configure is answered", || *role.0.acked.borrow() == [7]).await;
        sleep(cx, Duration::from_millis(500)).await;
        assert_eq!(compositor.buffers(300, 200), 0, "it has a swapchain before anyone can see it");

        prewarm(cx, window);
        until(cx, "a prewarmed window draws", || shows(&compositor, role.surface(), (300, 200), RED)).await;
        fill(cx, window, 0x00ff00);
        until(cx, "and keeps drawing", || shows(&compositor, role.surface(), (300, 200), GREEN)).await;
        sleep(cx, PAST_RELEASE).await;
        assert!(compositor.buffers(300, 200) > 0, "a prewarmed window lost its swapchain");
    });
}

/// The surface of a toplevel, found by the size nothing else has.
fn toplevel(compositor: &Compositor, size: (u32, u32)) -> u32 {
    (1..200).find(|id| shows(compositor, *id, size, RED)).unwrap_or_default()
}

#[test]
fn a_suspended_toplevel_draws_again_without_waiting_for_a_frame_callback() {
    app("a_suspended_toplevel_draws_again_without_waiting_for_a_frame_callback", async |compositor, cx| {
        let window = open(cx, WindowKind::Normal, size(px(300.), px(200.)));
        until(cx, "the first picture", || toplevel(&compositor, (300, 200)) != 0).await;
        let surface = toplevel(&compositor, (300, 200));

        compositor.withhold_frames(true);
        fill(cx, window, 0x0000ff);
        compositor.configure_toplevel(300, 200, true);
        sleep(cx, PAST_RELEASE).await;
        assert_eq!(compositor.buffers(300, 200), 0, "the swapchain stayed");

        compositor.configure_toplevel(340, 220, true);
        fill(cx, window, 0x00ff00);
        sleep(cx, Duration::from_millis(300)).await;
        assert_eq!(compositor.buffers(340, 220), 0, "it drew while suspended");

        compositor.configure_toplevel(340, 220, false);
        until(cx, "it draws at its new size", || shows(&compositor, surface, (340, 220), GREEN)).await;
    });
}

#[test]
fn a_prewarmed_toplevel_catches_up_with_the_next_frame_callback() {
    app("a_prewarmed_toplevel_catches_up_with_the_next_frame_callback", async |compositor, cx| {
        let window = open(cx, WindowKind::Normal, size(px(300.), px(200.)));
        prewarm(cx, window);
        until(cx, "the first picture", || toplevel(&compositor, (300, 200)) != 0).await;
        let surface = toplevel(&compositor, (300, 200));

        compositor.withhold_frames(true);
        compositor.configure_toplevel(300, 200, true);
        sleep(cx, Duration::from_millis(300)).await;
        for color in [0x0000ff, 0xffff00, 0x00ff00] {
            fill(cx, window, color);
            sleep(cx, Duration::from_millis(100)).await;
        }
        sleep(cx, PAST_RELEASE).await;
        assert!(compositor.buffers(300, 200) > 0, "a prewarmed window lost its swapchain");

        compositor.withhold_frames(false);
        until(cx, "its latest picture", || shows(&compositor, surface, (300, 200), GREEN)).await;
    });
}

/// Counts taps, and how far a finger scrolled it.
#[derive(Clone, Default)]
struct Touched(Rc<Cell<(usize, Pixels)>>);

impl Render for Touched {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("touched")
            .size_full()
            .bg(rgb(0xff0000))
            .on_click(cx.listener(|this, _, window, _| {
                let (taps, scrolled) = this.0.get();
                this.0.set((taps + 1, scrolled));
                window.start_window_move();
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, _| {
                let (taps, scrolled) = this.0.get();
                this.0.set((taps, scrolled + event.delta.pixel_delta(px(16.)).y));
            }))
    }
}

#[test]
fn a_finger_taps_scrolls_and_gives_its_serial_to_a_grab() {
    app("a_finger_taps_scrolls_and_gives_its_serial_to_a_grab", async |compositor, cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Default::default(),
                size: size(px(300.), px(200.)),
            })),
            titlebar: None,
            ..Default::default()
        };
        let touched = Touched::default();
        let seen = touched.0.clone();
        let window = cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| touched))).expect("a window");
        until(cx, "the first picture", || toplevel(&compositor, (300, 200)) != 0).await;

        compositor.finger(Finger::Down(500, 20., 20.));
        compositor.finger(Finger::Up(501));
        until(cx, "a tap clicks and its press moves the window", || compositor.grabs() == [500]).await;
        assert_eq!(seen.get(), (1, px(0.)));

        // Taken by the compositor, as for a swipe of its own. The next has its id and is another touch.
        compositor.finger(Finger::Down(510, 20., 20.));
        compositor.finger(Finger::Cancel);
        compositor.finger(Finger::Down(520, 20., 150.));
        for y in [130., 100., 60.] {
            compositor.finger(Finger::Motion(20., y));
        }
        until(cx, "a drag scrolls", || seen.get().1 < px(-40.)).await;
        // At rest when it is lifted, or it would go on scrolling and the next touch would only stop that.
        sleep(cx, Duration::from_millis(300)).await;
        compositor.finger(Finger::Up(521));
        sleep(cx, Duration::from_millis(500)).await;
        assert_eq!((seen.get().0, compositor.grabs()), (1, vec![500]), "a cancelled touch or a drag clicked");

        compositor.finger(Finger::Down(530, 250., 20.));
        compositor.finger(Finger::Up(531));
        until(cx, "it taps again", || compositor.grabs() == [500, 530]).await;
        let popup = PopupOptions {
            parent: window.into(),
            anchor_rect: Bounds { origin: Default::default(), size: size(px(10.), px(10.)) },
            anchor: PopupAnchor::Bottom,
            gravity: PopupGravity::Bottom,
            constraint_adjustment: PopupConstraintAdjustment::empty(),
            offset: Default::default(),
            grab: true,
        };
        open(cx, WindowKind::AnchoredPopup(popup), size(px(50.), px(50.)));
        until(cx, "a popup grabs with it", || compositor.grabs() == [500, 530, 530]).await;
    });
}

mod renderer {
    use std::borrow::Cow;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
    use nd_gpui::gpui::{
        AtlasKey, ContentMask, DevicePixels, ImageId, PlatformAtlas as _, PolychromeSprite, RenderImageParams,
        ScaledPixels, Scene, point,
    };
    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
        WindowHandle,
    };
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_compositor::WlCompositor, wl_registry::WlRegistry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};

    use super::*;

    struct Client;

    impl Dispatch<WlRegistry, GlobalListContents> for Client {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as wayland_client::Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    delegate_noop!(Client: WlCompositor);
    delegate_noop!(Client: ignore WlSurface);

    #[derive(Clone, Copy, Debug)]
    struct Handles {
        surface: *mut c_void,
        display: *mut c_void,
    }

    // SAFETY: the pointers are only used on the test's thread, while the connection is open.
    unsafe impl Send for Handles {}
    unsafe impl Sync for Handles {}

    impl HasWindowHandle for Handles {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let surface = NonNull::new(self.surface).ok_or(HandleError::Unavailable)?;
            // SAFETY: the surface outlives the renderers of the test.
            Ok(unsafe { WindowHandle::borrow_raw(WaylandWindowHandle::new(surface).into()) })
        }
    }

    impl HasDisplayHandle for Handles {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            let display = NonNull::new(self.display).ok_or(HandleError::Unavailable)?;
            // SAFETY: the connection outlives the renderers of the test.
            Ok(unsafe { DisplayHandle::borrow_raw(WaylandDisplayHandle::new(display).into()) })
        }
    }

    /// Draws an image of one color over the whole window until the compositor has it.
    fn draw_image(compositor: &Compositor, surface: u32, renderer: &mut WgpuRenderer, color: [u8; 3]) {
        let [red, green, blue] = color;
        let image = size(DevicePixels(64), DevicePixels(64));
        let key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(u32::from_be_bytes([0, red, green, blue]) as usize),
            frame_index: 0,
        });
        let drawn = compositor.surface(surface).pictures;
        let start = Instant::now();
        while compositor.surface(surface).pictures == drawn {
            assert!(start.elapsed() < Duration::from_secs(20), "the renderer never drew");
            let tile = renderer
                .sprite_atlas()
                .get_or_insert_with(key.clone(), &mut || {
                    Ok(Some((image, Cow::Owned([blue, green, red, 255].repeat(64 * 64)))))
                })
                .expect("room in the atlas")
                .expect("an image");
            let bounds = Bounds {
                origin: point(ScaledPixels(0.), ScaledPixels(0.)),
                size: size(ScaledPixels(64.), ScaledPixels(64.)),
            };
            let mut scene = Scene::default();
            scene.insert_primitive(PolychromeSprite {
                order: 0,
                pad: 0,
                tile,
                grayscale: false.into(),
                opacity: 1.,
                bounds,
                content_mask: ContentMask { bounds },
                corner_radii: Default::default(),
            });
            scene.finish();
            renderer.draw(&scene);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(shows(compositor, surface, (64, 64), color), "the image is not in the window");
    }

    /// A device is lost, its first window cannot make another at once, and a window that opens
    /// before the retry does. Each step has a color of its own, as a frame that fails can show the
    /// one before.
    #[test]
    fn a_window_keeps_its_images_on_a_context_another_window_made() {
        alone("renderer::a_window_keeps_its_images_on_a_context_another_window_made", |compositor| {
            let connection = Connection::connect_to_env().expect("the test's compositor");
            let (globals, mut queue) = registry_queue_init::<Client>(&connection).expect("globals");
            let qh = queue.handle();
            let wayland: WlCompositor = globals.bind(&qh, 4..=6, ()).expect("wl_compositor");
            let mut window = || {
                let surface = wayland.create_surface(&qh, ());
                queue.roundtrip(&mut Client).expect("a roundtrip");
                let display = connection.backend().display_ptr().cast();
                (surface.id().protocol_id(), Handles { surface: surface.id().as_ptr().cast(), display })
            };
            let ((a_id, a), (b_id, b), (menu_id, menu)) = (window(), window(), window());
            let context = GpuContext::default();
            let renderer = |window: &Handles| {
                let config = WgpuSurfaceConfig {
                    size: size(DevicePixels(64), DevicePixels(64)),
                    transparent: false,
                    preferred_present_mode: None,
                };
                WgpuRenderer::new(context.clone(), window, config, None).expect("a renderer")
            };
            let (mut a_renderer, mut b_renderer) = (renderer(&a), renderer(&b));
            draw_image(&compositor, a_id, &mut a_renderer, RED);
            draw_image(&compositor, b_id, &mut b_renderer, RED);

            *context.borrow_mut() = None;
            let mut menu_renderer = renderer(&menu);
            draw_image(&compositor, menu_id, &mut menu_renderer, RED);

            for (id, handles, renderer) in [(a_id, a, &mut a_renderer), (b_id, b, &mut b_renderer)] {
                renderer.recover(&handles).expect("the menu's context");
                draw_image(&compositor, id, renderer, GREEN);
            }
            draw_image(&compositor, menu_id, &mut menu_renderer, BLUE);
        });
    }
}
