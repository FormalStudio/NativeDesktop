//! The one request gpui sends on `gtk_shell1`, GTK's own protocol, which Mutter offers and
//! wayland-protocols does not publish: `titlebar_gesture`, which has the compositor do what the
//! user chose for a click on a titlebar. It is the only way to lower a window on Wayland.
//! Descriptions follow gtk/gdk/wayland/protocol/gtk-shell.xml up to version 5.

use std::ffi::{CStr, CString, c_int};
use std::os::fd::OwnedFd;
use std::ptr::null;
use std::sync::Arc;

use gpui::TitlebarGesture;
use wayland_backend::client::{Backend, ObjectData, ObjectId};
use wayland_backend::message;
use wayland_backend::protocol::{
    AllowNull, Argument, ArgumentType, Interface, Message, MessageDesc, wl_interface, wl_message,
};
use wayland_client::Proxy;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{
    __interfaces::{WL_SEAT_INTERFACE, WL_SURFACE_INTERFACE},
    wl_seat::WlSeat,
    wl_surface::WlSurface,
};

const VERSION: u32 = 5;
const GET_GTK_SURFACE: u16 = 0;
const RELEASE: u16 = 5;
const TITLEBAR_GESTURE: u16 = 6;

struct Shared<T>(T);
// Safety: every pointer in these tables is to a static.
unsafe impl<T> Sync for Shared<T> {}

/// No argument's interface is looked up on the client, except for a `new_id` in an event.
static NO_TYPES: Shared<[*const wl_interface; 6]> = Shared([null(); 6]);

const fn c_message(name: &'static CStr, signature: &'static CStr) -> wl_message {
    wl_message {
        name: name.as_ptr(),
        signature: signature.as_ptr(),
        types: NO_TYPES.0.as_ptr(),
    }
}

const fn c_interface(
    name: &'static CStr,
    requests: &'static [wl_message],
    events: &'static [wl_message],
) -> wl_interface {
    wl_interface {
        name: name.as_ptr(),
        version: VERSION as c_int,
        request_count: requests.len() as c_int,
        requests: requests.as_ptr(),
        event_count: events.len() as c_int,
        events: events.as_ptr(),
    }
}

const fn describe(
    name: &'static str,
    since: u32,
    signature: &'static [ArgumentType],
    arg_interfaces: &'static [&'static Interface],
) -> MessageDesc {
    MessageDesc {
        name,
        signature,
        since,
        is_destructor: false,
        child_interface: None,
        arg_interfaces,
    }
}

const NULL_STR: ArgumentType = ArgumentType::Str(AllowNull::Yes);
const OBJECT: ArgumentType = ArgumentType::Object(AllowNull::No);

static C_SHELL_REQUESTS: Shared<[wl_message; 1]> = Shared([c_message(c"get_gtk_surface", c"no")]);
static C_SHELL_EVENTS: Shared<[wl_message; 1]> = Shared([c_message(c"capabilities", c"u")]);
static C_SHELL: wl_interface = c_interface(c"gtk_shell1", &C_SHELL_REQUESTS.0, &C_SHELL_EVENTS.0);

static C_SURFACE_REQUESTS: Shared<[wl_message; 7]> = Shared([
    c_message(c"set_dbus_properties", c"?s?s?s?s?s?s"),
    c_message(c"set_modal", c""),
    c_message(c"unset_modal", c""),
    c_message(c"present", c"u"),
    c_message(c"request_focus", c"3?s"),
    c_message(c"release", c"4"),
    c_message(c"titlebar_gesture", c"5uou"),
]);
static C_SURFACE_EVENTS: Shared<[wl_message; 2]> = Shared([
    c_message(c"configure", c"a"),
    c_message(c"configure_edges", c"2a"),
]);
static C_SURFACE: wl_interface =
    c_interface(c"gtk_surface1", &C_SURFACE_REQUESTS.0, &C_SURFACE_EVENTS.0);

static SHELL: Interface = Interface {
    name: "gtk_shell1",
    version: VERSION,
    requests: &[MessageDesc {
        child_interface: Some(&SURFACE),
        ..describe(
            "get_gtk_surface",
            1,
            &[ArgumentType::NewId, OBJECT],
            &[&WL_SURFACE_INTERFACE],
        )
    }],
    events: &[describe("capabilities", 1, &[ArgumentType::Uint], &[])],
    c_ptr: Some(&C_SHELL),
};

static SURFACE: Interface = Interface {
    name: "gtk_surface1",
    version: VERSION,
    requests: &[
        describe("set_dbus_properties", 1, &[NULL_STR; 6], &[]),
        describe("set_modal", 1, &[], &[]),
        describe("unset_modal", 1, &[], &[]),
        describe("present", 1, &[ArgumentType::Uint], &[]),
        describe("request_focus", 3, &[NULL_STR], &[]),
        MessageDesc {
            is_destructor: true,
            ..describe("release", 4, &[], &[])
        },
        describe(
            "titlebar_gesture",
            5,
            &[ArgumentType::Uint, OBJECT, ArgumentType::Uint],
            &[&WL_SEAT_INTERFACE],
        ),
    ],
    events: &[
        describe("configure", 1, &[ArgumentType::Array], &[]),
        describe("configure_edges", 2, &[ArgumentType::Array], &[]),
    ],
    c_ptr: Some(&C_SURFACE),
};

/// Neither object's events matter to gpui.
struct Ignored;

impl ObjectData for Ignored {
    fn event(
        self: Arc<Self>,
        _: &Backend,
        _: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData>> {
        None
    }

    fn destroyed(&self, _: ObjectId) {}
}

#[derive(Clone)]
pub(crate) struct GtkShell {
    id: ObjectId,
    backend: Backend,
}

impl GtkShell {
    pub(crate) fn bind(globals: &GlobalList) -> Option<Self> {
        let name = globals.contents().with_list(|list| {
            list.iter()
                .find(|global| global.interface == SHELL.name && global.version >= VERSION)
                .map(|global| global.name)
        })?;
        let registry = globals.registry();
        let backend = registry.backend().upgrade()?;
        let id = backend
            .send_request(
                message!(
                    registry.id(),
                    0,
                    [
                        Argument::Uint(name),
                        Argument::Str(Some(Box::new(CString::new(SHELL.name).ok()?))),
                        Argument::Uint(VERSION),
                        Argument::NewId(ObjectId::null()),
                    ]
                ),
                Some(Arc::new(Ignored)),
                Some((&SHELL, VERSION)),
            )
            .ok()?;
        Some(Self { id, backend })
    }

    /// Has the compositor act on `gesture`, made with the press `serial` on `surface`'s titlebar.
    pub(crate) fn titlebar_gesture(
        &self,
        surface: &WlSurface,
        seat: &WlSeat,
        serial: u32,
        gesture: TitlebarGesture,
    ) -> bool {
        let gesture = match gesture {
            TitlebarGesture::DoubleClick => 1,
            TitlebarGesture::RightClick => 2,
            TitlebarGesture::MiddleClick => 3,
        };
        let new_surface = message!(
            self.id.clone(),
            GET_GTK_SURFACE,
            [
                Argument::NewId(ObjectId::null()),
                Argument::Object(surface.id()),
            ]
        );
        let Ok(gtk_surface) = self.backend.send_request(
            new_surface,
            Some(Arc::new(Ignored)),
            Some((&SURFACE, VERSION)),
        ) else {
            return false;
        };
        let request = message!(
            gtk_surface.clone(),
            TITLEBAR_GESTURE,
            [
                Argument::Uint(serial),
                Argument::Object(seat.id()),
                Argument::Uint(gesture),
            ]
        );
        let sent = self.backend.send_request(request, None, None).is_ok();
        let release = message!(gtk_surface, RELEASE, []);
        sent && self.backend.send_request(release, None, None).is_ok()
    }
}
