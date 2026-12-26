use std::{
    cell::{RefCell, RefMut},
    hash::Hash,
    io::Write as _,
    mem,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd as _, RawFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use ashpd::WindowIdentifier;
use calloop::{
    LoopHandle, RegistrationToken,
    ping::Ping,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use collections::HashMap;
use filedescriptor::{FileDescriptor, Pipe};
use gpui_util::ResultExt as _;
use http_client::Url;
use smallvec::SmallVec;
use wayland_backend::client::ObjectId;
use wayland_backend::protocol::WEnum;
use wayland_client::event_created_child;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_offer::WlDataOffer;
use wayland_client::protocol::wl_pointer::AxisSource;
use wayland_client::protocol::{
    wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_output, wl_region,
    wl_touch,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
    },
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_hold_v1, zwp_pointer_gesture_pinch_v1, zwp_pointer_gesture_swipe_v1,
    zwp_pointer_gestures_v1,
};
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::{
    self, ZwpPrimarySelectionOfferV1,
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1, zwp_primary_selection_device_v1,
    zwp_primary_selection_source_v1,
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ContentHint, ContentPurpose,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3, zwp_text_input_v3,
};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2, zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};
use wayland_protocols::xdg::system_bell::v1::client::xdg_system_bell_v1;
use wayland_protocols::xdg::toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1;
use wayland_protocols::{
    wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1},
    xdg::dialog::v1::client::xdg_wm_dialog_v1::{self, XdgWmDialogV1},
};
use wayland_protocols::{
    wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1},
    xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1,
};
use wayland_protocols_plasma::blur::client::{org_kde_kwin_blur, org_kde_kwin_blur_manager};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use xkbcommon::xkb::ffi::XKB_KEYMAP_FORMAT_TEXT_V1;
use xkbcommon::xkb::{self, KEYMAP_COMPILE_NO_FLAGS, Keycode};

use super::{
    display::{WaylandDisplay, refresh_interval_from_millihertz},
    window::{UNUSED_SWAPCHAIN_LIFETIME, ImeInput, ResizeEdgeWaylandExt as _, WaylandWindowStatePtr},
};

use crate::linux::{
    DOUBLE_CLICK_INTERVAL, Deadline, LinuxCommon, LinuxKeyboardLayout, SCROLL_LINES,
    capslock_from_xkb, cursor_style_to_icon_names, get_xkb_compose_state, is_within_click_distance,
    keystroke_from_xkb, keystroke_underlying_dead_key, modifiers_from_xkb, new_xkb_context,
    open_uri_internal, read_fd_until, reveal_path_internal,
    wayland::{
        clipboard::{Clipboard, DataOffer, FILE_LIST_MIME_TYPE, TEXT_MIME_TYPES},
        cursor::Cursor,
        drag_icon::DragIcon,
        file_transfer,
        serial::{ActivationContext, Serial, SerialKind, SerialTracker},
        to_shape,
        window::WaylandWindow,
    },
    xdg_desktop_portal::{Event as XDPEvent, XDPEventSource},
};
use gpui::{
    AnyWindowHandle, Bounds, Capslock, CursorStyle, DevicePixels, ExternalDragPayload,
    FileDragPaths, FileDropAction, FileDropEvent, ForegroundExecutor, GraphicalEnvironment,
    KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels,
    PlatformDisplay, PlatformFrameSignal, PlatformInput, PlatformKeyboardLayout, PlatformWindow,
    Point, ResizeEdge, ScrollDelta, ScrollEvent, ScrollSource, SharedString, Size, TextDropEvent,
    TouchEvent, TouchId, TouchPhase, WindowButtonLayout, WindowKind, WindowParams, point, px, size,
};
use gpui_wgpu::{CompositorGpuHint, GpuContext};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_dmabuf_feedback_v1, zwp_linux_dmabuf_v1,
};

/// Used to convert evdev scancode to xkb scancode
const MIN_KEYCODE: u32 = 8;

const UNKNOWN_KEYBOARD_LAYOUT_NAME: SharedString = SharedString::new_static("unknown");
const XDG_ACTIVATION_TOKEN_ENV_VAR: &str = "XDG_ACTIVATION_TOKEN";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeCursorRectangle {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl From<Bounds<Pixels>> for ImeCursorRectangle {
    fn from(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: bounds.origin.x.as_f32() as i32,
            y: bounds.origin.y.as_f32() as i32,
            width: bounds.size.width.as_f32() as i32,
            height: bounds.size.height.as_f32() as i32,
        }
    }
}

trait ImeCursorRectangleSink {
    fn set_ime_cursor_rectangle(&self, x: i32, y: i32, width: i32, height: i32);
    fn commit_ime_state(&self);
}

impl ImeCursorRectangleSink for zwp_text_input_v3::ZwpTextInputV3 {
    fn set_ime_cursor_rectangle(&self, x: i32, y: i32, width: i32, height: i32) {
        self.set_cursor_rectangle(x, y, width, height);
    }

    fn commit_ime_state(&self) {
        self.commit();
    }
}

fn set_ime_cursor_rectangle(
    text_input: &impl ImeCursorRectangleSink,
    cursor_rectangle: ImeCursorRectangle,
) {
    text_input.set_ime_cursor_rectangle(
        cursor_rectangle.x,
        cursor_rectangle.y,
        cursor_rectangle.width,
        cursor_rectangle.height,
    );
}

fn update_ime_cursor_rectangle(
    text_input: &impl ImeCursorRectangleSink,
    last_ime_cursor_rectangle: &mut Option<ImeCursorRectangle>,
    bounds: Bounds<Pixels>,
) {
    let cursor_rectangle = ImeCursorRectangle::from(bounds);
    if *last_ime_cursor_rectangle == Some(cursor_rectangle) {
        return;
    }

    *last_ime_cursor_rectangle = Some(cursor_rectangle);
    set_ime_cursor_rectangle(text_input, cursor_rectangle);
    text_input.commit_ime_state();
}

fn set_ime_cursor_rectangle_after_done(
    text_input: &impl ImeCursorRectangleSink,
    last_ime_cursor_rectangle: &mut Option<ImeCursorRectangle>,
    bounds: Bounds<Pixels>,
    should_commit: bool,
) {
    if should_commit {
        update_ime_cursor_rectangle(text_input, last_ime_cursor_rectangle, bounds);
    } else {
        set_ime_cursor_rectangle(text_input, ImeCursorRectangle::from(bounds));
    }
}

/// Pacing for retry ticks: a fixed 60Hz interval. Retries only occur for throttled or
/// failed-present frames, so matching the output's actual refresh rate wouldn't be observable.
const FRAME_RETRY_INTERVAL: Duration = Duration::from_micros(16_667);

pub(crate) fn take_startup_activation_token_from_environment() -> Option<String> {
    let token = std::env::var(XDG_ACTIVATION_TOKEN_ENV_VAR)
        .ok()
        .filter(|token| !token.is_empty());
    // Per the xdg-activation spec, so that programs we launch don't inherit the token.
    // SAFETY: `LinuxPlatform::new` calls this before it starts any threads.
    unsafe { std::env::remove_var(XDG_ACTIVATION_TOKEN_ENV_VAR) };
    token
}

/// Takes the Wayland connection that `WAYLAND_SOCKET` hands to this process, as libwayland does.
pub(crate) fn take_wayland_socket_from_environment() -> Option<UnixStream> {
    const WAYLAND_SOCKET_ENV_VAR: &str = "WAYLAND_SOCKET";
    let value = std::env::var_os(WAYLAND_SOCKET_ENV_VAR)?;
    // Removed so that programs we launch don't inherit it, as libwayland does.
    // SAFETY: `LinuxPlatform::new` calls this before it starts any threads.
    unsafe { std::env::remove_var(WAYLAND_SOCKET_ENV_VAR) };
    let Some(fd) = value
        .to_str()
        .and_then(|value| value.parse::<RawFd>().ok())
        .filter(|fd| *fd >= 0)
    else {
        log::error!("ignoring WAYLAND_SOCKET={value:?}, which is not a file descriptor");
        return None;
    };
    // SAFETY: the process that started us passes this descriptor for us to own. It is inherited
    // across exec, so mark it close-on-exec to keep it from programs we launch.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags == -1 || libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) == -1 {
            log::error!(
                "ignoring WAYLAND_SOCKET={fd}: {}",
                std::io::Error::last_os_error()
            );
            return None;
        }
        Some(UnixStream::from_raw_fd(fd))
    }
}

#[derive(Clone)]
pub struct Globals {
    pub qh: QueueHandle<WaylandClientStatePtr>,
    pub activation: Option<xdg_activation_v1::XdgActivationV1>,
    pub compositor: wl_compositor::WlCompositor,
    pub cursor_shape_manager: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    pub data_device_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    pub primary_selection_manager:
        Option<zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1>,
    pub wm_base: xdg_wm_base::XdgWmBase,
    pub shm: wl_shm::WlShm,
    pub seat: wl_seat::WlSeat,
    pub viewporter: Option<wp_viewporter::WpViewporter>,
    pub subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    pub fractional_scale_manager:
        Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    pub decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    pub layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    pub kde_blur_manager: Option<org_kde_kwin_blur_manager::OrgKdeKwinBlurManager>,
    pub background_effects_manager:
        Option<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1>,
    pub text_input_manager: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    pub gesture_manager: Option<zwp_pointer_gestures_v1::ZwpPointerGesturesV1>,
    pub dialog: Option<xdg_wm_dialog_v1::XdgWmDialogV1>,
    pub foreign_importer: Option<zxdg_importer_v2::ZxdgImporterV2>,
    pub foreign_exporter: Option<zxdg_exporter_v2::ZxdgExporterV2>,
    pub system_bell: Option<xdg_system_bell_v1::XdgSystemBellV1>,
    pub toplevel_tag: Option<xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1>,
    pub presentation: Option<wp_presentation::WpPresentation>,
    pub gtk_shell: Option<super::gtk_shell::GtkShell>,
    pub executor: ForegroundExecutor,
    pub frame_ping: Ping,
}

impl Globals {
    fn new(
        globals: GlobalList,
        executor: ForegroundExecutor,
        qh: QueueHandle<WaylandClientStatePtr>,
        seat: wl_seat::WlSeat,
        frame_ping: Ping,
    ) -> anyhow::Result<Self> {
        let dialog_v = XdgWmDialogV1::interface().version;
        Ok(Globals {
            activation: globals.bind(&qh, 1..=1, ()).ok(),
            compositor: globals
                .bind(
                    &qh,
                    wl_surface::REQ_SET_BUFFER_SCALE_SINCE
                        ..=wl_surface::EVT_PREFERRED_BUFFER_SCALE_SINCE,
                    (),
                )
                .context("Wayland compositor does not provide a compatible wl_compositor")?,
            cursor_shape_manager: globals.bind(&qh, 1..=1, ()).ok(),
            data_device_manager: globals
                .bind(
                    &qh,
                    WL_DATA_DEVICE_MANAGER_VERSION..=WL_DATA_DEVICE_MANAGER_VERSION,
                    (),
                )
                .ok(),
            primary_selection_manager: globals.bind(&qh, 1..=1, ()).ok(),
            shm: globals
                .bind(&qh, 1..=1, ())
                .context("Wayland compositor does not provide wl_shm")?,
            seat,
            // Accept any xdg_wm_base version up to 6, which added the `suspended`
            // toplevel state; older compositors bind at their own version.
            wm_base: globals
                .bind(&qh, 1..=6, ())
                .context("Wayland compositor does not provide xdg_wm_base")?,
            viewporter: globals.bind(&qh, 1..=1, ()).ok(),
            subcompositor: globals.bind(&qh, 1..=1, ()).ok(),
            fractional_scale_manager: globals.bind(&qh, 1..=1, ()).ok(),
            decoration_manager: globals.bind(&qh, 1..=1, ()).ok(),
            layer_shell: globals.bind(&qh, 1..=5, ()).ok(),
            kde_blur_manager: globals.bind(&qh, 1..=1, ()).ok(),
            background_effects_manager: globals.bind(&qh, 1..=1, ()).ok(),
            text_input_manager: globals.bind(&qh, 1..=1, ()).ok(),
            gesture_manager: globals.bind(&qh, 1..=3, ()).ok(),
            dialog: globals.bind(&qh, dialog_v..=dialog_v, ()).ok(),
            foreign_importer: globals.bind(&qh, 1..=1, ()).ok(),
            foreign_exporter: globals.bind(&qh, 1..=1, ()).ok(),
            system_bell: globals.bind(&qh, 1..=1, ()).ok(),
            toplevel_tag: globals.bind(&qh, 1..=1, ()).ok(),
            presentation: globals.bind(&qh, 1..=1, ()).ok(),
            gtk_shell: super::gtk_shell::GtkShell::bind(&globals),
            executor,
            qh,
            frame_ping,
        })
    }
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Hash)]
pub struct InProgressOutput {
    name: Option<String>,
    scale: Option<i32>,
    position: Option<Point<DevicePixels>>,
    size: Option<Size<DevicePixels>>,
    subpixel: Option<wl_output::Subpixel>,
    refresh_interval: Option<Duration>,
}

impl InProgressOutput {
    fn complete(&self) -> Option<Output> {
        if let Some((position, size)) = self.position.zip(self.size) {
            let scale = self.scale.unwrap_or(1);
            Some(Output {
                name: self.name.clone(),
                scale,
                bounds: Bounds::new(position, size),
                subpixel: self.subpixel,
                refresh_interval: self.refresh_interval,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub struct Output {
    pub name: Option<String>,
    pub scale: i32,
    pub bounds: Bounds<DevicePixels>,
    pub subpixel: Option<wl_output::Subpixel>,
    pub refresh_interval: Option<Duration>,
}

pub(crate) struct WaylandClientState {
    serial_tracker: SerialTracker,
    globals: Globals,
    pub gpu_context: GpuContext,
    pub compositor_gpu: Option<CompositorGpuHint>,
    wl_seat: wl_seat::WlSeat, // TODO: Multi seat support
    wl_pointer: Option<wl_pointer::WlPointer>,
    pinch_gesture: Option<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1>,
    swipe_gesture: Option<zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1>,
    hold_gesture: Option<zwp_pointer_gesture_hold_v1::ZwpPointerGestureHoldV1>,
    trackpad: Option<(ObjectId, gpui::TrackpadEvent)>,
    pointer_surface: Option<ObjectId>,
    pinch_scale: f32,
    wl_keyboard: Option<wl_keyboard::WlKeyboard>,
    wl_touch: Option<wl_touch::WlTouch>,
    /// By the id the compositor reuses once the touch has ended.
    touches: HashMap<i32, ActiveTouch>,
    last_touch: TouchId,
    cursor_shape_device: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    data_device: Option<wl_data_device::WlDataDevice>,
    primary_selection: Option<zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1>,
    text_input: Option<zwp_text_input_v3::ZwpTextInputV3>,
    pre_edit_text: Option<String>,
    ime_pre_edit: Option<String>,
    composing: bool,
    last_ime_cursor_rectangle: Option<ImeCursorRectangle>,
    // Surface to Window mapping
    windows: HashMap<ObjectId, WaylandWindowStatePtr>,
    // Output to scale mapping
    outputs: HashMap<ObjectId, Output>,
    // Kept after each `done`, since outputs only resend the properties that
    // changed before the next one.
    in_progress_outputs: HashMap<ObjectId, InProgressOutput>,
    wl_outputs: HashMap<ObjectId, wl_output::WlOutput>,
    // Registry global names of the outputs, for `global_remove`.
    output_globals: HashMap<u32, ObjectId>,
    keyboard_layout: LinuxKeyboardLayout,
    keymap_state: Option<xkb::State>,
    compose_state: Option<xkb::compose::State>,
    drag: DragState,
    /// Newest last. An app can still be reading an earlier one's files when the next starts.
    external_drags: Vec<ExternalDrag>,
    click: ClickState,
    repeat: KeyRepeat,
    pub modifiers: Modifiers,
    pub capslock: Capslock,
    pub mouse_location: Option<Point<Pixels>>,
    axis_frame: AxisFrame,
    finger_axes: u8,
    enter_token: Option<()>,
    button_pressed: Option<MouseButton>,
    mouse_focused_window: Option<WaylandWindowStatePtr>,
    /// The window whose frame the pointer is on, with the frame's surface under it.
    frame_under_pointer: Option<(WaylandWindowStatePtr, ObjectId)>,
    pressed_onto_frame: Option<PressOntoFrame>,
    /// The button down as the pointer left a window. Mutter moves the pointer's focus between a
    /// window's own surfaces during a press, with the enter right behind the leave; a button the
    /// compositor took over is gone by the time the pointer is back.
    held_button: Option<(WaylandWindowStatePtr, MouseButton)>,
    keyboard_focused_window: Option<WaylandWindowStatePtr>,
    /// The last surface the keyboard entered, kept once it left.
    last_keyboard_surface: Option<ObjectId>,
    loop_handle: LoopHandle<'static, ()>,
    cursor_style: Option<CursorStyle>,
    cursor_hidden_window: Option<WaylandWindowStatePtr>,
    clipboard: Clipboard,
    data_offers: Vec<DataOffer<WlDataOffer>>,
    primary_data_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>,
    cursor: Cursor,
    startup_activation_token: Option<String>,
    /// The environment this connection was made in, without its activation token.
    graphical_environment: GraphicalEnvironment,
    /// Long-lived sources this client registered on the loop, removed when it drops.
    registrations: Vec<RegistrationToken>,
    pub common: Rc<RefCell<LinuxCommon>>,
    ime_enabled: Option<bool>,
}

/// A finger on the screen. Its events go to the window it came down on until it is lifted.
struct ActiveTouch {
    id: TouchId,
    window: WaylandWindowStatePtr,
    position: Point<Pixels>,
}

impl ActiveTouch {
    fn event(&self, phase: TouchPhase) -> PlatformInput {
        PlatformInput::Touch(TouchEvent {
            id: self.id,
            phase,
            position: self.position,
            predicted_position: None,
            force: None,
        })
    }
}

/// The frame's surface a press that began in the window has moved onto: until `button` is released
/// its events are the window's.
struct PressOntoFrame {
    surface: ObjectId,
    /// The surface's in the window.
    origin: Point<Pixels>,
    button: MouseButton,
}

/// The button still down after `released` went up, with `held` down on the way onto the frame.
fn button_after_release(held: Option<MouseButton>, released: MouseButton) -> Option<MouseButton> {
    held.filter(|held| *held != released)
}

/// Files being read from the drag that offers them, over the window it entered.
struct Reading<DataOffer, Window> {
    data_offer: DataOffer,
    window: Window,
    deadline: Deadline,
}

struct DragState<DataOffer = wl_data_offer::WlDataOffer, Window = WaylandWindowStatePtr> {
    data_offer: Option<DataOffer>,
    window: Option<Window>,
    /// The window under the drag moves files, and says whether it took them.
    takes_moves: bool,
    /// What a drop where the drag is does, whatever the keys.
    action: Option<FileDropAction>,
    position: Point<Pixels>,
    /// The keys the action agreed on with the source stands for.
    modifiers: Modifiers,
    uri_read_generation: u64,
    reading: Option<Reading<DataOffer, Window>>,
    /// The button went up before the files were known. The offer is good until it is finished,
    /// so the drop waits for them.
    dropped: bool,
    /// How many of the things the source named the window did not hear of.
    left_out: usize,
    /// The type the source offers text in.
    text: Option<&'static str>,
    /// The source offers no files.
    text_only: bool,
    /// The window asked for the text of the drop, and not for its files.
    reads_text: bool,
    /// The offer of a drop whose window has yet to say whether it took the files, or the text.
    unsettled: Option<(DataOffer, Window)>,
}

/// How long the app a drop comes from has to name the files, from the release on.
const FILES_READ_LIMIT: Duration = Duration::from_secs(10);

/// The files a drag names, and how many of the things it names are not among them.
struct DraggedFiles {
    paths: SmallVec<[PathBuf; 2]>,
    left_out: usize,
}

impl DraggedFiles {
    fn named(&self) -> usize {
        self.paths.len() + self.left_out
    }
}

/// The actions to agree on with a source that lets `source` be done, and the preferred one. Of two
/// the compositor picks Copy over the preferred one while Control is held, so an `action` that no
/// key changes goes alone.
fn offered_actions(
    source: DndAction,
    takes_moves: bool,
    action: Option<FileDropAction>,
) -> (DndAction, DndAction) {
    let only = match action {
        _ if !takes_moves => return (DndAction::Copy, DndAction::Copy),
        Some(FileDropAction::Copy) => DndAction::Copy,
        Some(FileDropAction::Move) => DndAction::Move,
        None => DndAction::empty(),
    };
    if !only.is_empty() && source.contains(only) {
        (only, only)
    } else {
        (DndAction::Copy | DndAction::Move, DndAction::Move)
    }
}

/// The keys `action` stands for in a window that `takes_moves`: any other only ever copies.
fn keys_of_action(action: DndAction, takes_moves: bool) -> Modifiers {
    Modifiers {
        control: takes_moves && action == DndAction::Copy,
        ..Modifiers::default()
    }
}

trait FileDragDataOffer {
    fn finish(&self);
    fn destroy(&self);
}

impl FileDragDataOffer for wl_data_offer::WlDataOffer {
    fn finish(&self) {
        wl_data_offer::WlDataOffer::finish(self);
    }

    fn destroy(&self) {
        wl_data_offer::WlDataOffer::destroy(self);
    }
}

type DragInputs<Window> = SmallVec<[(Window, PlatformInput); 2]>;

impl<DataOffer, Window> DragState<DataOffer, Window>
where
    DataOffer: FileDragDataOffer + Clone,
    Window: Clone,
{
    /// The drag entered `window` at `position`. The files under it are read off the main thread,
    /// and the pointer can move on, or stop where it drops, before they are known.
    fn begin_uri_read(
        &mut self,
        position: Point<Pixels>,
        data_offer: DataOffer,
        window: Window,
        takes_moves: bool,
    ) -> (u64, Deadline) {
        let deadline = Deadline::default();
        self.enter(position, takes_moves);
        self.reading = Some(Reading {
            data_offer,
            window,
            deadline: deadline.clone(),
        });
        (self.uri_read_generation, deadline)
    }

    fn enter(&mut self, position: Point<Pixels>, takes_moves: bool) {
        self.position = position;
        self.takes_moves = takes_moves;
        self.action = None;
        self.modifiers = Modifiers::default();
        self.uri_read_generation = self.uri_read_generation.wrapping_add(1);
        self.dropped = false;
        self.left_out = 0;
        self.text = None;
        self.text_only = false;
        self.reads_text = false;
    }

    /// Text without files entered `window` at `position`. It is only ever copied, and read once it
    /// is dropped.
    fn enter_text(
        &mut self,
        position: Point<Pixels>,
        data_offer: DataOffer,
        window: Window,
        text: &'static str,
    ) -> Option<(Window, PlatformInput)> {
        self.enter(position, false);
        self.text = Some(text);
        self.text_only = true;
        self.data_offer = Some(data_offer);
        self.window = Some(window);
        self.handle_motion(position)
    }

    /// The window `is_window` knows wants the text of the drop on it. Returns the offer to ask.
    fn read_text(&mut self, is_window: impl Fn(&Window) -> bool) -> Option<DataOffer> {
        self.text?;
        let dropped = self.dropped;
        let reading = self
            .reading
            .take_if(|reading| dropped && is_window(&reading.window));
        if let Some(reading) = reading {
            reading.deadline.set(Instant::now());
            self.dropped = false;
            self.unsettled = Some((reading.data_offer, reading.window));
        }
        let (data_offer, _) = self
            .unsettled
            .as_ref()
            .filter(|(_, over)| is_window(over))?;
        self.reads_text = true;
        // The read has a limit of its own, which can be past that of the drop.
        self.uri_read_generation = self.uri_read_generation.wrapping_add(1);
        Some(data_offer.clone())
    }

    /// What a drop on the window `is_window` knows does now. Returns the offer to tell, if that is
    /// news and the drop still to come.
    fn set_action(
        &mut self,
        is_window: impl FnOnce(&Window) -> bool,
        action: Option<FileDropAction>,
    ) -> Option<DataOffer> {
        let fixed = !self.takes_moves && !self.text_only;
        if self.dropped || fixed || self.action == action {
            return None;
        }
        let reading = self.reading.as_ref();
        let reading = reading.map(|reading| (&reading.data_offer, &reading.window));
        let entered = self.data_offer.as_ref().zip(self.window.as_ref());
        let (data_offer, _) = reading.or(entered).filter(|(_, over)| is_window(over))?;
        self.action = action;
        Some(data_offer.clone())
    }

    /// Another drag begins: what an earlier one still waited for does not come.
    fn supersede(&mut self) -> Option<(Window, PlatformInput)> {
        self.settle(|_| true, false);
        self.cancel_uri_read()
    }

    /// Where the files still being read are.
    fn awaited(&self) -> Option<(Window, PlatformInput)> {
        let reading = self.reading.as_ref().filter(|_| !self.dropped)?;
        let over = FileDropEvent::Awaited(Some((self.position, self.modifiers)));
        Some((reading.window.clone(), PlatformInput::FileDrop(over)))
    }

    /// Gives up on the files being read. The window hears that they do not come.
    fn cancel_uri_read(&mut self) -> Option<(Window, PlatformInput)> {
        let reading = self.reading.take()?;
        reading.deadline.set(Instant::now());
        reading.data_offer.destroy();
        let event = if mem::take(&mut self.dropped) {
            FileDropEvent::Arrived(None)
        } else {
            FileDropEvent::Awaited(None)
        };
        Some((reading.window, PlatformInput::FileDrop(event)))
    }

    /// The time for the drop of read `generation` is up: a window that still waits for the files
    /// hears that they do not come, and one that never said it took them did not.
    fn expire(&mut self, generation: u64) -> Option<(Window, PlatformInput)> {
        if self.uri_read_generation != generation {
            return None;
        }
        self.settle(|_| true, false);
        self.cancel_uri_read()
    }

    /// The files are the window's. The source can delete what it hears was moved, so it hears
    /// nothing of a move until the window has said it took them. One that has text too is asked for
    /// it before it hears that the drag is over.
    fn hand_over(&mut self, data_offer: DataOffer, window: Window) {
        if self.takes_moves || self.text.is_some() {
            self.unsettled = Some((data_offer, window));
        } else {
            data_offer.finish();
            data_offer.destroy();
        }
    }

    /// Answers the source of the files last dropped on the window `is_window` knows.
    fn settle(&mut self, is_window: impl FnOnce(&Window) -> bool, taken: bool) {
        let Some((data_offer, _)) = self.unsettled.take_if(|(_, window)| is_window(window)) else {
            return;
        };
        let done = if self.text_only || self.reads_text {
            // The text of files that were to be moved: they stay.
            taken && (!self.takes_moves || self.modifiers.control)
        } else {
            // One answer goes for every file.
            !self.takes_moves || taken && self.left_out == 0
        };
        if done {
            data_offer.finish();
        }
        data_offer.destroy();
    }

    fn is_uri_read_current(&self, generation: u64) -> bool {
        self.reading.is_some() && self.uri_read_generation == generation
    }

    fn handle_motion(&mut self, position: Point<Pixels>) -> Option<(Window, PlatformInput)> {
        if self.dropped {
            return None;
        }
        self.position = position;
        let Some(window) = self.window.clone() else {
            return self.awaited();
        };
        let event = if self.text_only {
            FileDropEvent::Text(TextDropEvent::Over(position))
        } else {
            FileDropEvent::Pending { position }
        };
        Some((window, PlatformInput::FileDrop(event)))
    }

    /// The source and the compositor settled on another action.
    fn handle_action(&mut self, keys: impl FnOnce(&Window) -> Modifiers) -> DragInputs<Window> {
        if self.dropped || self.text_only {
            return SmallVec::new();
        }
        let reading = self.reading.as_ref().map(|reading| &reading.window);
        let Some(window) = self.window.as_ref().or(reading) else {
            return SmallVec::new();
        };
        self.modifiers = keys(window);
        let Some(window) = self.window.clone() else {
            return self.awaited().into_iter().collect();
        };
        SmallVec::from_buf(
            [
                FileDropEvent::Modifiers(self.modifiers),
                FileDropEvent::Pending {
                    position: self.position,
                },
            ]
            .map(|event| (window.clone(), PlatformInput::FileDrop(event))),
        )
    }

    fn handle_leave(&mut self) -> Option<(Window, PlatformInput)> {
        // The compositor sends a leave after the drop too.
        if self.dropped {
            return None;
        }
        if self.reading.is_some() {
            return self.cancel_uri_read();
        }
        let window = self.window.take()?;
        self.data_offer.take()?.destroy();
        let event = if self.text_only {
            FileDropEvent::Text(TextDropEvent::Left)
        } else {
            FileDropEvent::Exited
        };
        Some((window, PlatformInput::FileDrop(event)))
    }

    /// The drop is on what is under the pointer now, whether or not the files are known yet.
    fn handle_drop(&mut self) -> Option<(Window, PlatformInput)> {
        let position = self.position;
        if let Some(Reading {
            window, deadline, ..
        }) = &self.reading
        {
            self.dropped = true;
            deadline.set(Instant::now() + FILES_READ_LIMIT);
            let held = FileDropEvent::Held {
                position,
                modifiers: self.modifiers,
            };
            return Some((window.clone(), PlatformInput::FileDrop(held)));
        }
        let window = self.window.take()?;
        let data_offer = self.data_offer.take()?;
        self.hand_over(data_offer, window.clone());
        let event = if self.text_only {
            FileDropEvent::Text(TextDropEvent::Dropped(position))
        } else {
            FileDropEvent::Submit { position }
        };
        Some((window, PlatformInput::FileDrop(event)))
    }

    /// The files are known, or `None` when there is nothing to drop: the drag enters the window,
    /// or they follow the drop that waited for them.
    fn complete_uri_read(
        &mut self,
        generation: u64,
        files: Option<DraggedFiles>,
    ) -> DragInputs<Window> {
        if !self.is_uri_read_current(generation) {
            return SmallVec::new();
        }
        let Some(files) = files else {
            return self.cancel_uri_read().into_iter().collect();
        };
        let Some(Reading {
            data_offer, window, ..
        }) = self.reading.take()
        else {
            return SmallVec::new();
        };
        let paths = gpui::ExternalPaths(files.paths);
        self.left_out = files.left_out;
        let left_out = FileDropEvent::LeftOut(files.left_out);
        if mem::take(&mut self.dropped) {
            self.hand_over(data_offer, window.clone());
            return [left_out, FileDropEvent::Arrived(Some(paths))]
                .into_iter()
                .map(|event| (window.clone(), PlatformInput::FileDrop(event)))
                .collect();
        }
        self.data_offer = Some(data_offer);
        self.window = Some(window.clone());
        [
            left_out,
            FileDropEvent::Modifiers(self.modifiers),
            FileDropEvent::Entered {
                position: self.position,
                paths,
            },
        ]
        .into_iter()
        .map(|event| (window.clone(), PlatformInput::FileDrop(event)))
        .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DataSourceKind {
    Clipboard,
    Drag,
}

pub(crate) struct ExternalDrag {
    source: wl_data_source::WlDataSource,
    paths: FileDragPaths,
    window: WaylandWindowStatePtr,
    /// Destroyed with the drag; the compositor drops the picture then.
    _icon: Option<DragIcon>,
}

fn file_uri_list(paths: &FileDragPaths) -> String {
    paths
        .entries()
        .iter()
        .filter_map(|(path, _)| Url::from_file_path(path).ok())
        .fold(String::new(), |mut list, url| {
            list.push_str(url.as_str());
            list.push_str("\r\n");
            list
        })
}

/// The paths as text, one a line, for what takes text but no files.
fn file_names(paths: &FileDragPaths) -> String {
    let names: Vec<_> = paths
        .entries()
        .iter()
        .map(|(path, _)| path.to_string_lossy())
        .collect();
    names.join("\n")
}

/// The local files a `text/uri-list` names. The path of any other URL (`trash:///Documents`) is
/// one in a tree of its own, not a file's. A `#` or `?` in a name is escaped in its URL: one
/// that is not would cut the path short, to that of another file.
fn files_of_uri_list(list: &str) -> DraggedFiles {
    let mut files = DraggedFiles {
        paths: SmallVec::new(),
        left_out: 0,
    };
    for line in list.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let path = Url::parse(line).ok().and_then(|url| {
            let local = url.scheme() == "file" && url.query().is_none() && url.fragment().is_none();
            let path = local.then(|| url.to_file_path().ok()).flatten()?;
            // Apps carry a path as text, which has no way to say this one.
            path.to_str().is_some().then_some(path)
        });
        match path {
            Some(path) => files.paths.push(path),
            None => files.left_out += 1,
        }
    }
    if files.left_out > 0 {
        log::warn!("{} things of a drag have no path", files.left_out);
    }
    files
}

/// What the portal gave for a list of `named` things. It says nothing of those it could not give.
fn files_of_portal(named: usize, paths: Vec<PathBuf>) -> DraggedFiles {
    let given = paths.len();
    let paths: SmallVec<_> = paths
        .into_iter()
        .filter(|path| path.is_absolute() && path.to_str().is_some() && is_there(path))
        .collect();
    DraggedFiles {
        left_out: given.max(named) - paths.len(),
        paths,
    }
}

fn is_there(path: &PathBuf) -> bool {
    path.symlink_metadata().is_ok()
}

/// The files of a drag: what its `text/uri-list` names, or what the document portal has under the
/// key it offers as `transfer`.
async fn read_dragged_files(
    list: FileDescriptor,
    data_offer: wl_data_offer::WlDataOffer,
    transfer: Option<&'static str>,
    connection: Connection,
    deadline: Deadline,
) -> anyhow::Result<DraggedFiles> {
    let read = |fd| anyhow::Ok(String::from_utf8(read_fd_until(fd, &deadline)?)?);
    let files = files_of_uri_list(&read(list)?);
    // A sandboxed app names its files by paths only it has.
    let known = files.left_out == 0 && !files.paths.is_empty() && files.paths.iter().all(is_there);
    let Some(mime_type) = transfer.filter(|_| !known) else {
        return Ok(files);
    };
    let fd = receive_offer(&data_offer, mime_type);
    connection.flush()?;
    let transferred = async {
        let key = read(fd)?;
        file_transfer::retrieve(key.trim_end_matches('\0')).await
    };
    match transferred.await {
        Ok(paths) => Ok(files_of_portal(files.named(), paths)),
        Err(error) => {
            log::error!("no files from the portal: {error:#}");
            Ok(files)
        }
    }
}

/// Asks for `offer`'s data as `mime_type` and returns the end of the pipe it comes in at.
fn receive_offer(offer: &wl_data_offer::WlDataOffer, mime_type: &str) -> FileDescriptor {
    let pipe = Pipe::new().unwrap();
    offer.receive(mime_type.to_string(), unsafe {
        BorrowedFd::borrow_raw(pipe.write.as_raw_fd())
    });
    pipe.read
}

pub struct ClickState {
    last_mouse_button: Option<MouseButton>,
    last_click_ms: u32,
    last_location: Point<Pixels>,
    current_count: usize,
}

pub(crate) struct KeyRepeat {
    characters_per_second: u32,
    delay: Duration,
    current_id: u64,
    current_keycode: Option<xkb::Keycode>,
}

impl KeyRepeat {
    /// Whether the repeat scheduled as `id` still runs.
    fn is_current(&self, id: u64) -> bool {
        id == self.current_id && self.current_keycode.is_some()
    }

    /// Ends the held key's repeat: its scheduled timer drops on its next tick.
    fn cancel(&mut self) {
        self.current_id += 1;
        self.current_keycode = None;
    }
}

pub(crate) enum PendingActivation {
    /// URI to open in the web browser.
    Uri(String),
    /// Path to open in the file explorer.
    Path(PathBuf),
    /// A window from ourselves to raise.
    Window(ObjectId),
    /// Another process that opens a window for us.
    HandOver(Answer),
}

/// Waits for the one string an object is made to tell.
pub(crate) struct Answer(std::sync::Mutex<Option<futures::channel::oneshot::Sender<String>>>);

impl Answer {
    pub(crate) fn new() -> (Self, futures::channel::oneshot::Receiver<String>) {
        let (sender, receiver) = futures::channel::oneshot::channel();
        (Self(std::sync::Mutex::new(Some(sender))), receiver)
    }

    fn give(&self, answer: String) {
        if let Some(sender) = self.0.lock().unwrap().take() {
            sender.send(answer).ok();
        }
    }
}

impl WaylandClientState {
    /// Tells the source of the drag over a window what a drop there does.
    fn offer_actions(&self, data_offer: &wl_data_offer::WlDataOffer) {
        let mut offers = self.data_offers.iter();
        let source = offers.find(|offer| offer.inner.id() == data_offer.id());
        if self.drag.text_only {
            let takes = self.drag.action == Some(FileDropAction::Copy);
            let text = self.drag.text.filter(|_| takes);
            let serial = self.serial_tracker.get(SerialKind::DataDevice);
            data_offer.accept(serial.as_raw(), text.map(str::to_string));
            let action = if takes {
                DndAction::Copy
            } else {
                DndAction::empty()
            };
            data_offer.set_actions(action, action);
            return;
        }
        let source = source.map_or(DndAction::empty(), |offer| offer.source_actions);
        let (actions, preferred) =
            offered_actions(source, self.drag.takes_moves, self.drag.action);
        data_offer.set_actions(actions, preferred);
    }

    /// Whether a compositor lets this application set a selection now. A seat without a keyboard has
    /// the pointer to go by.
    fn has_selection_focus(&self) -> bool {
        self.keyboard_focused_window.is_some()
            || self.wl_keyboard.is_none() && self.mouse_focused_window.is_some()
    }

    /// Activates a window that opens with the token it was given, or the one the app was started
    /// with.
    fn consume_activation_token(
        &mut self,
        surface: &wl_surface::WlSurface,
        given: Option<String>,
    ) {
        let Some(token) = given.or_else(|| self.startup_activation_token.take()) else {
            return;
        };
        let Some(activation) = self.globals.activation.as_ref() else {
            return;
        };
        activation.activate(token, surface);
    }
}

/// This struct is required to conform to Rust's orphan rules, so we can dispatch on the state but hand the
/// window to GPUI.
#[derive(Clone)]
pub struct WaylandClientStatePtr(Weak<RefCell<WaylandClientState>>);

impl WaylandClientStatePtr {
    pub fn get_client(&self) -> Rc<RefCell<WaylandClientState>> {
        self.0
            .upgrade()
            .expect("The pointer should always be valid when dispatching in wayland")
    }

    /// Reports that the outputs may have changed. The client state and
    /// `LinuxCommon` must not be borrowed, since GPUI reads the displays while
    /// handling it.
    fn report_displays_changed(&self) {
        let common = self.get_client().borrow().common.clone();
        let callback = common.borrow_mut().callbacks.displays_changed.take();
        if let Some(mut callback) = callback {
            callback();
            common
                .borrow_mut()
                .callbacks
                .displays_changed
                .get_or_insert(callback);
        }
    }

    /// Returns the client, or `None` if it was dropped, for example by a switch to headless mode.
    pub fn try_get_client(&self) -> Option<Rc<RefCell<WaylandClientState>>> {
        self.0.upgrade()
    }

    pub fn window(&self, surface_id: &ObjectId) -> Option<WaylandWindowStatePtr> {
        get_window(&mut self.try_get_client()?.borrow_mut(), surface_id)
    }

    /// The only output, when exactly one is connected.
    pub fn sole_output(&self) -> Option<(ObjectId, Output)> {
        let client = self.try_get_client()?;
        let state = client.try_borrow().ok()?;
        let mut outputs = state.outputs.iter();
        let (id, output) = outputs.next()?;
        if outputs.next().is_some() {
            return None;
        }
        Some((id.clone(), output.clone()))
    }

    pub fn dispatch_scheduled_frames(&self) {
        let Some(client) = self.0.upgrade() else {
            return;
        };
        // Release the client borrow before ticking: the tick re-enters GPUI, which can
        // borrow the client again (e.g. IME updates).
        let windows = client
            .borrow()
            .windows
            .values()
            .cloned()
            .collect::<Vec<WaylandWindowStatePtr>>();
        for window in windows {
            window.scheduled_frame_fired();
        }
    }

    /// Queue a retry tick for `surface_id` one refresh interval from now. An immediate
    /// retry would spin against the frame-rate throttle that deferred the draw in the
    /// first place.
    pub fn schedule_frame_retry(&self, surface_id: &ObjectId) {
        let client = self.get_client();
        let state = client.borrow();
        let surface_id = surface_id.clone();
        let this = self.clone();
        if let Err(err) = state.loop_handle.insert_source(
            Timer::from_duration(FRAME_RETRY_INTERVAL),
            move |deadline, _, _| {
                let Some(client) = this.0.upgrade() else {
                    return TimeoutAction::Drop;
                };
                let window = get_window(&mut client.borrow_mut(), &surface_id);
                if let Some(window) = window {
                    window.retry_timer_fired(deadline);
                }
                TimeoutAction::Drop
            },
        ) {
            log::error!("Failed to schedule frame retry: {err}");
        }
    }

    /// Has the window let go of its swapchain after [`UNUSED_SWAPCHAIN_LIFETIME`], if it is
    /// still hidden then.
    pub fn schedule_swapchain_release(&self, surface_id: &ObjectId) {
        let Some(client) = self.try_get_client() else {
            return;
        };
        let state = client.borrow();
        let surface_id = surface_id.clone();
        let this = self.clone();
        if let Err(err) = state.loop_handle.insert_source(
            Timer::from_duration(UNUSED_SWAPCHAIN_LIFETIME),
            move |_, _, _| {
                if let Some(window) = this.window(&surface_id) {
                    window.release_hidden_swapchain();
                }
                TimeoutAction::Drop
            },
        ) {
            log::error!("Failed to schedule a swapchain release: {err}");
        }
    }

    /// Has the window let go of its swapchain once it has drawn nothing for
    /// [`UNUSED_SWAPCHAIN_LIFETIME`].
    pub fn schedule_idle_swapchain_release(&self, surface_id: &ObjectId) {
        let Some(client) = self.try_get_client() else {
            return;
        };
        let state = client.borrow();
        let surface_id = surface_id.clone();
        let this = self.clone();
        if let Err(err) = state.loop_handle.insert_source(
            Timer::from_duration(UNUSED_SWAPCHAIN_LIFETIME),
            move |_, _, _| {
                this.window(&surface_id)
                    .and_then(|window| window.release_idle_swapchain())
                    .map_or(TimeoutAction::Drop, TimeoutAction::ToDuration)
            },
        ) {
            log::error!("Failed to schedule a swapchain release: {err}");
        }
    }

    pub fn get_serial(&self, kind: SerialKind) -> Serial {
        self.0.upgrade().unwrap().borrow().serial_tracker.get(kind)
    }

    pub fn activation_context(&self) -> Option<ActivationContext> {
        self.0
            .upgrade()?
            .borrow()
            .serial_tracker
            .activation_context()
    }

    /// The window's answer to the files last dropped on it.
    pub fn settle_file_drop(&self, window: &WaylandWindowStatePtr, taken: bool) {
        let client = self.get_client();
        let settles = |over: &WaylandWindowStatePtr| over.ptr_eq(window);
        client.borrow_mut().drag.settle(settles, taken);
    }

    /// The text of what was last dropped on the window.
    pub fn read_dropped_text(&self, window: &WaylandWindowStatePtr) -> gpui::Task<Option<String>> {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        let Some(dropped) = state.drag.read_text(|over| over.ptr_eq(window)) else {
            return gpui::Task::ready(None);
        };
        let mut offers = state.data_offers.iter();
        let Some(offer) = offers.find(|offer| offer.inner.id() == dropped.id()) else {
            return gpui::Task::ready(None);
        };
        let executor = state.common.borrow().background_executor.clone();
        state.clipboard.read_drop(offer, &executor)
    }

    /// What a drop on the window does where the drag is now, or `None` where the keys decide.
    pub fn set_file_drop_action(
        &self,
        window: &WaylandWindowStatePtr,
        action: Option<FileDropAction>,
    ) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        let over = |over: &WaylandWindowStatePtr| over.ptr_eq(window);
        if let Some(data_offer) = state.drag.set_action(over, action) {
            state.offer_actions(&data_offer);
        }
    }

    pub fn start_external_drag(
        &self,
        surface: &wl_surface::WlSurface,
        payload: &ExternalDragPayload,
    ) -> bool {
        let client = self.get_client();
        let mut state = client.borrow_mut();

        let Some(window) = get_window(&mut state, &surface.id()) else {
            return false;
        };

        let (Some(data_device_manager), Some(data_device)) = (
            state.globals.data_device_manager.as_ref(),
            state.data_device.as_ref(),
        ) else {
            return false;
        };

        let ExternalDragPayload::Files(paths) = payload;
        let uri_list = file_uri_list(paths);
        if uri_list.is_empty() {
            return false;
        }

        let serial = state.serial_tracker.get(SerialKind::MousePress);
        let source =
            data_device_manager.create_data_source(&state.globals.qh, DataSourceKind::Drag);
        source.offer(FILE_LIST_MIME_TYPE.to_string());
        if file_transfer::available() {
            for mime_type in file_transfer::MIME_TYPES {
                source.offer(mime_type.to_string());
            }
        }
        for mime_type in TEXT_MIME_TYPES {
            source.offer(mime_type.to_string());
        }
        // wlroots leaves the keys to the source, and takes its actions only ahead of the drag.
        source.set_actions(if state.modifiers.control || !paths.allows_moves() {
            DndAction::Copy
        } else {
            DndAction::Copy | DndAction::Move
        });
        let icon = paths
            .picture()
            .and_then(|picture| DragIcon::new(picture, &state.globals).log_err());
        let icon_surface = icon.as_ref().map(|icon| &icon.surface);
        data_device.start_drag(Some(&source), surface, icon_surface, serial.as_raw());
        if let (Some(icon), Some(picture)) = (&icon, paths.picture()) {
            icon.show(picture);
        }

        state.external_drags.push(ExternalDrag {
            source,
            paths: paths.clone(),
            window,
            _icon: icon,
        });
        true
    }

    pub fn enable_ime(&self) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        state.ime_enabled = Some(true);
        state.last_ime_cursor_rectangle = None;
        let Some(text_input) = state.text_input.take() else {
            return;
        };

        text_input.enable();
        text_input.set_content_type(ContentHint::None, ContentPurpose::Normal);
        let mut cursor_rectangle = None;
        if let Some(window) = state.keyboard_focused_window.clone() {
            drop(state);
            if let Some(area) = window.get_ime_area() {
                let area = ImeCursorRectangle::from(area);
                set_ime_cursor_rectangle(&text_input, area);
                cursor_rectangle = Some(area);
            }
            state = client.borrow_mut();
        }
        text_input.commit();
        state.last_ime_cursor_rectangle = cursor_rectangle;
        state.text_input = Some(text_input);
    }

    /// A press elsewhere keeps what is being composed where it is.
    fn end_composition(&self) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = state.keyboard_focused_window.clone() else {
            return;
        };
        if state.composing && state.text_input.is_some() {
            drop(state);
            // text_input_v3 don't have something like a reset function
            self.disable_ime();
            self.enable_ime();
            window.handle_ime(ImeInput::UnmarkText);
        } else if let (Some(text), Some(compose)) =
            (state.pre_edit_text.take(), state.compose_state.as_mut())
        {
            compose.reset();
            drop(state);
            window.handle_ime(ImeInput::InsertText(text));
        }
    }

    pub fn disable_ime(&self) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        state.ime_enabled = Some(false);
        state.composing = false;
        if let Some(text_input) = &state.text_input {
            text_input.disable();
            text_input.commit();
        }
    }

    pub fn ime_enabled(&self) -> Option<bool> {
        let client = self.get_client();
        client.borrow().ime_enabled
    }

    pub fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        if state.pre_edit_text.is_some() {
            return;
        }
        let Some(text_input) = state.text_input.clone() else {
            return;
        };
        update_ime_cursor_rectangle(&text_input, &mut state.last_ime_cursor_rectangle, bounds);
    }

    pub fn handle_keyboard_layout_change(&self) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        let changed = if let Some(keymap_state) = &state.keymap_state {
            let layout_idx = keymap_state.serialize_layout(xkbcommon::xkb::STATE_LAYOUT_EFFECTIVE);
            let keymap = keymap_state.get_keymap();
            let layout_name = keymap.layout_get_name(layout_idx);
            let changed = layout_name != state.keyboard_layout.name();
            if changed {
                state.keyboard_layout = LinuxKeyboardLayout::new(layout_name.to_string().into());
            }
            changed
        } else {
            let changed = &UNKNOWN_KEYBOARD_LAYOUT_NAME != state.keyboard_layout.name();
            if changed {
                state.keyboard_layout = LinuxKeyboardLayout::new(UNKNOWN_KEYBOARD_LAYOUT_NAME);
            }
            changed
        };

        let callback = changed
            .then(|| {
                state
                    .common
                    .borrow_mut()
                    .callbacks
                    .keyboard_layout_change
                    .take()
            })
            .flatten();
        if let Some(mut callback) = callback {
            drop(state);
            callback();
            state = client.borrow_mut();
            state.common.borrow_mut().callbacks.keyboard_layout_change = Some(callback);
        }
    }

    pub fn drop_window(&self, surface_id: &ObjectId) {
        let client = self.get_client();
        let mut state = client.borrow_mut();
        let closed_window = state.windows.remove(surface_id).unwrap();
        state
            .drag
            .settle(|window| window.ptr_eq(&closed_window), false);
        if let Some(window) = state.mouse_focused_window.take()
            && !window.ptr_eq(&closed_window)
        {
            state.mouse_focused_window = Some(window);
        }
        state
            .frame_under_pointer
            .take_if(|(window, _)| window.ptr_eq(&closed_window));
        state
            .touches
            .retain(|_, touch| !touch.window.ptr_eq(&closed_window));
        if let Some(window) = state.keyboard_focused_window.take()
            && !window.ptr_eq(&closed_window)
        {
            state.keyboard_focused_window = Some(window);
        }
        if let Some(window) = state.cursor_hidden_window.take()
            && !window.ptr_eq(&closed_window)
        {
            state.cursor_hidden_window = Some(window);
        }
    }
}

impl WaylandClientState {
    fn hide_cursor_until_mouse_moves(&mut self) {
        if self.cursor_hidden_window.is_some() {
            return;
        }
        let Some(focused_window) = self.mouse_focused_window.clone() else {
            // No surface to apply the hidden cursor to.
            return;
        };
        let Some(wl_pointer) = self.wl_pointer.clone() else {
            // Seat lost its pointer capability; nothing to hide.
            return;
        };
        let serial = self.serial_tracker.get(SerialKind::MouseEnter);
        wl_pointer.set_cursor(serial.as_raw(), None, 0, 0);
        self.cursor_hidden_window = Some(focused_window);
    }

    /// The resize cursor of the frame's edge at `position`, for as long as the pointer is on the
    /// frame: the window's own cursor comes back when it enters the window.
    fn show_frame_cursor(&mut self, wl_pointer: &wl_pointer::WlPointer, position: Point<Pixels>) {
        let Some((window, surface)) = &self.frame_under_pointer else {
            return;
        };
        let style = match window.frame_edge(surface, position).flatten() {
            Some(ResizeEdge::Top) => CursorStyle::ResizeUp,
            Some(ResizeEdge::Bottom) => CursorStyle::ResizeDown,
            Some(ResizeEdge::Left) => CursorStyle::ResizeLeft,
            Some(ResizeEdge::Right) => CursorStyle::ResizeRight,
            Some(ResizeEdge::TopLeft | ResizeEdge::BottomRight) => {
                CursorStyle::ResizeUpLeftDownRight
            }
            Some(ResizeEdge::TopRight | ResizeEdge::BottomLeft) => {
                CursorStyle::ResizeUpRightDownLeft
            }
            None => CursorStyle::Arrow,
        };
        let scale = window.primary_output_scale();
        let serial = self.serial_tracker.get(SerialKind::MouseEnter);
        if let Some(cursor_shape_device) = &self.cursor_shape_device {
            cursor_shape_device.set_shape(serial.as_raw(), to_shape(style));
        } else {
            self.cursor.set_icon(
                wl_pointer,
                serial.as_raw(),
                cursor_style_to_icon_names(style),
                scale,
            );
        }
    }

    fn restore_cursor_after_hide(&mut self) {
        if self.cursor_hidden_window.take().is_none() {
            return;
        }
        let Some(style) = self.cursor_style else {
            return;
        };
        let serial = self.serial_tracker.get(SerialKind::MouseEnter);
        if let Some(cursor_shape_device) = &self.cursor_shape_device {
            cursor_shape_device.set_shape(serial.as_raw(), to_shape(style));
            return;
        }
        let Some(focused_window) = self.mouse_focused_window.clone() else {
            log::warn!(
                "wayland: no focused surface to restore cursor style {:?} after hide; cursor may stay invisible",
                style
            );
            return;
        };
        let Some(wl_pointer) = self.wl_pointer.clone() else {
            log::warn!(
                "wayland: no wl_pointer to restore cursor style {:?} after hide; cursor may stay invisible",
                style
            );
            return;
        };
        let scale = focused_window.primary_output_scale();
        self.cursor.set_icon(
            &wl_pointer,
            serial.as_raw(),
            cursor_style_to_icon_names(style),
            scale,
        );
    }
}

/// A connection to the Wayland compositor.
///
/// Not `Clone`: dropping it tears down the connection and its event-loop sources.
pub struct WaylandConnection(Rc<RefCell<WaylandClientState>>);

impl Drop for WaylandConnection {
    fn drop(&mut self) {
        let (loop_handle, registrations) = {
            let mut state = self.0.borrow_mut();
            (
                state.loop_handle.clone(),
                std::mem::take(&mut state.registrations),
            )
        };
        for token in registrations {
            loop_handle.remove(token);
        }

        let mut state = self.0.borrow_mut();
        state.windows.clear();

        if let Some(wl_pointer) = &state.wl_pointer {
            wl_pointer.release();
        }
        if let Some(cursor_shape_device) = &state.cursor_shape_device {
            cursor_shape_device.destroy();
        }
        if let Some(data_device) = &state.data_device {
            data_device.release();
        }
        if let Some(text_input) = &state.text_input {
            text_input.destroy();
        }
    }
}

const WL_DATA_DEVICE_MANAGER_VERSION: u32 = 3;

/// Returns the path of the socket that `WAYLAND_DISPLAY` names, as libwayland resolves it.
fn wayland_socket_path(environment: &GraphicalEnvironment) -> anyhow::Result<PathBuf> {
    let display = environment
        .wayland_display
        .as_ref()
        .filter(|display| !display.is_empty())
        .context("WAYLAND_DISPLAY is not set")?;
    let display = PathBuf::from(display);
    let socket_path = if display.is_absolute() {
        display
    } else {
        let runtime_directory = environment
            .xdg_runtime_dir
            .as_ref()
            .filter(|directory| !directory.is_empty())
            .context("XDG_RUNTIME_DIR is not set")?;
        PathBuf::from(runtime_directory).join(display)
    };
    Ok(socket_path)
}

fn wl_seat_version(version: u32) -> anyhow::Result<u32> {
    // We rely on the wl_pointer.frame event
    const WL_SEAT_MIN_VERSION: u32 = 5;
    const WL_SEAT_MAX_VERSION: u32 = 9;

    if version < WL_SEAT_MIN_VERSION {
        anyhow::bail!(
            "wl_seat below required version: {} < {}",
            version,
            WL_SEAT_MIN_VERSION
        );
    }

    Ok(version.clamp(WL_SEAT_MIN_VERSION, WL_SEAT_MAX_VERSION))
}

fn wl_output_version(version: u32) -> anyhow::Result<u32> {
    const WL_OUTPUT_MIN_VERSION: u32 = 2;
    const WL_OUTPUT_MAX_VERSION: u32 = 4;

    if version < WL_OUTPUT_MIN_VERSION {
        anyhow::bail!(
            "wl_output below required version: {} < {}",
            version,
            WL_OUTPUT_MIN_VERSION
        );
    }

    Ok(version.clamp(WL_OUTPUT_MIN_VERSION, WL_OUTPUT_MAX_VERSION))
}

impl WaylandConnection {
    /// Connects to the Wayland compositor `environment` names, or through `inherited_socket` when
    /// given, and registers its event sources on `handle`.
    ///
    /// Dropping the connection removes its sources, leaving the loop and `common` usable without
    /// Wayland.
    pub(crate) fn attach(
        handle: LoopHandle<'static, ()>,
        common: Rc<RefCell<LinuxCommon>>,
        environment: &GraphicalEnvironment,
        inherited_socket: Option<UnixStream>,
        activation_token: Option<String>,
    ) -> anyhow::Result<Self> {
        let stream = match inherited_socket {
            Some(stream) => stream,
            None => {
                let socket_path = wayland_socket_path(environment)?;
                UnixStream::connect(&socket_path).with_context(|| {
                    format!(
                        "failed to connect to Wayland compositor at {}",
                        socket_path.display()
                    )
                })?
            }
        };
        let conn =
            Connection::from_socket(stream).context("failed to connect to Wayland compositor")?;
        let (globals, mut event_queue) = registry_queue_init::<WaylandClientStatePtr>(&conn)
            .context("failed to initialize Wayland registry")?;
        let qh = event_queue.handle();

        let mut seat: Option<wl_seat::WlSeat> = None;
        #[allow(clippy::mutable_key_type)]
        let mut in_progress_outputs = HashMap::default();
        #[allow(clippy::mutable_key_type)]
        let mut wl_outputs: HashMap<ObjectId, wl_output::WlOutput> = HashMap::default();
        #[allow(clippy::mutable_key_type)]
        let mut output_globals: HashMap<u32, ObjectId> = HashMap::default();
        globals.contents().with_list(|list| -> anyhow::Result<()> {
            for global in list {
                match &global.interface[..] {
                    "wl_seat" => {
                        seat = Some(globals.registry().bind::<wl_seat::WlSeat, _, _>(
                            global.name,
                            wl_seat_version(global.version)?,
                            &qh,
                            (),
                        ));
                    }
                    "wl_output" => {
                        let output = globals.registry().bind::<wl_output::WlOutput, _, _>(
                            global.name,
                            wl_output_version(global.version)?,
                            &qh,
                            (),
                        );
                        in_progress_outputs.insert(output.id(), InProgressOutput::default());
                        output_globals.insert(global.name, output.id());
                        wl_outputs.insert(output.id(), output);
                    }
                    _ => {}
                }
            }
            Ok(())
        })?;

        let compositor_gpu = detect_compositor_gpu();
        let gpu_context = Rc::new(RefCell::new(None));

        let (frame_ping, frame_ping_source) =
            calloop::ping::make_ping().context("failed to create Wayland frame ping")?;
        let seat = seat.context("Wayland compositor does not provide wl_seat")?;
        let foreground_executor = common.borrow().foreground_executor.clone();
        let background_executor = common.borrow().background_executor.clone();
        background_executor.spawn(file_transfer::probe()).detach();
        let globals = Globals::new(
            globals,
            foreground_executor,
            qh.clone(),
            seat.clone(),
            frame_ping,
        )
        .context("failed to bind required Wayland globals")?;

        let data_device = globals
            .data_device_manager
            .as_ref()
            .map(|data_device_manager| data_device_manager.get_data_device(&seat, &qh, ()));

        let primary_selection = globals
            .primary_selection_manager
            .as_ref()
            .map(|primary_selection_manager| primary_selection_manager.get_device(&seat, &qh, ()));

        let cursor = Cursor::new(&conn, &globals, 24);

        let state = Rc::new(RefCell::new(WaylandClientState {
            serial_tracker: SerialTracker::new(),
            globals,
            gpu_context,
            compositor_gpu,
            wl_seat: seat,
            wl_pointer: None,
            wl_keyboard: None,
            wl_touch: None,
            touches: HashMap::default(),
            last_touch: TouchId::default(),
            pinch_gesture: None,
            swipe_gesture: None,
            hold_gesture: None,
            trackpad: None,
            pointer_surface: None,
            pinch_scale: 1.0,
            cursor_shape_device: None,
            data_device,
            primary_selection,
            text_input: None,
            pre_edit_text: None,
            ime_pre_edit: None,
            composing: false,
            last_ime_cursor_rectangle: None,
            outputs: HashMap::default(),
            in_progress_outputs,
            output_globals,
            wl_outputs,
            windows: HashMap::default(),
            common,
            keyboard_layout: LinuxKeyboardLayout::new(UNKNOWN_KEYBOARD_LAYOUT_NAME),
            keymap_state: None,
            compose_state: None,
            drag: DragState {
                data_offer: None,
                window: None,
                position: Point::default(),
                modifiers: Modifiers::default(),
                uri_read_generation: 0,
                takes_moves: false,
                action: None,
                reading: None,
                dropped: false,
                left_out: 0,
                text: None,
                text_only: false,
                reads_text: false,
                unsettled: None,
            },
            external_drags: Vec::new(),
            click: ClickState {
                last_click_ms: 0,
                last_mouse_button: None,
                last_location: Point::default(),
                current_count: 0,
            },
            repeat: KeyRepeat {
                characters_per_second: 16,
                delay: Duration::from_millis(500),
                current_id: 0,
                current_keycode: None,
            },
            modifiers: Modifiers {
                shift: false,
                control: false,
                alt: false,
                function: false,
                platform: false,
            },
            capslock: Capslock { on: false },
            mouse_location: None,
            axis_frame: AxisFrame::default(),
            finger_axes: 0,
            button_pressed: None,
            mouse_focused_window: None,
            frame_under_pointer: None,
            pressed_onto_frame: None,
            held_button: None,
            keyboard_focused_window: None,
            last_keyboard_surface: None,
            loop_handle: handle.clone(),
            enter_token: None,
            cursor_style: None,
            cursor_hidden_window: None,
            clipboard: Clipboard::new(conn.clone(), handle.clone()),
            data_offers: Vec::new(),
            primary_data_offer: None,
            cursor,
            startup_activation_token: activation_token,
            graphical_environment: GraphicalEnvironment {
                activation_token: None,
                ..environment.clone()
            },
            registrations: Vec::new(),
            ime_enabled: None,
        }));

        // From here on, `Drop` removes whatever was registered if a later step fails.
        let client = Self(state);
        let pointer = WaylandClientStatePtr(Rc::downgrade(&client.0));

        client.register_source(
            handle.insert_source(frame_ping_source, {
                let client = pointer.clone();
                move |_, _, _| client.dispatch_scheduled_frames()
            }),
            "failed to register Wayland frame source",
        )?;

        client.register_source(
            handle.insert_source(XDPEventSource::new(&background_executor), {
                let client = pointer.clone();
                move |event, _, _| match event {
                    XDPEvent::WindowAppearance(appearance) => {
                        if let Some(client) = client.0.upgrade() {
                            let mut client = client.borrow_mut();

                            client.common.borrow_mut().appearance = appearance;

                            for window in client.windows.values_mut() {
                                window.set_appearance(appearance);
                            }
                        }
                    }
                    XDPEvent::ButtonLayout(layout_str) => {
                        if let Some(client) = client.0.upgrade() {
                            let layout = WindowButtonLayout::parse(&layout_str)
                                .log_err()
                                .unwrap_or_else(WindowButtonLayout::linux_default);
                            let mut client = client.borrow_mut();
                            client.common.borrow_mut().button_layout = layout;

                            for window in client.windows.values_mut() {
                                window.set_button_layout();
                            }
                        }
                    }
                    XDPEvent::CursorTheme(theme) => {
                        if let Some(client) = client.0.upgrade() {
                            let mut client = client.borrow_mut();
                            client.cursor.set_theme(theme);
                        }
                    }
                    XDPEvent::CursorSize(size) => {
                        if let Some(client) = client.0.upgrade() {
                            let mut client = client.borrow_mut();
                            client.cursor.set_size(size);
                        }
                    }
                }
            }),
            "failed to register desktop portal source",
        )?;

        // Receive the outputs' descriptions now, so displays are known before
        // the app's first windows open.
        let mut pointer = pointer;
        event_queue
            .roundtrip(&mut pointer)
            .context("failed to receive initial Wayland state")
            .log_err();

        client.register_source(
            handle.insert_source(WaylandSource::new(conn, event_queue), {
                let mut client = pointer;
                move |_, queue, _| queue.dispatch_pending(&mut client)
            }),
            "failed to register Wayland connection source",
        )?;

        Ok(client)
    }

    fn register_source<E: std::fmt::Display>(
        &self,
        result: Result<RegistrationToken, E>,
        description: &str,
    ) -> anyhow::Result<()> {
        let token = result.map_err(|error| anyhow::anyhow!("{description}: {error}"))?;
        self.0.borrow_mut().registrations.push(token);
        Ok(())
    }

    pub(crate) fn has_windows(&self) -> bool {
        !self.0.borrow().windows.is_empty()
    }

    pub(crate) fn graphical_environment(&self) -> GraphicalEnvironment {
        self.0.borrow().graphical_environment.clone()
    }
}

impl WaylandConnection {
    pub(crate) fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(self.0.borrow().keyboard_layout.clone())
    }

    pub(crate) fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.0
            .borrow()
            .outputs
            .iter()
            .map(|(id, output)| {
                Rc::new(WaylandDisplay {
                    id: id.clone(),
                    name: output.name.clone(),
                    bounds: output.bounds.to_pixels(output.scale as f32),
                    refresh_interval: output.refresh_interval,
                }) as Rc<dyn PlatformDisplay>
            })
            .collect()
    }

    pub(crate) fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }

    #[cfg(feature = "screen-capture")]
    pub(crate) fn is_screen_capture_supported(&self) -> bool {
        true
    }

    #[cfg(feature = "screen-capture")]
    pub(crate) fn screen_capture_sources(
        &self,
    ) -> futures::channel::oneshot::Receiver<anyhow::Result<Vec<Rc<dyn gpui::ScreenCaptureSource>>>>
    {
        // TODO: Get screen capture working on wayland. Be sure to try window resizing as that may
        // be tricky.
        //
        // start_scap_default_target_source()
        let (sources_tx, sources_rx) = futures::channel::oneshot::channel();
        sources_tx
            .send(Err(anyhow::anyhow!(
                "Wayland screen capture not yet implemented."
            )))
            .ok();
        sources_rx
    }

    pub(crate) fn open_window(
        &self,
        handle: AnyWindowHandle,
        params: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let mut state = self.0.borrow_mut();

        // Popups name their parent explicitly. Other kinds are parented to the focused window.
        let (parent, popup_grab) = match &params.kind {
            WindowKind::AnchoredPopup(options) => {
                let parent = state
                    .windows
                    .values()
                    .find(|window| window.handle() == options.parent)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("popup parent window not found"))?;
                // A popup grab must reference a press event or the compositor declines it and
                // immediately dismisses the popup, so use the most recent press serial, or no
                // grab before any press.
                let popup_grab = options.grab.then(|| {
                    let serial = state
                        .serial_tracker
                        .get(SerialKind::MousePress)
                        .as_raw()
                        .max(state.serial_tracker.get(SerialKind::KeyPress).as_raw());
                    (serial != 0).then(|| (serial, state.wl_seat.clone()))
                });
                (Some(parent), popup_grab.flatten())
            }
            // A window of another client takes the place of the app's own.
            _ if params.foreign_parent.is_some() => (None, None),
            _ if params.parent.is_some() => {
                let parent = state
                    .windows
                    .values()
                    .find(|window| Some(window.handle()) == params.parent)
                    .cloned();
                (parent, None)
            }
            _ => (state.keyboard_focused_window.clone(), None),
        };

        let target_output = params.display_id.and_then(|display_id| {
            let target_protocol_id: u64 = display_id.into();
            state
                .wl_outputs
                .iter()
                .find(|(id, _)| id.protocol_id() as u64 == target_protocol_id)
                .map(|(_, output)| output.clone())
        });

        let appearance = state.common.borrow().appearance;
        let compositor_gpu = state.compositor_gpu.take();
        let activation_token = params.activation_token.clone();

        let (window, surface_id) = WaylandWindow::new(
            handle,
            state.globals.clone(),
            state.gpu_context.clone(),
            compositor_gpu,
            WaylandClientStatePtr(Rc::downgrade(&self.0)),
            params,
            appearance,
            parent,
            popup_grab,
            target_output,
            state.serial_tracker.pointer_press(),
        )?;

        if window.0.toplevel().is_some() {
            state.consume_activation_token(&window.0.surface(), activation_token);
        }
        state.windows.insert(surface_id, window.0.clone());

        Ok(Box::new(window))
    }

    pub(crate) fn set_cursor_style(&self, style: CursorStyle) {
        let mut state = self.0.borrow_mut();

        let need_update = state.cursor_style != Some(style)
            && (state.mouse_focused_window.is_none()
                || state
                    .mouse_focused_window
                    .as_ref()
                    .is_some_and(|w| !w.is_blocked()));

        if !need_update {
            return;
        }

        state.cursor_style = Some(style);

        // Don't clobber the invisible cursor; restore reads back from `cursor_style`.
        if state.cursor_hidden_window.is_some() {
            return;
        }

        let serial = state.serial_tracker.get(SerialKind::MouseEnter);
        if let Some(cursor_shape_device) = &state.cursor_shape_device {
            cursor_shape_device.set_shape(serial.as_raw(), to_shape(style));
        } else if let Some(focused_window) = &state.mouse_focused_window {
            // cursor-shape-v1 isn't supported, set the cursor using a surface.
            let wl_pointer = state
                .wl_pointer
                .clone()
                .expect("window is focused by pointer");
            let scale = focused_window.primary_output_scale();
            state.cursor.set_icon(
                &wl_pointer,
                serial.as_raw(),
                cursor_style_to_icon_names(style),
                scale,
            );
        }
    }

    pub(crate) fn hide_cursor_until_mouse_moves(&self) {
        self.0.borrow_mut().hide_cursor_until_mouse_moves();
    }

    pub(crate) fn is_cursor_visible(&self) -> bool {
        self.0.borrow().cursor_hidden_window.is_none()
    }

    pub(crate) fn open_uri(&self, uri: &str) {
        let state = self.0.borrow();
        if let (Some(activation), Some(context)) = (
            state.globals.activation.clone(),
            state.serial_tracker.activation_context(),
        ) {
            let token = activation
                .get_activation_token(&state.globals.qh, PendingActivation::Uri(uri.to_string()));
            token.set_serial(context.serial.as_raw(), &state.wl_seat);
            token.set_surface(&context.requesting_surface);
            token.commit();
        } else {
            let executor = state.common.borrow().background_executor.clone();
            open_uri_internal(executor, uri, None, state.graphical_environment.clone());
        }
    }

    pub(crate) fn reveal_path(&self, path: PathBuf) {
        let state = self.0.borrow();
        if let (Some(activation), Some(context)) = (
            state.globals.activation.clone(),
            state.serial_tracker.activation_context(),
        ) {
            let token =
                activation.get_activation_token(&state.globals.qh, PendingActivation::Path(path));
            token.set_serial(context.serial.as_raw(), &state.wl_seat);
            token.set_surface(&context.requesting_surface);
            token.commit();
        } else {
            let executor = state.common.borrow().background_executor.clone();
            reveal_path_internal(executor, path, None, state.graphical_environment.clone());
        }
    }

    pub(crate) fn write_to_primary(&self, item: gpui::ClipboardItem) {
        let mut state = self.0.borrow_mut();
        let (Some(primary_selection_manager), Some(primary_selection)) = (
            state.globals.primary_selection_manager.clone(),
            state.primary_selection.clone(),
        ) else {
            return;
        };
        if state.mouse_focused_window.is_some() || state.keyboard_focused_window.is_some() {
            state.clipboard.set_primary(item);
            let Some(serial) = state.serial_tracker.selection_serial() else {
                log::warn!(
                    "Skipping Wayland primary selection ownership request because no keyboard or pointer press serial has been received"
                );
                return;
            };
            let data_source = primary_selection_manager.create_source(&state.globals.qh, ());
            for mime_type in TEXT_MIME_TYPES {
                data_source.offer(mime_type.to_string());
            }
            data_source.offer(state.clipboard.self_mime());
            primary_selection.set_selection(Some(&data_source), serial.as_raw());
            if state.has_selection_focus() {
                state.clipboard.claimed_primary();
            }
        }
    }

    /// Whether the clipboard took it. A compositor ignores what comes from an application without
    /// the keyboard focus, some even while the pointer is on its window.
    pub(crate) fn write_to_clipboard(&self, item: gpui::ClipboardItem) -> bool {
        let mut state = self.0.borrow_mut();
        let (Some(data_device_manager), Some(data_device)) = (
            state.globals.data_device_manager.clone(),
            state.data_device.clone(),
        ) else {
            return false;
        };
        if state.mouse_focused_window.is_some() || state.keyboard_focused_window.is_some() {
            state.clipboard.set(item);
            let Some(serial) = state.serial_tracker.selection_serial() else {
                log::warn!(
                    "Skipping Wayland clipboard ownership request because no keyboard or pointer press serial has been received"
                );
                return false;
            };
            let data_source = data_device_manager
                .create_data_source(&state.globals.qh, DataSourceKind::Clipboard);
            for mime_type in TEXT_MIME_TYPES {
                data_source.offer(mime_type.to_string());
            }
            data_source.offer(state.clipboard.self_mime());
            data_device.set_selection(Some(&data_source), serial.as_raw());
            let taken = state.has_selection_focus();
            if taken {
                state.clipboard.claimed();
            }
            return taken;
        }
        log::warn!("Skipping a Wayland clipboard write because no window has the focus");
        false
    }

    pub(crate) fn read_from_primary(&self) -> Option<gpui::ClipboardItem> {
        self.0.borrow_mut().clipboard.read_primary()
    }

    pub(crate) fn read_from_clipboard(&self) -> Option<gpui::ClipboardItem> {
        self.0.borrow_mut().clipboard.read()
    }

    /// Reads a selection without blocking this thread on its owner, which can take seconds or be
    /// on this thread.
    pub(crate) fn read_selection_async(
        &self,
        primary: bool,
        executor: &gpui::BackgroundExecutor,
    ) -> gpui::Task<Option<gpui::ClipboardItem>> {
        self.0
            .borrow_mut()
            .clipboard
            .read_async(primary, executor)
    }

    pub(crate) fn active_window(&self) -> Option<AnyWindowHandle> {
        self.0
            .borrow_mut()
            .keyboard_focused_window
            .as_ref()
            .map(|window| window.handle())
    }

    pub(crate) fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        None
    }

    pub(crate) fn compositor_name(&self) -> &'static str {
        "Wayland"
    }

    pub(crate) fn window_identifier(
        &self,
    ) -> impl Future<Output = Option<WindowIdentifier>> + Send + 'static {
        async fn inner(surface: Option<wl_surface::WlSurface>) -> Option<WindowIdentifier> {
            if let Some(surface) = surface {
                ashpd::WindowIdentifier::from_wayland(&surface).await
            } else {
                None
            }
        }

        let client_state = self.0.borrow();
        let active_window = client_state.keyboard_focused_window.as_ref();
        inner(active_window.map(|aw| aw.surface()))
    }
}

struct DmabufProbeState {
    device: Option<u64>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for DmabufProbeState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for DmabufProbeState {
    fn event(
        _: &mut Self,
        _: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        _: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, ()> for DmabufProbeState {
    fn event(
        state: &mut Self,
        _: &zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } = event {
            if let Ok(bytes) = <[u8; 8]>::try_from(device.as_slice()) {
                state.device = Some(u64::from_ne_bytes(bytes));
            }
        }
    }
}

fn detect_compositor_gpu() -> Option<CompositorGpuHint> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut event_queue) = registry_queue_init::<DmabufProbeState>(&connection).ok()?;
    let queue_handle = event_queue.handle();

    let dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 =
        globals.bind(&queue_handle, 4..=4, ()).ok()?;
    let feedback = dmabuf.get_default_feedback(&queue_handle, ());

    let mut state = DmabufProbeState { device: None };

    event_queue.roundtrip(&mut state).ok()?;

    feedback.destroy();
    dmabuf.destroy();

    crate::linux::compositor_gpu_hint_from_dev_t(state.device?)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match &interface[..] {
                "wl_seat" => {
                    let Ok(version) = wl_seat_version(version) else {
                        log::error!("ignoring wl_seat below the required version");
                        return;
                    };
                    state.release_gestures();
                    if let Some(wl_pointer) = state.wl_pointer.take() {
                        state.frame_under_pointer = None;
                        wl_pointer.release();
                    }
                    if let Some(wl_keyboard) = state.wl_keyboard.take() {
                        wl_keyboard.release();
                    }
                    let touches = state.release_touch();
                    state.wl_seat.release();
                    state.wl_seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version, qh, ());
                    let gesture = state.end_trackpad(true);
                    let scroll = state.cancel_scroll();
                    drop(state);
                    for (window, input) in gesture.into_iter().chain(scroll).chain(touches) {
                        window.handle_input(input);
                    }
                }
                "wl_output" => {
                    let Ok(version) = wl_output_version(version) else {
                        log::error!("ignoring wl_output below the required version");
                        return;
                    };
                    let output = registry.bind::<wl_output::WlOutput, _, _>(name, version, qh, ());

                    state
                        .in_progress_outputs
                        .insert(output.id(), InProgressOutput::default());
                    state.output_globals.insert(name, output.id());
                    state.wl_outputs.insert(output.id(), output);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                let Some(id) = state.output_globals.remove(&name) else {
                    return;
                };
                let was_complete = state.outputs.remove(&id).is_some();
                state.in_progress_outputs.remove(&id);
                if let Some(output) = state.wl_outputs.remove(&id)
                    && output.version() >= wl_output::REQ_RELEASE_SINCE
                {
                    output.release();
                }
                if was_complete {
                    drop(state);
                    this.report_displays_changed();
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(WaylandClientStatePtr: ignore xdg_activation_v1::XdgActivationV1);
delegate_noop!(WaylandClientStatePtr: ignore xdg_system_bell_v1::XdgSystemBellV1);
delegate_noop!(WaylandClientStatePtr: ignore xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1);
delegate_noop!(WaylandClientStatePtr: ignore wl_compositor::WlCompositor);
delegate_noop!(WaylandClientStatePtr: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(WaylandClientStatePtr: ignore wl_subsurface::WlSubsurface);
delegate_noop!(WaylandClientStatePtr: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);
delegate_noop!(WaylandClientStatePtr: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(WaylandClientStatePtr: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(WaylandClientStatePtr: ignore zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(WaylandClientStatePtr: ignore wl_shm::WlShm);
delegate_noop!(WaylandClientStatePtr: ignore wl_shm_pool::WlShmPool);
delegate_noop!(WaylandClientStatePtr: ignore wl_buffer::WlBuffer);
delegate_noop!(WaylandClientStatePtr: ignore wl_region::WlRegion);
delegate_noop!(WaylandClientStatePtr: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(WaylandClientStatePtr: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(WaylandClientStatePtr: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(WaylandClientStatePtr: ignore xdg_positioner::XdgPositioner);
delegate_noop!(WaylandClientStatePtr: ignore org_kde_kwin_blur_manager::OrgKdeKwinBlurManager);
delegate_noop!(WaylandClientStatePtr: ignore ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1);
delegate_noop!(WaylandClientStatePtr: ignore ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1);
delegate_noop!(WaylandClientStatePtr: ignore zwp_text_input_manager_v3::ZwpTextInputManagerV3);
delegate_noop!(WaylandClientStatePtr: ignore org_kde_kwin_blur::OrgKdeKwinBlur);
delegate_noop!(WaylandClientStatePtr: ignore wp_viewporter::WpViewporter);
delegate_noop!(WaylandClientStatePtr: ignore wp_viewport::WpViewport);
delegate_noop!(WaylandClientStatePtr: ignore zxdg_importer_v2::ZxdgImporterV2);
// `destroyed` (the parent went away) needs no answer: the compositor has already dropped the
// relationship, and the child is left a toplevel of its own.
delegate_noop!(WaylandClientStatePtr: ignore zxdg_imported_v2::ZxdgImportedV2);
delegate_noop!(WaylandClientStatePtr: ignore zxdg_exporter_v2::ZxdgExporterV2);

impl Dispatch<WlCallback, ObjectId> for WaylandClientStatePtr {
    fn event(
        state: &mut WaylandClientStatePtr,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = state.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };
        drop(state);

        if let wl_callback::Event::Done { callback_data } = event {
            window.frame_callback_fired(PlatformFrameSignal::capture(|| {
                frame_callback_signal_at(callback_data)
            }));
        }
    }
}

fn frame_callback_signal_at(callback_data: u32) -> Instant {
    let mut monotonic = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // wl_surface.frame specifies an unspecified epoch. Mutter and Sway use
    // CLOCK_MONOTONIC, but reject implausible ages for other compositor clocks.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut monotonic) };
    let received_at = Instant::now();
    if result != 0 || monotonic.tv_sec < 0 || !(0..1_000_000_000).contains(&monotonic.tv_nsec) {
        return received_at;
    }
    let monotonic_millis =
        (monotonic.tv_sec as u64 * 1_000 + monotonic.tv_nsec as u64 / 1_000_000) as u32;
    frame_callback_instant(callback_data, monotonic_millis, received_at)
}

fn frame_callback_instant(
    callback_data: u32,
    monotonic_millis: u32,
    received_at: Instant,
) -> Instant {
    // The wire timestamp wraps every ~49 days. A future timestamp also wraps
    // when subtracted, so the bound rejects it without guessing another epoch.
    let age_millis = monotonic_millis.wrapping_sub(callback_data);
    if age_millis > 60_000 {
        return received_at;
    }
    received_at
        .checked_sub(Duration::from_millis(u64::from(age_millis)))
        .unwrap_or(received_at)
}

pub(crate) fn get_window(
    state: &mut RefMut<WaylandClientState>,
    surface_id: &ObjectId,
) -> Option<WaylandWindowStatePtr> {
    state.windows.get(surface_id).cloned()
}

impl Dispatch<wl_surface::WlSurface, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        surface: &wl_surface::WlSurface,
        event: <wl_surface::WlSurface as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        let Some(window) = get_window(&mut state, &surface.id()) else {
            return;
        };
        #[allow(clippy::mutable_key_type)]
        let outputs = state.outputs.clone();
        drop(state);

        window.handle_surface_event(event, outputs);
    }
}

impl Dispatch<wl_output::WlOutput, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        output: &wl_output::WlOutput,
        event: <wl_output::WlOutput as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        let Some(in_progress_output) = state.in_progress_outputs.get_mut(&output.id()) else {
            return;
        };

        match event {
            wl_output::Event::Name { name } => {
                in_progress_output.name = Some(name);
            }
            wl_output::Event::Scale { factor } => {
                in_progress_output.scale = Some(factor);
            }
            wl_output::Event::Geometry { x, y, subpixel, .. } => {
                in_progress_output.position = Some(point(DevicePixels(x), DevicePixels(y)));
                if let WEnum::Value(subpixel) = subpixel {
                    in_progress_output.subpixel = Some(subpixel);
                }
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                // Compositors before wl_output v4 may also list modes the
                // output isn't using.
                if let WEnum::Value(flags) = flags
                    && flags.contains(wl_output::Mode::Current)
                {
                    in_progress_output.size = Some(size(DevicePixels(width), DevicePixels(height)));
                    in_progress_output.refresh_interval = refresh_interval_from_millihertz(refresh);
                }
            }
            wl_output::Event::Done => {
                let Some(complete) = in_progress_output.complete() else {
                    return;
                };
                let id = output.id();
                state.outputs.insert(id.clone(), complete.clone());
                let windows = state.windows.values().cloned().collect::<Vec<_>>();
                drop(state);
                for window in windows {
                    window.handle_output_changed(&id, &complete);
                }
                this.report_displays_changed();
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ObjectId> for WaylandClientStatePtr {
    fn event(
        state: &mut Self,
        _: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = state.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };
        drop(state);
        window.handle_xdg_surface_event(event);
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ObjectId> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: <xdg_toplevel::XdgToplevel as Proxy>::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };

        drop(state);
        let should_close = window.handle_toplevel_event(event);

        if should_close {
            // The close logic will be handled in drop_window()
            window.close();
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ObjectId> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: <zwlr_layer_surface_v1::ZwlrLayerSurfaceV1 as Proxy>::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };

        drop(state);
        let should_close = window.handle_layersurface_event(event);

        if should_close {
            // Close logic will be handled in drop_window()
            window.close();
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ObjectId> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: <xdg_popup::XdgPopup as Proxy>::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };

        drop(state);
        let should_close = window.handle_popup_event(event);

        if should_close {
            // The close logic will be handled in drop_window()
            window.close();
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for WaylandClientStatePtr {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: <xdg_wm_base::XdgWmBase as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, Answer> for WaylandClientStatePtr {
    fn event(
        _: &mut Self,
        _: &zxdg_exported_v2::ZxdgExportedV2,
        event: <zxdg_exported_v2::ZxdgExportedV2 as Proxy>::Event,
        answer: &Answer,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            answer.give(handle);
        }
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, PendingActivation>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        token: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: <xdg_activation_token_v1::XdgActivationTokenV1 as Proxy>::Event,
        pending_activation: &PendingActivation,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        if let xdg_activation_token_v1::Event::Done { token } = event {
            let executor = state.common.borrow().background_executor.clone();
            let environment = state.graphical_environment.clone();
            match pending_activation {
                PendingActivation::Uri(uri) => {
                    open_uri_internal(executor, uri, Some(token), environment)
                }
                PendingActivation::Path(path) => {
                    reveal_path_internal(executor, path.clone(), Some(token), environment)
                }
                PendingActivation::HandOver(answer) => answer.give(token),
                PendingActivation::Window(window) => {
                    let activation = state.globals.activation.clone();
                    if let (Some(window), Some(activation)) =
                        (get_window(&mut state, window), activation)
                    {
                        activation.activate(token, &window.surface());
                    }
                }
            }
        }

        token.destroy();
    }
}

/// What a seat's capabilities event does to the device the client binds for one capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeatDevice {
    Bind,
    Release,
    Keep,
}

fn seat_device(bound: bool, advertised: bool) -> SeatDevice {
    match (bound, advertised) {
        (false, true) => SeatDevice::Bind,
        (true, false) => SeatDevice::Release,
        _ => SeatDevice::Keep,
    }
}

// Events already queued for a device the seat has released, or replaced since, arrive
// after it: they must not touch the state of the device bound now.
fn is_bound<P: PartialEq>(bound: Option<&P>, proxy: &P) -> bool {
    bound == Some(proxy)
}

// A pointer removed mid-press never sends its release. Once the window has heard of the
// removal (which ends any pointer capture), the pointer leaves and a release outside the
// window reaches no element: elements drop the pending press, active style and drag
// without a click or a drop.
fn removed_pointer_inputs(
    position: Point<Pixels>,
    pressed_button: Option<MouseButton>,
    finger_scroll: bool,
    modifiers: Modifiers,
) -> Vec<PlatformInput> {
    let mut inputs = Vec::new();
    if finger_scroll {
        inputs.push(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(0.0))),
            modifiers,
            touch_phase: TouchPhase::Cancelled,
            source: ScrollSource::Pointer,
        }));
    }
    inputs.push(PlatformInput::MouseExited(MouseExitEvent {
        position,
        pressed_button: None,
        modifiers,
    }));
    if let Some(button) = pressed_button {
        inputs.push(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: point(px(-1.0), px(-1.0)),
            modifiers,
            click_count: 1,
        }));
    }
    inputs
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandClientStatePtr {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            let client = state.get_client();
            let mut state = client.borrow_mut();
            // A seat resends its capabilities whenever a device comes or goes (a virtual
            // keyboard, a mouse waking up). Rebinding a device that is still there makes a
            // new wl_pointer whose enter some compositors send at -1,-1 while the cursor
            // rests on the surface, so clicks miss until the pointer moves. Bind what was
            // added, release what was removed, and keep the rest.
            let mut keyboard_left = None;
            let mut pointer_left = None;
            let mut cancelled_gesture = None;
            let keyboard = seat_device(
                state.wl_keyboard.is_some(),
                capabilities.contains(wl_seat::Capability::Keyboard),
            );
            match keyboard {
                SeatDevice::Bind => {
                    state.text_input = state
                        .globals
                        .text_input_manager
                        .as_ref()
                        .map(|text_input_manager| text_input_manager.get_text_input(seat, qh, ()));
                    state.wl_keyboard = Some(seat.get_keyboard(qh, ()));
                }
                SeatDevice::Release => {
                    if let Some(wl_keyboard) = state.wl_keyboard.take() {
                        wl_keyboard.release();
                    }
                    if let Some(text_input) = state.text_input.take() {
                        text_input.destroy();
                        state.ime_pre_edit = None;
                        state.composing = false;
                    }
                    // No leave or key release follows a removed keyboard: what its
                    // leave would have ended ends here, held keys and modifiers too.
                    state.repeat.cancel();
                    state.enter_token.take();
                    state.restore_cursor_after_hide();
                    if let Some(ref mut compose) = state.compose_state {
                        compose.reset();
                    }
                    state.pre_edit_text.take();
                    let had_modifiers = state.modifiers != Modifiers::default();
                    state.modifiers = Modifiers::default();
                    if let Some(window) = state.keyboard_focused_window.take() {
                        let modifiers = had_modifiers.then(|| {
                            PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                                modifiers: Modifiers::default(),
                                capslock: state.capslock,
                            })
                        });
                        keyboard_left = Some((window, modifiers));
                    }
                }
                SeatDevice::Keep => {}
            }
            let pointer = seat_device(
                state.wl_pointer.is_some(),
                capabilities.contains(wl_seat::Capability::Pointer),
            );
            match pointer {
                SeatDevice::Bind => {
                    let pointer = seat.get_pointer(qh, ());
                    state.cursor_shape_device =
                        state
                            .globals
                            .cursor_shape_manager
                            .as_ref()
                            .map(|cursor_shape_manager| {
                                cursor_shape_manager.get_pointer(&pointer, qh, ())
                            });
                    if let Some(manager) = state.globals.gesture_manager.clone() {
                        state.pinch_gesture = Some(manager.get_pinch_gesture(&pointer, qh, ()));
                        state.swipe_gesture = Some(manager.get_swipe_gesture(&pointer, qh, ()));
                        if manager.version() >= 3 {
                            state.hold_gesture = Some(manager.get_hold_gesture(&pointer, qh, ()));
                        }
                    }
                    state.wl_pointer = Some(pointer);
                }
                SeatDevice::Release => {
                    if let Some(cursor_shape_device) = state.cursor_shape_device.take() {
                        cursor_shape_device.destroy();
                    }
                    state.release_gestures();
                    if let Some(wl_pointer) = state.wl_pointer.take() {
                        wl_pointer.release();
                    }
                    // Nor does a leave follow a removed pointer: a window left focused
                    // by it would set its cursor through a pointer that is gone.
                    state.frame_under_pointer = None;
                    state.pressed_onto_frame = None;
                    cancelled_gesture = state.end_trackpad(true);
                    state.pointer_surface = None;
                    let window = state.mouse_focused_window.take();
                    let position = state.mouse_location.take();
                    let pressed_button = state.button_pressed.take();
                    let finger_scroll = std::mem::take(&mut state.finger_axes) != 0;
                    state.cursor_hidden_window = None;
                    state.axis_frame = AxisFrame::default();
                    if let (Some(window), Some(position)) = (window, position) {
                        let inputs = removed_pointer_inputs(
                            position,
                            pressed_button,
                            finger_scroll,
                            state.modifiers,
                        );
                        pointer_left = Some((window, inputs));
                    }
                }
                SeatDevice::Keep => {}
            }
            let touch = seat_device(
                state.wl_touch.is_some(),
                capabilities.contains(wl_seat::Capability::Touch),
            );
            let mut cancelled_touches = Vec::new();
            match touch {
                SeatDevice::Bind => state.wl_touch = Some(seat.get_touch(qh, ())),
                SeatDevice::Release => cancelled_touches = state.release_touch(),
                SeatDevice::Keep => {}
            }
            drop(state);
            for (window, input) in cancelled_gesture.into_iter().chain(cancelled_touches) {
                window.handle_input(input);
            }
            if let Some((window, modifiers)) = keyboard_left {
                window.handle_ime(ImeInput::DeleteText);
                if let Some(modifiers) = modifiers {
                    window.handle_input(modifiers);
                }
                window.set_focused(false);
            }
            if let Some((window, inputs)) = pointer_left {
                window.pointer_removed();
                for input in inputs {
                    window.handle_input(input);
                }
                window.set_hovered(false);
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        keyboard: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.wl_keyboard.as_ref(), keyboard) {
            return;
        }
        match event {
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat.characters_per_second = rate as u32;
                state.repeat.delay = Duration::from_millis(delay as u64);
            }
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(format),
                fd,
                size,
                ..
            } => {
                if format != wl_keyboard::KeymapFormat::XkbV1 {
                    // NoKeymap: the seat's keyboard has none yet (a virtual keyboard
                    // between create and keymap). Keys and modifiers wait for the next one.
                    log::error!("Received keymap format {:?}, expected XkbV1", format);
                    state.keymap_state = None;
                    return;
                }
                let xkb_context = match new_xkb_context() {
                    Ok(context) => context,
                    Err(error) => {
                        log::error!("Failed to process Wayland keymap: {error:#}");
                        return;
                    }
                };
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &xkb_context,
                        fd,
                        size as usize,
                        XKB_KEYMAP_FORMAT_TEXT_V1,
                        KEYMAP_COMPILE_NO_FLAGS,
                    )
                    .log_err()
                    .flatten()
                    .expect("Failed to create keymap")
                };
                state.keymap_state = Some(xkb::State::new(&keymap));
                state.compose_state = get_xkb_compose_state(&xkb_context);
                drop(state);

                this.handle_keyboard_layout_change();
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                state.keyboard_focused_window = get_window(&mut state, &surface.id());
                state.enter_token = Some(());
                let last = state
                    .last_keyboard_surface
                    .replace(surface.id())
                    .filter(|last| *last != surface.id());
                let last = last.and_then(|last| get_window(&mut state, &last));

                if let Some(window) = state.keyboard_focused_window.clone() {
                    drop(state);
                    if let Some(last) = last {
                        last.superseded();
                    }
                    window.set_focused(true);
                }
            }
            wl_keyboard::Event::Leave { surface, .. } => {
                let keyboard_focused_window = get_window(&mut state, &surface.id());
                state.keyboard_focused_window = None;
                state.enter_token.take();
                // Prevent keyboard events from repeating after opening e.g. a file chooser and closing it quickly
                state.repeat.current_id += 1;
                state.restore_cursor_after_hide();

                if let Some(window) = keyboard_focused_window {
                    if let Some(ref mut compose) = state.compose_state {
                        compose.reset();
                    }
                    state.pre_edit_text.take();
                    drop(state);
                    window.handle_ime(ImeInput::DeleteText);
                    window.set_focused(false);
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                let focused_window = state.keyboard_focused_window.clone();

                let Some(keymap_state) = state.keymap_state.as_mut() else {
                    return;
                };
                let old_layout =
                    keymap_state.serialize_layout(xkbcommon::xkb::STATE_LAYOUT_EFFECTIVE);
                keymap_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                let modifiers = modifiers_from_xkb(keymap_state);
                let capslock = capslock_from_xkb(keymap_state);
                state.modifiers = modifiers;
                state.capslock = capslock;

                let input = PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                    modifiers: state.modifiers,
                    capslock: state.capslock,
                });
                drop(state);

                if let Some(focused_window) = focused_window {
                    focused_window.handle_input(input);
                }

                if group != old_layout {
                    this.handle_keyboard_layout_change();
                }
            }
            wl_keyboard::Event::Key {
                serial,
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                if key_state == wl_keyboard::KeyState::Pressed {
                    let focused_surface = state
                        .keyboard_focused_window
                        .as_ref()
                        .map(|window| window.surface());
                    state.serial_tracker.update_with_focused_surface(
                        SerialKind::KeyPress,
                        serial,
                        focused_surface,
                    );
                }

                let focused_window = state.keyboard_focused_window.clone();
                let Some(focused_window) = focused_window else {
                    return;
                };

                let Some(keymap_state) = state.keymap_state.as_ref() else {
                    return;
                };
                let keycode = Keycode::from(key + MIN_KEYCODE);
                let keysym = keymap_state.key_get_one_sym(keycode);

                match key_state {
                    wl_keyboard::KeyState::Pressed if !keysym.is_modifier_key() => {
                        let mut keystroke =
                            keystroke_from_xkb(keymap_state, state.modifiers, keycode);
                        if let Some(mut compose) = state.compose_state.take() {
                            compose.feed(keysym);
                            match compose.status() {
                                xkb::Status::Composing => {
                                    keystroke.key_char = None;
                                    state.pre_edit_text =
                                        compose.utf8().or(keystroke_underlying_dead_key(keysym));
                                    let pre_edit =
                                        state.pre_edit_text.clone().unwrap_or(String::default());
                                    drop(state);
                                    focused_window.handle_ime(ImeInput::SetMarkedText(pre_edit));
                                    state = client.borrow_mut();
                                }

                                xkb::Status::Composed => {
                                    state.pre_edit_text.take();
                                    keystroke.key_char = compose.utf8();
                                    if let Some(keysym) = compose.keysym() {
                                        keystroke.key = xkb::keysym_get_name(keysym);
                                    }
                                }
                                xkb::Status::Cancelled => {
                                    let pre_edit = state.pre_edit_text.take();
                                    let new_pre_edit = keystroke_underlying_dead_key(keysym);
                                    state.pre_edit_text = new_pre_edit.clone();
                                    drop(state);
                                    if let Some(pre_edit) = pre_edit {
                                        focused_window.handle_ime(ImeInput::InsertText(pre_edit));
                                    }
                                    if let Some(current_key) = new_pre_edit {
                                        focused_window
                                            .handle_ime(ImeInput::SetMarkedText(current_key));
                                    }
                                    compose.feed(keysym);
                                    state = client.borrow_mut();
                                }
                                _ => {}
                            }
                            state.compose_state = Some(compose);
                        }
                        let input = PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: keystroke.clone(),
                            is_held: false,
                            prefer_character_input: false,
                        });

                        state.repeat.current_id += 1;
                        state.repeat.current_keycode = Some(keycode);

                        let rate = state.repeat.characters_per_second;
                        let repeat_interval = Duration::from_secs(1) / rate.max(1);
                        let id = state.repeat.current_id;
                        state
                            .loop_handle
                            .insert_source(Timer::from_duration(state.repeat.delay), {
                                let input = PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke,
                                    is_held: true,
                                    prefer_character_input: false,
                                });
                                let this = this.clone();
                                move |event_timestamp, _metadata, _| {
                                    let Some(client) = this.0.upgrade() else {
                                        return TimeoutAction::Drop;
                                    };
                                    let state = client.borrow();
                                    let is_repeating = state.repeat.is_current(id)
                                        && state.keyboard_focused_window.is_some();

                                    if !is_repeating || rate == 0 {
                                        return TimeoutAction::Drop;
                                    }

                                    let focused_window =
                                        state.keyboard_focused_window.as_ref().unwrap().clone();

                                    drop(state);
                                    focused_window.handle_input(input.clone());

                                    // If the new scheduled time is in the past the event will repeat as soon as possible
                                    TimeoutAction::ToInstant(event_timestamp + repeat_interval)
                                }
                            })
                            .unwrap();

                        drop(state);
                        focused_window.handle_input(input);
                    }
                    wl_keyboard::KeyState::Released if !keysym.is_modifier_key() => {
                        let input = PlatformInput::KeyUp(KeyUpEvent {
                            keystroke: keystroke_from_xkb(keymap_state, state.modifiers, keycode),
                        });

                        if state.repeat.current_keycode == Some(keycode) {
                            state.repeat.current_keycode = None;
                        }

                        drop(state);
                        focused_window.handle_input(input);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        text_input: &zwp_text_input_v3::ZwpTextInputV3,
        event: <zwp_text_input_v3::ZwpTextInputV3 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.text_input.as_ref(), text_input) {
            return;
        }
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                drop(state);
                this.enable_ime();
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                drop(state);
                this.disable_ime();
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.composing = false;
                let Some(window) = state.keyboard_focused_window.clone() else {
                    return;
                };

                if let Some(commit_text) = text {
                    drop(state);
                    // IBus Intercepts keys like `a`, `b`, but those keys are needed for vim mode.
                    // We should only send ASCII characters to Zed, otherwise a user could remap a letter like `か` or `相`.
                    if commit_text.len() == 1 {
                        window.handle_input(PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke {
                                modifiers: Modifiers::default(),
                                key: commit_text.clone(),
                                key_char: Some(commit_text),
                            },
                            is_held: false,
                            prefer_character_input: false,
                        }));
                    } else {
                        window.handle_ime(ImeInput::InsertText(commit_text));
                    }
                }
            }
            zwp_text_input_v3::Event::PreeditString { text, .. } => {
                state.composing = true;
                state.ime_pre_edit = text;
            }
            zwp_text_input_v3::Event::Done { serial } => {
                let last_serial = state.serial_tracker.get(SerialKind::InputMethod);
                state.serial_tracker.update(SerialKind::InputMethod, serial);
                let Some(window) = state.keyboard_focused_window.clone() else {
                    return;
                };

                if let Some(text) = state.ime_pre_edit.take() {
                    drop(state);
                    window.handle_ime(ImeInput::SetMarkedText(text));
                    if let Some(area) = window.get_ime_area() {
                        let mut state = client.borrow_mut();
                        set_ime_cursor_rectangle_after_done(
                            text_input,
                            &mut state.last_ime_cursor_rectangle,
                            area,
                            last_serial.as_raw() == serial,
                        );
                    }
                } else {
                    state.composing = false;
                    drop(state);
                    window.handle_ime(ImeInput::DeleteText);
                }
            }
            _ => {}
        }
    }
}

fn linux_button_to_gpui(button: u32) -> Option<MouseButton> {
    // These values are coming from <linux/input-event-codes.h>.
    const BTN_LEFT: u32 = 0x110;
    const BTN_RIGHT: u32 = 0x111;
    const BTN_MIDDLE: u32 = 0x112;
    const BTN_SIDE: u32 = 0x113;
    const BTN_EXTRA: u32 = 0x114;
    const BTN_FORWARD: u32 = 0x115;
    const BTN_BACK: u32 = 0x116;

    Some(match button {
        BTN_LEFT => MouseButton::Left,
        BTN_RIGHT => MouseButton::Right,
        BTN_MIDDLE => MouseButton::Middle,
        BTN_BACK | BTN_SIDE => MouseButton::Navigate(NavigationDirection::Back),
        BTN_FORWARD | BTN_EXTRA => MouseButton::Navigate(NavigationDirection::Forward),
        _ => return None,
    })
}

#[derive(Default)]
struct AxisFrame {
    source: Option<AxisSource>,
    pixels: Point<f32>,
    lines: Option<Point<f32>>,
    moved: u8,
    stopped: u8,
}

fn axis_bit(axis: wl_pointer::Axis) -> u8 {
    match axis {
        wl_pointer::Axis::VerticalScroll => 1,
        wl_pointer::Axis::HorizontalScroll => 2,
        _ => 0,
    }
}

fn add_axis(delta: &mut Point<f32>, axis: wl_pointer::Axis, value: f32) {
    // The compositor already applied natural scrolling. GPUI uses content motion.
    match axis {
        wl_pointer::Axis::VerticalScroll => delta.y -= value,
        wl_pointer::Axis::HorizontalScroll => delta.x -= value,
        _ => {}
    }
}

impl AxisFrame {
    fn finish(
        self,
        active: &mut u8,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) -> SmallVec<[ScrollEvent; 2]> {
        let mut events = SmallVec::new();
        let mut push = |delta, touch_phase| {
            events.push(ScrollEvent {
                position,
                delta,
                modifiers,
                touch_phase,
                source: ScrollSource::Pointer,
            })
        };
        let orient = |d: Point<f32>| {
            if modifiers.shift {
                point(d.x + d.y, 0.0)
            } else {
                d
            }
        };
        if let Some(lines) = self.lines {
            push(ScrollDelta::Lines(orient(lines)), TouchPhase::Moved);
        } else if self.moved != 0
            && matches!(self.source, Some(AxisSource::Wheel | AxisSource::WheelTilt))
        {
            let lines = orient(self.pixels) * (SCROLL_LINES / 10.0);
            push(ScrollDelta::Lines(lines), TouchPhase::Moved);
        } else if self.moved != 0 {
            let finger =
                self.source == Some(AxisSource::Finger) || (self.source.is_none() && *active != 0);
            let phase = if finger && *active == 0 {
                TouchPhase::Started
            } else {
                TouchPhase::Moved
            };
            if finger {
                *active |= self.moved;
            }
            let d = orient(self.pixels);
            let factor = if finger { 1.0 } else { 3.0 };
            push(
                ScrollDelta::Pixels(point(px(d.x * factor), px(d.y * factor))),
                phase,
            );
        }
        // axis_stop is per axis and may accompany the last delta in the same frame.
        if *active != 0 {
            *active &= !self.stopped;
            if *active == 0 {
                push(ScrollDelta::Pixels(Point::default()), TouchPhase::Ended);
            }
        }
        events
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        wl_pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.wl_pointer.as_ref(), wl_pointer) {
            return;
        }

        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                state.frame_under_pointer = None;
                let mut position = point(px(surface_x as f32), px(surface_y as f32));
                state.serial_tracker.update(SerialKind::MouseEnter, serial);
                let held = state.held_button.take();
                let onto_frame = held.as_ref().and_then(|(window, button)| {
                    Some((window.clone(), window.frame_origin(&surface.id())?, *button))
                });
                state.pressed_onto_frame = None;
                if let Some((_, origin, button)) = &onto_frame {
                    position += *origin;
                    state.pressed_onto_frame = Some(PressOntoFrame {
                        surface: surface.id(),
                        origin: *origin,
                        button: *button,
                    });
                }
                state.mouse_location = Some(position);
                state.button_pressed = None;

                if let Some(window) =
                    get_window(&mut state, &surface.id()).or(onto_frame.map(|(window, ..)| window))
                {
                    state.button_pressed = held
                        .filter(|(from, _)| from.ptr_eq(&window))
                        .map(|(_, button)| button);
                    state.mouse_focused_window = Some(window.clone());

                    if state.enter_token.is_some() {
                        state.enter_token = None;
                    }
                    state.pointer_surface = Some(surface.id());
                    state.restore_cursor_after_hide();
                    if let Some(style) = state.cursor_style {
                        if let Some(cursor_shape_device) = &state.cursor_shape_device {
                            cursor_shape_device.set_shape(serial, to_shape(style));
                        } else {
                            let scale = window.primary_output_scale();
                            state.cursor.set_icon(
                                wl_pointer,
                                serial,
                                cursor_style_to_icon_names(style),
                                scale,
                            );
                        }
                    }
                    let modifiers = state.modifiers;
                    let pressed_button = state.button_pressed;
                    drop(state);
                    window.set_hovered(true);
                    // No Motion follows Enter unless the pointer keeps moving, so synthesize
                    // a MouseMove to establish hover at the entry position.
                    window.handle_input(PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button,
                        modifiers,
                    }));
                } else if let Some(window) = state
                    .windows
                    .values()
                    .find(|window| window.frame_edge(&surface.id(), position).is_some())
                    .cloned()
                {
                    state.frame_under_pointer = Some((window, surface.id()));
                    state.show_frame_cursor(wl_pointer, position);
                }
            }
            wl_pointer::Event::Leave { .. } => {
                state.frame_under_pointer = None;
                if let Some(focused_window) = state.mouse_focused_window.clone() {
                    let input = PlatformInput::MouseExited(MouseExitEvent {
                        position: state.mouse_location.unwrap(),
                        pressed_button: state.button_pressed,
                        modifiers: state.modifiers,
                    });
                    let cancelled = state.cancel_scroll();
                    state.pointer_surface = None;
                    state.mouse_focused_window = None;
                    state.mouse_location = None;
                    if let Some(button) = state.button_pressed.take() {
                        state.held_button = Some((focused_window.clone(), button));
                        let client = Rc::downgrade(&client);
                        state.loop_handle.insert_idle(move |_| {
                            if let Some(client) = client.upgrade() {
                                client.borrow_mut().held_button = None;
                            }
                        });
                    }
                    state.pressed_onto_frame = None;
                    state.cursor_hidden_window = None;

                    drop(state);
                    if let Some((window, input)) = cancelled {
                        window.handle_input(input);
                    }
                    focused_window.handle_input(input);
                    focused_window.set_hovered(false);
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if state.frame_under_pointer.is_some() {
                    let position = point(px(surface_x as f32), px(surface_y as f32));
                    state.mouse_location = Some(position);
                    state.show_frame_cursor(wl_pointer, position);
                    return;
                }
                if state.mouse_focused_window.is_none() {
                    return;
                }
                let origin = state.pressed_onto_frame.as_ref().map(|press| press.origin);
                let position = point(px(surface_x as f32), px(surface_y as f32));
                state.mouse_location = Some(position + origin.unwrap_or_default());
                state.restore_cursor_after_hide();

                if let Some(window) = state.mouse_focused_window.clone() {
                    if window.is_blocked() {
                        let default_style = CursorStyle::Arrow;
                        if state.cursor_style != Some(default_style) {
                            let serial = state.serial_tracker.get(SerialKind::MouseEnter);
                            state.cursor_style = Some(default_style);

                            if let Some(cursor_shape_device) = &state.cursor_shape_device {
                                cursor_shape_device
                                    .set_shape(serial.as_raw(), to_shape(default_style));
                            } else {
                                // cursor-shape-v1 isn't supported, set the cursor using a surface.
                                let wl_pointer = state
                                    .wl_pointer
                                    .clone()
                                    .expect("window is focused by pointer");
                                let scale = window.primary_output_scale();
                                state.cursor.set_icon(
                                    &wl_pointer,
                                    serial.as_raw(),
                                    cursor_style_to_icon_names(default_style),
                                    scale,
                                );
                            }
                        }
                    }
                    if state
                        .keyboard_focused_window
                        .as_ref()
                        .is_some_and(|keyboard_window| window.ptr_eq(keyboard_window))
                    {
                        state.enter_token = None;
                    }
                    let input = PlatformInput::MouseMove(MouseMoveEvent {
                        position: state.mouse_location.unwrap(),
                        pressed_button: state.button_pressed,
                        modifiers: state.modifiers,
                    });
                    drop(state);
                    window.handle_input(input);
                }
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: WEnum::Value(button_state),
                time,
            } => {
                // Record presses only. Requests referencing this serial (popup grabs,
                // interactive moves) are declined when given a release serial.
                if button_state == wl_pointer::ButtonState::Pressed {
                    let focused_surface = state
                        .mouse_focused_window
                        .as_ref()
                        .map(|window| window.surface());
                    state.serial_tracker.update_with_focused_surface(
                        SerialKind::MousePress,
                        serial,
                        focused_surface,
                    );
                }
                let button = linux_button_to_gpui(button);
                let Some(button) = button else { return };
                if let Some((window, surface)) = &state.frame_under_pointer {
                    if button == MouseButton::Left
                        && button_state == wl_pointer::ButtonState::Pressed
                        && let Some(at) = state.mouse_location
                        && let Some(Some(edge)) = window.frame_edge(surface, at)
                        && let Some(toplevel) = window.toplevel()
                    {
                        toplevel.resize(&state.wl_seat, serial, edge.to_xdg());
                    }
                    return;
                }
                if state.mouse_focused_window.is_none() {
                    return;
                }
                match button_state {
                    wl_pointer::ButtonState::Pressed => {
                        drop(state);
                        this.end_composition();
                        state = client.borrow_mut();
                        // A resize or move can delay dispatch past the double-click interval.
                        let click_elapsed = Duration::from_millis(
                            time.wrapping_sub(state.click.last_click_ms).into(),
                        );

                        if click_elapsed < DOUBLE_CLICK_INTERVAL
                            && state
                                .click
                                .last_mouse_button
                                .is_some_and(|prev_button| prev_button == button)
                            && is_within_click_distance(
                                state.click.last_location,
                                state.mouse_location.unwrap(),
                            )
                        {
                            state.click.current_count += 1;
                        } else {
                            state.click.current_count = 1;
                        }

                        state.click.last_click_ms = time;
                        state.click.last_mouse_button = Some(button);
                        state.click.last_location = state.mouse_location.unwrap();

                        state.button_pressed = Some(button);

                        if let Some(window) = state.mouse_focused_window.clone() {
                            let input = PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position: state.mouse_location.unwrap(),
                                modifiers: state.modifiers,
                                click_count: state.click.current_count,
                                first_mouse: state.enter_token.take().is_some(),
                            });
                            drop(state);
                            window.handle_input(input);
                        }
                    }
                    wl_pointer::ButtonState::Released => {
                        let held = state.pressed_onto_frame.as_ref().map(|press| press.button);
                        state.button_pressed = button_after_release(held, button);

                        if let Some(window) = state.mouse_focused_window.clone() {
                            let input = PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position: state.mouse_location.unwrap(),
                                modifiers: state.modifiers,
                                click_count: state.click.current_count,
                            });
                            let press = state
                                .pressed_onto_frame
                                .take_if(|press| press.button == button);
                            let exit = press.map(
                                |PressOntoFrame {
                                     surface, origin, ..
                                 }| {
                                    let position = state.mouse_location.unwrap();
                                    state.pointer_surface = None;
                                    state.mouse_focused_window = None;
                                    state.mouse_location = Some(position - origin);
                                    state.frame_under_pointer = Some((window.clone(), surface));
                                    state.show_frame_cursor(wl_pointer, position - origin);
                                    PlatformInput::MouseExited(MouseExitEvent {
                                        position,
                                        pressed_button: None,
                                        modifiers: state.modifiers,
                                    })
                                },
                            );
                            drop(state);
                            window.handle_input(input);
                            if let Some(exit) = exit {
                                window.handle_input(exit);
                                window.set_hovered(false);
                            }
                        }
                    }
                    _ => {}
                }
            }

            wl_pointer::Event::AxisSource {
                axis_source: WEnum::Value(source),
            } => {
                state.axis_frame.source = Some(source);
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => {
                state.axis_frame.moved |= axis_bit(axis);
                add_axis(&mut state.axis_frame.pixels, axis, value as f32);
            }
            wl_pointer::Event::AxisStop {
                axis: WEnum::Value(axis),
                ..
            } => {
                state.axis_frame.stopped |= axis_bit(axis);
            }
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
            } => {
                let lines = state.axis_frame.lines.get_or_insert_with(Point::default);
                add_axis(lines, axis, discrete as f32 * SCROLL_LINES);
            }
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => {
                let lines = state.axis_frame.lines.get_or_insert_with(Point::default);
                add_axis(lines, axis, value120 as f32 / 120.0 * SCROLL_LINES);
            }
            wl_pointer::Event::Frame => {
                let frame = std::mem::take(&mut state.axis_frame);
                if let (Some(window), Some(position)) =
                    (state.mouse_focused_window.clone(), state.mouse_location)
                {
                    let modifiers = state.modifiers;
                    let events = frame.finish(&mut state.finger_axes, position, modifiers);
                    drop(state);
                    for event in events {
                        window.handle_input(PlatformInput::Scroll(event));
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_pointer_gestures_v1::ZwpPointerGesturesV1, ()> for WaylandClientStatePtr {
    fn event(
        _this: &mut Self,
        _: &zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
        _: <zwp_pointer_gestures_v1::ZwpPointerGesturesV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The gesture manager doesn't generate events
    }
}

type TrackpadDelivery = (WaylandWindowStatePtr, PlatformInput);

impl Dispatch<wl_touch::WlTouch, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        wl_touch: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.wl_touch.as_ref(), wl_touch) {
            return;
        }

        match event {
            wl_touch::Event::Down {
                serial,
                surface,
                id,
                x,
                y,
                ..
            } => {
                let position = point(px(x as f32), px(y as f32));
                let window = get_window(&mut state, &surface.id());
                state.serial_tracker.update_with_focused_surface(
                    SerialKind::MousePress,
                    serial,
                    window.is_some().then(|| surface.clone()),
                );
                let Some(window) = window else {
                    let resize = state.windows.values().find_map(|window| {
                        let edge = window.frame_edge(&surface.id(), position)??;
                        Some((window.toplevel()?, edge))
                    });
                    if let Some((toplevel, edge)) = resize {
                        toplevel.resize(&state.wl_seat, serial, edge.to_xdg());
                    }
                    return;
                };
                state.last_touch.0 += 1;
                let touch = ActiveTouch {
                    id: state.last_touch,
                    window: window.clone(),
                    position,
                };
                let input = touch.event(TouchPhase::Started);
                state.touches.insert(id, touch);
                drop(state);
                this.end_composition();
                window.handle_input(input);
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                let Some(touch) = state.touches.get_mut(&id) else {
                    return;
                };
                touch.position = point(px(x as f32), px(y as f32));
                let (window, input) = (touch.window.clone(), touch.event(TouchPhase::Moved));
                drop(state);
                window.handle_input(input);
            }
            wl_touch::Event::Up { id, .. } => {
                let Some(touch) = state.touches.remove(&id) else {
                    return;
                };
                drop(state);
                touch.window.handle_input(touch.event(TouchPhase::Ended));
            }
            wl_touch::Event::Cancel => {
                let cancelled = state.cancel_touches();
                drop(state);
                for (window, input) in cancelled {
                    window.handle_input(input);
                }
            }
            _ => {}
        }
    }
}

impl WaylandClientState {
    fn cancel_scroll(&mut self) -> Option<TrackpadDelivery> {
        self.axis_frame = AxisFrame::default();
        if std::mem::take(&mut self.finger_axes) == 0 {
            return None;
        }
        let event = ScrollEvent {
            position: self.mouse_location?,
            delta: ScrollDelta::Pixels(Point::default()),
            modifiers: self.modifiers,
            touch_phase: TouchPhase::Cancelled,
            source: ScrollSource::Pointer,
        };
        Some((
            self.mouse_focused_window.clone()?,
            PlatformInput::Scroll(event),
        ))
    }

    /// Neither an up nor a cancel follows for the touches of a device that is gone.
    fn release_touch(&mut self) -> Vec<TrackpadDelivery> {
        if let Some(wl_touch) = self.wl_touch.take() {
            wl_touch.release();
        }
        self.cancel_touches()
    }

    fn cancel_touches(&mut self) -> Vec<TrackpadDelivery> {
        self.touches
            .drain()
            .map(|(_, touch)| (touch.window.clone(), touch.event(TouchPhase::Cancelled)))
            .collect()
    }

    fn release_gestures(&mut self) {
        if let Some(pinch) = self.pinch_gesture.take() {
            pinch.destroy();
        }
        if let Some(swipe) = self.swipe_gesture.take() {
            swipe.destroy();
        }
        if let Some(hold) = self.hold_gesture.take() {
            hold.destroy();
        }
    }

    fn begin_trackpad(
        &mut self,
        surface: wl_surface::WlSurface,
        fingers: u32,
        gesture: gpui::TrackpadGesture,
    ) -> Option<TrackpadDelivery> {
        // Pointer enter resolves composition subsurfaces to their owning window.
        if self.pointer_surface.as_ref()? != &surface.id() {
            return None;
        }
        let window = self.mouse_focused_window.clone()?;
        let event = gpui::TrackpadEvent {
            position: self.mouse_location?,
            modifiers: self.modifiers,
            phase: TouchPhase::Started,
            fingers,
            gesture,
        };
        // Only begin names a surface. Updates and end belong to it even after pointer leave.
        self.trackpad = Some((window.surface().id(), event));
        Some((window, PlatformInput::Trackpad(event)))
    }

    fn update_trackpad(&self, gesture: gpui::TrackpadGesture) -> Option<TrackpadDelivery> {
        let (id, begin) = self.trackpad.as_ref()?;
        let event = gpui::TrackpadEvent {
            phase: TouchPhase::Moved,
            modifiers: self.modifiers,
            gesture,
            ..*begin
        };
        Some((
            self.windows.get(id)?.clone(),
            PlatformInput::Trackpad(event),
        ))
    }

    fn end_trackpad(&mut self, cancelled: bool) -> Option<TrackpadDelivery> {
        let (id, mut event) = self.trackpad.take()?;
        event.phase = if cancelled {
            TouchPhase::Cancelled
        } else {
            TouchPhase::Ended
        };
        Some((
            self.windows.get(&id)?.clone(),
            PlatformInput::Trackpad(event),
        ))
    }
}

impl Dispatch<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1, ()>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        proxy: &zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_pinch_v1::Event;
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.pinch_gesture.as_ref(), proxy) {
            return;
        }
        let delivery = match event {
            Event::Begin {
                surface, fingers, ..
            } => {
                state.pinch_scale = 1.0;
                let gesture = gpui::TrackpadGesture::Pinch {
                    scale: 1.0,
                    rotation: 0.0,
                };
                state.begin_trackpad(surface, fingers, gesture)
            }
            Event::Update {
                scale, rotation, ..
            } => {
                let gesture = crate::linux::pinch_update(
                    &mut state.pinch_scale,
                    scale as f32,
                    rotation as f32,
                );
                state.update_trackpad(gesture)
            }
            Event::End { cancelled, .. } => state.end_trackpad(cancelled != 0),
            _ => None,
        };
        drop(state);
        if let Some((window, input)) = delivery {
            window.handle_input(input);
        }
    }
}

impl Dispatch<zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1, ()>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        proxy: &zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1,
        event: zwp_pointer_gesture_swipe_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_swipe_v1::Event;
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.swipe_gesture.as_ref(), proxy) {
            return;
        }
        let delivery = match event {
            Event::Begin {
                surface, fingers, ..
            } => {
                let gesture = gpui::TrackpadGesture::Swipe {
                    delta: Point::default(),
                };
                state.begin_trackpad(surface, fingers, gesture)
            }
            Event::Update { dx, dy, .. } => {
                let delta = point(px(dx as f32), px(dy as f32));
                state.update_trackpad(gpui::TrackpadGesture::Swipe { delta })
            }
            Event::End { cancelled, .. } => state.end_trackpad(cancelled != 0),
            _ => None,
        };
        drop(state);
        if let Some((window, input)) = delivery {
            window.handle_input(input);
        }
    }
}

impl Dispatch<zwp_pointer_gesture_hold_v1::ZwpPointerGestureHoldV1, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        proxy: &zwp_pointer_gesture_hold_v1::ZwpPointerGestureHoldV1,
        event: zwp_pointer_gesture_hold_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_hold_v1::Event;
        let client = this.get_client();
        let mut state = client.borrow_mut();
        if !is_bound(state.hold_gesture.as_ref(), proxy) {
            return;
        }
        let delivery = match event {
            Event::Begin {
                surface, fingers, ..
            } => {
                let gesture = gpui::TrackpadGesture::Hold;
                state.begin_trackpad(surface, fingers, gesture)
            }
            Event::End { cancelled, .. } => state.end_trackpad(cancelled != 0),
            _ => None,
        };
        drop(state);
        if let Some((window, input)) = delivery {
            window.handle_input(input);
        }
    }
}

/// The clock `wp_presentation` reports in, from its `clock_id` event; CLOCK_MONOTONIC until then.
static PRESENTATION_CLOCK: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(libc::CLOCK_MONOTONIC as u32);

impl Dispatch<wp_presentation::WpPresentation, ()> for WaylandClientStatePtr {
    fn event(
        _: &mut Self,
        _: &wp_presentation::WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            PRESENTATION_CLOCK.store(clk_id, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ObjectId> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_presentation_feedback::Event::Presented {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
            refresh,
            ..
        } = event
        else {
            return;
        };
        // The timestamp is on the compositor's clock; carry it over to an Instant through the
        // current reading of that clock.
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let clock = PRESENTATION_CLOCK.load(std::sync::atomic::Ordering::Relaxed) as libc::clockid_t;
        // SAFETY: `now` is a valid timespec to write into.
        if unsafe { libc::clock_gettime(clock, &mut now) } != 0 {
            return;
        }
        let presented = Duration::new(((tv_sec_hi as u64) << 32) | tv_sec_lo as u64, tv_nsec);
        let reading = Duration::new(now.tv_sec as u64, now.tv_nsec as u32);
        let Some(presented) = Instant::now().checked_sub(reading.saturating_sub(presented)) else {
            return;
        };
        let refresh = (refresh > 0).then(|| Duration::from_nanos(refresh as u64));
        let client = this.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };
        drop(state);
        window.set_last_presentation(gpui::PresentationTime { presented, refresh });
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ObjectId> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: <wp_fractional_scale_v1::WpFractionalScaleV1 as Proxy>::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };

        drop(state);
        window.handle_fractional_scale_event(event);
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ObjectId>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        surface_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();
        let Some(window) = get_window(&mut state, surface_id) else {
            return;
        };

        drop(state);
        window.handle_toplevel_decoration_event(event);
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        match event {
            // Clipboard
            wl_data_device::Event::DataOffer { id: data_offer } => {
                state.data_offers.push(DataOffer::new(data_offer));
                if state.data_offers.len() > 2 {
                    // At most we store a clipboard offer and a drag and drop offer.
                    let reading = state.drag.reading.as_ref();
                    let reading = reading.map(|reading| reading.data_offer.id());
                    let unsettled = state.drag.unsettled.as_ref();
                    let unsettled = unsettled.map(|(offer, _)| offer.id());
                    let entered = state.drag.data_offer.as_ref().map(|offer| offer.id());
                    let oldest = state
                        .data_offers
                        .iter()
                        .position(|offer| {
                            let id = Some(offer.inner.id());
                            id != reading
                                && id != unsettled
                                && id != entered
                                && !state.clipboard.is_current(offer)
                        })
                        .unwrap_or(0);
                    state.data_offers.remove(oldest).inner.destroy();
                }
            }
            wl_data_device::Event::Selection { id: data_offer } => {
                if let Some(offer) = data_offer {
                    let offer = state
                        .data_offers
                        .iter()
                        .find(|wrapper| wrapper.inner.id() == offer.id());
                    let offer = offer.cloned();
                    state.clipboard.set_offer(offer);
                } else {
                    state.clipboard.set_offer(None);
                }
            }

            // Drag and drop
            wl_data_device::Event::Enter {
                serial,
                surface,
                x,
                y,
                id: data_offer,
            } => {
                state.serial_tracker.update(SerialKind::DataDevice, serial);
                let cancelled = state.drag.supersede();
                if let Some((window, input)) = cancelled {
                    drop(state);
                    window.handle_input(input);
                    state = client.borrow_mut();
                }
                if let Some(data_offer) = data_offer {
                    let Some(drag_window) = get_window(&mut state, &surface.id()) else {
                        return;
                    };
                    let offered = |mime_type: &str| {
                        state.data_offers.iter().any(|offer| {
                            offer.inner.id() == data_offer.id() && offer.has_mime_type(mime_type)
                        })
                    };
                    let transfer = file_transfer::MIME_TYPES
                        .into_iter()
                        .find(|mime_type| offered(mime_type));
                    let text = state
                        .data_offers
                        .iter()
                        .find(|offer| offer.inner.id() == data_offer.id())
                        .and_then(|offer| offer.text_mime_type());
                    let position = Point::new(x.into(), y.into());
                    if !offered(FILE_LIST_MIME_TYPE) {
                        // A picture, which nothing here takes.
                        let Some(text) = text else {
                            data_offer.destroy();
                            return;
                        };
                        let input =
                            state
                                .drag
                                .enter_text(position, data_offer.clone(), drag_window, text);
                        state.offer_actions(&data_offer);
                        drop(state);
                        if let Some((drag_window, input)) = input {
                            drag_window.handle_input(input);
                        }
                        return;
                    }
                    let takes_moves = drag_window.takes_file_moves();
                    let (uri_read_generation, deadline) = state.drag.begin_uri_read(
                        position,
                        data_offer.clone(),
                        drag_window.clone(),
                        takes_moves,
                    );
                    state.drag.text = text;
                    let awaited = state.drag.awaited();

                    state.offer_actions(&data_offer);

                    let list = receive_offer(&data_offer, FILE_LIST_MIME_TYPE);

                    let executor = state.common.borrow().background_executor.clone();
                    let read = executor.spawn(read_dragged_files(
                        list,
                        data_offer,
                        transfer,
                        connection.clone(),
                        deadline,
                    ));

                    let this = this.clone();
                    state
                        .common
                        .borrow()
                        .foreground_executor
                        .clone()
                        .spawn(async move {
                            let files = read.await;
                            let Some(client) = this.0.upgrade() else {
                                return;
                            };
                            let files = match files {
                                Ok(files) => (files.named() > 0).then_some(files),
                                Err(err) => {
                                    log::error!("error reading the files of a drag: {err:?}");
                                    None
                                }
                            };
                            let inputs = client
                                .borrow_mut()
                                .drag
                                .complete_uri_read(uri_read_generation, files);
                            for (drag_window, input) in inputs {
                                drag_window.handle_input(input);
                            }
                        })
                        .detach();
                    drop(state);
                    let beside = TextDropEvent::BesideFiles(text.is_some());
                    drag_window.handle_input(PlatformInput::FileDrop(FileDropEvent::Text(beside)));
                    if let Some((drag_window, input)) = awaited {
                        drag_window.handle_input(input);
                    }
                }
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                let input = state.drag.handle_motion(Point::new(x.into(), y.into()));
                drop(state);
                if let Some((drag_window, input)) = input {
                    drag_window.handle_input(input);
                }
            }
            wl_data_device::Event::Leave => {
                let input = state.drag.handle_leave();
                drop(state);
                if let Some((drag_window, input)) = input {
                    drag_window.handle_input(input);
                }
            }
            wl_data_device::Event::Drop => {
                let input = state.drag.handle_drop();
                if state.drag.dropped || state.drag.unsettled.is_some() {
                    let generation = state.drag.uri_read_generation;
                    let common = state.common.clone();
                    let limit = common.borrow().background_executor.timer(FILES_READ_LIMIT);
                    let this = this.clone();
                    let expiry = async move {
                        limit.await;
                        let Some(client) = this.0.upgrade() else {
                            return;
                        };
                        let expired = client.borrow_mut().drag.expire(generation);
                        if let Some((drag_window, input)) = expired {
                            log::error!("a drop has no files after {FILES_READ_LIMIT:?}");
                            drag_window.handle_input(input);
                        }
                    };
                    common.borrow().foreground_executor.spawn(expiry).detach();
                }
                drop(state);
                if let Some((drag_window, input)) = input {
                    drag_window.handle_input(input);
                }
            }
            _ => {}
        }
    }

    event_created_child!(WaylandClientStatePtr, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        data_offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        if let wl_data_offer::Event::SourceActions {
            source_actions: WEnum::Value(actions),
        } = event
        {
            let mut offers = state.data_offers.iter_mut();
            if let Some(offer) = offers.find(|offer| offer.inner.id() == data_offer.id()) {
                offer.source_actions = actions;
            }
            return;
        }

        if let wl_data_offer::Event::Action {
            dnd_action: WEnum::Value(action),
        } = event
        {
            let inputs = state
                .drag
                .handle_action(|window| keys_of_action(action, window.takes_file_moves()));
            drop(state);
            for (window, input) in inputs {
                window.handle_input(input);
            }
            return;
        }

        if let wl_data_offer::Event::Offer { mime_type } = event {
            // Drag and drop
            if mime_type == FILE_LIST_MIME_TYPE {
                let serial = state.serial_tracker.get(SerialKind::DataDevice);
                let mime_type = mime_type.clone();
                data_offer.accept(serial.as_raw(), Some(mime_type));
            }

            // Clipboard
            if let Some(offer) = state
                .data_offers
                .iter_mut()
                .find(|wrapper| wrapper.inner.id() == data_offer.id())
            {
                offer.add_mime_type(mime_type);
            }
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, DataSourceKind> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        data_source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        kind: &DataSourceKind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        match (kind, event) {
            (DataSourceKind::Clipboard, wl_data_source::Event::Send { mime_type, fd }) => {
                state.clipboard.send(mime_type, fd);
            }
            (DataSourceKind::Clipboard, wl_data_source::Event::Cancelled) => {
                data_source.destroy();
            }
            (DataSourceKind::Drag, wl_data_source::Event::Send { mime_type, fd }) => {
                let Some(external_drag) = state
                    .external_drags
                    .iter()
                    .find(|drag| drag.source.id() == data_source.id())
                else {
                    return;
                };
                let paths = &external_drag.paths;
                if file_transfer::MIME_TYPES.contains(&mime_type.as_str()) {
                    let paths = paths
                        .entries()
                        .iter()
                        .map(|(path, _)| path.clone())
                        .collect();
                    let executor = state.common.borrow().background_executor.clone();
                    executor
                        .spawn(async move {
                            let sent = file_transfer::register(paths).await.and_then(|key| {
                                Ok(std::fs::File::from(fd).write_all(key.as_bytes())?)
                            });
                            sent.log_err();
                        })
                        .detach();
                    return;
                }
                let text = if mime_type == FILE_LIST_MIME_TYPE {
                    file_uri_list(paths)
                } else {
                    file_names(paths)
                };
                state.clipboard.send_bytes(fd, text.into_bytes());
            }
            (
                DataSourceKind::Drag,
                wl_data_source::Event::DndFinished | wl_data_source::Event::Cancelled,
            ) => {
                let Some(at) = state
                    .external_drags
                    .iter()
                    .position(|drag| drag.source.id() == data_source.id())
                else {
                    return;
                };
                let external_drag = state.external_drags.remove(at);
                external_drag.source.destroy();
                // The window has gone on to a newer drag, which this must not end.
                if state.external_drags[at..]
                    .iter()
                    .any(|newer| newer.window.ptr_eq(&external_drag.window))
                {
                    return;
                }

                let input = PlatformInput::FileDrop(FileDropEvent::Ended);
                drop(state);
                external_drag.window.handle_input(input);
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, ()>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        _: &zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
        event: zwp_primary_selection_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        match event {
            zwp_primary_selection_device_v1::Event::DataOffer { offer } => {
                let old_offer = state.primary_data_offer.replace(DataOffer::new(offer));
                if let Some(old_offer) = old_offer {
                    old_offer.inner.destroy();
                }
            }
            zwp_primary_selection_device_v1::Event::Selection { id: data_offer } => {
                if data_offer.is_some() {
                    let offer = state.primary_data_offer.clone();
                    state.clipboard.set_primary_offer(offer);
                } else {
                    state.clipboard.set_primary_offer(None);
                }
            }
            _ => {}
        }
    }

    event_created_child!(WaylandClientStatePtr, zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ()>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        _data_offer: &zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1,
        event: zwp_primary_selection_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let mut state = client.borrow_mut();

        if let zwp_primary_selection_offer_v1::Event::Offer { mime_type } = event
            && let Some(offer) = state.primary_data_offer.as_mut()
        {
            offer.add_mime_type(mime_type);
        }
    }
}

impl Dispatch<zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1, ()>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        selection_source: &zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
        event: zwp_primary_selection_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let client = this.get_client();
        let state = client.borrow_mut();

        match event {
            zwp_primary_selection_source_v1::Event::Send { mime_type, fd } => {
                state.clipboard.send_primary(mime_type, fd);
            }
            zwp_primary_selection_source_v1::Event::Cancelled => {
                selection_source.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmDialogV1, ()> for WaylandClientStatePtr {
    fn event(
        _: &mut Self,
        _: &XdgWmDialogV1,
        _: <XdgWmDialogV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgDialogV1, ()> for WaylandClientStatePtr {
    fn event(
        _state: &mut Self,
        _proxy: &XdgDialogV1,
        _event: <XdgDialogV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn trackpad_axes_stop_independently_and_preserve_fractional_pixels() {
        let mut active = 0;
        let mut frame = AxisFrame::default();
        for (axis, value) in [
            (wl_pointer::Axis::HorizontalScroll, 1.25),
            (wl_pointer::Axis::VerticalScroll, -7.5),
        ] {
            frame.moved |= axis_bit(axis);
            add_axis(&mut frame.pixels, axis, value);
        }
        frame.source = Some(AxisSource::Finger);
        let at = Point::default();
        let events = frame.finish(&mut active, at, Modifiers::none());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].touch_phase, TouchPhase::Started);
        assert!(
            matches!(events[0].delta, ScrollDelta::Pixels(d) if d == point(px(-1.25), px(7.5)))
        );

        let last = AxisFrame {
            stopped: 1,
            ..AxisFrame::default()
        };
        assert!(last.finish(&mut active, at, Modifiers::none()).is_empty());
        let last = AxisFrame {
            moved: 2,
            stopped: 2,
            pixels: point(0.5, 0.0),
            ..AxisFrame::default()
        };
        let events = last.finish(&mut active, at, Modifiers::none());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].touch_phase, TouchPhase::Moved);
        assert_eq!(events[1].touch_phase, TouchPhase::Ended);
        assert_eq!(active, 0);
    }

    #[test]
    fn trackpad_shift_turns_finger_motion_without_changing_the_stop_axis() {
        let frame = AxisFrame {
            source: Some(AxisSource::Finger),
            moved: 1,
            stopped: 1,
            pixels: point(0.0, 7.5),
            ..AxisFrame::default()
        };
        let events = frame.finish(&mut 0, Point::default(), Modifiers::shift());
        assert_eq!(events[0].touch_phase, TouchPhase::Started);
        assert!(matches!(events[0].delta, ScrollDelta::Pixels(d) if d == point(px(7.5), px(0.0))));
        assert_eq!(events[1].touch_phase, TouchPhase::Ended);
    }

    #[test]
    fn trackpad_wheel_companion_axis_is_not_a_second_scroll() {
        let frame = AxisFrame {
            source: Some(AxisSource::Wheel),
            moved: 1,
            pixels: point(0.0, 10.0),
            lines: Some(point(0.0, 3.0)),
            ..AxisFrame::default()
        };
        let events = frame.finish(&mut 0, Point::default(), Modifiers::none());
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].delta, ScrollDelta::Lines(d) if d.y == 3.0));
    }

    #[test]
    fn seat_devices_survive_capability_changes() {
        // Pointer and keyboard, then a virtual keyboard leaving, coming back, the pointer
        // going away and both returning: each device is bound once per stretch it is there.
        let mut keyboard = false;
        let mut pointer = false;
        let mut binds = (0, 0);
        for caps in [3u32, 1, 3, 3, 2, 0, 3] {
            for (bound, bit, count) in [
                (&mut keyboard, 2, &mut binds.0),
                (&mut pointer, 1, &mut binds.1),
            ] {
                match seat_device(*bound, caps & bit != 0) {
                    SeatDevice::Bind => {
                        *bound = true;
                        *count += 1;
                    }
                    SeatDevice::Release => *bound = false,
                    SeatDevice::Keep => {}
                }
                assert_eq!(*bound, caps & bit != 0);
            }
        }
        assert_eq!(binds, (3, 2));
        assert_eq!(seat_device(true, true), SeatDevice::Keep);
    }

    #[test]
    fn a_removed_keyboard_stops_its_held_key() {
        let mut repeat = KeyRepeat {
            characters_per_second: 25,
            delay: Duration::from_millis(600),
            current_id: 0,
            current_keycode: None,
        };
        // A key goes down and its repeat is scheduled under the new id.
        repeat.current_id += 1;
        repeat.current_keycode = Some(xkb::Keycode::new(38));
        let held = repeat.current_id;
        assert!(repeat.is_current(held));
        // The keyboard goes away with the key still down: no release ever comes.
        repeat.cancel();
        assert!(!repeat.is_current(held));
        // A key on the keyboard that replaces it repeats under an id of its own.
        repeat.current_id += 1;
        repeat.current_keycode = Some(xkb::Keycode::new(38));
        assert!(!repeat.is_current(held));
        assert!(repeat.is_current(repeat.current_id));
    }

    #[test]
    fn rejects_required_globals_below_supported_versions() {
        assert!(wl_seat_version(4).is_err());
        assert!(wl_output_version(1).is_err());
        assert_eq!(wl_seat_version(5).expect("minimum seat version"), 5);
        assert_eq!(wl_output_version(2).expect("minimum output version"), 2);
    }

    #[test]
    fn frame_callback_timestamp_preserves_queue_delay() {
        let received_at = Instant::now();
        assert_eq!(
            frame_callback_instant(1_000, 1_025, received_at),
            received_at - Duration::from_millis(25),
        );
        assert_eq!(
            frame_callback_instant(1_000, 1_000, received_at),
            received_at,
        );
    }

    #[test]
    fn frame_callback_timestamp_wraps() {
        let received_at = Instant::now();
        assert_eq!(
            frame_callback_instant(u32::MAX - 9, 15, received_at),
            received_at - Duration::from_millis(25),
        );
    }

    #[test]
    fn frame_callback_timestamp_rejects_implausible_clock() {
        let received_at = Instant::now();
        for (callback_data, monotonic_millis) in [(1_001, 1_000), (0, 60_001), (0, u32::MAX)] {
            assert_eq!(
                frame_callback_instant(callback_data, monotonic_millis, received_at),
                received_at,
            );
        }
        assert_eq!(
            frame_callback_instant(0, 60_000, received_at),
            received_at - Duration::from_secs(60),
        );
    }

    #[derive(Clone)]
    struct FakeDataOffer {
        name: &'static str,
        finished: Rc<Cell<bool>>,
        destroyed: Rc<Cell<bool>>,
    }

    impl FakeDataOffer {
        fn new(name: &'static str) -> Self {
            Self {
                name,
                finished: Rc::new(Cell::new(false)),
                destroyed: Rc::new(Cell::new(false)),
            }
        }
    }

    impl FileDragDataOffer for FakeDataOffer {
        fn finish(&self) {
            self.finished.set(true);
        }

        fn destroy(&self) {
            self.destroyed.set(true);
        }
    }

    fn drag_state() -> DragState<FakeDataOffer, &'static str> {
        DragState {
            data_offer: None,
            window: None,
            position: Point::default(),
            modifiers: Modifiers::default(),
            uri_read_generation: 0,
            takes_moves: false,
            action: None,
            reading: None,
            dropped: false,
            left_out: 0,
            text: None,
            text_only: false,
            reads_text: false,
            unsettled: None,
        }
    }

    fn a_file() -> Option<DraggedFiles> {
        let paths = SmallVec::from_vec(vec![PathBuf::from("/tmp/file")]);
        Some(DraggedFiles { paths, left_out: 0 })
    }

    /// What the windows heard, a line each.
    fn heard(inputs: impl IntoIterator<Item = (&'static str, PlatformInput)>) -> Vec<String> {
        inputs
            .into_iter()
            .map(|(window, input)| {
                let PlatformInput::FileDrop(event) = input else {
                    panic!("{input:?} is no part of a drag");
                };
                let at = |p: Point<Pixels>| format!("{} {}", p.x.as_f32(), p.y.as_f32());
                let copies = |m: Modifiers| if m.control { " copy" } else { "" };
                let event = match event {
                    FileDropEvent::Entered { position, .. } => format!("entered {}", at(position)),
                    FileDropEvent::Pending { position } => format!("moved {}", at(position)),
                    FileDropEvent::Submit { position } => format!("dropped {}", at(position)),
                    FileDropEvent::Modifiers(modifiers) => format!("keys{}", copies(modifiers)),
                    FileDropEvent::Held {
                        position,
                        modifiers,
                    } => {
                        format!("held {}{}", at(position), copies(modifiers))
                    }
                    FileDropEvent::Arrived(paths) => {
                        format!("arrived {}", paths.map_or(0, |paths| paths.paths().len()))
                    }
                    FileDropEvent::LeftOut(count) => format!("without {count}"),
                    FileDropEvent::Awaited(Some((position, modifiers))) => {
                        format!("awaits {}{}", at(position), copies(modifiers))
                    }
                    FileDropEvent::Awaited(None) => "awaits none".into(),
                    FileDropEvent::Exited => "exited".into(),
                    FileDropEvent::Ended => "ended".into(),
                    FileDropEvent::Text(TextDropEvent::BesideFiles(beside)) => {
                        format!("beside text {beside}")
                    }
                    FileDropEvent::Text(TextDropEvent::Over(position)) => {
                        format!("text {}", at(position))
                    }
                    FileDropEvent::Text(TextDropEvent::Left) => "text left".into(),
                    FileDropEvent::Text(TextDropEvent::Dropped(position)) => {
                        format!("text dropped {}", at(position))
                    }
                };
                format!("{window} {event}")
            })
            .collect()
    }

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    #[test]
    fn a_drag_enters_where_the_pointer_moved_while_the_files_were_read() {
        let mut drag = drag_state();
        let offer = FakeDataOffer::new("A");
        let (generation, _) = drag.begin_uri_read(at(150., 104.), offer.clone(), "A", false);
        assert_eq!(heard(drag.awaited()), ["A awaits 150 104"]);
        assert_eq!(
            heard(drag.handle_motion(at(380., 143.))),
            ["A awaits 380 143"]
        );

        let inputs = drag.complete_uri_read(generation, a_file());
        assert_eq!(heard(inputs), ["A without 0", "A keys", "A entered 380 143"]);
        assert_eq!(heard(drag.handle_motion(at(20., 30.))), ["A moved 20 30"]);
        assert_eq!(heard(drag.handle_drop()), ["A dropped 20 30"]);
        assert!(offer.finished.get() && offer.destroyed.get());
    }

    #[test]
    fn text_is_finished_once_it_was_taken() {
        for (taken, leaves) in [(true, false), (false, false), (true, true)] {
            let mut drag = drag_state();
            let offer = FakeDataOffer::new("A");
            let entered = drag.enter_text(at(1., 2.), offer.clone(), "A", "UTF8_STRING");
            assert_eq!(heard(entered), ["A text 1 2"]);
            assert!(drag.set_action(|_| true, None).is_none());
            let copies = Some(FileDropAction::Copy);
            assert!(drag.set_action(|_| true, copies).is_some());
            assert_eq!(heard(drag.handle_motion(at(3., 4.))), ["A text 3 4"]);
            assert!(drag.read_text(|_| true).is_none(), "not before the drop");
            if leaves {
                assert_eq!(heard(drag.handle_leave()), ["A text left"]);
                assert!(offer.destroyed.get() && !offer.finished.get());
                continue;
            }
            assert_eq!(heard(drag.handle_drop()), ["A text dropped 3 4"]);
            assert!(drag.handle_leave().is_none());
            let generation = drag.uri_read_generation;
            assert!(drag.read_text(|window| *window == "B").is_none());
            assert!(drag.read_text(|_| true).is_some());
            assert!(drag.expire(generation).is_none());
            assert!(!offer.finished.get() && !offer.destroyed.get());
            drag.settle(|_| true, taken);
            assert_eq!(offer.finished.get(), taken);
            assert!(offer.destroyed.get());
        }
    }

    #[test]
    fn files_with_text_are_finished_once_the_window_knows_which_it_takes() {
        let mut drag = drag_state();
        let mixed = |drag: &mut DragState<FakeDataOffer, &'static str>, moves| {
            let offer = FakeDataOffer::new("A");
            let (generation, _) = drag.begin_uri_read(at(1., 2.), offer.clone(), "A", moves);
            drag.text = Some("UTF8_STRING");
            (generation, offer)
        };
        let (generation, files) = mixed(&mut drag, false);
        drag.complete_uri_read(generation, a_file());
        assert_eq!(heard(drag.handle_drop()), ["A dropped 1 2"]);
        assert!(!files.finished.get());
        drag.settle(|_| true, false);
        assert!(
            files.finished.get(),
            "files are copied whatever the window says"
        );

        // The text is asked for while the files are still read.
        let (generation, text) = mixed(&mut drag, false);
        assert_eq!(heard(drag.handle_drop()), ["A held 1 2"]);
        assert!(drag.read_text(|_| true).is_some());
        assert!(drag.complete_uri_read(generation, a_file()).is_empty());
        assert!(!text.destroyed.get());
        drag.settle(|_| true, true);
        assert!(text.finished.get());

        // The source would delete the files it hears were moved.
        let (generation, moved) = mixed(&mut drag, true);
        drag.complete_uri_read(generation, a_file());
        drag.handle_drop();
        assert!(drag.read_text(|_| true).is_some());
        drag.settle(|_| true, true);
        assert!(moved.destroyed.get() && !moved.finished.get());

        let (generation, next) = mixed(&mut drag, false);
        drag.complete_uri_read(generation, a_file());
        drag.handle_drop();
        drag.supersede();
        assert!(next.finished.get());
    }

    #[test]
    fn a_leave_gives_up_on_the_files_being_read() {
        let mut drag = drag_state();
        let offer = FakeDataOffer::new("A");
        let (generation, _) = drag.begin_uri_read(Point::default(), offer.clone(), "A", false);

        assert_eq!(heard(drag.handle_leave()), ["A awaits none"]);
        assert!(offer.destroyed.get());
        assert!(drag.complete_uri_read(generation, a_file()).is_empty());
        assert!(drag.data_offer.is_none() && drag.window.is_none());
    }

    #[test]
    fn a_drop_before_the_files_are_read_is_on_what_is_there_then() {
        let mut drag = drag_state();
        let offer = FakeDataOffer::new("A");
        let (generation, _) = drag.begin_uri_read(at(380., 143.), offer.clone(), "A", false);

        assert_eq!(heard(drag.handle_drop()), ["A held 380 143"]);
        assert!(drag.handle_leave().is_none());
        assert!(drag.handle_motion(at(1., 1.)).is_none());
        assert!(!offer.finished.get() && !offer.destroyed.get());

        let inputs = drag.complete_uri_read(generation, a_file());
        assert_eq!(heard(inputs), ["A without 0", "A arrived 1"]);
        assert!(offer.finished.get() && offer.destroyed.get());
        assert!(drag.data_offer.is_none() && drag.window.is_none() && !drag.dropped);
        assert!(drag.handle_motion(at(1., 1.)).is_none());
    }

    #[test]
    fn a_failed_read_ends_the_drop_that_waited_for_it() {
        let mut drag = drag_state();
        let offer = FakeDataOffer::new("A");
        let (generation, _) = drag.begin_uri_read(Point::default(), offer.clone(), "A", false);
        assert_eq!(heard(drag.handle_drop()), ["A held 0 0"]);

        assert_eq!(
            heard(drag.complete_uri_read(generation, None)),
            ["A arrived 0"]
        );
        assert!(offer.destroyed.get() && !offer.finished.get());
        assert!(drag.reading.is_none() && !drag.dropped);
    }

    #[test]
    fn the_next_enter_ends_a_drop_that_still_waits() {
        let mut drag = drag_state();
        let (first, second) = (FakeDataOffer::new("A"), FakeDataOffer::new("B"));
        let (generation_a, _) = drag.begin_uri_read(Point::default(), first.clone(), "A", false);
        assert_eq!(heard(drag.handle_drop()), ["A held 0 0"]);

        // Onto nd's own frame, which is no window of the drag's: nothing begins after it.
        assert_eq!(heard(drag.supersede()), ["A arrived 0"]);
        assert!(first.destroyed.get() && !first.finished.get());
        assert!(drag.handle_motion(at(5., 5.)).is_none());
        assert!(drag.handle_drop().is_none());
        assert!(drag.complete_uri_read(generation_a, a_file()).is_empty());

        let (generation_b, _) = drag.begin_uri_read(at(7., 7.), second.clone(), "B", false);
        assert!(drag.complete_uri_read(generation_a, a_file()).is_empty());
        let inputs = drag.complete_uri_read(generation_b, a_file());
        assert_eq!(heard(inputs), ["B without 0", "B keys", "B entered 7 7"]);
        assert_eq!(heard(drag.handle_drop()), ["B dropped 7 7"]);
    }

    #[test]
    fn a_late_read_leaves_a_newer_drag_alone() {
        let mut drag = drag_state();
        let (first, second) = (FakeDataOffer::new("A"), FakeDataOffer::new("B"));
        let (generation_a, _) = drag.begin_uri_read(Point::default(), first.clone(), "A", false);
        assert_eq!(heard(drag.handle_leave()), ["A awaits none"]);
        assert!(drag.cancel_uri_read().is_none());

        let (generation_b, _) = drag.begin_uri_read(Point::default(), second.clone(), "B", false);
        assert_eq!(drag.complete_uri_read(generation_b, a_file()).len(), 3);
        assert!(drag.complete_uri_read(generation_a, a_file()).is_empty());

        assert!(first.destroyed.get());
        assert!(!second.destroyed.get());
        assert_eq!(drag.data_offer.as_ref().map(|offer| offer.name), Some("B"));
        assert_eq!(drag.window, Some("B"));
    }

    #[test]
    fn a_drop_copies_when_the_source_and_the_keys_settle_on_it() {
        let copy = keys_of_action(DndAction::Copy, true);
        assert!(copy.control);
        assert_eq!(keys_of_action(DndAction::Move, true), Modifiers::default());
        assert_eq!(keys_of_action(DndAction::Copy, false), Modifiers::default());

        let mut drag = drag_state();
        let (generation, _) = drag.begin_uri_read(at(1., 2.), FakeDataOffer::new("A"), "A", false);
        assert_eq!(heard(drag.handle_action(|_| copy)), ["A awaits 1 2 copy"]);
        let inputs = drag.complete_uri_read(generation, a_file());
        assert_eq!(
            heard(inputs),
            ["A without 0", "A keys copy", "A entered 1 2"]
        );
        let inputs = drag.handle_action(|_| Modifiers::default());
        assert_eq!(heard(inputs), ["A keys", "A moved 1 2"]);
        assert_eq!(heard(drag.handle_drop()), ["A dropped 1 2"]);

        drag.begin_uri_read(at(1., 2.), FakeDataOffer::new("B"), "B", false);
        drag.handle_action(|_| copy);
        assert_eq!(heard(drag.handle_drop()), ["B held 1 2 copy"]);
    }

    #[test]
    fn a_target_that_only_moves_offers_no_copy() {
        let (copy, both) = (DndAction::Copy, DndAction::Copy | DndAction::Move);
        let moves = Some(FileDropAction::Move);
        assert_eq!(offered_actions(both, true, None), (both, DndAction::Move));
        assert_eq!(
            offered_actions(both, true, moves),
            (DndAction::Move, DndAction::Move)
        );
        assert_eq!(
            offered_actions(both, true, Some(FileDropAction::Copy)),
            (copy, copy)
        );
        // Nothing would be left to agree on, and the drop would go nowhere.
        assert_eq!(offered_actions(copy, true, moves), (both, DndAction::Move));
        assert_eq!(offered_actions(both, false, moves), (copy, copy));
    }

    #[test]
    fn the_action_of_a_drag_is_told_once_and_not_after_its_drop() {
        let moves = Some(FileDropAction::Move);
        let told = |offer: Option<FakeDataOffer>| offer.map(|offer| offer.name);
        let mut drag = drag_state();
        assert_eq!(told(drag.set_action(|_| true, moves)), None);
        let (generation, _) =
            drag.begin_uri_read(Point::default(), FakeDataOffer::new("A"), "A", true);
        assert_eq!(told(drag.set_action(|over| *over == "B", moves)), None);
        assert_eq!(told(drag.set_action(|over| *over == "A", moves)), Some("A"));
        assert_eq!(told(drag.set_action(|_| true, moves)), None);
        drag.complete_uri_read(generation, a_file());
        assert_eq!(told(drag.set_action(|_| true, None)), Some("A"));
        drag.handle_drop();
        assert_eq!(told(drag.set_action(|_| true, moves)), None);

        drag.begin_uri_read(Point::default(), FakeDataOffer::new("B"), "B", true);
        drag.set_action(|_| true, moves);
        drag.handle_drop();
        assert_eq!(told(drag.set_action(|_| true, None)), None);
        drag.begin_uri_read(Point::default(), FakeDataOffer::new("C"), "C", true);
        assert_eq!(told(drag.set_action(|_| true, moves)), Some("C"));
    }

    #[test]
    fn only_the_held_button_ends_a_press_on_the_frame() {
        let (left, right) = (MouseButton::Left, MouseButton::Right);
        assert_eq!(button_after_release(Some(left), right), Some(left));
        assert_eq!(button_after_release(Some(left), left), None);
        assert_eq!(button_after_release(None, left), None);
    }

    /// The source hears that its files were moved from no one but the window that took them.
    #[test]
    fn a_move_is_finished_once_the_window_took_the_files() {
        for (left_out, taken, finished) in [(0, true, true), (0, false, false), (1, true, false)] {
            for known in [true, false] {
                let mut drag = drag_state();
                let offer = FakeDataOffer::new("A");
                let (generation, _) =
                    drag.begin_uri_read(Point::default(), offer.clone(), "A", true);
                let files = a_file().map(|files| DraggedFiles { left_out, ..files });
                if known {
                    assert_eq!(drag.complete_uri_read(generation, files).len(), 3);
                    assert_eq!(heard(drag.handle_drop()), ["A dropped 0 0"]);
                } else {
                    assert_eq!(heard(drag.handle_drop()), ["A held 0 0"]);
                    assert_eq!(
                        heard(drag.complete_uri_read(generation, files)),
                        [format!("A without {left_out}"), "A arrived 1".into()]
                    );
                }
                assert!(drag.handle_leave().is_none());
                assert!(!offer.finished.get() && !offer.destroyed.get());
                drag.settle(|window| *window == "B", true);
                assert!(!offer.destroyed.get(), "another window's answer");
                drag.settle(|window| *window == "A", taken);
                assert_eq!(offer.finished.get(), finished);
                assert!(offer.destroyed.get());
            }
        }
    }

    #[test]
    fn a_move_no_window_answers_for_is_given_back() {
        let mut drag = drag_state();
        let offer = FakeDataOffer::new("A");
        let (generation, _) = drag.begin_uri_read(Point::default(), offer.clone(), "A", true);
        assert_eq!(drag.complete_uri_read(generation, a_file()).len(), 3);
        assert_eq!(heard(drag.handle_drop()), ["A dropped 0 0"]);
        assert!(drag.supersede().is_none());
        assert!(offer.destroyed.get() && !offer.finished.get());

        let silent = FakeDataOffer::new("A");
        let (generation, _) = drag.begin_uri_read(Point::default(), silent.clone(), "A", true);
        assert_eq!(drag.complete_uri_read(generation, a_file()).len(), 3);
        assert_eq!(heard(drag.handle_drop()), ["A dropped 0 0"]);
        assert!(drag.expire(generation - 1).is_none() && !silent.destroyed.get());
        assert!(drag.expire(generation).is_none());
        assert!(silent.destroyed.get() && !silent.finished.get());

        let late = FakeDataOffer::new("B");
        let (generation, _) = drag.begin_uri_read(Point::default(), late.clone(), "B", true);
        assert_eq!(heard(drag.handle_drop()), ["B held 0 0"]);
        assert_eq!(heard(drag.expire(generation)), ["B arrived 0"]);
        drag.settle(|_| true, true);
        assert!(late.destroyed.get() && !late.finished.get());
    }

    #[test]
    fn the_wait_for_the_files_is_counted_from_the_release() {
        let mut drag = drag_state();
        let (_, deadline) =
            drag.begin_uri_read(Point::default(), FakeDataOffer::new("A"), "A", true);
        let set = |deadline: &Deadline| *deadline.0.lock().unwrap();
        assert_eq!(set(&deadline), None, "a drag can rest as long as it likes");
        let released = Instant::now();
        assert!(drag.handle_drop().is_some());
        let left = set(&deadline).unwrap() - released;
        assert!(left >= FILES_READ_LIMIT && left < FILES_READ_LIMIT + Duration::from_secs(5));
        assert!(!deadline.passed());
        assert!(drag.supersede().is_some());
        assert!(
            deadline.passed(),
            "nothing reads on for a drag that is gone"
        );
    }

    #[test]
    fn a_uri_list_names_only_local_files() {
        let list = "# a comment\r\nfile:///tmp/a%20b\r\nfile://localhost/c%23d%3F\r\n";
        let files = files_of_uri_list(list);
        assert_eq!(
            files.paths.as_slice(),
            [PathBuf::from("/tmp/a b"), PathBuf::from("/c#d?")]
        );
        assert_eq!(files.left_out, 0);

        for other in [
            "trash:///Documents",
            "file://nas/d",
            "sftp://host/etc",
            "not a url",
            "file:///tmp/a#1",
            "file:///tmp/a?b",
            "file:///tmp/caf%E9",
        ] {
            let files = files_of_uri_list(&format!("file:///tmp/a\r\n{other}\r\n"));
            assert_eq!(files.paths.as_slice(), [PathBuf::from("/tmp/a")], "{other}");
            assert_eq!(files.left_out, 1, "{other}");
        }
    }

    #[test]
    fn the_portal_gives_every_file_named_or_some_are_left_out() {
        let there = std::env::current_exe().unwrap();
        use std::os::unix::ffi::OsStrExt as _;
        let unsayable = std::env::temp_dir().join(std::ffi::OsStr::from_bytes(b"gpui-\xff"));
        std::fs::write(&unsayable, "").unwrap();
        for (named, paths, left_out) in [
            (2, vec![there.clone(), unsayable.clone()], 1),
            (1, vec![there.clone()], 0),
            (2, vec![there.clone()], 1),
            (2, vec![there.clone(), "/no/such/file".into()], 1),
            (1, vec!["relative".into()], 1),
            (2, vec![], 2),
            (0, vec!["".into()], 1),
        ] {
            let files = files_of_portal(named, paths.clone());
            assert_eq!(files.left_out, left_out, "{named} named, {paths:?} given");
            assert!(files.paths.iter().all(|path| *path == there));
        }
        std::fs::remove_file(unsayable).unwrap();
    }

    #[derive(Default)]
    struct FakeImeCursorRectangleSink {
        cursor_rectangles: RefCell<Vec<(i32, i32, i32, i32)>>,
        commit_count: Cell<usize>,
    }

    impl ImeCursorRectangleSink for FakeImeCursorRectangleSink {
        fn set_ime_cursor_rectangle(&self, x: i32, y: i32, width: i32, height: i32) {
            self.cursor_rectangles
                .borrow_mut()
                .push((x, y, width, height));
        }

        fn commit_ime_state(&self) {
            self.commit_count.set(self.commit_count.get() + 1);
        }
    }

    #[test]
    fn builds_terminated_uri_list_for_each_dragged_path() {
        let paths = FileDragPaths::new([
            (PathBuf::from("/tmp/first"), false),
            (PathBuf::from("/tmp/nested directory"), true),
        ]);

        assert_eq!(
            file_uri_list(&paths),
            "file:///tmp/first\r\nfile:///tmp/nested%20directory\r\n"
        );
    }

    #[test]
    fn dragged_paths_read_as_text() {
        let paths = FileDragPaths::new([
            (PathBuf::from("/tmp/first"), false),
            (PathBuf::from("/tmp/nested directory"), true),
        ]);

        assert_eq!(file_names(&paths), "/tmp/first\n/tmp/nested directory");
    }

    #[test]
    fn skips_paths_that_have_no_file_url() {
        let paths = FileDragPaths::new([
            (PathBuf::from("relative/path"), false),
            (PathBuf::from("/tmp/absolute"), false),
        ]);

        assert_eq!(file_uri_list(&paths), "file:///tmp/absolute\r\n");
    }

    #[test]
    fn builds_empty_uri_list_without_convertible_paths() {
        assert!(file_uri_list(&FileDragPaths::default()).is_empty());
        assert!(
            file_uri_list(&FileDragPaths::new([(PathBuf::from("relative"), false)])).is_empty()
        );
    }

    fn ime_cursor_bounds(x: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(20.25)), size(px(1.0), px(18.75)))
    }

    #[test]
    fn caches_cursor_rectangle_committed_after_done() {
        let text_input = FakeImeCursorRectangleSink::default();
        let mut last_ime_cursor_rectangle = None;
        let initial_bounds = ime_cursor_bounds(10.0);
        let updated_bounds = ime_cursor_bounds(20.0);

        update_ime_cursor_rectangle(&text_input, &mut last_ime_cursor_rectangle, initial_bounds);
        set_ime_cursor_rectangle_after_done(
            &text_input,
            &mut last_ime_cursor_rectangle,
            updated_bounds,
            true,
        );
        update_ime_cursor_rectangle(&text_input, &mut last_ime_cursor_rectangle, updated_bounds);

        assert_eq!(text_input.commit_count.get(), 2);
        assert_eq!(text_input.cursor_rectangles.borrow().len(), 2);
    }

    #[test]
    fn skips_unchanged_cursor_rectangle_after_done() {
        let text_input = FakeImeCursorRectangleSink::default();
        let mut last_ime_cursor_rectangle = None;
        let bounds = ime_cursor_bounds(10.0);

        update_ime_cursor_rectangle(&text_input, &mut last_ime_cursor_rectangle, bounds);
        set_ime_cursor_rectangle_after_done(
            &text_input,
            &mut last_ime_cursor_rectangle,
            bounds,
            true,
        );

        assert_eq!(text_input.commit_count.get(), 1);
        assert_eq!(text_input.cursor_rectangles.borrow().len(), 1);
    }

    #[test]
    fn skips_cursor_rectangles_with_unchanged_protocol_coordinates() {
        let text_input = FakeImeCursorRectangleSink::default();
        let mut last_ime_cursor_rectangle = None;

        update_ime_cursor_rectangle(
            &text_input,
            &mut last_ime_cursor_rectangle,
            ime_cursor_bounds(10.25),
        );
        update_ime_cursor_rectangle(
            &text_input,
            &mut last_ime_cursor_rectangle,
            ime_cursor_bounds(10.75),
        );

        assert_eq!(text_input.commit_count.get(), 1);
        assert_eq!(
            text_input.cursor_rectangles.borrow().as_slice(),
            &[(10, 20, 1, 18)]
        );
    }

    #[derive(Default)]
    struct StaleSeat {
        keyboard: Option<wl_keyboard::WlKeyboard>,
        pointer: Option<wl_pointer::WlPointer>,
        keyboard_enters: usize,
        modifiers: usize,
        pointer_enters: usize,
    }

    impl StaleSeat {
        fn counts(&self) -> (usize, usize, usize) {
            (self.keyboard_enters, self.modifiers, self.pointer_enters)
        }
    }

    delegate_noop!(StaleSeat: ignore wl_registry::WlRegistry);
    delegate_noop!(StaleSeat: ignore wl_seat::WlSeat);
    delegate_noop!(StaleSeat: ignore wl_compositor::WlCompositor);
    delegate_noop!(StaleSeat: ignore wl_surface::WlSurface);

    impl Dispatch<wl_keyboard::WlKeyboard, ()> for StaleSeat {
        fn event(
            state: &mut Self,
            keyboard: &wl_keyboard::WlKeyboard,
            event: wl_keyboard::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if !is_bound(state.keyboard.as_ref(), keyboard) {
                return;
            }
            match event {
                wl_keyboard::Event::Enter { .. } => state.keyboard_enters += 1,
                wl_keyboard::Event::Modifiers { .. } => state.modifiers += 1,
                _ => {}
            }
        }
    }

    impl Dispatch<wl_pointer::WlPointer, ()> for StaleSeat {
        fn event(
            state: &mut Self,
            pointer: &wl_pointer::WlPointer,
            event: wl_pointer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if !is_bound(state.pointer.as_ref(), pointer) {
                return;
            }
            if let wl_pointer::Event::Enter { .. } = event {
                state.pointer_enters += 1;
            }
        }
    }

    fn wire(object: &impl Proxy, opcode: u32, args: &[u32]) -> Vec<u8> {
        let size = 8 + 4 * args.len() as u32;
        [object.id().protocol_id(), size << 16 | opcode]
            .iter()
            .chain(args)
            .flat_map(|word| word.to_ne_bytes())
            .collect()
    }

    // Enter and modifiers for the keyboard and pointer passed in, as a compositor
    // that has not yet seen their release would still send them.
    fn send_enter_and_modifiers(
        server: &mut UnixStream,
        surface: &wl_surface::WlSurface,
        keyboard: &wl_keyboard::WlKeyboard,
        pointer: &wl_pointer::WlPointer,
    ) {
        use std::io::Write as _;
        let surface = surface.id().protocol_id();
        let mut bytes = wire(keyboard, 1, &[1, surface, 0]);
        bytes.extend(wire(keyboard, 4, &[2, 1, 0, 0, 0]));
        bytes.extend(wire(pointer, 0, &[3, surface, 10 << 8, 10 << 8]));
        server.write_all(&bytes).unwrap();
    }

    #[test]
    fn events_for_a_replaced_seat_device_change_nothing() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(client).unwrap();
        let mut queue = connection.new_event_queue::<StaleSeat>();
        let qh = queue.handle();
        let registry = connection.display().get_registry(&qh, ());
        let seat = registry.bind::<wl_seat::WlSeat, _, _>(1, 5, &qh, ());
        let compositor = registry.bind::<wl_compositor::WlCompositor, _, _>(2, 4, &qh, ());
        let surface = compositor.create_surface(&qh, ());
        let old_keyboard = seat.get_keyboard(&qh, ());
        let old_pointer = seat.get_pointer(&qh, ());
        let mut state = StaleSeat::default();

        // Removed: nothing is bound, the old proxies are still alive.
        send_enter_and_modifiers(&mut server, &surface, &old_keyboard, &old_pointer);
        queue.blocking_dispatch(&mut state).unwrap();
        assert_eq!(state.counts(), (0, 0, 0));

        // Replaced: new devices are bound, the old ones still get events.
        state.keyboard = Some(seat.get_keyboard(&qh, ()));
        state.pointer = Some(seat.get_pointer(&qh, ()));
        send_enter_and_modifiers(&mut server, &surface, &old_keyboard, &old_pointer);
        queue.blocking_dispatch(&mut state).unwrap();
        assert_eq!(state.counts(), (0, 0, 0));

        let keyboard = state.keyboard.clone().unwrap();
        let pointer = state.pointer.clone().unwrap();
        send_enter_and_modifiers(&mut server, &surface, &keyboard, &pointer);
        queue.blocking_dispatch(&mut state).unwrap();
        assert_eq!(state.counts(), (1, 1, 1));
    }

    struct Pressable {
        clicks: Rc<Cell<usize>>,
        color: Rc<Cell<gpui::Hsla>>,
    }

    struct Dragged;

    impl gpui::Render for Dragged {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::Empty
        }
    }

    impl gpui::Render for Pressable {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{
                AppContext as _, InteractiveElement as _, ParentElement as _,
                StatefulInteractiveElement as _, Styled as _,
            };
            let clicks = self.clicks.clone();
            let color = self.color.clone();
            gpui::div().size_full().child(
                gpui::div()
                    .id("pressable")
                    .size(px(50.))
                    .text_color(gpui::black())
                    .active(|style| style.text_color(gpui::red()))
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                    .on_drag(Dragged, |_, _, _, cx| cx.new(|_| Dragged))
                    .child(gpui::canvas(
                        |_, _, _| {},
                        move |_, _, window, _| color.set(window.text_style().color),
                    )),
            )
        }
    }

    #[gpui::test]
    fn a_pointer_removed_mid_press_cancels_it(cx: &mut gpui::TestAppContext) {
        let clicks = Rc::new(Cell::new(0));
        let color = Rc::new(Cell::new(gpui::Hsla::default()));
        let (_, cx) = cx.add_window_view({
            let clicks = clicks.clone();
            let color = color.clone();
            move |_, _| Pressable { clicks, color }
        });
        let remove_pointer = |cx: &mut gpui::VisualTestContext, at| {
            let pressed = Some(MouseButton::Left);
            for input in removed_pointer_inputs(at, pressed, false, Modifiers::none()) {
                match input {
                    PlatformInput::MouseUp(event) => cx.simulate_event(event),
                    PlatformInput::MouseExited(event) => cx.simulate_event(event),
                    other => panic!("unexpected {other:?}"),
                }
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let inside = point(px(10.), px(10.));

        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_down(inside, MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(color.get(), gpui::red(), "pressed element is active");
        remove_pointer(cx, inside);
        assert_eq!(clicks.get(), 0);
        assert_eq!(color.get(), gpui::black(), "no element stays active");

        let beyond = point(px(40.), px(40.));
        cx.simulate_mouse_down(inside, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(beyond, MouseButton::Left, Modifiers::none());
        assert!(cx.update(|_, cx| cx.has_active_drag()), "a drag started");
        remove_pointer(cx, beyond);
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
        assert_eq!(clicks.get(), 0);
    }

    // An element that captures the pointer on press and counts a release over it as a
    // click, and a drop target that captures the pointer while a drag is over it. Hitbox
    // ids change every frame, so each takes its new hitbox while it holds the capture.
    struct Capturing {
        clicks: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
        holds: [Rc<Cell<bool>>; 2],
    }

    fn capturing_canvas(
        on_down: bool,
        hits: Rc<Cell<usize>>,
        holds: Rc<Cell<bool>>,
    ) -> gpui::Canvas<gpui::Hitbox> {
        gpui::canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let id = hitbox.id;
                if holds.get() {
                    if window.captured_hitbox().is_some() {
                        window.capture_pointer(id);
                    } else {
                        holds.set(false);
                    }
                }
                let take = {
                    let holds = holds.clone();
                    move |window: &mut gpui::Window| {
                        window.capture_pointer(id);
                        holds.set(true);
                    }
                };
                window.on_mouse_event({
                    let take = take.clone();
                    move |_: &gpui::MouseDownEvent, phase, window, _| {
                        if on_down && phase == gpui::DispatchPhase::Bubble && id.is_hovered(window)
                        {
                            take(window);
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                    let dragging = cx.has_active_drag();
                    if !on_down
                        && dragging
                        && phase == gpui::DispatchPhase::Bubble
                        && id.is_hovered(window)
                    {
                        take(window);
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    let wanted = on_down || cx.has_active_drag();
                    if wanted && phase == gpui::DispatchPhase::Bubble && id.is_hovered(window) {
                        hits.set(hits.get() + 1);
                    }
                    if phase == gpui::DispatchPhase::Bubble {
                        holds.set(false);
                    }
                });
            },
        )
    }

    impl gpui::Render for Capturing {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{
                AppContext as _, InteractiveElement as _, ParentElement as _,
                StatefulInteractiveElement as _, Styled as _,
            };
            gpui::div()
                .size_full()
                .flex()
                .child(gpui::div().size(px(50.)).child(
                    capturing_canvas(true, self.clicks.clone(), self.holds[0].clone()).size_full(),
                ))
                .child(
                    gpui::div()
                        .id("source")
                        .size(px(50.))
                        .on_drag(Dragged, |_, _, _, cx| cx.new(|_| Dragged)),
                )
                .child(gpui::div().size(px(50.)).child(
                    capturing_canvas(false, self.drops.clone(), self.holds[1].clone()).size_full(),
                ))
        }
    }

    fn capturing_window(
        cx: &mut gpui::TestAppContext,
    ) -> (
        &mut gpui::VisualTestContext,
        Rc<Cell<usize>>,
        Rc<Cell<usize>>,
    ) {
        let clicks = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let (clicks, drops) = (clicks.clone(), drops.clone());
            move |_, _| Capturing {
                clicks,
                drops,
                holds: Default::default(),
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, clicks, drops)
    }

    fn remove_pointer_mid_press(cx: &mut gpui::VisualTestContext, at: Point<Pixels>) {
        cx.simulate_pointer_removed();
        let pressed = Some(MouseButton::Left);
        for input in removed_pointer_inputs(at, pressed, false, Modifiers::none()) {
            match input {
                PlatformInput::MouseUp(event) => cx.simulate_event(event),
                PlatformInput::MouseExited(event) => cx.simulate_event(event),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[gpui::test]
    fn a_pointer_removed_mid_press_clicks_no_captured_element(cx: &mut gpui::TestAppContext) {
        let (cx, clicks, _) = capturing_window(cx);
        let (button, none) = (point(px(10.), px(10.)), Modifiers::none());
        // Released over the element, a captured press counts.
        cx.simulate_mouse_down(button, MouseButton::Left, none);
        cx.simulate_mouse_up(button, MouseButton::Left, none);
        assert_eq!(clicks.get(), 1);

        cx.simulate_mouse_down(button, MouseButton::Left, none);
        assert!(cx.update(|window, _| window.captured_hitbox().is_some()));
        remove_pointer_mid_press(cx, button);
        assert_eq!(clicks.get(), 1, "no click from the removed pointer");
        assert!(cx.update(|window, _| window.captured_hitbox().is_none()));
    }

    #[gpui::test]
    fn a_pointer_removed_mid_drag_drops_on_no_captured_target(cx: &mut gpui::TestAppContext) {
        let (cx, _, drops) = capturing_window(cx);
        let none = Modifiers::none();
        let (source, target) = (point(px(60.), px(10.)), point(px(110.), px(10.)));
        cx.simulate_mouse_down(source, MouseButton::Left, none);
        cx.simulate_mouse_move(target, MouseButton::Left, none);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(target + point(px(1.), px(0.)), MouseButton::Left, none);
        assert!(cx.update(|_, cx| cx.has_active_drag()), "a drag started");
        assert!(cx.update(|window, _| window.captured_hitbox().is_some()));
        remove_pointer_mid_press(cx, target);
        assert_eq!(drops.get(), 0, "no drop from the removed pointer");
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
        assert!(cx.update(|window, _| window.captured_hitbox().is_none()));
    }

    #[gpui::test]
    fn a_captured_press_outlives_an_exit_without_a_removal(cx: &mut gpui::TestAppContext) {
        let (cx, clicks, _) = capturing_window(cx);
        let none = Modifiers::none();
        let (button, outside) = (point(px(10.), px(10.)), point(px(-20.), px(300.)));
        cx.simulate_mouse_down(button, MouseButton::Left, none);
        cx.simulate_mouse_move(outside, MouseButton::Left, none);
        // As macOS reports a drag leaving the window.
        cx.simulate_event(MouseExitEvent {
            position: outside,
            pressed_button: None,
            modifiers: none,
        });
        assert!(cx.update(|window, _| window.captured_hitbox().is_some()));
        cx.simulate_mouse_up(outside, MouseButton::Left, none);
        assert_eq!(clicks.get(), 1, "the captured element hears the release");
        assert!(cx.update(|window, _| window.captured_hitbox().is_none()));
    }
}
