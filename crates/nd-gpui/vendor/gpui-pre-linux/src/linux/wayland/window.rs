use std::{
    cell::{Cell, Ref, RefCell, RefMut},
    ffi::c_void,
    ops::Range,
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use calloop::ping::Ping;
use collections::{FxHashMap, HashMap};
use futures::{
    FutureExt as _,
    channel::oneshot::Receiver,
    future::{BoxFuture, Shared},
};

use raw_window_handle as rwh;
use wayland_backend::client::ObjectId;
use wayland_client::WEnum;
use wayland_client::{
    Connection, Proxy,
    protocol::{wl_callback, wl_output, wl_seat, wl_surface},
};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1;
use wayland_protocols::wp::viewporter::client::wp_viewport;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1;
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exported_v2, zxdg_imported_v2};
use wayland_protocols::xdg::shell::client::xdg_popup;
use wayland_protocols::xdg::shell::client::xdg_positioner;
use wayland_protocols::xdg::shell::client::xdg_surface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self};
use wayland_protocols::{
    wp::fractional_scale::v1::client::wp_fractional_scale_v1,
    xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1,
};
use wayland_protocols_plasma::blur::client::org_kde_kwin_blur;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1;

use crate::linux::wayland::{client::FirstRoleConfigure, display::WaylandDisplay, frame::ClientFrameSurfaces, serial::{PointerPress, SerialKind},
    surface_role::{SurfaceRoleConstructor, SurfaceRoleContext, SurfaceRoleEvents, SurfaceRoleObject},
};
use crate::linux::{
    Answer, Globals, Output, PendingActivation, WaylandClientStatePtr, get_window,
};
use gpui::{
    AnyWindowHandle, BackdropSource, Bounds, Capslock, ClientFrame, Corners, Decorations, DevicePixels, ExternalDragPayload,
    FocusId, ForeignParent, FrameRequestSource, GpuSpecs, Modifiers, Pixels, PlatformAtlas, PlatformDisplay,
    PlatformFrameSignal, PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton,
    PromptLevel, RequestFrameOptions, ResizeEdge, Scene, Size, Tiling, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowControls, WindowDecorations,
    WindowHandover, WindowKind, WindowParams, WindowVisibility,
    layer_shell::{Anchor, LayerShellNotSupportedError},
    popup::PopupOptions,
    point, px, size,
};
use gpui_wgpu::{CompositorGpuHint, WgpuRenderer, WgpuSurfaceConfig, wgpu};

/// Crops the buffer to `source` (buffer pixels from the top left), or shows all of it.
fn set_viewport_source(viewport: &wp_viewport::WpViewport, source: Option<Size<DevicePixels>>) {
    match source {
        Some(size) => viewport.set_source(0.0, 0.0, size.width.0 as f64, size.height.0 as f64),
        None => viewport.set_source(-1.0, -1.0, -1.0, -1.0),
    }
}

#[derive(Default)]
pub(crate) struct Callbacks {
    request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    input: Option<Box<dyn FnMut(gpui::PlatformInput) -> gpui::DispatchEventResult>>,
    input_status_change: Option<Box<dyn FnMut()>>,
    active_status_change: Option<Box<dyn FnMut(bool)>>,
    visibility_change: Option<Box<dyn FnMut(WindowVisibility)>>,
    hover_status_change: Option<Box<dyn FnMut(bool)>>,
    pointer_removed: Option<Box<dyn FnMut()>>,
    resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    moved: Option<Box<dyn FnMut()>>,
    display_changed: Option<Box<dyn FnMut()>>,
    should_close: Option<Box<dyn FnMut() -> bool>>,
    close: Option<Box<dyn FnOnce()>>,
    appearance_changed: Option<Box<dyn FnMut()>>,
    button_layout_changed: Option<Box<dyn FnMut()>>,
    configure: Option<Box<dyn FnMut(gpui::Configure)>>,
}

/// How long a window keeps a swapchain that it has no use for: long enough that switching workspaces
/// back and forth does not remake it each time.
pub(crate) const UNUSED_SWAPCHAIN_LIFETIME: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy)]
struct RawWindow {
    window: *mut c_void,
    display: *mut c_void,
}

impl RawWindow {
    fn new(surface: &wl_surface::WlSurface) -> Self {
        Self {
            window: surface.id().as_ptr().cast::<c_void>(),
            display: surface
                .backend()
                .upgrade()
                .unwrap()
                .display_ptr()
                .cast::<c_void>(),
        }
    }
}

// Safety: The raw pointers in RawWindow point to Wayland surface/display
// which are valid for the window's lifetime. These are used only for
// passing to wgpu which needs Send+Sync for surface creation.
unsafe impl Send for RawWindow {}
unsafe impl Sync for RawWindow {}

impl rwh::HasWindowHandle for RawWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let window = NonNull::new(self.window).unwrap();
        let handle = rwh::WaylandWindowHandle::new(window);
        Ok(unsafe { rwh::WindowHandle::borrow_raw(handle.into()) })
    }
}
impl rwh::HasDisplayHandle for RawWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let display = NonNull::new(self.display).unwrap();
        let handle = rwh::WaylandDisplayHandle::new(display);
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(handle.into()) })
    }
}

/// Whether a window is the active one, and whether it has the keyboard, which input methods
/// follow. Mutter takes the keyboard away while it moves a window or shows the overview and leaves
/// the toplevel `activated`. Popups and layer surfaces have no such state and are active while
/// they have the keyboard.
#[derive(Default)]
struct Activity {
    activated: bool,
    keyboard: bool,
    /// The window reported itself active and no other window of the app did since.
    current: bool,
}

impl Activity {
    fn active(&self) -> bool {
        self.activated || self.keyboard
    }

    /// A configure's `activated` state. Returns the active state to report, if it changed.
    fn configured(&mut self, activated: bool) -> Option<bool> {
        let was = self.active();
        self.activated = activated;
        self.report(was)
    }

    /// The keyboard entered or left. Back in a window that stayed active while another window of
    /// the app had the keyboard (its dialog), entering reports again: that makes the window the
    /// app's active one.
    fn keyboard(&mut self, focus: bool) -> Option<bool> {
        let was = self.active() && (self.current || !focus);
        self.keyboard = focus;
        self.report(was)
    }

    fn report(&mut self, was: bool) -> Option<bool> {
        let active = self.active();
        if active == was {
            return None;
        }
        self.current = active;
        Some(active)
    }
}

#[cfg(test)]
mod activity_tests {
    use super::Activity;

    #[test]
    fn a_window_stays_active_while_a_move_holds_the_keyboard() {
        let mut window = Activity::default();
        assert_eq!(window.keyboard(true), Some(true));
        assert_eq!(window.configured(true), None);
        // The compositor starts the move, then ends it.
        assert_eq!(window.keyboard(false), None);
        assert!(window.active() && !window.keyboard);
        assert_eq!(window.keyboard(true), None);
    }

    #[test]
    fn a_window_reports_active_once_whichever_event_comes_first() {
        let mut window = Activity::default();
        assert_eq!(
            [window.configured(true), window.keyboard(true)],
            [Some(true), None]
        );
        let mut window = Activity::default();
        assert_eq!(
            [window.keyboard(true), window.configured(true)],
            [Some(true), None]
        );
    }

    #[test]
    fn a_window_reports_active_again_after_its_dialog() {
        let mut window = Activity::default();
        assert_eq!(
            [window.configured(true), window.keyboard(true)],
            [Some(true), None]
        );
        // The dialog takes the keyboard and Mutter leaves its parent activated.
        assert_eq!(window.keyboard(false), None);
        window.current = false;
        assert_eq!(
            [window.keyboard(true), window.configured(true)],
            [Some(true), None]
        );
    }

    #[test]
    fn a_window_goes_inactive_once_another_is_activated() {
        for keyboard_first in [true, false] {
            let mut window = Activity {
                activated: true,
                keyboard: true,
                current: true,
            };
            let reports = if keyboard_first {
                [window.keyboard(false), window.configured(false)]
            } else {
                [window.configured(false), window.keyboard(false)]
            };
            assert_eq!(reports, [None, Some(false)]);
        }
    }

    #[test]
    fn a_popup_is_active_with_the_keyboard() {
        let mut popup = Activity::default();
        assert_eq!(popup.keyboard(true), Some(true));
        assert_eq!(popup.keyboard(false), Some(false));
    }
}

/// Configures in arrival order. Each one's `gpui::Configure` is made when it arrives, against
/// what the window had committed then, so its place among the window's own resizes is fixed
/// there. Throttling interactive resizes to one per frame holds back only applying it; a newer
/// configure replaces a held one, whether it is held too or applies at once.
#[derive(Default)]
struct Configures {
    held: Option<(u32, InProgressConfigure)>,
    throttled: bool,
}

impl Configures {
    /// The configure's record, and the configure to apply now unless it is held.
    fn arrive(
        &mut self,
        serial: u32,
        mut configure: InProgressConfigure,
        (geometry, surface): (Size<Pixels>, Size<Pixels>),
        decorations: WindowDecorations,
    ) -> (gpui::Configure, Option<(u32, InProgressConfigure)>) {
        // The compositor does not repeat the decorations it sent with the configure this one replaces.
        let held = self.held.take().and_then(|(_, held)| held.decorations);
        configure.decorations = configure.decorations.or(held);
        let record = gpui::Configure {
            serial,
            size: configure.size,
            geometry,
            surface,
            decorations: match configure.decorations.unwrap_or(decorations) {
                WindowDecorations::Server => Decorations::Server,
                WindowDecorations::Client => Decorations::Client { tiling: configure.tiling },
            },
            maximized: configure.maximized,
            fullscreen: configure.fullscreen,
        };
        if configure.resizing && self.throttled {
            self.held = Some((serial, configure));
            return (record, None);
        }
        self.throttled = configure.resizing;
        (record, Some((serial, configure)))
    }

    /// At a frame: the held configure to apply now.
    fn frame(&mut self) -> Option<(u32, InProgressConfigure)> {
        let held = self.held.take();
        self.throttled = held.as_ref().is_some_and(|(_, c)| c.resizing);
        held
    }
}

#[cfg(test)]
mod floating_sizes_tests {
    use super::*;

    fn at(height: f32) -> Size<Pixels> {
        size(px(790.), px(height))
    }

    /// A window that had no titlebar, then got one.
    fn titled() -> FloatingSizes {
        let mut sizes = FloatingSizes::default();
        sizes.commit(px(0.), at(560.));
        sizes.commit(px(47.), at(607.));
        sizes
    }

    #[test]
    fn a_size_from_before_the_titlebar_came_or_went_keeps_the_content() {
        let mut sizes = titled();
        assert_eq!(sizes.configured(at(560.), px(47.), false), at(607.));
        assert_eq!(sizes.configured(at(560.), px(47.), false), at(607.));
        assert_eq!(sizes.configured(at(607.), px(47.), false), at(607.));
        sizes.commit(px(0.), at(560.));
        assert_eq!(sizes.configured(at(607.), px(0.), false), at(560.));
    }

    #[test]
    fn a_size_the_compositor_has_moved_on_from_is_a_new_one() {
        // It answered with the newer size.
        let mut sizes = titled();
        sizes.configured(at(607.), px(47.), false);
        assert_eq!(sizes.configured(at(560.), px(47.), false), at(560.));
        // It gave the window another size.
        for resizing in [false, true] {
            let mut sizes = titled();
            sizes.configured(at(650.), px(47.), resizing);
            sizes.commit(px(47.), at(650.));
            assert_eq!(sizes.configured(at(560.), px(47.), false), at(560.));
        }
        // It gave the window another size and took the titlebar with it.
        let mut sizes = titled();
        sizes.configured(at(650.), px(47.), false);
        sizes.commit(px(0.), at(603.));
        assert_eq!(sizes.configured(at(607.), px(0.), false), at(607.));
        // The window gave itself another size.
        let mut sizes = titled();
        sizes.commit(px(47.), at(700.));
        assert_eq!(sizes.configured(at(560.), px(47.), false), at(560.));
    }

    #[test]
    fn an_interactive_resize_sets_the_size_it_names() {
        assert_eq!(titled().configured(at(560.), px(47.), true), at(560.));
    }
}

#[cfg(test)]
mod configures_tests {
    use super::*;

    fn resizing(width: f32) -> InProgressConfigure {
        InProgressConfigure {
            size: Some(size(px(width), px(300.0))),
            fullscreen: false,
            maximized: false,
            resizing: true,
            visibility: WindowVisibility::Visible,
            tiling: Tiling::default(),
            decorations: None,
        }
    }

    #[test]
    fn every_configure_in_a_throttled_frame_is_recorded_in_order() {
        let mut configures = Configures::default();
        let committed = (size(px(400.0), px(300.0)), size(px(440.0), px(340.0)));
        let mut records = Vec::new();
        let mut applied = Vec::new();
        for (serial, width) in [(1, 500.0), (2, 600.0), (3, 700.0)] {
            let (record, now) = configures.arrive(serial, resizing(width), committed, WindowDecorations::Client);
            records.push((record.serial, record.size.map(|s| s.width)));
            applied.extend(now.map(|(serial, _)| serial));
        }
        assert_eq!(
            records,
            [(1, Some(px(500.0))), (2, Some(px(600.0))), (3, Some(px(700.0)))]
        );
        // The first applies at once; the newest of the rest waits for the frame.
        assert_eq!(applied, [1]);
        assert_eq!(configures.frame().map(|(serial, _)| serial), Some(3));
        assert_eq!(configures.frame().map(|(serial, _)| serial), None);
    }

    #[test]
    fn a_configure_applied_at_once_drops_the_held_ones() {
        let mut configures = Configures::default();
        let committed = (size(px(400.0), px(300.0)), size(px(440.0), px(340.0)));
        let mut applied = Vec::new();
        let mut done = resizing(700.0);
        done.resizing = false;
        for (serial, configure) in [(1, resizing(500.0)), (2, resizing(600.0)), (3, done)] {
            let (_, now) = configures.arrive(serial, configure, committed, WindowDecorations::Client);
            applied.extend(now.map(|(serial, _)| serial));
        }
        applied.extend(configures.frame().map(|(serial, _)| serial));
        assert_eq!(applied, [1, 3]);
    }

    #[test]
    fn a_configure_takes_the_decorations_of_the_held_one_it_replaces() {
        let mut configures = Configures::default();
        let committed = (size(px(400.0), px(300.0)), size(px(440.0), px(340.0)));
        let mut decorated = resizing(600.0);
        decorated.decorations = Some(WindowDecorations::Server);
        let mut records = Vec::new();
        for (serial, configure) in [(1, resizing(500.0)), (2, decorated), (3, resizing(700.0))] {
            let (record, _) = configures.arrive(serial, configure, committed, WindowDecorations::Client);
            records.push(matches!(record.decorations, Decorations::Server));
        }
        assert_eq!(records, [false, true, true]);
        let (serial, configure) = configures.frame().expect("the newest configure waits");
        assert_eq!((serial, configure.decorations), (3, Some(WindowDecorations::Server)));
    }

    #[test]
    fn a_held_configure_keeps_what_was_committed_when_it_arrived() {
        let mut configures = Configures::default();
        let before = (size(px(400.0), px(300.0)), size(px(440.0), px(340.0)));
        configures.arrive(1, resizing(500.0), before, WindowDecorations::Client);
        let (record, now) = configures.arrive(2, resizing(600.0), before, WindowDecorations::Client);
        assert!(now.is_none());
        // The window resizes itself before the frame applies configure 2; its record still
        // names the geometry committed when it arrived.
        assert_eq!((record.geometry, record.surface), before);
    }
}

#[derive(Clone, Copy, Debug)]
struct InProgressConfigure {
    size: Option<Size<Pixels>>,
    fullscreen: bool,
    maximized: bool,
    resizing: bool,
    visibility: WindowVisibility,
    tiling: Tiling,
    /// Who decorates the window from this configure on, when it says so.
    decorations: Option<WindowDecorations>,
}

/// The floating sizes a configure can still send back, with the height of the client titlebar each
/// was committed with, the oldest first. Only a titlebar that comes or goes adds one: any other
/// change of the size replaces them all.
#[derive(Default)]
struct FloatingSizes(Vec<(Pixels, Size<Pixels>)>);

impl FloatingSizes {
    fn commit(&mut self, titlebar: Pixels, geometry: Size<Pixels>) {
        if self.0.last().is_some_and(|(height, size)| *height == titlebar && *size != geometry) {
            self.0.clear();
        }
        self.0.retain(|(height, size)| *height != titlebar && *size != geometry);
        self.0.push((titlebar, geometry));
    }

    /// The geometry a floating configure of `size` means for a window whose titlebar is `titlebar`
    /// high. One that leaves the size alone sends back a size the window had, which can be from
    /// before the titlebar came or went; the compositor has seen that commit, so it sends no older
    /// one again. Any other size is the window's new one.
    fn configured(&mut self, mut size: Size<Pixels>, titlebar: Pixels, resizing: bool) -> Size<Pixels> {
        match self.0.iter().position(|(_, committed)| *committed == size) {
            Some(at) if !resizing => {
                self.0.drain(..at);
                size.height = (size.height + titlebar - self.0[0].0).max(px(1.));
            }
            _ => self.0 = vec![(titlebar, size)],
        }
        size
    }
}

pub struct WaylandWindowState {
    surface_state: WaylandSurfaceState,
    parent: Option<WaylandWindowStatePtr>,
    /// Child surfaces mapped to whether they block this window's input (dialogs
    /// block, popups don't). Children are closed before this window closes.
    children: FxHashMap<ObjectId, bool>,
    /// Toplevels that named this one as their parent before it was mapped; `None` once it is.
    /// wlroots gives such a child no parent, so each names it again at the first presentation.
    waiting_children: Option<Vec<xdg_toplevel::XdgToplevel>>,
    pub surface: wl_surface::WlSurface,
    app_id: Option<String>,
    appearance: WindowAppearance,
    kde_blur: Option<org_kde_kwin_blur::OrgKdeKwinBlur>,
    background_effects: Option<ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1>,
    /// Where the last frame's desktop backdrops are, in surface coordinates.
    backdrop_blur: Vec<(Bounds<i32>, Corners<Pixels>)>,
    viewport: Option<wp_viewport::WpViewport>,
    outputs: HashMap<ObjectId, Output>,
    display: Option<(ObjectId, Output)>,
    globals: Globals,
    /// Taken when the window is dropped. Its GPU objects use the Wayland connection, so they
    /// mustn't outlive the window, which a display mode switch relies on.
    renderer: Option<WgpuRenderer>,
    bounds: Bounds<Pixels>,
    scale: f32,
    input_handler: Option<PlatformInputHandler>,
    decorations: WindowDecorations,
    /// The compositor has said who decorates the window.
    decorations_configured: bool,
    /// Whether no configure has come since the window last asked for decorations. Only that makes a
    /// mode hold, and it need not name one that stays.
    decorations_awaited: bool,
    in_progress_decorations: Option<WindowDecorations>,
    background_appearance: WindowBackgroundAppearance,
    fullscreen: bool,
    maximized: bool,
    /// `Hidden` while the `xdg_toplevel` `suspended` state (xdg-shell v6) is set.
    visibility: WindowVisibility,
    /// Since when the window has been hidden without a break.
    hidden_since: Option<Instant>,
    /// See [`gpui::Window::set_prewarmed`].
    prewarmed: bool,
    /// When a window with a role presented last, while a timer waits to take its swapchain.
    drawn_at: Option<Instant>,
    tiling: Tiling,
    window_bounds: Bounds<Pixels>,
    client: WaylandClientStatePtr,
    handle: AnyWindowHandle,
    obstruction: Option<super::client::obstruction::dwerg_obstruction_v1::DwergObstructionV1>,
    obstructed: bool,
    activity: Activity,
    hovered: bool,
    redraw_requested: bool,
    presentation: PresentationState,
    pending_frame_callback: Option<wl_callback::WlCallback>,
    in_progress_configure: Option<InProgressConfigure>,
    /// A role's configures from before the window's first frame, until GPUI's queue is read that far.
    first_role_configures: Vec<(u32, InProgressConfigure)>,
    in_progress_activated: Option<bool>,
    /// Configures as they arrive. An interactive-resize configure that arrives before the frame
    /// for the previous one is held and acked when the next frame applies it, so the ack always
    /// goes out with a buffer of the acked size: acking it right away let the compositor draw the
    /// new window geometry around the old buffer for a frame.
    configures: Configures,
    /// The compositor's last configure had the `resizing` state: the renderer keeps an oversized
    /// surface and the viewport crops it, instead of a new swapchain per resize step.
    live_resize: bool,
    /// The crop last sent to the viewport, in buffer pixels; `None` while the buffer is the
    /// window's exact size.
    viewport_source: Option<Size<DevicePixels>>,
    last_presentation: Option<gpui::PresentationTime>,
    in_progress_window_controls: Option<WindowControls>,
    window_controls: WindowControls,
    client_inset: Option<Pixels>,
    takes_file_moves: bool,
    /// The window geometry and the surface size last committed, for `Configure`.
    committed: (Size<Pixels>, Size<Pixels>),
    client_titlebar_height: Pixels,
    floating_sizes: FloatingSizes,
    client_corner_radii: Corners<Pixels>,
    client_content_min: Option<Size<Pixels>>,
    fixed_size: bool,
    client_frame: Option<ClientFrame>,
    client_frame_surfaces: ClientFrameSurfaces,
    accesskit_adapter: Option<accesskit_unix::Adapter>,
}

pub enum WaylandSurfaceState {
    Xdg(WaylandXdgSurfaceState),
    LayerShell(WaylandLayerSurfaceState),
    Popup(WaylandPopupSurfaceState),
    Role(Box<dyn SurfaceRoleObject>),
}

impl WaylandSurfaceState {
    fn new(
        surface: &wl_surface::WlSurface,
        globals: &Globals,
        params: &WindowParams,
        parent: Option<WaylandWindowStatePtr>,
        popup_grab: Option<(u32, wl_seat::WlSeat)>,
        target_output: Option<wl_output::WlOutput>,
        client: &WaylandClientStatePtr,
        pointer_press: PointerPress,
    ) -> anyhow::Result<Self> {
        if let WindowKind::SurfaceRole(role) = &params.kind {
            let constructor = role
                .constructor()
                .downcast_ref::<SurfaceRoleConstructor>()
                .with_context(|| format!("surface role {:?} was not made for Wayland", role.name()))?;
            let object = constructor(SurfaceRoleContext {
                surface: surface.clone(),
                output: target_output,
                size: params.bounds.size,
                events: SurfaceRoleEvents::new(client.clone(), surface.id(), globals.executor.clone(), pointer_press),
            })
            .with_context(|| format!("surface role {:?}", role.name()))?;
            return Ok(WaylandSurfaceState::Role(object));
        }

        // For layer_shell windows, create a layer surface instead of an xdg surface
        if let WindowKind::LayerShell(options) = &params.kind {
            let Some(layer_shell) = globals.layer_shell.as_ref() else {
                return Err(LayerShellNotSupportedError.into());
            };

            let layer_surface = layer_shell.get_layer_surface(
                &surface,
                target_output.as_ref(),
                super::layer_shell::wayland_layer(options.layer),
                options.namespace.clone(),
                &globals.qh,
                surface.id(),
            );

            let width = f32::from(params.bounds.size.width);
            let height = f32::from(params.bounds.size.height);
            layer_surface.set_size(width as u32, height as u32);

            layer_surface.set_anchor(super::layer_shell::wayland_anchor(options.anchor));
            layer_surface.set_keyboard_interactivity(
                super::layer_shell::wayland_keyboard_interactivity(options.keyboard_interactivity),
            );

            if let Some(margin) = options.margin {
                layer_surface.set_margin(
                    f32::from(margin.0) as i32,
                    f32::from(margin.1) as i32,
                    f32::from(margin.2) as i32,
                    f32::from(margin.3) as i32,
                )
            }

            if let Some(exclusive_zone) = options.exclusive_zone {
                layer_surface.set_exclusive_zone(f32::from(exclusive_zone) as i32);
            }

            if let Some(exclusive_edge) = options.exclusive_edge {
                Self::apply_exclusive_edge(&layer_surface, options.anchor, exclusive_edge);
            }

            return Ok(WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState {
                layer_surface,
                anchor: options.anchor,
            }));
        }

        if let WindowKind::AnchoredPopup(options) = &params.kind {
            let Some(parent) = parent.as_ref() else {
                return Err(anyhow::anyhow!("popup parent window not found"));
            };

            let positioner = build_popup_positioner(
                globals,
                options,
                params.bounds.size,
                parent.window_geometry(),
            );

            let xdg_surface = globals
                .wm_base
                .get_xdg_surface(&surface, &globals.qh, surface.id());

            // A layer-shell parent takes a null xdg parent and is attached via the layer
            // surface, one with a role of the application's via that. Every other surface kind has
            // an xdg_surface to parent to directly.
            let xdg_popup = if let WaylandSurfaceState::Role(role) = &parent.state.borrow().surface_state {
                let xdg_popup = xdg_surface.get_popup(None, &positioner, &globals.qh, surface.id());
                if let Err(error) = role.adopt_popup(&xdg_popup) {
                    positioner.destroy();
                    xdg_popup.destroy();
                    xdg_surface.destroy();
                    return Err(error);
                }
                xdg_popup
            } else if let Some(parent_layer_surface) = parent.layer_surface() {
                let xdg_popup = xdg_surface.get_popup(None, &positioner, &globals.qh, surface.id());
                parent_layer_surface.get_popup(&xdg_popup);
                xdg_popup
            } else {
                xdg_surface.get_popup(
                    parent.xdg_surface().as_ref(),
                    &positioner,
                    &globals.qh,
                    surface.id(),
                )
            };
            positioner.destroy();

            if let Some((serial, seat)) = popup_grab {
                xdg_popup.grab(&seat, serial);
            }

            // Non-blocking: the parent keeps its input so it can dismiss the popup on
            // clicks in its own window.
            parent.add_child(surface.id(), false);

            return Ok(WaylandSurfaceState::Popup(WaylandPopupSurfaceState {
                xdg_surface,
                xdg_popup,
                options: options.clone(),
                next_reposition_token: Cell::new(0),
            }));
        }

        // All other WindowKinds result in a regular xdg surface
        let xdg_surface = globals
            .wm_base
            .get_xdg_surface(&surface, &globals.qh, surface.id());

        let toplevel = xdg_surface.get_toplevel(&globals.qh, surface.id());
        if let (Some(manager), Some(tag)) =
            (&globals.toplevel_tag, TOPLEVEL_TAG.lock().unwrap().clone())
        {
            manager.set_toplevel_tag(&toplevel, tag);
        }
        let xdg_parent = parent.as_ref().and_then(|w| w.toplevel());

        let child = params.kind == WindowKind::Floating || params.kind == WindowKind::Dialog;
        if child {
            toplevel.set_parent(xdg_parent.as_ref());
            if let Some(parent) = parent.as_ref()
                && let Some(waiting) = &mut parent.state.borrow_mut().waiting_children
            {
                waiting.push(toplevel.clone());
            }
        }

        // Before the first commit, so the compositor maps the window as the child it is (Hyprland
        // floats it centred over the parent). The import lives as long as the window: destroying
        // it ends the relationship.
        let imported = match (&params.foreign_parent, &globals.foreign_importer) {
            (Some(ForeignParent::Wayland(handle)), Some(importer)) if child => {
                let imported = importer.import_toplevel(handle.clone(), &globals.qh, ());
                imported.set_parent_of(surface);
                Some(imported)
            }
            _ => None,
        };

        let dialog = if params.kind == WindowKind::Dialog {
            let dialog = globals.dialog.as_ref().map(|dialog| {
                let xdg_dialog = dialog.get_xdg_dialog(&toplevel, &globals.qh, ());
                xdg_dialog.set_modal();
                xdg_dialog
            });

            if let Some(parent) = parent.as_ref() {
                parent.add_child(surface.id(), true);
            }

            dialog
        } else {
            None
        };

        if let Some(size) = params.window_min_size {
            toplevel.set_min_size(f32::from(size.width) as i32, f32::from(size.height) as i32);
        }

        // Attempt to set up window decorations based on the requested configuration. A popup and a
        // window without a titlebar have none, which is what a toplevel without the object gets.
        let decorated = params.kind != WindowKind::PopUp && params.titlebar.is_some();
        let decoration = globals
            .decoration_manager
            .as_ref()
            .filter(|_| decorated)
            .map(|decoration_manager| {
                decoration_manager.get_toplevel_decoration(&toplevel, &globals.qh, surface.id())
            });

        Ok(WaylandSurfaceState::Xdg(WaylandXdgSurfaceState {
            xdg_surface,
            toplevel,
            decoration,
            dialog,
            imported,
            exported: None,
        }))
    }
}

/// xdg-toplevel-tag for every toplevel opened from now on, so compositors can
/// match the client's windows in their rules.
static TOPLEVEL_TAG: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn set_toplevel_tag(tag: Option<String>) {
    *TOPLEVEL_TAG.lock().unwrap() = tag;
}

pub struct WaylandXdgSurfaceState {
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    dialog: Option<XdgDialogV1>,
    imported: Option<zxdg_imported_v2::ZxdgImportedV2>,
    /// Kept while the window is open: destroying it takes the handle back from who has it.
    exported: Option<(zxdg_exported_v2::ZxdgExportedV2, Shared<Receiver<String>>)>,
}

pub struct WaylandLayerSurfaceState {
    layer_surface: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    anchor: Anchor,
}

pub struct WaylandPopupSurfaceState {
    xdg_surface: xdg_surface::XdgSurface,
    xdg_popup: xdg_popup::XdgPopup,
    // Kept so the popup can be re-anchored via `xdg_popup.reposition` when resized.
    options: PopupOptions,
    next_reposition_token: Cell<u32>,
}

fn build_popup_positioner(
    globals: &Globals,
    options: &PopupOptions,
    size: Size<Pixels>,
    parent_geometry: Bounds<Pixels>,
) -> xdg_positioner::XdgPositioner {
    let positioner = globals.wm_base.create_positioner(&globals.qh, ());
    // A zero or negative size is a protocol error.
    positioner.set_size(
        f32::from(size.width).max(1.0) as i32,
        f32::from(size.height).max(1.0) as i32,
    );

    // The protocol wants the anchor rect relative to the parent's window geometry, while
    // `options.anchor_rect` is in gpui window coordinates (surface-local). A rect extending
    // outside the geometry or with a zero size is a protocol error, so translate, then clamp
    // to at least one pixel inside the geometry, pulling the origin inward at the edges.
    let anchor_rect = Bounds {
        origin: options.anchor_rect.origin - parent_geometry.origin,
        size: options.anchor_rect.size,
    };
    let one = Point::new(px(1.0), px(1.0));
    let geometry_bottom_right: Point<Pixels> = parent_geometry.size.into();
    let top_left = anchor_rect
        .origin
        .min(&(geometry_bottom_right - one))
        .max(&Point::default());
    let bottom_right = anchor_rect
        .bottom_right()
        .min(&geometry_bottom_right)
        .max(&(top_left + one));
    let anchor_rect = Bounds::from_corners(top_left, bottom_right);
    positioner.set_anchor_rect(
        f32::from(anchor_rect.origin.x) as i32,
        f32::from(anchor_rect.origin.y) as i32,
        f32::from(anchor_rect.size.width) as i32,
        f32::from(anchor_rect.size.height) as i32,
    );

    positioner.set_anchor(super::popup::wayland_anchor(options.anchor));
    positioner.set_gravity(super::popup::wayland_gravity(options.gravity));
    positioner.set_constraint_adjustment(super::popup::wayland_constraint_adjustment(
        options.constraint_adjustment,
    ));
    positioner.set_offset(
        f32::from(options.offset.x) as i32,
        f32::from(options.offset.y) as i32,
    );
    positioner
}

impl WaylandSurfaceState {
    fn ack_configure(&self, serial: u32) {
        match self {
            WaylandSurfaceState::Xdg(WaylandXdgSurfaceState { xdg_surface, .. }) => {
                xdg_surface.ack_configure(serial);
            }
            WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState { layer_surface, .. }) => {
                layer_surface.ack_configure(serial);
            }
            WaylandSurfaceState::Popup(WaylandPopupSurfaceState { xdg_surface, .. }) => {
                xdg_surface.ack_configure(serial);
            }
            WaylandSurfaceState::Role(role) => role.ack_configure(serial),
        }
    }

    fn decoration(&self) -> Option<&zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1> {
        if let WaylandSurfaceState::Xdg(WaylandXdgSurfaceState { decoration, .. }) = self {
            decoration.as_ref()
        } else {
            None
        }
    }

    fn toplevel(&self) -> Option<&xdg_toplevel::XdgToplevel> {
        if let WaylandSurfaceState::Xdg(WaylandXdgSurfaceState { toplevel, .. }) = self {
            Some(toplevel)
        } else {
            None
        }
    }

    fn xdg_surface(&self) -> Option<&xdg_surface::XdgSurface> {
        match self {
            WaylandSurfaceState::Xdg(WaylandXdgSurfaceState { xdg_surface, .. }) => {
                Some(xdg_surface)
            }
            WaylandSurfaceState::Popup(WaylandPopupSurfaceState { xdg_surface, .. }) => {
                Some(xdg_surface)
            }
            WaylandSurfaceState::LayerShell(_) | WaylandSurfaceState::Role(_) => None,
        }
    }

    fn layer_surface(&self) -> Option<&zwlr_layer_surface_v1::ZwlrLayerSurfaceV1> {
        if let WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState { layer_surface, .. }) =
            self
        {
            Some(layer_surface)
        } else {
            None
        }
    }

    fn set_geometry(&self, x: i32, y: i32, width: i32, height: i32) {
        match self {
            WaylandSurfaceState::Xdg(WaylandXdgSurfaceState { xdg_surface, .. }) => {
                xdg_surface.set_window_geometry(x, y, width, height);
            }
            WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState { layer_surface, .. }) => {
                // cannot set window position of a layer surface
                layer_surface.set_size(width as u32, height as u32);
            }
            WaylandSurfaceState::Popup(WaylandPopupSurfaceState { xdg_surface, .. }) => {
                xdg_surface.set_window_geometry(x, y, width, height);
            }
            WaylandSurfaceState::Role(role) => role.set_size(size(px(width as f32), px(height as f32))),
        }
    }

    // Re-anchors a mapped popup at a new size via `xdg_popup.reposition`. Repositioning an
    // unmapped popup (before the first configure) is a protocol error.
    fn reposition_popup(
        &self,
        globals: &Globals,
        size: Size<Pixels>,
        parent_geometry: Bounds<Pixels>,
    ) {
        if let WaylandSurfaceState::Popup(WaylandPopupSurfaceState {
            xdg_popup,
            options,
            next_reposition_token,
            ..
        }) = self
            && xdg_popup.version() >= xdg_popup::REQ_REPOSITION_SINCE
        {
            let token = next_reposition_token.get();
            next_reposition_token.set(token.wrapping_add(1));

            let positioner = build_popup_positioner(globals, options, size, parent_geometry);
            xdg_popup.reposition(&positioner, token);
            positioner.destroy();
        }
    }

    fn set_exclusive_zone(&self, zone: i32) -> bool {
        if let WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState { layer_surface, .. }) =
            self
        {
            layer_surface.set_exclusive_zone(zone);
            true
        } else {
            false
        }
    }

    /// An exclusive edge must be a single edge that the surface is anchored to,
    /// otherwise the compositor raises a fatal `invalid_exclusive_edge` protocol
    /// error. An invalid edge is logged and ignored. Returns whether it applied.
    fn apply_exclusive_edge(
        layer_surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        anchor: Anchor,
        edge: Anchor,
    ) -> bool {
        if edge.bits().count_ones() == 1 && anchor.contains(edge) {
            layer_surface.set_exclusive_edge(super::layer_shell::wayland_anchor(edge));
            true
        } else {
            log::warn!(
                "ignoring exclusive edge {edge:?}: must be a single edge of the surface anchor {anchor:?}"
            );
            false
        }
    }

    fn set_exclusive_edge(&self, edge: Anchor) -> bool {
        if let WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState {
            layer_surface,
            anchor,
            ..
        }) = self
        {
            Self::apply_exclusive_edge(layer_surface, *anchor, edge)
        } else {
            false
        }
    }

    fn destroy(&mut self) {
        match self {
            WaylandSurfaceState::Xdg(WaylandXdgSurfaceState {
                xdg_surface,
                toplevel,
                decoration: _decoration,
                dialog,
                imported,
                exported,
            }) => {
                // drop the dialog before toplevel so compositor can explicitly unapply it's effects
                if let Some(dialog) = dialog {
                    dialog.destroy();
                }
                if let Some(imported) = imported {
                    imported.destroy();
                }
                if let Some((exported, _)) = exported {
                    exported.destroy();
                }

                // The role object (toplevel) must always be destroyed before the xdg_surface.
                // See https://wayland.app/protocols/xdg-shell#xdg_surface:request:destroy
                toplevel.destroy();
                xdg_surface.destroy();
            }
            WaylandSurfaceState::LayerShell(WaylandLayerSurfaceState { layer_surface, .. }) => {
                layer_surface.destroy();
            }
            WaylandSurfaceState::Popup(WaylandPopupSurfaceState {
                xdg_surface,
                xdg_popup,
                ..
            }) => {
                // Role object before its xdg_surface, as with the toplevel above.
                xdg_popup.destroy();
                xdg_surface.destroy();
            }
            WaylandSurfaceState::Role(role) => role.destroy(),
        }
    }
}

#[derive(Clone)]
pub struct WaylandWindowStatePtr {
    state: Rc<RefCell<WaylandWindowState>>,
    callbacks: Rc<RefCell<Callbacks>>,
    frame_loop: Rc<Cell<FrameLoop>>,
    frame_ping: Ping,
    scheduled_frame_at: Rc<Cell<Option<Instant>>>,
}

impl WaylandWindowState {
    /// Whether the viewport can crop an oversized buffer: buffer pixels are device pixels only
    /// with fractional scaling, which leaves the buffer scale at 1.
    fn can_crop(&self) -> bool {
        self.viewport.is_some()
            && self.globals.fractional_scale_manager.is_some()
            && self.surface.version() >= wl_surface::EVT_PREFERRED_BUFFER_SCALE_SINCE
    }

    pub(crate) fn new(
        handle: AnyWindowHandle,
        surface: wl_surface::WlSurface,
        surface_state: WaylandSurfaceState,
        appearance: WindowAppearance,
        viewport: Option<wp_viewport::WpViewport>,
        client: WaylandClientStatePtr,
        globals: Globals,
        gpu_context: gpui_wgpu::GpuContext,
        compositor_gpu: Option<CompositorGpuHint>,
        options: WindowParams,
        parent: Option<WaylandWindowStatePtr>,
    ) -> anyhow::Result<Self> {
        let renderer = {
            let raw_window = RawWindow::new(&surface);
            let config = WgpuSurfaceConfig {
                size: Size {
                    width: DevicePixels(f32::from(options.bounds.size.width) as i32),
                    height: DevicePixels(f32::from(options.bounds.size.height) as i32),
                },
                transparent: true,
                // Prefer Mailbox to avoid blocking. Falls back to FIFO if Mailbox is unsupported.
                preferred_present_mode: Some(wgpu::PresentMode::Mailbox),
            };
            WgpuRenderer::new(gpu_context, &raw_window, config, compositor_gpu)?
        };

        if let WaylandSurfaceState::Xdg(ref xdg_state) = surface_state {
            if let Some(title) = options.titlebar.and_then(|titlebar| titlebar.title) {
                xdg_state.toplevel.set_title(title.to_string());
            }

            if let Some(app_id) = options.app_id.as_ref() {
                xdg_state.toplevel.set_app_id(app_id.clone());
            }

            // Set max window size based on the GPU's maximum texture dimension.
            // This prevents the window from being resized larger than what the GPU can render.
            let max_texture_size = renderer.max_texture_size() as i32;
            if options.is_resizable {
                xdg_state
                    .toplevel
                    .set_max_size(max_texture_size, max_texture_size);
            } else {
                // A fixed size hint (min == max) is how a client asks a tiling compositor
                // for exactly this size; Hyprland maps such windows floating.
                let w = f32::from(options.bounds.size.width) as i32;
                let h = f32::from(options.bounds.size.height) as i32;
                xdg_state.toplevel.set_min_size(w, h);
                xdg_state.toplevel.set_max_size(w, h);
            }
        }

        Ok(Self {
            surface_state,
            parent,
            children: FxHashMap::default(),
            surface,
            app_id: options.app_id,
            kde_blur: None,
            background_effects: None,
            backdrop_blur: Vec::new(),
            viewport,
            globals,
            outputs: HashMap::default(),
            display: None,
            renderer: Some(renderer),
            bounds: options.bounds,
            scale: 1.0,
            input_handler: None,
            decorations: WindowDecorations::Client,
            decorations_configured: false,
            decorations_awaited: false,
            in_progress_decorations: None,
            background_appearance: WindowBackgroundAppearance::Opaque,
            fullscreen: false,
            maximized: false,
            visibility: WindowVisibility::Visible,
            hidden_since: None,
            prewarmed: false,
            drawn_at: None,
            tiling: Tiling::default(),
            window_bounds: options.bounds,
            in_progress_configure: None,
            first_role_configures: Vec::new(),
            in_progress_activated: None,
            configures: Configures::default(),
            live_resize: false,
            viewport_source: None,
            waiting_children: Some(Vec::new()),
            last_presentation: None,
            client,
            appearance,
            handle,
            obstruction: None,
            obstructed: false,
            activity: Activity::default(),
            hovered: false,
            redraw_requested: false,
            presentation: PresentationState::Unpresented,
            pending_frame_callback: None,
            in_progress_window_controls: None,
            window_controls: WindowControls::default(),
            client_inset: None,
            takes_file_moves: false,
            committed: (Size::default(), Size::default()),
            client_titlebar_height: px(0.),
            floating_sizes: FloatingSizes::default(),
            client_corner_radii: Corners::default(),
            client_content_min: if options.is_resizable {
                options.window_min_size
            } else {
                Some(options.bounds.size)
            },
            fixed_size: !options.is_resizable,
            client_frame: None,
            client_frame_surfaces: ClientFrameSurfaces::default(),
            accesskit_adapter: None,
        })
    }

    /// Whether the window waits to be visible before it draws again: it is hidden and has no
    /// swapchain, before its first frame or after `release_hidden_swapchain`. One that had none
    /// because it was at rest draws for as long as any other after it was hidden.
    fn is_dormant(&self) -> bool {
        self.visibility == WindowVisibility::Hidden
            && !self.prewarmed
            && self.can_go_without_buffer()
            && (!self.presentation.has_presented()
                || self
                    .hidden_since
                    .is_some_and(|since| since.elapsed() >= UNUSED_SWAPCHAIN_LIFETIME))
            && self
                .renderer
                .as_ref()
                .is_some_and(|renderer| !renderer.has_swapchain())
    }

    /// A toplevel is not mapped until its first buffer, and may say it is suspended before that.
    /// A role's protocol says itself what a surface without a buffer is.
    fn can_go_without_buffer(&self) -> bool {
        self.presentation.has_presented() || matches!(self.surface_state, WaylandSurfaceState::Role(_))
    }

    pub fn is_transparent(&self) -> bool {
        self.decorations == WindowDecorations::Client
            || self.background_appearance != WindowBackgroundAppearance::Opaque
    }

    fn update_subpixel_layout(&mut self) {
        use wayland_client::protocol::wl_output::Subpixel;
        let is_bgr = self
            .display
            .as_ref()
            .and_then(|(_, output)| output.subpixel)
            .is_some_and(|s| s == Subpixel::HorizontalBgr);
        if let Some(renderer) = &mut self.renderer {
            renderer.set_subpixel_layout(is_bgr);
        }
    }

    pub fn primary_output_scale(&mut self) -> i32 {
        let mut scale = 1;
        // Keep the display the surface last left only while it is on no
        // other output.
        let mut current_output = self
            .display
            .take()
            .filter(|(id, _)| self.outputs.is_empty() || self.outputs.contains_key(id));
        for (id, output) in self.outputs.iter() {
            if let Some((_, output_data)) = &current_output {
                if output.scale > output_data.scale {
                    current_output = Some((id.clone(), output.clone()));
                }
            } else {
                current_output = Some((id.clone(), output.clone()));
            }
            scale = scale.max(output.scale);
        }
        self.display = current_output;
        scale
    }

    fn update_geometry(&mut self) {
        let window_geometry = inset_by_tiling(
            self.bounds.map_origin(|_| px(0.0)),
            self.inset(),
            self.tiling,
        )
        .map(|v| f32::from(v) as i32)
        .map_size(|v| if v <= 0 { 1 } else { v });

        // The compositor may answer a role's request for a size with a configure, so repeating a
        // configure's size back to it would never end.
        if !matches!(self.surface_state, WaylandSurfaceState::Role(_)) {
            self.surface_state.set_geometry(
                window_geometry.origin.x,
                window_geometry.origin.y,
                window_geometry.size.width,
                window_geometry.size.height,
            );
        }
        self.commit_size((window_geometry.size.map(|v| px(v as f32)), self.bounds.size));
    }

    fn commit_size(&mut self, committed: (Size<Pixels>, Size<Pixels>)) {
        self.committed = committed;
        if !self.tiling.is_tiled() && !self.maximized && !self.fullscreen {
            self.floating_sizes.commit(self.client_titlebar_height, committed.0);
        }
    }

    pub fn inset(&self) -> Pixels {
        match self.decorations {
            WindowDecorations::Server => px(0.0),
            WindowDecorations::Client => self.client_inset.unwrap_or(px(0.0)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentationState {
    Unpresented,
    Presented,
    RetryBeforeFirstPresent,
    RetryAfterPresent,
}

impl PresentationState {
    fn requires_presentation(self) -> bool {
        matches!(
            self,
            Self::RetryBeforeFirstPresent | Self::RetryAfterPresent
        )
    }

    fn has_presented(self) -> bool {
        matches!(self, Self::Presented | Self::RetryAfterPresent)
    }

    /// The state once a failed frame needs no retry.
    fn settled(self) -> Self {
        if self.has_presented() {
            Self::Presented
        } else {
            Self::Unpresented
        }
    }

    fn failed(self) -> Self {
        match self {
            Self::Unpresented | Self::RetryBeforeFirstPresent => Self::RetryBeforeFirstPresent,
            Self::Presented | Self::RetryAfterPresent => Self::RetryAfterPresent,
        }
    }
}

#[cfg(test)]
mod presentation_state_tests {
    use super::PresentationState;

    #[test]
    fn failure_tracks_whether_the_surface_has_presented() {
        assert_eq!(
            PresentationState::Unpresented.failed(),
            PresentationState::RetryBeforeFirstPresent
        );
        assert_eq!(
            PresentationState::RetryBeforeFirstPresent.failed(),
            PresentationState::RetryBeforeFirstPresent
        );
        assert_eq!(
            PresentationState::Presented.failed(),
            PresentationState::RetryAfterPresent
        );
        assert_eq!(
            PresentationState::RetryAfterPresent.failed(),
            PresentationState::RetryAfterPresent
        );
    }

    #[test]
    fn settling_drops_the_retry_and_keeps_whether_the_surface_has_presented() {
        for (state, settled) in [
            (PresentationState::Unpresented, PresentationState::Unpresented),
            (PresentationState::RetryBeforeFirstPresent, PresentationState::Unpresented),
            (PresentationState::Presented, PresentationState::Presented),
            (PresentationState::RetryAfterPresent, PresentationState::Presented),
        ] {
            assert_eq!(state.settled(), settled);
        }
    }

    #[test]
    fn only_retry_states_require_presentation() {
        assert!(!PresentationState::Unpresented.requires_presentation());
        assert!(!PresentationState::Presented.requires_presentation());
        assert!(PresentationState::RetryBeforeFirstPresent.requires_presentation());
        assert!(PresentationState::RetryAfterPresent.requires_presentation());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameLoop {
    Unconfigured,
    Ticking,
    RescheduleRequested,
    PresentationFailed,
    AwaitingCallback,
    Scheduled,
    RetryScheduled,
    Parked,
}

pub(crate) struct WaylandWindow(pub WaylandWindowStatePtr);
pub enum ImeInput {
    InsertText(String),
    /// With the selection in it, in UTF-16 from its start, or the caret behind it.
    SetMarkedText(String, Option<Range<usize>>),
    UnmarkText,
    DeleteText,
    /// See `InputHandler::replace_surrounding_text`.
    ReplaceSurroundingText {
        before: u32,
        after: u32,
        text: Option<String>,
    },
}

impl Drop for WaylandWindow {
    fn drop(&mut self) {
        self.0.frame_loop.set(FrameLoop::Parked);

        let mut state = self.0.state.borrow_mut();
        let surface_id = state.surface.id();

        if let Some(parent) = state.parent.as_ref() {
            parent.state.borrow_mut().children.remove(&surface_id);
        }

        let client = state.client.clone();

        state.renderer.take();

        // Destroy blur first, this has no dependencies.
        if let Some(blur) = &state.kde_blur {
            blur.release();
        }

        // Destroy background effects, this has no dependencies.
        if let Some(background_effects) = &state.background_effects {
            background_effects.destroy();
        }

        // Decorations must be destroyed before the xdg state.
        // See https://wayland.app/protocols/xdg-decoration-unstable-v1#zxdg_toplevel_decoration_v1
        if let Some(decoration) = &state.surface_state.decoration() {
            decoration.destroy();
        }

        // Surface state might contain xdg_toplevel/xdg_surface which can be destroyed now that
        // decorations are gone. layer_surface has no dependencies.
        state.surface_state.destroy();

        // The frame's subsurfaces are roles on the wl_surface.
        state.client_frame_surfaces = ClientFrameSurfaces::default();

        // Viewport must be destroyed before the wl_surface.
        // See https://wayland.app/protocols/viewporter#wp_viewport
        if let Some(viewport) = &state.viewport {
            viewport.destroy();
        }

        // The wl_surface itself should always be destroyed last.
        if let Some(watch) = state.obstruction.take() {
            watch.destroy();
        }
        state.surface.destroy();

        client.drop_window(&surface_id);
        let state_ptr = self.0.clone();
        state
            .globals
            .executor
            .spawn(async move {
                state_ptr.close();
            })
            .detach();
        drop(state);
    }
}

impl WaylandWindow {
    fn borrow(&self) -> Ref<'_, WaylandWindowState> {
        self.0.state.borrow()
    }

    fn borrow_mut(&self) -> RefMut<'_, WaylandWindowState> {
        self.0.state.borrow_mut()
    }

    pub fn new(
        handle: AnyWindowHandle,
        globals: Globals,
        gpu_context: gpui_wgpu::GpuContext,
        compositor_gpu: Option<CompositorGpuHint>,
        client: WaylandClientStatePtr,
        params: WindowParams,
        appearance: WindowAppearance,
        parent: Option<WaylandWindowStatePtr>,
        popup_grab: Option<(u32, wl_seat::WlSeat)>,
        target_output: Option<wl_output::WlOutput>,
        pointer_press: PointerPress,
    ) -> anyhow::Result<(Self, ObjectId)> {
        let surface = globals.compositor.create_surface(&globals.qh, ());
        let surface_state = WaylandSurfaceState::new(
            &surface,
            &globals,
            &params,
            parent.clone(),
            popup_grab,
            target_output,
            &client,
            pointer_press,
        )
        .inspect_err(|_| surface.destroy())?;

        if let Some(fractional_scale_manager) = globals.fractional_scale_manager.as_ref() {
            fractional_scale_manager.get_fractional_scale(&surface, &globals.qh, surface.id());
        }

        let viewport = globals
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, &globals.qh, ()));

        let frame_ping = globals.frame_ping.clone();
        let this = Self(WaylandWindowStatePtr {
            state: Rc::new(RefCell::new(WaylandWindowState::new(
                handle,
                surface.clone(),
                surface_state,
                appearance,
                viewport,
                client,
                globals,
                gpu_context,
                compositor_gpu,
                params,
                parent,
            )?)),
            callbacks: Rc::new(RefCell::new(Callbacks::default())),
            frame_loop: Rc::new(Cell::new(FrameLoop::Unconfigured)),
            frame_ping,
            scheduled_frame_at: Rc::new(Cell::new(None)),
        });

        // Kick things off
        surface.commit();

        Ok((this, surface.id()))
    }
}

impl WaylandWindowStatePtr {
    pub fn handle(&self) -> AnyWindowHandle {
        self.state.borrow().handle
    }

    pub fn surface(&self) -> wl_surface::WlSurface {
        self.state.borrow().surface.clone()
    }

    pub fn toplevel(&self) -> Option<xdg_toplevel::XdgToplevel> {
        self.state.borrow().surface_state.toplevel().cloned()
    }

    /// The `xdg_surface` backing this window, if it has one. Used to anchor child popups.
    pub fn xdg_surface(&self) -> Option<xdg_surface::XdgSurface> {
        self.state.borrow().surface_state.xdg_surface().cloned()
    }

    /// The layer-shell surface backing this window, if it is one. Used to anchor child popups.
    pub fn layer_surface(&self) -> Option<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1> {
        self.state.borrow().surface_state.layer_surface().cloned()
    }

    /// This window's xdg window geometry in surface-local coordinates. Child popup anchor
    /// rectangles are relative to it, while gpui coordinates are surface-local.
    pub fn window_geometry(&self) -> Bounds<Pixels> {
        let state = self.state.borrow();
        inset_by_tiling(
            state.bounds.map_origin(|_| px(0.0)),
            state.inset(),
            state.tiling,
        )
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }

    pub fn add_child(&self, child: ObjectId, blocking: bool) {
        let mut state = self.state.borrow_mut();
        state.children.insert(child, blocking);
    }

    /// The edge a press on the window's frame resizes, `at` in the coordinates of `surface`;
    /// `None` when the surface is not one of the frame's.
    pub fn frame_edge(&self, surface: &ObjectId, at: Point<Pixels>) -> Option<Option<ResizeEdge>> {
        let edge = self.state.borrow().client_frame_surfaces.edge(surface, at)?;
        Some(edge.filter(|_| !self.is_blocked()))
    }

    /// Where the frame's `surface` starts, in the window's coordinates; `None` when it is not one
    /// of the frame's.
    pub fn frame_origin(&self, surface: &ObjectId) -> Option<Point<Pixels>> {
        self.state.borrow().client_frame_surfaces.origin(surface)
    }

    pub fn takes_file_moves(&self) -> bool {
        self.state.borrow().takes_file_moves
    }

    pub fn is_blocked(&self) -> bool {
        let state = self.state.borrow();
        state.children.values().any(|&blocking| blocking)
    }

    pub fn frame(&self, signal_at: Option<Instant>, signal_source: FrameRequestSource) {
        self.frame_loop.set(FrameLoop::Ticking);
        let mut state = self.state.borrow_mut();
        if let Some((serial, configure)) = state.configures.frame() {
            drop(state);
            self.apply_configure(serial, configure);
            state = self.state.borrow_mut();
        }
        // GPUI may throttle this tick without calling draw, so leave the request
        // latched until a draw actually reaches the renderer.
        let force_render = state.redraw_requested;
        let require_presentation = state.presentation.requires_presentation();
        drop(state);

        let mut callbacks = self.callbacks.borrow_mut();
        let Some(request_frame_callback) = callbacks.request_frame.as_mut() else {
            self.frame_loop.set(FrameLoop::Parked);
            return;
        };
        request_frame_callback(RequestFrameOptions {
            force_render,
            require_presentation,
            signal_at,
            signal_source,
        });
        self.update_ime_enabled();
        drop(callbacks);

        self.complete_frame();
    }

    fn complete_frame(&self) {
        let mut state = self.state.borrow_mut();

        let frame_loop = self.frame_loop.get();
        if frame_loop == FrameLoop::AwaitingCallback {
            return;
        }

        if state.presentation.requires_presentation() {
            // Before the first present, or when throttling skipped draw, a
            // callback may never arrive. Otherwise let the compositor pace
            // retries so an occluded window does not keep polling.
            if frame_loop == FrameLoop::PresentationFailed
                && state.presentation == PresentationState::RetryAfterPresent
            {
                if state.pending_frame_callback.is_none() {
                    let callback = state.surface.frame(&state.globals.qh, state.surface.id());
                    state.pending_frame_callback = Some(callback);
                }
                state.surface.commit();
                self.frame_loop.set(FrameLoop::AwaitingCallback);
                return;
            }

            self.frame_loop.set(FrameLoop::RetryScheduled);
            let surface_id = state.surface.id();
            let client = state.client.clone();
            drop(state);
            client.schedule_frame_retry(&surface_id);
            return;
        }

        if frame_loop == FrameLoop::RescheduleRequested || state.redraw_requested {
            self.frame_loop.set(FrameLoop::RetryScheduled);
            let surface_id = state.surface.id();
            let client = state.client.clone();
            drop(state);
            client.schedule_frame_retry(&surface_id);
            return;
        }

        self.frame_loop.set(FrameLoop::Parked);
    }

    pub fn frame_callback_fired(&self, signal_at: Option<Instant>) {
        // Another wl_surface commit may have carried this callback while a retry
        // timer owned the render-loop wakeup.
        self.state.borrow_mut().pending_frame_callback = None;
        if self.frame_loop.get() == FrameLoop::AwaitingCallback {
            self.frame(signal_at, FrameRequestSource::NativeCallback);
        }
    }

    pub fn scheduled_frame_fired(&self) {
        if self.frame_loop.get() == FrameLoop::Scheduled {
            self.frame(
                self.scheduled_frame_at.take(),
                FrameRequestSource::LocalSchedule,
            );
        }
    }

    pub fn retry_timer_fired(&self, signal_at: Instant) {
        if self.frame_loop.get() == FrameLoop::RetryScheduled {
            self.frame(
                PlatformFrameSignal::capture(|| signal_at),
                FrameRequestSource::LocalSchedule,
            );
        }
    }

    pub fn is_configured(&self) -> bool {
        self.frame_loop.get() != FrameLoop::Unconfigured
    }

    pub fn schedule_frame(&self) {
        if self.state.borrow().is_dormant() {
            return;
        }
        match self.frame_loop.get() {
            FrameLoop::Parked => {
                self.frame_loop.set(FrameLoop::Scheduled);
                self.scheduled_frame_at
                    .set(PlatformFrameSignal::capture(Instant::now));
                self.frame_ping.ping();
            }
            FrameLoop::Ticking => {
                self.frame_loop.set(FrameLoop::RescheduleRequested);
            }
            // A wake is already armed: a ping or retry timer is in flight, or a
            // presented buffer guarantees a compositor frame callback.
            _ => {}
        }
    }

    fn request_redraw(&self) {
        self.state.borrow_mut().redraw_requested = true;
        self.schedule_frame();
    }

    /// The field that has the input.
    pub fn input_field(&self) -> Option<FocusId> {
        let state = self.state.borrow();
        state.input_handler.as_ref().and_then(|handler| handler.focus_id())
    }

    pub fn update_ime_enabled(&self) {
        let mut state = self.state.borrow_mut();
        if !state.activity.keyboard {
            return;
        }
        let client = state.client.clone();
        let ime_enabled = if let Some(mut input_handler) = state.input_handler.take() {
            drop(state);
            // The focus can be in another field than the one that was drawn last.
            let accepts_text_input = input_handler.query_accepts_focused_text_input();
            self.state.borrow_mut().input_handler = Some(input_handler);
            accepts_text_input
        } else {
            drop(state);
            false
        };
        // Another field is enabled anew, so that it hears nothing of what was meant for the last one.
        let field = self.input_field();
        if Some(ime_enabled) == client.ime_enabled() && (!ime_enabled || field == client.ime_field())
        {
            return;
        }

        if ime_enabled {
            client.enable_ime(field);
        } else {
            client.disable_ime();
        }
    }

    pub fn handle_xdg_surface_event(&self, event: xdg_surface::Event) {
        if let xdg_surface::Event::Configure { serial } = event {
            {
                let mut state = self.state.borrow_mut();
                if let Some(window_controls) = state.in_progress_window_controls.take() {
                    state.window_controls = window_controls;

                    drop(state);
                    let mut callbacks = self.callbacks.borrow_mut();
                    if let Some(appearance_changed) = callbacks.appearance_changed.as_mut() {
                        appearance_changed();
                    }
                }
            }
            let (record, now) = {
                let mut state = self.state.borrow_mut();
                let mut configure = state.in_progress_configure.take().unwrap_or(InProgressConfigure {
                    size: None,
                    fullscreen: state.fullscreen,
                    maximized: state.maximized,
                    resizing: false,
                    visibility: state.visibility,
                    tiling: state.tiling,
                    decorations: None,
                });
                configure.decorations = state.in_progress_decorations.take();
                let (committed, decorations) = (state.committed, state.decorations);
                state.configures.arrive(serial, configure, committed, decorations)
            };
            let callback = self.callbacks.borrow_mut().configure.take();
            if let Some(mut fun) = callback {
                fun(record);
                let mut callbacks = self.callbacks.borrow_mut();
                if callbacks.configure.is_none() {
                    callbacks.configure = Some(fun);
                }
            }
            if let Some((serial, configure)) = now
                && !self.keep_first_role_configure(serial, configure)
            {
                self.apply_configure(serial, configure);
            }
            let activated = self.state.borrow_mut().in_progress_activated.take();
            if let Some(activated) = activated {
                self.report_active(|activity| activity.configured(activated));
            }
        }
    }

    fn apply_configure(&self, serial: u32, mut configure: InProgressConfigure) {
        {
            let mut state = self.state.borrow_mut();
            let got_unmaximized = state.maximized && !configure.maximized;
            state.fullscreen = configure.fullscreen;
            state.maximized = configure.maximized;
            state.tiling = configure.tiling;
            let mut redecorated = configure.decorations.is_some();
            if let Some(decorations) = configure.decorations {
                state.decorations = decorations;
                state.decorations_configured = true;
            }
            redecorated |= std::mem::take(&mut state.decorations_awaited);
            if !configure.fullscreen && !configure.maximized {
                configure.size = if got_unmaximized {
                    Some(state.window_bounds.size)
                } else {
                    // An interactive resize sets the window's size, whatever size it had before.
                    let size = configure.size.map(|size| {
                        if state.tiling.is_tiled() {
                            return size;
                        }
                        let titlebar = state.client_titlebar_height;
                        state.floating_sizes.configured(size, titlebar, configure.resizing)
                    });
                    compute_outer_size(state.inset(), size, state.tiling)
                };
                if let Some(size) = configure.size {
                    state.window_bounds = Bounds {
                        origin: Point::default(),
                        size,
                    };
                }
            }
            drop(state);
            if redecorated {
                self.appearance_changed();
            }
            self.set_visibility(configure.visibility);
            self.state.borrow_mut().live_resize = configure.resizing;
            if let Some(size) = configure.size {
                self.resize(size);
            }
            if !configure.resizing {
                let mut state = self.state.borrow_mut();
                if let Some(renderer) = &mut state.renderer
                    && renderer.surface_size() != renderer.drawable_size()
                {
                    let size = renderer.drawable_size();
                    renderer.update_drawable_size(size);
                }
            }
        }
        let mut state = self.state.borrow_mut();
        state.surface_state.ack_configure(serial);

        state.update_geometry();

        let initial_configure = self.frame_loop.get() == FrameLoop::Unconfigured;
        update_window(state);
        if initial_configure {
            self.frame(None, FrameRequestSource::NativeCallback);
        } else {
            self.request_redraw();
        }
    }

    /// The mode holds from the `xdg_surface.configure` after it on.
    pub fn handle_toplevel_decoration_event(&self, event: zxdg_toplevel_decoration_v1::Event) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event {
            let decorations = match mode {
                WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ServerSide) => WindowDecorations::Server,
                WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ClientSide) => WindowDecorations::Client,
                WEnum::Value(_) => {
                    log::warn!("Unknown decoration mode");
                    return;
                }
                WEnum::Unknown(v) => {
                    log::warn!("Unknown decoration mode: {}", v);
                    return;
                }
            };
            self.state.borrow_mut().in_progress_decorations = Some(decorations);
        }
    }

    fn appearance_changed(&self) {
        let callback = self.callbacks.borrow_mut().appearance_changed.take();
        if let Some(mut fun) = callback {
            fun();
            self.callbacks.borrow_mut().appearance_changed = Some(fun);
        }
    }

    pub fn set_last_presentation(&self, presentation: gpui::PresentationTime) {
        self.state.borrow_mut().last_presentation = Some(presentation);
    }

    pub fn handle_fractional_scale_event(&self, event: wp_fractional_scale_v1::Event) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            self.rescale(scale as f32 / 120.0);
            self.request_redraw();
        }
    }

    pub fn handle_toplevel_event(&self, event: xdg_toplevel::Event) -> bool {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let size = if width == 0 || height == 0 {
                    None
                } else {
                    Some(size(px(width as f32), px(height as f32)))
                };

                let states = extract_states::<xdg_toplevel::State>(&states);

                let mut tiling = Tiling::default();
                let mut fullscreen = false;
                let mut maximized = false;
                let mut resizing = false;
                let mut activated = false;
                let mut visibility = WindowVisibility::Visible;

                for state in states {
                    match state {
                        xdg_toplevel::State::Maximized => {
                            maximized = true;
                        }
                        xdg_toplevel::State::Fullscreen => {
                            fullscreen = true;
                        }
                        xdg_toplevel::State::Resizing => resizing = true,
                        xdg_toplevel::State::Activated => activated = true,
                        xdg_toplevel::State::Suspended => visibility = WindowVisibility::Hidden,
                        xdg_toplevel::State::TiledTop => {
                            tiling.top = true;
                        }
                        xdg_toplevel::State::TiledLeft => {
                            tiling.left = true;
                        }
                        xdg_toplevel::State::TiledRight => {
                            tiling.right = true;
                        }
                        xdg_toplevel::State::TiledBottom => {
                            tiling.bottom = true;
                        }
                        _ => {
                            // noop
                        }
                    }
                }

                if fullscreen || maximized {
                    tiling = Tiling::tiled();
                }

                let mut state = self.state.borrow_mut();
                state.in_progress_activated = Some(activated);
                state.in_progress_configure = Some(InProgressConfigure {
                    size,
                    fullscreen,
                    maximized,
                    resizing,
                    visibility,
                    tiling,
                    decorations: None,
                });

                false
            }
            xdg_toplevel::Event::Close => {
                let mut cb = self.callbacks.borrow_mut();
                if let Some(mut should_close) = cb.should_close.take() {
                    let result = (should_close)();
                    cb.should_close = Some(should_close);
                    if result {
                        drop(cb);
                        self.close();
                    }
                    result
                } else {
                    true
                }
            }
            xdg_toplevel::Event::WmCapabilities { capabilities } => {
                let mut window_controls = WindowControls {
                    maximize: false,
                    minimize: false,
                    fullscreen: false,
                    window_menu: false,
                };

                let states = extract_states::<xdg_toplevel::WmCapabilities>(&capabilities);

                for state in states {
                    match state {
                        xdg_toplevel::WmCapabilities::Maximize => {
                            window_controls.maximize = true;
                        }
                        xdg_toplevel::WmCapabilities::Minimize => {
                            window_controls.minimize = true;
                        }
                        xdg_toplevel::WmCapabilities::Fullscreen => {
                            window_controls.fullscreen = true;
                        }
                        xdg_toplevel::WmCapabilities::WindowMenu => {
                            window_controls.window_menu = true;
                        }
                        _ => {}
                    }
                }

                let mut state = self.state.borrow_mut();
                state.in_progress_window_controls = Some(window_controls);
                false
            }
            _ => false,
        }
    }

    pub fn handle_layersurface_event(&self, event: zwlr_layer_surface_v1::Event) -> bool {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                width,
                height,
                serial,
            } => {
                let size = if width == 0 || height == 0 {
                    None
                } else {
                    Some(size(px(width as f32), px(height as f32)))
                };

                let mut state = self.state.borrow_mut();
                state.in_progress_configure = Some(InProgressConfigure {
                    size,
                    fullscreen: false,
                    maximized: false,
                    resizing: false,
                    visibility: WindowVisibility::Visible,
                    tiling: Tiling::default(),
                    decorations: None,
                });
                drop(state);

                // just do the same thing we'd do as an xdg_surface
                self.handle_xdg_surface_event(xdg_surface::Event::Configure { serial });

                false
            }
            zwlr_layer_surface_v1::Event::Closed => {
                // unlike xdg, we don't have a choice here: the surface is closing.
                true
            }
            _ => false,
        }
    }

    /// A configure of a role of the application's.
    pub fn handle_role_configure(&self, serial: u32, size: Option<Size<Pixels>>) {
        let mut state = self.state.borrow_mut();
        state.in_progress_configure = Some(InProgressConfigure {
            size,
            fullscreen: false,
            maximized: false,
            resizing: false,
            visibility: state.visibility,
            tiling: Tiling::default(),
            decorations: None,
        });
        drop(state);
        self.handle_xdg_surface_event(xdg_surface::Event::Configure { serial });
    }

    /// Whether this configure waits until GPUI's queue is read up to it, as one of a role does before
    /// the window's first frame.
    ///
    /// The role has an event queue of its own, which can be read before GPUI's. The surface's scale
    /// may then wait in GPUI's queue although the compositor sent it first, and the first picture
    /// would have the wrong one.
    fn keep_first_role_configure(&self, serial: u32, configure: InProgressConfigure) -> bool {
        let mut state = self.state.borrow_mut();
        if self.is_configured() || !matches!(state.surface_state, WaylandSurfaceState::Role(_)) {
            return false;
        }
        let Some(backend) = state.surface.backend().upgrade() else {
            return false;
        };
        if state.first_role_configures.is_empty() {
            Connection::from_backend(backend)
                .display()
                .sync(&state.globals.qh, FirstRoleConfigure(state.surface.id()));
        }
        state.first_role_configures.push((serial, configure));
        true
    }

    /// GPUI's queue is read up to the role's first configure.
    pub(super) fn first_role_configure(&self) {
        let configures = std::mem::take(&mut self.state.borrow_mut().first_role_configures);
        for (serial, mut configure) in configures {
            // It can have changed since.
            configure.visibility = self.state.borrow().visibility;
            self.apply_configure(serial, configure);
        }
    }

    pub fn set_visibility(&self, visibility: WindowVisibility) {
        let was_dormant = {
            let mut state = self.state.borrow_mut();
            if state.visibility == visibility {
                return;
            }
            let was_dormant = state.is_dormant();
            state.visibility = visibility;
            state.hidden_since = None;
            was_dormant
        };
        self.count_down_hidden_swapchain();
        self.report_visibility(visibility);
        if was_dormant && self.is_configured() {
            self.request_redraw();
        }
    }

    fn set_prewarmed(&self, prewarmed: bool) {
        let was_dormant = {
            let mut state = self.state.borrow_mut();
            if state.prewarmed == prewarmed {
                return;
            }
            let was_dormant = state.is_dormant();
            state.prewarmed = prewarmed;
            was_dormant
        };
        self.count_down_hidden_swapchain();
        if was_dormant && self.is_configured() {
            self.request_redraw();
        }
    }

    fn count_down_hidden_swapchain(&self) {
        let mut state = self.state.borrow_mut();
        if state.visibility == WindowVisibility::Hidden && !state.prewarmed {
            // Choosing the GPU gives the process's first window a swapchain before it draws.
            if state.can_go_without_buffer()
                && !state.presentation.has_presented()
                && let Some(renderer) = &mut state.renderer
            {
                renderer.unconfigure_surface();
            }
            state.hidden_since = Some(Instant::now());
            state.client.schedule_swapchain_release(&state.surface.id());
        }
    }

    /// Gives back the buffers of a window that stayed hidden. Wayland leaves the contents of a
    /// surface undefined once its attached buffer is destroyed, so the window draws in full as soon
    /// as it is visible again.
    pub fn release_hidden_swapchain(&self) {
        let mut state = self.state.borrow_mut();
        if state.prewarmed
            || !state.can_go_without_buffer()
            || state
                .hidden_since
                .is_none_or(|since| since.elapsed() < UNUSED_SWAPCHAIN_LIFETIME)
        {
            return;
        }
        if let Some(renderer) = &mut state.renderer {
            renderer.unconfigure_surface();
        }
        // The next frame is the one that becoming visible asks for, not a callback of the last.
        if self.is_configured() {
            self.frame_loop.set(FrameLoop::Parked);
        }
    }

    /// Gives back the buffers of a window with a role that has drawn nothing for a while, and says
    /// how long to wait when that is not yet so. Nothing draws into them again, so the surface keeps
    /// its picture (`wl_surface.attach`), and the next frame makes new ones.
    pub fn release_idle_swapchain(&self) -> Option<Duration> {
        let mut state = self.state.borrow_mut();
        let left = UNUSED_SWAPCHAIN_LIFETIME.checked_sub(state.drawn_at?.elapsed());
        if left.is_none_or(|left| left.is_zero()) {
            state.drawn_at = None;
            if let Some(renderer) = &mut state.renderer {
                renderer.unconfigure_surface();
            }
            return None;
        }
        left
    }

    // Returns `true` if the popup should be closed.
    pub fn handle_popup_event(&self, event: xdg_popup::Event) -> bool {
        match event {
            // Only the size is needed, the position is the compositor's. The following
            // xdg_surface.configure applies the change.
            xdg_popup::Event::Configure { width, height, .. } => {
                let size = if width <= 0 || height <= 0 {
                    None
                } else {
                    Some(size(px(width as f32), px(height as f32)))
                };

                self.state.borrow_mut().in_progress_configure = Some(InProgressConfigure {
                    size,
                    fullscreen: false,
                    maximized: false,
                    resizing: false,
                    visibility: WindowVisibility::Visible,
                    tiling: Tiling::default(),
                    decorations: None,
                });

                false
            }
            xdg_popup::Event::PopupDone => true,
            // Precedes the reposition's Configure, which does the work. The token is not needed.
            xdg_popup::Event::Repositioned { .. } => false,
            _ => false,
        }
    }

    #[allow(clippy::mutable_key_type)]
    pub fn handle_surface_event(
        &self,
        event: wl_surface::Event,
        outputs: HashMap<ObjectId, Output>,
    ) {
        let mut state = self.state.borrow_mut();

        match event {
            wl_surface::Event::Enter { output } => {
                let id = output.id();

                let Some(output) = outputs.get(&id) else {
                    return;
                };

                state.outputs.insert(id, output.clone());

                let previous_display = state.display.as_ref().map(|(id, _)| id.clone());
                let scale = state.primary_output_scale();
                let display_changed =
                    state.display.as_ref().map(|(id, _)| id) != previous_display.as_ref();
                state.update_subpixel_layout();

                // We use `PreferredBufferScale` instead to set the scale if it's available
                if state.surface.version() < wl_surface::EVT_PREFERRED_BUFFER_SCALE_SINCE {
                    state.surface.set_buffer_scale(scale);
                    drop(state);
                    self.rescale(scale as f32);
                } else {
                    drop(state);
                }
                if display_changed {
                    self.report_display_changed();
                }
                self.request_redraw();
            }
            wl_surface::Event::Leave { output } => {
                state.outputs.remove(&output.id());

                let previous_display = state.display.as_ref().map(|(id, _)| id.clone());
                let scale = state.primary_output_scale();
                let display_changed =
                    state.display.as_ref().map(|(id, _)| id) != previous_display.as_ref();
                state.update_subpixel_layout();

                // We use `PreferredBufferScale` instead to set the scale if it's available
                if state.surface.version() < wl_surface::EVT_PREFERRED_BUFFER_SCALE_SINCE {
                    state.surface.set_buffer_scale(scale);
                    drop(state);
                    self.rescale(scale as f32);
                } else {
                    drop(state);
                }
                if display_changed {
                    self.report_display_changed();
                }
                self.request_redraw();
            }
            wl_surface::Event::PreferredBufferScale { factor } => {
                // We use `WpFractionalScale` instead to set the scale if it's available
                if state.globals.fractional_scale_manager.is_none() {
                    state.surface.set_buffer_scale(factor);
                    drop(state);
                    self.rescale(factor as f32);
                    self.request_redraw();
                }
            }
            _ => {}
        }
    }

    pub fn handle_ime(&self, ime: ImeInput) {
        if self.is_blocked() {
            return;
        }
        let mut state = self.state.borrow_mut();
        if let Some(mut input_handler) = state.input_handler.take() {
            drop(state);
            match ime {
                ImeInput::InsertText(text) => {
                    input_handler.replace_text_in_range(None, &text);
                }
                ImeInput::SetMarkedText(text, selected) => {
                    input_handler.replace_and_mark_text_in_range(None, &text, selected);
                }
                ImeInput::UnmarkText => {
                    input_handler.unmark_text();
                }
                ImeInput::DeleteText => {
                    if let Some(marked) = input_handler.marked_text_range() {
                        input_handler.replace_text_in_range(Some(marked), "");
                    }
                }
                ImeInput::ReplaceSurroundingText {
                    before,
                    after,
                    text,
                } => {
                    input_handler.replace_surrounding_text(
                        before as usize,
                        after as usize,
                        text.as_deref(),
                    );
                }
            }
            self.state.borrow_mut().input_handler = Some(input_handler);
        }
    }

    pub fn get_ime_area(&self) -> Option<Bounds<Pixels>> {
        let mut state = self.state.borrow_mut();
        let mut bounds: Option<Bounds<Pixels>> = None;
        if let Some(mut input_handler) = state.input_handler.take() {
            drop(state);
            bounds = input_handler.ime_candidate_bounds();
            self.state.borrow_mut().input_handler = Some(input_handler);
        }
        bounds
    }

    fn set_size_and_scale(&self, size: Option<Size<Pixels>>, scale: Option<f32>, notify: bool) {
        let (size, scale) = {
            let mut state = self.state.borrow_mut();
            if size.is_none_or(|size| size == state.bounds.size)
                && scale.is_none_or(|scale| scale == state.scale)
            {
                return;
            }
            if let Some(size) = size {
                state.bounds.size = size;
            }
            if let Some(scale) = scale {
                state.scale = scale;
            }
            let device_bounds = state.bounds.to_device_pixels(state.scale);
            let live = state.live_resize && state.can_crop();
            if let Some(renderer) = &mut state.renderer {
                if live {
                    renderer.update_drawable_size_live(device_bounds.size);
                } else {
                    renderer.update_drawable_size(device_bounds.size);
                }
            }
            (state.bounds.size, state.scale)
        };

        if notify {
            let callback = self.callbacks.borrow_mut().resize.take();
            if let Some(mut fun) = callback {
                fun(size, scale);
                self.callbacks.borrow_mut().resize = Some(fun);
            }
        }

        let state = self.state.borrow_mut();
        if let Some(viewport) = &state.viewport {
            viewport.set_destination(f32::from(size.width) as i32, f32::from(size.height) as i32);
        }
        update_window(state);
    }

    pub fn resize(&self, size: Size<Pixels>) {
        // Those that still wait came before it.
        for (_, configure) in &mut self.state.borrow_mut().first_role_configures {
            configure.size = None;
        }
        self.set_size_and_scale(Some(size), None, true);
    }

    pub fn rescale(&self, scale: f32) {
        self.set_size_and_scale(None, Some(scale), true);
    }

    pub fn close(&self) {
        let state = self.state.borrow();
        // Closing is deferred to a task, which can run after the client is dropped by a switch to
        // headless mode. The client's window map, and so any child window, is gone with it.
        let client = state.client.try_get_client();
        let children = state.children.keys().cloned().collect::<Vec<_>>();
        drop(state);

        if let Some(client) = client {
            for child in children {
                let mut client_state = client.borrow_mut();
                let window = get_window(&mut client_state, &child);
                drop(client_state);

                if let Some(child) = window {
                    child.close();
                }
            }
        }
        let mut callbacks = self.callbacks.borrow_mut();
        if let Some(fun) = callbacks.close.take() {
            fun()
        }
    }

    pub fn handle_input(&self, input: PlatformInput) {
        if self.is_blocked() {
            return;
        }
        let callback = self.callbacks.borrow_mut().input.take();
        if let Some(mut fun) = callback {
            let result = fun(input.clone());
            self.callbacks.borrow_mut().input = Some(fun);
            if !result.propagate {
                return;
            }
        }
        if let PlatformInput::KeyDown(event) = input
            && event.keystroke.modifiers.is_subset_of(&Modifiers::shift())
            && let Some(key_char) = &event.keystroke.key_char
        {
            let mut state = self.state.borrow_mut();
            if let Some(mut input_handler) = state.input_handler.take() {
                drop(state);
                input_handler.replace_text_in_range(None, key_char);
                self.state.borrow_mut().input_handler = Some(input_handler);
            }
        }
    }

    pub fn set_focused(&self, focus: bool) {
        let changed = self.state.borrow().activity.keyboard != focus;
        self.report_active(|activity| activity.keyboard(focus));
        if changed && self.state.borrow().globals.keyboard_available.get() {
            self.report_input();
        }
    }

    pub(super) fn set_obstructed(&self, obstructed: bool) {
        if self.state.borrow().obstructed != obstructed {
            self.state.borrow_mut().obstructed = obstructed;
            self.report_input();
        }
    }

    pub(super) fn report_input(&self) {
        let callback = self.callbacks.borrow_mut().input_status_change.take();
        if let Some(mut callback) = callback {
            callback();
            self.callbacks.borrow_mut().input_status_change = Some(callback);
        }
    }

    /// Another window of the app got the keyboard.
    pub fn superseded(&self) {
        self.state.borrow_mut().activity.current = false;
    }

    fn report_active(&self, change: impl FnOnce(&mut Activity) -> Option<bool>) {
        let change = change(&mut self.state.borrow_mut().activity);
        let Some(active) = change else { return };
        let callback = self.callbacks.borrow_mut().active_status_change.take();
        if let Some(mut fun) = callback {
            fun(active);
            self.callbacks.borrow_mut().active_status_change = Some(fun);
        }
        if let Some(adapter) = self.state.borrow_mut().accesskit_adapter.as_mut() {
            adapter.update_window_focus_state(active);
        }
    }

    pub fn pointer_removed(&self) {
        let callback = self.callbacks.borrow_mut().pointer_removed.take();
        if let Some(mut fun) = callback {
            fun();
            self.callbacks.borrow_mut().pointer_removed = Some(fun);
        }
    }

    pub fn set_hovered(&self, focus: bool) {
        let callback = self.callbacks.borrow_mut().hover_status_change.take();
        if let Some(mut fun) = callback {
            fun(focus);
            self.callbacks.borrow_mut().hover_status_change = Some(fun);
        }
    }

    fn report_display_changed(&self) {
        let callback = self.callbacks.borrow_mut().display_changed.take();
        if let Some(mut callback) = callback {
            callback();
            self.callbacks.borrow_mut().display_changed = Some(callback);
        }
    }

    /// Updates the window's copy of an output it is on after the compositor
    /// changes the output's properties, such as its mode.
    pub fn handle_output_changed(&self, id: &ObjectId, output: &Output) {
        let mut state = self.state.borrow_mut();
        let Some(entered) = state.outputs.get_mut(id) else {
            return;
        };
        *entered = output.clone();
        if let Some((display_id, display)) = &mut state.display
            && display_id == id
        {
            *display = output.clone();
        }
    }

    fn report_visibility(&self, visibility: WindowVisibility) {
        let callback = self.callbacks.borrow_mut().visibility_change.take();
        if let Some(mut callback) = callback {
            callback(visibility);
            self.callbacks.borrow_mut().visibility_change = Some(callback);
        }
    }

    pub fn set_appearance(&mut self, appearance: WindowAppearance) {
        self.state.borrow_mut().appearance = appearance;

        let callback = self.callbacks.borrow_mut().appearance_changed.take();
        if let Some(mut fun) = callback {
            fun();
            self.callbacks.borrow_mut().appearance_changed = Some(fun);
        }
    }

    pub fn set_button_layout(&self) {
        let callback = self.callbacks.borrow_mut().button_layout_changed.take();
        if let Some(mut fun) = callback {
            fun();
            self.callbacks.borrow_mut().button_layout_changed = Some(fun);
        }
    }

    pub fn primary_output_scale(&self) -> i32 {
        self.state.borrow_mut().primary_output_scale()
    }
}

fn extract_states<'a, S: TryFrom<u32> + 'a>(states: &'a [u8]) -> impl Iterator<Item = S> + 'a
where
    <S as TryFrom<u32>>::Error: 'a,
{
    states
        .chunks_exact(4)
        .flat_map(TryInto::<[u8; 4]>::try_into)
        .map(u32::from_ne_bytes)
        .flat_map(S::try_from)
}

impl rwh::HasWindowHandle for WaylandWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let surface = self.0.surface().id().as_ptr() as *mut libc::c_void;
        let c_ptr = NonNull::new(surface).ok_or(rwh::HandleError::Unavailable)?;
        let handle = rwh::WaylandWindowHandle::new(c_ptr);
        let raw_handle = rwh::RawWindowHandle::Wayland(handle);
        Ok(unsafe { rwh::WindowHandle::borrow_raw(raw_handle) })
    }
}

impl rwh::HasDisplayHandle for WaylandWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let display = self
            .0
            .surface()
            .backend()
            .upgrade()
            .ok_or(rwh::HandleError::Unavailable)?
            .display_ptr() as *mut libc::c_void;

        let c_ptr = NonNull::new(display).ok_or(rwh::HandleError::Unavailable)?;
        let handle = rwh::WaylandDisplayHandle::new(c_ptr);
        let raw_handle = rwh::RawDisplayHandle::Wayland(handle);
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(raw_handle) })
    }
}

impl PlatformWindow for WaylandWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        self.borrow().maximized
    }

    fn window_bounds(&self) -> WindowBounds {
        let state = self.borrow();
        if state.fullscreen {
            WindowBounds::Fullscreen(state.window_bounds)
        } else if state.maximized {
            WindowBounds::Maximized(state.window_bounds)
        } else {
            drop(state);
            WindowBounds::Windowed(self.bounds())
        }
    }

    fn inner_window_bounds(&self) -> WindowBounds {
        let state = self.borrow();
        if state.fullscreen {
            WindowBounds::Fullscreen(state.window_bounds)
        } else if state.maximized {
            WindowBounds::Maximized(state.window_bounds)
        } else {
            let inset = state.inset();
            drop(state);
            WindowBounds::Windowed(self.bounds().inset(inset))
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        self.borrow().bounds.size
    }

    fn resize(&mut self, size: Size<Pixels>) {
        let state = self.borrow();
        let state_ptr = self.0.clone();

        // A popup's placement is the compositor's, so a resize re-runs the positioner and the
        // configure reply drives the buffer resize. Before the first configure the popup is
        // unmapped and cannot reposition, but the initial positioner already carries the size.
        if matches!(state.surface_state, WaylandSurfaceState::Popup(_)) {
            if self.0.is_configured() {
                let parent_geometry = state
                    .parent
                    .as_ref()
                    .map(|parent| parent.window_geometry())
                    .unwrap_or_default();
                state
                    .surface_state
                    .reposition_popup(&state.globals, size, parent_geometry);
            }
            return;
        }

        // The compositor sets the size of a tiled window, and holds a maximized or fullscreen one
        // to it.
        if state.tiling.is_tiled() || state.maximized || state.fullscreen {
            return;
        }

        // Keep window geometry consistent with configure handling. On Wayland, window geometry is
        // surface-local: resizing should not attempt to translate the window; the compositor
        // controls placement. We also account for client-side decoration insets and tiling.
        let window_geometry = inset_by_tiling(
            Bounds {
                origin: Point::default(),
                size,
            },
            state.inset(),
            state.tiling,
        )
        .map(|v| f32::from(v) as i32)
        .map_size(|v| if v <= 0 { 1 } else { v });

        state.surface_state.set_geometry(
            window_geometry.origin.x,
            window_geometry.origin.y,
            window_geometry.size.width,
            window_geometry.size.height,
        );
        let committed = (window_geometry.size.map(|v| px(v as f32)), size);
        drop(state);
        let mut state = self.borrow_mut();
        state.commit_size(committed);
        state.window_bounds.size = size;
        // A fixed-size window's limits are its size, so they move with it.
        if state.fixed_size
            && let Some(min) = state.client_content_min
        {
            let header = state.bounds.size.height - min.height;
            state.client_content_min = Some(gpui::size(size.width, size.height - header));
            if let WaylandSurfaceState::Xdg(xdg) = &state.surface_state {
                let (w, h) = (f32::from(size.width) as i32, f32::from(size.height) as i32);
                xdg.toplevel.set_min_size(w, h);
                xdg.toplevel.set_max_size(w, h);
            }
        }
        drop(state);
        let state = self.borrow();

        state
            .globals
            .executor
            .spawn(async move { state_ptr.resize(size) })
            .detach();
    }

    fn scale_factor(&self) -> f32 {
        self.borrow().scale
    }

    fn appearance(&self) -> WindowAppearance {
        self.borrow().appearance
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        let state = self.borrow();
        // The compositor only names the window's output after mapping it. With
        // one output the window can only be there, so don't wait for `enter`.
        let (id, display) = state
            .display
            .clone()
            .or_else(|| state.client.sole_output())?;
        Some(Rc::new(WaylandDisplay {
            id,
            name: display.name.clone(),
            bounds: display.bounds.to_pixels(state.scale),
            refresh_interval: display.refresh_interval,
        }))
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.borrow()
            .client
            .get_client()
            .borrow()
            .mouse_location
            .unwrap_or_default()
    }

    fn modifiers(&self) -> Modifiers {
        self.borrow().client.get_client().borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        self.borrow().client.get_client().borrow().capslock
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<Receiver<usize>> {
        None
    }

    fn activate(&self) {
        let state = self.borrow();
        if let (Some(activation), Some(app_id)) = (&state.globals.activation, state.app_id.clone())
        {
            let token = activation.get_activation_token(
                &state.globals.qh,
                PendingActivation::Window(state.surface.id()),
            );
            token.set_app_id(app_id);
            // Without a recent press the compositor won't grant focus, but still request a
            // token: KWin and Mutter mark the window as demanding attention and end their
            // launch feedback once the token is passed to `activate`.
            if let Some(context) = state.client.activation_context() {
                token.set_serial(context.serial.as_raw(), &state.globals.seat);
                token.set_surface(&context.requesting_surface);
            } else {
                token.set_surface(&state.surface);
            }
            token.commit();
        }
    }

    fn request_attention(&self) {}

    fn hand_over(&self) -> BoxFuture<'static, WindowHandover> {
        let mut state = self.borrow_mut();
        let state = &mut *state;
        let parent = match (&mut state.surface_state, &state.globals.foreign_exporter) {
            (WaylandSurfaceState::Xdg(xdg), Some(exporter)) => {
                let (_, handle) = xdg.exported.get_or_insert_with(|| {
                    let (answer, handle) = Answer::new();
                    let exported =
                        exporter.export_toplevel(&state.surface, &state.globals.qh, answer);
                    (exported, handle.shared())
                });
                Some(handle.clone())
            }
            _ => None,
        };
        let token = state.globals.activation.as_ref().and_then(|activation| {
            let context = state.client.activation_context()?;
            let (answer, granted) = Answer::new();
            let token = activation
                .get_activation_token(&state.globals.qh, PendingActivation::HandOver(answer));
            token.set_serial(context.serial.as_raw(), &state.globals.seat);
            token.set_surface(&context.requesting_surface);
            token.commit();
            Some(granted)
        });
        async move {
            let parent = match parent {
                Some(handle) => handle.await.ok().map(ForeignParent::Wayland),
                None => None,
            };
            let activation_token = match token {
                Some(token) => token.await.ok(),
                None => None,
            };
            WindowHandover {
                parent,
                activation_token,
            }
        }
        .boxed()
    }

    fn has_keyboard_focus(&self) -> Option<bool> {
        let state = self.borrow();
        state.globals.keyboard_available.get().then_some(state.activity.keyboard)
    }

    fn watch_obstruction(&self) {
        let mut state = self.borrow_mut();
        if state.obstruction.is_none()
            && let Some(manager) = &state.globals.obstruction
        {
            let watch = manager.watch(&state.surface, &state.globals.qh, state.surface.id());
            state.obstructed = true;
            state.obstruction = Some(watch);
        }
    }

    fn is_obstructed(&self) -> bool {
        self.borrow().obstructed
    }

    fn on_input_status_change(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().input_status_change = Some(callback);
    }

    fn is_active(&self) -> bool {
        self.borrow().activity.active()
    }

    fn visibility(&self) -> WindowVisibility {
        self.borrow().visibility
    }

    fn is_hovered(&self) -> bool {
        self.borrow().hovered
    }

    fn set_title(&mut self, title: &str) {
        if let Some(toplevel) = self.borrow().surface_state.toplevel() {
            toplevel.set_title(title.to_string());
        }
    }

    fn set_app_id(&mut self, app_id: &str) {
        let mut state = self.borrow_mut();
        if let Some(toplevel) = state.surface_state.toplevel() {
            toplevel.set_app_id(app_id.to_owned());
        }
        state.app_id = Some(app_id.to_owned());
    }

    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        let mut state = self.borrow_mut();
        if state.background_appearance == background_appearance {
            return;
        }
        state.background_appearance = background_appearance;
        update_window(state);
        self.0.request_redraw();
    }

    fn supports_background_blur(&self) -> bool {
        let globals = &self.borrow().globals;
        globals.background_effects_manager.is_some() || globals.kde_blur_manager.is_some()
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.borrow().background_appearance
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        let client = self.borrow().client.get_client();
        let state = client.borrow();
        state
            .gpu_context
            .borrow()
            .as_ref()
            .is_some_and(|ctx| ctx.supports_dual_source_blending())
    }

    fn minimize(&self) {
        if let Some(toplevel) = self.borrow().surface_state.toplevel() {
            toplevel.set_minimized();
        }
    }

    fn zoom(&self) {
        let state = self.borrow();
        if let Some(toplevel) = state.surface_state.toplevel() {
            if !state.maximized {
                toplevel.set_maximized();
            } else {
                toplevel.unset_maximized();
            }
        }
    }

    fn toggle_fullscreen(&self) {
        let state = self.borrow();
        if let Some(toplevel) = state.surface_state.toplevel() {
            if !state.fullscreen {
                toplevel.set_fullscreen(None);
            } else {
                toplevel.unset_fullscreen();
            }
        }
    }

    fn is_fullscreen(&self) -> bool {
        self.borrow().fullscreen
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.0.callbacks.borrow_mut().request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>) {
        self.0.callbacks.borrow_mut().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.callbacks.borrow_mut().active_status_change = Some(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.0.callbacks.borrow_mut().visibility_change = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.callbacks.borrow_mut().hover_status_change = Some(callback);
    }

    fn on_pointer_removed(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().pointer_removed = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.callbacks.borrow_mut().resize = Some(callback);
    }

    fn on_configure(&self, callback: Box<dyn FnMut(gpui::Configure)>) {
        self.0.callbacks.borrow_mut().configure = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().moved = Some(callback);
    }

    fn on_display_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().display_changed = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.callbacks.borrow_mut().should_close = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.callbacks.borrow_mut().close = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().appearance_changed = Some(callback);
    }

    fn on_button_layout_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().button_layout_changed = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        let mut state = self.borrow_mut();
        let state = &mut *state;
        if state.is_dormant() {
            state.redraw_requested = false;
            state.presentation = state.presentation.settled();
            return;
        }
        // Applies to the commit the renderer's present makes, with the frame that draws them.
        let backdrop_blur = desktop_backdrop_regions(scene, state.scale);
        if backdrop_blur != state.backdrop_blur {
            state.backdrop_blur = backdrop_blur;
            update_background_effect(state);
        }
        let Some(renderer) = &mut state.renderer else {
            return;
        };

        if renderer.device_lost() {
            match renderer.recover(&RawWindow::new(&state.surface)) {
                Ok(()) => {}
                Err(err) => {
                    log::warn!("GPU recovery failed, will retry on next frame: {err}");
                }
            }

            state.redraw_requested = true;
            return;
        }

        if let Err(err) = renderer.restore_surface(&RawWindow::new(&state.surface)) {
            log::error!("failed to take back the window's surface: {err:#}");
            state.presentation = state.presentation.failed();
            self.0.frame_loop.set(FrameLoop::PresentationFailed);
            return;
        }

        // Surface state changed during this GPUI tick is included in this presentation.
        state.redraw_requested = false;
        if state.pending_frame_callback.is_none() {
            let callback = state.surface.frame(&state.globals.qh, state.surface.id());
            state.pending_frame_callback = Some(callback);
        }
        // Applies to the commit the renderer's present makes.
        if let Some(presentation) = &state.globals.presentation {
            presentation.feedback(&state.surface, &state.globals.qh, state.surface.id());
        }
        let source =
            (renderer.surface_size() != renderer.drawable_size()).then(|| renderer.drawable_size());
        let previous_source = state.viewport_source;
        if source != previous_source
            && let Some(viewport) = &state.viewport
        {
            set_viewport_source(viewport, source);
            state.viewport_source = source;
        }
        if renderer.draw(scene) {
            state.presentation = PresentationState::Presented;
            self.0.frame_loop.set(FrameLoop::AwaitingCallback);
            if matches!(state.surface_state, WaylandSurfaceState::Role(_))
                && state.drawn_at.replace(Instant::now()).is_none()
            {
                state.client.schedule_idle_swapchain_release(&state.surface.id());
            }
            for child in state.waiting_children.take().into_iter().flatten() {
                if child.is_alive() {
                    child.set_parent(state.surface_state.toplevel());
                }
            }
        } else {
            // No buffer went with the crop; restate the one that matches the attached buffer, so a
            // later commit without a new buffer cannot crop outside it.
            if state.viewport_source != previous_source
                && let Some(viewport) = &state.viewport
            {
                set_viewport_source(viewport, previous_source);
                state.viewport_source = previous_source;
            }
            state.presentation = state.presentation.failed();
            self.0.frame_loop.set(FrameLoop::PresentationFailed);
        }

        if renderer.needs_redraw() {
            state.redraw_requested = true;
        }
    }

    fn schedule_frame(&self) {
        self.0.schedule_frame();
    }

    #[cfg(feature = "test-support")]
    fn render_to_image(&self, scene: &Scene) -> anyhow::Result<gpui::RgbaImage> {
        let (size, pixels) = self.read_pixels(scene)?;
        gpui::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels)
            .ok_or_else(|| anyhow::anyhow!("the read back pixels do not fill {size:?}"))
    }

    fn read_pixels(&self, scene: &Scene) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
        let (width, height, pixels) = self
            .borrow_mut()
            .renderer
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("the window has no renderer"))?
            .render_to_pixels(scene)?;
        Ok((size(width.into(), height.into()), pixels))
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.borrow()
            .renderer
            .as_ref()
            .expect("the renderer is only taken when the window is dropped")
            .sprite_atlas()
            .clone()
    }

    fn show_window_menu(&self, position: Point<Pixels>) {
        let state = self.borrow();
        let serial = state.client.get_serial(SerialKind::MousePress);
        if let Some(toplevel) = state.surface_state.toplevel() {
            toplevel.show_window_menu(
                &state.globals.seat,
                serial.as_raw(),
                f32::from(position.x) as i32,
                f32::from(position.y) as i32,
            );
        }
    }

    fn titlebar_gesture(&self, gesture: gpui::TitlebarGesture) -> bool {
        let state = self.borrow();
        let serial = state.client.get_serial(SerialKind::MousePress);
        state.globals.gtk_shell.as_ref().is_some_and(|shell| {
            shell.titlebar_gesture(
                &state.surface,
                &state.globals.seat,
                serial.as_raw(),
                gesture,
            )
        })
    }

    fn start_window_move(&self) {
        let state = self.borrow();
        let serial = state.client.get_serial(SerialKind::MousePress);
        if let Some(toplevel) = state.surface_state.toplevel() {
            toplevel._move(&state.globals.seat, serial.as_raw());
        }
    }

    fn can_start_external_drag(&self) -> bool {
        true
    }

    fn start_external_drag(&self, payload: &ExternalDragPayload) -> bool {
        let state = self.borrow();
        state.client.start_external_drag(&state.surface, payload)
    }

    fn set_takes_file_moves(&self, takes: bool) {
        self.borrow_mut().takes_file_moves = takes;
    }

    fn set_file_drop_action(&self, action: Option<gpui::FileDropAction>) {
        let client = self.borrow().client.clone();
        client.set_file_drop_action(&self.0, action);
    }

    fn settle_file_drop(&self, taken: bool) {
        let client = self.borrow().client.clone();
        client.settle_file_drop(&self.0, taken);
    }

    fn start_window_resize(&self, edge: gpui::ResizeEdge) {
        let state = self.borrow();
        if let Some(toplevel) = state.surface_state.toplevel() {
            toplevel.resize(
                &state.globals.seat,
                state.client.get_serial(SerialKind::MousePress).as_raw(),
                edge.to_xdg(),
            )
        }
    }

    fn set_exclusive_zone(&self, zone: Pixels) {
        let state = self.borrow();
        if state
            .surface_state
            .set_exclusive_zone(f32::from(zone) as i32)
        {
            // Commit to apply it immediately, otherwise it only takes effect
            // on the next frame.
            state.surface.commit();
        }
    }

    fn set_exclusive_edge(&self, edge: Anchor) {
        let state = self.borrow();
        if state.surface_state.set_exclusive_edge(edge) {
            // Commit to apply it immediately, otherwise it only takes effect
            // on the next frame.
            state.surface.commit();
        }
    }

    fn set_prewarmed(&self, prewarmed: bool) {
        self.0.set_prewarmed(prewarmed);
    }

    fn set_input_region(&self, region: Option<&[Bounds<Pixels>]>) {
        let state = self.borrow();
        match region {
            // No region means the whole surface receives input.
            None => state.surface.set_input_region(None),
            // A region restricts input to its rectangles. An empty region
            // receives no input at all.
            Some(rects) => {
                let wl_region = state
                    .globals
                    .compositor
                    .create_region(&state.globals.qh, ());
                for rect in rects {
                    let rect = rect.map(|pixels| f32::from(pixels) as i32);
                    wl_region.add(
                        rect.origin.x,
                        rect.origin.y,
                        rect.size.width,
                        rect.size.height,
                    );
                }
                state.surface.set_input_region(Some(&wl_region));
                wl_region.destroy();
            }
        }

        // Commit so the new input region applies immediately. Otherwise it
        // waits for the next frame, which could be the very click we want to
        // allow passing through.
        state.surface.commit();
    }

    fn window_decorations(&self) -> Decorations {
        let state = self.borrow();
        match state.decorations {
            WindowDecorations::Server => Decorations::Server,
            WindowDecorations::Client => Decorations::Client {
                tiling: state.tiling,
            },
        }
    }

    fn tiling(&self) -> Tiling {
        self.borrow().tiling
    }

    fn decorations_pending(&self) -> bool {
        self.borrow().decorations_awaited
    }

    fn request_decorations(&self, decorations: WindowDecorations) {
        let mut guard = self.borrow_mut();
        let state = &mut *guard;
        match state.surface_state.decoration().as_ref() {
            Some(decoration) => {
                decoration.set_mode(decorations.to_xdg());
                state.decorations_awaited = true;
                // The compositor can answer with the other mode, so the window keeps the one it has
                // until then.
                if state.decorations_configured {
                    return;
                }
                state.decorations = decorations;
                update_window(guard);
            }
            None => {
                if matches!(decorations, WindowDecorations::Server) {
                    log::info!(
                        "Server-side decorations requested, but the Wayland server does not support them. Falling back to client-side decorations."
                    );
                }
                state.decorations = WindowDecorations::Client;
                update_window(guard);
            }
        }
        self.0.request_redraw();
    }

    fn window_controls(&self) -> WindowControls {
        self.borrow().window_controls
    }

    fn set_client_inset(&self, inset: Pixels) {
        let mut state = self.borrow_mut();
        if Some(inset) != state.client_inset {
            state.client_inset = Some(inset);
            update_window(state);
            self.0.request_redraw();
        }
    }

    fn set_client_corner_radii(&self, radii: Corners<Pixels>) {
        let mut state = self.borrow_mut();
        if radii != state.client_corner_radii {
            state.client_corner_radii = radii;
            update_window(state);
            self.0.request_redraw();
        }
    }

    fn set_client_titlebar_height(&mut self, height: Pixels, size: Size<Pixels>) {
        let mut state = self.borrow_mut();
        state.client_titlebar_height = height;
        let WaylandSurfaceState::Xdg(xdg) = &state.surface_state else { return };
        let min = state.client_content_min.unwrap_or_default();
        let (w, h) = (f32::from(min.width) as i32, f32::from(min.height + height) as i32);
        xdg.toplevel.set_min_size(w, h);
        if state.fixed_size {
            xdg.toplevel.set_max_size(w, h);
        }
        state.window_bounds.size = size;
        drop(state);
        // The first configure uses our bounds. A deferred resize loses that race, and
        // notifying GPUI would reenter the draw that already updated its viewport.
        self.0.set_size_and_scale(Some(size), None, false);
        self.borrow_mut().update_geometry();
    }

    fn set_client_frame(&self, frame: Option<ClientFrame>) {
        let mut state = self.borrow_mut();
        if frame != state.client_frame {
            state.client_frame = frame;
            update_window(state);
            self.0.request_redraw();
        }
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        let state = self.borrow();
        if !state.activity.keyboard {
            return;
        }
        state.client.update_ime_position(bounds);
    }

    fn last_presentation(&self) -> Option<gpui::PresentationTime> {
        self.borrow().last_presentation
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.borrow().renderer.as_ref()?.gpu_specs()
    }

    fn play_system_bell(&self) {
        let state = self.borrow();
        let surface = if state.surface_state.toplevel().is_some() {
            Some(&state.surface)
        } else {
            None
        };
        if let Some(bell) = state.globals.system_bell.as_ref() {
            bell.ring(surface);
        }
    }

    fn a11y_init(&self, callbacks: gpui::A11yCallbacks) {
        let activation_handler = TrivialActivationHandler {
            callback: callbacks.activation,
        };
        let action_handler = TrivialActionHandler(callbacks.action);
        let deactivation_handler = TrivialDeactivationHandler {
            callback: callbacks.deactivation,
        };

        let adapter =
            accesskit_unix::Adapter::new(activation_handler, action_handler, deactivation_handler);

        self.borrow_mut().accesskit_adapter = Some(adapter);
    }

    fn a11y_tree_update(&self, tree_update: accesskit::TreeUpdate) {
        let mut state = self.borrow_mut();
        if let Some(adapter) = state.accesskit_adapter.as_mut() {
            adapter.update_if_active(|| tree_update);
        }
    }

    fn a11y_update_window_bounds(&self) {
        // Wayland doesn't expose window position, so this is a no-op
    }
}

struct TrivialActivationHandler {
    callback: Box<dyn Fn() -> Option<accesskit::TreeUpdate> + Send + 'static>,
}

impl accesskit::ActivationHandler for TrivialActivationHandler {
    fn request_initial_tree(&mut self) -> Option<accesskit::TreeUpdate> {
        (self.callback)()
    }
}

struct TrivialActionHandler(Box<dyn Fn(accesskit::ActionRequest) + Send + 'static>);

impl accesskit::ActionHandler for TrivialActionHandler {
    fn do_action(&mut self, request: accesskit::ActionRequest) {
        (self.0)(request);
    }
}

struct TrivialDeactivationHandler {
    callback: Box<dyn Fn() + Send + 'static>,
}

impl accesskit::DeactivationHandler for TrivialDeactivationHandler {
    fn deactivate_accessibility(&mut self) {
        (self.callback)();
    }
}

fn add_rounded_rect(
    area: Bounds<i32>,
    radii: Corners<Pixels>,
    mut add_rectangle: impl FnMut(i32, i32, i32, i32),
) {
    if area.size.width <= 0 || area.size.height <= 0 {
        return;
    }

    let clamp_radius = |radius: Pixels| {
        radius
            .to_i32()
            .max(0)
            .min(area.size.width / 2)
            .min(area.size.height / 2)
    };
    let top_left = clamp_radius(radii.top_left);
    let top_right = clamp_radius(radii.top_right);
    let bottom_left = clamp_radius(radii.bottom_left);
    let bottom_right = clamp_radius(radii.bottom_right);

    let corner_inset = |radius: i32, row: i32| {
        if row >= radius {
            return 0;
        }
        let y = f64::from(radius) - (f64::from(row) + 0.5);
        let x = (f64::from(radius).powi(2) - y * y).sqrt();
        (f64::from(radius) - x - 0.5).ceil() as i32
    };

    for (left_radius, right_radius, bottom) in [
        (top_left, top_right, false),
        (bottom_left, bottom_right, true),
    ] {
        for row in 0..left_radius.max(right_radius) {
            let left_inset = corner_inset(left_radius, row);
            let right_inset = corner_inset(right_radius, row);
            let width = area.size.width - left_inset - right_inset;
            if width <= 0 {
                continue;
            }
            let y = if bottom {
                area.origin.y + area.size.height - row - 1
            } else {
                area.origin.y + row
            };
            add_rectangle(area.origin.x + left_inset, y, width, 1);
        }
    }

    let top_height = top_left.max(top_right);
    let bottom_height = bottom_left.max(bottom_right);
    let height = area.size.height - top_height - bottom_height;
    if height > 0 {
        add_rectangle(
            area.origin.x,
            area.origin.y + top_height,
            area.size.width,
            height,
        );
    }
}

#[cfg(test)]
mod rounded_rect_tests {
    use super::add_rounded_rect;
    use gpui::{Bounds, Corners, Pixels, point, px, size};

    fn rectangles(area: Bounds<i32>, radii: Corners<Pixels>) -> Vec<(i32, i32, i32, i32)> {
        let mut rectangles = Vec::new();
        add_rounded_rect(area, radii, |x, y, width, height| {
            rectangles.push((x, y, width, height));
        });
        rectangles
    }

    #[test]
    fn square_corners() {
        let area = Bounds::new(point(10, 20), size(8, 8));
        assert_eq!(rectangles(area, Corners::default()), vec![(10, 20, 8, 8)]);
    }

    #[test]
    fn independent_corners() {
        let area = Bounds::new(point(10, 20), size(8, 8));
        let radii = Corners {
            top_left: px(4.0),
            top_right: px(0.0),
            bottom_left: px(0.0),
            bottom_right: px(4.0),
        };
        assert_eq!(
            rectangles(area, radii),
            vec![
                (12, 20, 6, 1),
                (11, 21, 7, 1),
                (10, 22, 8, 1),
                (10, 23, 8, 1),
                (10, 27, 6, 1),
                (10, 26, 7, 1),
                (10, 25, 8, 1),
                (10, 24, 8, 1),
            ]
        );
    }

    #[test]
    fn clamps_radii() {
        let area = Bounds::new(point(10, 20), size(10, 6));
        assert_eq!(
            rectangles(area, Corners::all(px(100.0))),
            rectangles(area, Corners::all(px(3.0)))
        );
        assert_eq!(
            rectangles(area, Corners::all(px(-1.0))),
            rectangles(area, Corners::default())
        );
    }

    #[test]
    fn empty_area() {
        for dimensions in [size(0, 10), size(10, 0), size(-1, 10), size(10, -1)] {
            let area = Bounds::new(point(10, 20), dimensions);
            assert!(rectangles(area, Corners::all(px(4.0))).is_empty());
        }
    }
}

fn update_window(mut state: RefMut<WaylandWindowState>) {
    let opaque = !state.is_transparent();

    if let Some(renderer) = &mut state.renderer {
        renderer.update_transparency(!opaque);
    }

    let area = inset_by_tiling(
        state.bounds.map_origin(|_| px(0.0)),
        state.inset(),
        state.tiling,
    )
    .map(|value| value.to_i32())
    .map_size(|value| value.max(0));

    let region = state
        .globals
        .compositor
        .create_region(&state.globals.qh, ());

    // Client decorations include transparent shadows and antialiased corners,
    // so don't promise the compositor an opaque region.
    if state.background_appearance == WindowBackgroundAppearance::Opaque
        && state.decorations == WindowDecorations::Server
    {
        region.add(
            area.origin.x,
            area.origin.y,
            area.size.width,
            area.size.height,
        );

        // Promise the compositor that this region of the window surface
        // contains no transparent pixels. This allows the compositor to skip
        // updating whatever is behind the surface for better performance.
        state.surface.set_opaque_region(Some(&region));
    } else {
        state.surface.set_opaque_region(None);
    }

    region.destroy();
    update_background_effect(&mut state);
    update_client_frame(&mut state);
}

fn update_client_frame(state: &mut WaylandWindowState) {
    let frame = state.client_frame.as_ref().filter(|_| {
        state.decorations == WindowDecorations::Client
            && matches!(state.surface_state, WaylandSurfaceState::Xdg(_))
    });
    if let Some(renderer) = &mut state.renderer {
        renderer.set_corner_radius(frame.map_or(0., |f| f32::from(f.corner_radius) * state.scale));
    }
    state.client_frame_surfaces.show(
        frame,
        state.bounds.size,
        state.scale,
        state.tiling,
        &state.surface,
        &state.globals,
    );
}

/// Asks the compositor to blur behind the whole window when its background is `Blurred`, and
/// otherwise behind the scene's desktop backdrops when the window is translucent.
fn update_background_effect(state: &mut WaylandWindowState) {
    let whole = state.background_appearance == WindowBackgroundAppearance::Blurred;
    let wanted = whole
        || (state.background_appearance != WindowBackgroundAppearance::Opaque
            && !state.backdrop_blur.is_empty());
    let region = state
        .globals
        .compositor
        .create_region(&state.globals.qh, ());
    if whole {
        let area = inset_by_tiling(
            state.bounds.map_origin(|_| px(0.0)),
            state.inset(),
            state.tiling,
        )
        .map(|value| value.to_i32())
        .map_size(|value| value.max(0));
        add_rounded_rect(area, state.client_corner_radii, |x, y, width, height| {
            region.add(x, y, width, height);
        });
    } else {
        for (area, radii) in &state.backdrop_blur {
            add_rounded_rect(*area, *radii, |x, y, width, height| {
                region.add(x, y, width, height);
            });
        }
    }

    // Prefer the ext-background-effect protocol, as it is DE agnostic and
    // replaces the deprecated kde-blur protocol, which is no longer supported
    // since KDE Plasma 6.7.
    // https://invent.kde.org/plasma/kwin/-/commit/7f9e0aa1cd2c2ab4fea1097800893b6f780089eb
    if let Some(ref background_effects_manager) = state.globals.background_effects_manager {
        if wanted {
            let background_effects = state.background_effects.get_or_insert_with(|| {
                log::debug!("Using ext-background-effect protocol");
                background_effects_manager.get_background_effect(
                    &state.surface,
                    &state.globals.qh,
                    (),
                )
            });
            background_effects.set_blur_region(Some(&region));
        } else if let Some(background_effects) = state.background_effects.take() {
            background_effects.destroy();
        }
    } else if let Some(ref blur_manager) = state.globals.kde_blur_manager {
        if wanted {
            let blur = state.kde_blur.get_or_insert_with(|| {
                log::debug!("Using kde-blur protocol");
                blur_manager.create(&state.surface, &state.globals.qh, ())
            });
            blur.set_region(Some(&region));
            blur.commit();
        } else {
            blur_manager.unset(&state.surface);
            if let Some(b) = state.kde_blur.take() {
                b.release()
            }
        }
    }

    region.destroy();
}

/// The scene's desktop backdrops as rounded rectangles in surface coordinates.
fn desktop_backdrop_regions(scene: &Scene, scale: f32) -> Vec<(Bounds<i32>, Corners<Pixels>)> {
    scene
        .backdrops
        .iter()
        .filter(|backdrop| backdrop.source == BackdropSource::Desktop)
        .filter_map(|backdrop| {
            let clipped = backdrop.bounds.intersect(&backdrop.content_mask.bounds);
            let x0 = (clipped.origin.x.0 / scale).round() as i32;
            let y0 = (clipped.origin.y.0 / scale).round() as i32;
            let x1 = ((clipped.origin.x.0 + clipped.size.width.0) / scale).round() as i32;
            let y1 = ((clipped.origin.y.0 + clipped.size.height.0) / scale).round() as i32;
            (x1 > x0 && y1 > y0).then(|| {
                let radius = |r: gpui::ScaledPixels| px(r.0 / scale);
                let radii = backdrop.corner_radii;
                (
                    Bounds::new(point(x0, y0), size(x1 - x0, y1 - y0)),
                    Corners {
                        top_left: radius(radii.top_left),
                        top_right: radius(radii.top_right),
                        bottom_right: radius(radii.bottom_right),
                        bottom_left: radius(radii.bottom_left),
                    },
                )
            })
        })
        .collect()
}

pub(crate) trait WindowDecorationsExt {
    fn to_xdg(self) -> zxdg_toplevel_decoration_v1::Mode;
}

impl WindowDecorationsExt for WindowDecorations {
    fn to_xdg(self) -> zxdg_toplevel_decoration_v1::Mode {
        match self {
            WindowDecorations::Client => zxdg_toplevel_decoration_v1::Mode::ClientSide,
            WindowDecorations::Server => zxdg_toplevel_decoration_v1::Mode::ServerSide,
        }
    }
}

pub(crate) trait ResizeEdgeWaylandExt {
    fn to_xdg(self) -> xdg_toplevel::ResizeEdge;
}

impl ResizeEdgeWaylandExt for ResizeEdge {
    fn to_xdg(self) -> xdg_toplevel::ResizeEdge {
        match self {
            ResizeEdge::Top => xdg_toplevel::ResizeEdge::Top,
            ResizeEdge::TopRight => xdg_toplevel::ResizeEdge::TopRight,
            ResizeEdge::Right => xdg_toplevel::ResizeEdge::Right,
            ResizeEdge::BottomRight => xdg_toplevel::ResizeEdge::BottomRight,
            ResizeEdge::Bottom => xdg_toplevel::ResizeEdge::Bottom,
            ResizeEdge::BottomLeft => xdg_toplevel::ResizeEdge::BottomLeft,
            ResizeEdge::Left => xdg_toplevel::ResizeEdge::Left,
            ResizeEdge::TopLeft => xdg_toplevel::ResizeEdge::TopLeft,
        }
    }
}

/// The configuration event is in terms of the window geometry, which we are constantly
/// updating to account for the client decorations. But that's not the area we want to render
/// to, due to our intrusize CSD. So, here we calculate the 'actual' size, by adding back in the insets
fn compute_outer_size(
    inset: Pixels,
    new_size: Option<Size<Pixels>>,
    tiling: Tiling,
) -> Option<Size<Pixels>> {
    new_size.map(|mut new_size| {
        if !tiling.top {
            new_size.height += inset;
        }
        if !tiling.bottom {
            new_size.height += inset;
        }
        if !tiling.left {
            new_size.width += inset;
        }
        if !tiling.right {
            new_size.width += inset;
        }

        new_size
    })
}

fn inset_by_tiling(mut bounds: Bounds<Pixels>, inset: Pixels, tiling: Tiling) -> Bounds<Pixels> {
    if !tiling.top {
        bounds.origin.y += inset;
        bounds.size.height -= inset;
    }
    if !tiling.bottom {
        bounds.size.height -= inset;
    }
    if !tiling.left {
        bounds.origin.x += inset;
        bounds.size.width -= inset;
    }
    if !tiling.right {
        bounds.size.width -= inset;
    }

    bounds
}
