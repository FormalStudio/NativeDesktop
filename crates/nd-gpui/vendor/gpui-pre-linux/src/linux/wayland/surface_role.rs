use std::rc::Rc;

use gpui::{ForegroundExecutor, Pixels, PlatformInput, SharedString, Size, WindowKind, WindowVisibility};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{wl_output::WlOutput, wl_surface::WlSurface};
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;

use super::{WaylandClientStatePtr, serial::PointerPress, window::WaylandWindowStatePtr};

/// The protocol object that gives a window's `wl_surface` its role. GPUI makes the requests every
/// role has; the application keeps the object too and makes the rest of its requests itself.
pub trait SurfaceRoleObject {
    /// Asks for the size of a [`gpui::Window::resize`], before the commit that takes it. The first
    /// size is the constructor's to ask for, and a configure's is not repeated here.
    fn set_size(&self, size: Size<Pixels>);

    /// Acknowledges a [`SurfaceRoleEvents::configure`]; the window's next commit answers it.
    fn ack_configure(&self, serial: u32);

    /// Gives `popup` this surface as its parent, which `xdg_surface.get_popup` leaves to other
    /// protocols. Without it, the window cannot have [`WindowKind::AnchoredPopup`] children.
    fn adopt_popup(&self, _popup: &XdgPopup) -> anyhow::Result<()> {
        anyhow::bail!("this surface role has no popups")
    }

    /// The window is going away. Called before its `wl_surface` is destroyed.
    fn destroy(&self);
}

/// What a role's constructor gets, before the surface's first commit.
pub struct SurfaceRoleContext {
    /// The window's surface. An event queue the application makes on its connection
    /// (`Connection::from_backend`) is read along with GPUI's own, so a task that awaits
    /// `EventQueue::poll_dispatch_pending` needs no polling.
    pub surface: WlSurface,
    /// The output of [`gpui::WindowOptions::display_id`].
    pub output: Option<WlOutput>,
    /// The size of [`gpui::WindowOptions::window_bounds`].
    pub size: Size<Pixels>,
    /// Takes the role's events to the window.
    pub events: SurfaceRoleEvents,
}

/// Takes the events of a role's protocol object to its window. Each call is handled in a task of
/// its own, in order, so it is safe from anywhere on the main thread. Calls after the window is
/// gone do nothing.
#[derive(Clone)]
pub struct SurfaceRoleEvents {
    client: WaylandClientStatePtr,
    surface: ObjectId,
    executor: ForegroundExecutor,
    pointer_press: PointerPress,
}

impl SurfaceRoleEvents {
    pub(super) fn new(
        client: WaylandClientStatePtr,
        surface: ObjectId,
        executor: ForegroundExecutor,
        pointer_press: PointerPress,
    ) -> Self {
        Self {
            client,
            surface,
            executor,
            pointer_press,
        }
    }

    /// The compositor wants the window drawn, at `size` if it gives one. The window draws nothing
    /// before the first of these, and then not until GPUI has read what the compositor sent before
    /// it, so the first picture has the surface's scale.
    pub fn configure(&self, serial: u32, size: Option<Size<Pixels>>) {
        self.send(move |window| window.handle_role_configure(serial, size));
    }

    /// Whether anyone can see the window, which is taken to be visible until this says otherwise.
    pub fn visibility(&self, visibility: WindowVisibility) {
        self.send(move |window| window.set_visibility(visibility));
    }

    /// Input that arrives through the role's protocol instead of the seat, such as keys while
    /// another window has the keyboard. A key's text goes to the focused input handler, as a key
    /// of the seat's does.
    pub fn input(&self, input: PlatformInput) {
        self.send(move |window| window.handle_input(input));
    }

    /// The compositor has no more use for the window, which closes.
    pub fn closed(&self) {
        self.send(|window| window.close());
    }

    /// The serial of the last pointer press, for requests that need one, such as starting a drag.
    pub fn press_serial(&self) -> Option<u32> {
        self.pointer_press.serial()
    }

    fn send(&self, event: impl FnOnce(WaylandWindowStatePtr) + 'static) {
        let (client, surface) = (self.client.clone(), self.surface.clone());
        self.executor
            .spawn(async move {
                if let Some(window) = client.window(&surface) {
                    event(window);
                }
            })
            .detach();
    }
}

pub(super) type SurfaceRoleConstructor =
    Box<dyn Fn(SurfaceRoleContext) -> anyhow::Result<Box<dyn SurfaceRoleObject>>>;

/// A window kind for a surface role GPUI has no protocol for. `constructor` runs when the window
/// opens and gives its surface the role; `name` is for logs and errors. Other platforms, and X11,
/// refuse the window.
pub fn surface_role(
    name: impl Into<SharedString>,
    constructor: impl Fn(SurfaceRoleContext) -> anyhow::Result<Box<dyn SurfaceRoleObject>> + 'static,
) -> WindowKind {
    let constructor: SurfaceRoleConstructor = Box::new(constructor);
    WindowKind::SurfaceRole(gpui::surface_role::SurfaceRole::new(name, Rc::new(constructor)))
}
