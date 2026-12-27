//! GPUI windows on a compositor of the test's own: surface roles, hidden windows, and renderers
//! that outlive their GPU context. Needs a Vulkan driver that draws into `wl_shm`, as Mesa's
//! lavapipe does (`VK_DRIVER_FILES`), so it shows nothing and needs no GPU.
#![cfg(all(target_os = "linux", not(feature = "fast")))]

#[allow(dead_code)]
mod compositor;
mod harness;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use compositor::Compositor;
use harness::{alone, app, sleep, until};
use nd_gpui::gpui::{
    AnyWindowHandle, AppContext as _, AsyncApp, Bounds, Context, IntoElement, Pixels, Render, Rgba, Size, Styled as _,
    Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, WindowVisibility, div, px, rgb, size,
};
use nd_gpui::gpui_linux::{SurfaceRoleEvents, SurfaceRoleObject, surface_role};
use wayland_client::{Connection, Proxy as _};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
/// Past the 10 seconds a window keeps a swapchain it does not use.
const PAST_RELEASE: Duration = Duration::from_millis(11_500);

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
    connection: RefCell<Option<Connection>>,
    /// Whether the test sends the first configure itself.
    waits: Cell<bool>,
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
    /// The window kind, which sends its first configure from inside the constructor unless it waits.
    fn kind(&self, visibility: WindowVisibility) -> WindowKind {
        let role = self.clone();
        surface_role("test", move |context| {
            role.0.surface.set(context.surface.id().protocol_id());
            role.0.press_in_constructor.set(context.events.press_serial());
            context.events.visibility(visibility);
            let backend = context.surface.backend().upgrade().expect("the connection is there");
            *role.0.connection.borrow_mut() = Some(Connection::from_backend(backend));
            if !role.0.waits.get() {
                context.events.configure(7, Some(context.size));
            }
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

    /// Reads everything the compositor has sent, as an application does that looks at its own queue
    /// first. GPUI's events are in GPUI's queue then, and nothing wakes it for them.
    fn read_ahead(&self) {
        struct Nothing;
        let connection = self.0.connection.borrow().clone().expect("the constructor ran");
        connection.new_event_queue::<Nothing>().roundtrip(&mut Nothing).expect("the compositor answers");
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
        sleep(cx, PAST_RELEASE / 2).await;
        fill(cx, window, 0x0000ff);
        sleep(cx, PAST_RELEASE / 2).await;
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
        assert_eq!(compositor.buffers(300, 200), 0, "the swapchain stayed");
        fill(cx, window, 0x0000ff);
        until(cx, "it draws again while hidden", || shows(&compositor, role.surface(), (300, 200), BLUE)).await;
    });
}

#[test]
fn a_role_that_draws_nothing_gives_its_swapchain_back_until_it_does() {
    app("a_role_that_draws_nothing_gives_its_swapchain_back_until_it_does", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        until(cx, "the first picture", || shows(&compositor, role.surface(), (300, 200), RED)).await;
        open(cx, WindowKind::Normal, size(px(320.), px(240.)));
        until(cx, "an ordinary window's first picture", || toplevel(&compositor, (320, 240)) != 0).await;
        let pictures = || compositor.surface(role.surface()).pictures;
        let first = pictures();
        for color in [0x00ff00, 0x0000ff] {
            sleep(cx, PAST_RELEASE).await;
            assert_eq!(compositor.buffers(300, 200), 0, "the swapchain stayed");
            fill(cx, window, color);
            let color = [0, (color >> 8) as u8, color as u8];
            until(cx, "what changed", || shows(&compositor, role.surface(), (300, 200), color)).await;
        }
        assert_eq!(pictures(), first + 2, "it drew when nothing had changed");
        assert!(compositor.buffers(320, 240) > 0, "an ordinary window lost its swapchain");
    });
}

#[test]
fn a_role_at_rest_draws_what_changes_in_a_short_absence_before_it_is_back() {
    app("a_role_at_rest_draws_what_changes_in_a_short_absence_before_it_is_back", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        until(cx, "the first picture", || shows(&compositor, role.surface(), (300, 200), RED)).await;
        sleep(cx, PAST_RELEASE).await;
        assert_eq!(compositor.buffers(300, 200), 0, "the swapchain stayed");

        role.events().visibility(WindowVisibility::Hidden);
        sleep(cx, Duration::from_millis(200)).await;
        fill(cx, window, 0x00ff00);
        until(cx, "it draws while hidden", || shows(&compositor, role.surface(), (300, 200), GREEN)).await;
        sleep(cx, PAST_RELEASE).await;
        assert_eq!(compositor.buffers(300, 200), 0, "the swapchain of the hidden window stayed");
    });
}

#[test]
fn a_role_at_rest_follows_its_size_and_its_scale() {
    app("a_role_at_rest_follows_its_size_and_its_scale", async |compositor, cx| {
        let (sized, scaled) = (Role::default(), Role::default());
        open(cx, sized.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        open(cx, scaled.kind(WindowVisibility::Visible), size(px(310.), px(210.)));
        until(cx, "the first of one", || shows(&compositor, sized.surface(), (300, 200), RED)).await;
        until(cx, "the first of the other", || shows(&compositor, scaled.surface(), (310, 210), RED)).await;
        sleep(cx, PAST_RELEASE).await;
        assert_eq!(compositor.buffers(300, 200) + compositor.buffers(310, 210), 0, "a swapchain stayed");
        sized.events().configure(8, Some(size(px(340.), px(220.))));
        compositor.prefer_scale(scaled.surface(), 2);
        until(cx, "the new size", || shows(&compositor, sized.surface(), (340, 220), RED)).await;
        until(cx, "the new scale", || shows(&compositor, scaled.surface(), (620, 420), RED)).await;
    });
}

#[test]
fn a_roles_first_picture_has_the_scale_its_surface_was_told() {
    app("a_roles_first_picture_has_the_scale_its_surface_was_told", async |compositor, cx| {
        compositor.prefer_scale_of_new_surfaces(2);
        sleep(cx, Duration::from_millis(50)).await;
        let role = Role::default();
        role.0.waits.set(true);
        open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        role.read_ahead();
        role.events().configure(7, Some(size(px(300.), px(200.))));
        until(cx, "the first picture", || compositor.surface(role.surface()).first.is_some()).await;
        assert_eq!(compositor.surface(role.surface()).first, Some((600, 400)));
        assert_eq!(*role.0.acked.borrow(), [7]);
    });
}

#[test]
fn a_role_hears_of_each_configure_before_its_first_picture() {
    app("a_role_hears_of_each_configure_before_its_first_picture", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hears = heard.clone();
        window
            .update(cx, |_, window, _| window.on_configure(move |configure| hears.borrow_mut().push(configure.serial)))
            .expect("the window is open");
        role.events().configure(8, Some(size(px(340.), px(220.))));
        until(cx, "the last size", || shows(&compositor, role.surface(), (340, 220), RED)).await;
        assert_eq!((&*role.0.acked.borrow(), &*heard.borrow()), (&vec![7, 8], &vec![7, 8]));
    });
}

#[test]
fn a_resize_before_a_roles_first_picture_stays() {
    app("a_resize_before_a_roles_first_picture_stays", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        let asked = Rc::new(Cell::new(None));
        let hears = asked.clone();
        window
            .update(cx, |_, window, _| {
                window.on_configure(move |configure| hears.set(configure.size));
                window.resize(size(px(320.), px(210.)));
            })
            .expect("the window is open");
        until(cx, "the first picture", || compositor.surface(role.surface()).first.is_some()).await;
        assert_eq!(compositor.surface(role.surface()).first, Some((320, 210)));
        assert_eq!(asked.get(), Some(size(px(300.), px(200.))), "it is told what the compositor asked for");
        sleep(cx, Duration::from_millis(200)).await;
        assert!(shows(&compositor, role.surface(), (320, 210), RED), "the older configure has the last word");
    });
}

#[test]
fn a_role_that_is_hidden_right_after_its_first_configure_stays_hidden() {
    app("a_role_that_is_hidden_right_after_its_first_configure_stays_hidden", async |compositor, cx| {
        let role = Role::default();
        let window = open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        role.events().visibility(WindowVisibility::Hidden);
        until(cx, "the configure is answered", || *role.0.acked.borrow() == [7]).await;
        sleep(cx, Duration::from_millis(200)).await;
        let pictures = compositor.surface(role.surface()).pictures;
        fill(cx, window, 0x00ff00);
        sleep(cx, Duration::from_millis(300)).await;
        assert_eq!(compositor.surface(role.surface()).pictures, pictures, "it drew while hidden");
    });
}

#[test]
fn a_role_closes_before_and_after_its_swapchain_went() {
    app("a_role_closes_before_and_after_its_swapchain_went", async |compositor, cx| {
        let roles = [Role::default(), Role::default(), Role::default()];
        for role in &roles {
            open(cx, role.kind(WindowVisibility::Visible), size(px(300.), px(200.)));
        }
        for role in &roles {
            until(cx, "the first picture", || shows(&compositor, role.surface(), (300, 200), RED)).await;
        }
        roles[0].events().closed();
        until(cx, "the first closes", || roles[0].0.destroyed.get()).await;
        sleep(cx, PAST_RELEASE).await;
        assert_eq!(compositor.buffers(300, 200), 0, "a swapchain stayed");
        roles[1].events().closed();
        until(cx, "the second closes", || roles[1].0.destroyed.get()).await;
        assert!(!roles[2].0.destroyed.get());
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
