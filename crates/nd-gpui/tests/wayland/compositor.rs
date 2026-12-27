//! A Wayland compositor in a thread, with what a GPUI window needs and a log of what it was sent.
//! It draws nothing: a commit's buffer is copied and released at once.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsFd as _;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::viewporter::server::{
    wp_viewport::WpViewport,
    wp_viewporter::{self, WpViewporter},
};
use wayland_protocols::xdg::activation::v1::server::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::{self, XdgActivationV1},
};
use wayland_protocols::xdg::decoration::zv1::server::{
    zxdg_decoration_manager_v1::{self, ZxdgDecorationManagerV1},
    zxdg_toplevel_decoration_v1::{self, ZxdgToplevelDecorationV1},
};
use wayland_protocols::xdg::foreign::zv2::server::{
    zxdg_exported_v2::ZxdgExportedV2,
    zxdg_exporter_v2::{self, ZxdgExporterV2},
    zxdg_imported_v2::{self, ZxdgImportedV2},
    zxdg_importer_v2::{self, ZxdgImporterV2},
};
use wayland_protocols::xdg::shell::server::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::XdgPositioner,
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use wayland_server::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::WlCallback,
    wl_compositor::{self, WlCompositor},
    wl_data_device::WlDataDevice,
    wl_data_device_manager::{self, DndAction, WlDataDeviceManager},
    wl_data_offer::{self, WlDataOffer},
    wl_data_source::{self, WlDataSource},
    wl_keyboard::{self, WlKeyboard},
    wl_pointer::{self, WlPointer},
    wl_region::WlRegion,
    wl_seat::{self, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::{self, WlShmPool},
    wl_subcompositor::{self, WlSubcompositor},
    wl_subsurface::{self, WlSubsurface},
    wl_surface::{self, WlSurface},
    wl_touch::WlTouch,
};
use wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource};

/// The last picture of a surface, in rows of BGRA.
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>,
}

impl Picture {
    /// Red, green and blue at a pixel.
    pub fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.pixels[i + 2], self.pixels[i + 1], self.pixels[i]]
    }
}

/// What a surface was sent, keyed by its protocol id, which client and compositor share.
#[derive(Clone, Default)]
pub struct Surface {
    pub pictures: usize,
    /// The size of the first picture.
    pub first: Option<(u32, u32)>,
    pub last: Option<Picture>,
    pub acked: Option<u32>,
    /// Who the client asked to have decorate the window, each time it asked.
    pub asked: Vec<Mode>,
}

pub use zxdg_toplevel_decoration_v1::Mode;

/// What the compositor offers beside what every one does.
#[derive(Clone, Copy, Default)]
pub struct Shell {
    pub subsurfaces: bool,
    /// Subsurfaces can be stretched, which a window's shadow is.
    pub viewports: bool,
    pub decorates: Option<Decorates>,
}

/// Whom the compositor has decorate a window.
#[derive(Clone, Copy, PartialEq)]
pub enum Decorates {
    /// The one the client asks for.
    AsAsked,
    /// Itself, whatever the client asks for.
    Itself,
}

#[derive(Default)]
struct Log {
    surfaces: HashMap<u32, Surface>,
    /// The size of each buffer the client holds now.
    buffers: HashMap<ObjectId, (u32, u32)>,
    grabs: Vec<u32>,
    handover: Handover,
    /// What the drag's source and target agree on now.
    action: Option<DndAction>,
    /// What the source of the last drop heard was done.
    finished: Option<DndAction>,
    /// What the client lets be done with each drag of its own.
    given: Vec<DndAction>,
    /// The types the client offered its newest data in.
    types: Vec<String>,
}

/// What the client asked for to have a window opened over another's. Surfaces are protocol ids.
#[derive(Clone, Debug, Default)]
pub struct Handover {
    /// The surfaces exported, whose handles are `window-<id>`, and how many are exported now.
    pub exported: Vec<u32>,
    pub exports: usize,
    /// The serial and the surface of each token asked for, which is `token-<serial>`.
    pub tokens: Vec<(u32, u32)>,
    /// The tokens windows were activated with.
    pub activated: Vec<(String, u32)>,
    /// The handles imported, each with the surface made its child.
    pub children: Vec<(String, u32)>,
}

type Command = Box<dyn FnOnce(&mut State) + Send>;

#[derive(Clone)]
pub struct Compositor {
    log: Arc<Mutex<Log>>,
    commands: mpsc::Sender<Command>,
}

struct TextInput {
    input: ZwpTextInputV3,
    commits: u32,
    /// The next commit enables it.
    enables: bool,
    enabled: usize,
}

/// Which of a window's two leaves first. The protocol has no order for them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leaves {
    TextInput,
    Keyboard,
}

type Answer = Box<dyn FnOnce(&ZwpTextInputV3) + Send>;

impl TextInput {
    fn enter(&mut self, surface: &WlSurface) {
        self.enabled = 0;
        self.input.enter(surface);
    }
}

#[derive(Default)]
struct State {
    log: Arc<Mutex<Log>>,
    pending: HashMap<ObjectId, Pending>,
    surfaces: Vec<WlSurface>,
    /// The scale each new surface hears of at once.
    scale: Option<i32>,
    toplevels: Vec<(XdgSurface, XdgToplevel)>,
    /// Whether the newest toplevel still waits for the configure its first commit asks for.
    unconfigured: bool,
    seats: Vec<WlSeat>,
    pointers: Vec<WlPointer>,
    keyboards: Vec<WlKeyboard>,
    text_inputs: Vec<TextInput>,
    /// What the input method does at once when a text input is enabled.
    answer: Option<Answer>,
    touches: Vec<WlTouch>,
    /// The serial of the finger that is down.
    down: Option<u32>,
    children: Vec<(WlSurface, WlSubsurface, (i32, i32))>,
    /// The parent of each subsurface.
    parents: HashMap<ObjectId, WlSurface>,
    /// The surfaces that show a buffer.
    mapped: HashSet<ObjectId>,
    decorates: Option<Decorates>,
    decorations: Vec<Decoration>,
    hold_answers: bool,
    /// The size and the states each toplevel was last given.
    configured: HashMap<ObjectId, (i32, i32, Vec<xdg_toplevel::State>)>,
    withheld: Vec<WlCallback>,
    withhold: bool,
    serial: u32,
    data_devices: Vec<WlDataDevice>,
    /// The client's newest data.
    source: Option<WlDataSource>,
    drag: Option<Drag>,
    /// Control is held.
    control: bool,
}

struct Decoration {
    object: ZxdgToplevelDecorationV1,
    toplevel: XdgToplevel,
    asked: Mode,
}

/// Files another app drags over the newest toplevel.
struct Drag {
    offer: WlDataOffer,
    source: DndAction,
    target: DndAction,
    preferred: DndAction,
}

#[derive(Default)]
struct Pending {
    /// The buffer attached since the last commit, or that none is to show.
    attached: Option<Option<WlBuffer>>,
    callbacks: Vec<WlCallback>,
}

impl Compositor {
    /// Starts the compositor and gives the client's end of its only connection.
    pub fn start(shell: Shell) -> (Self, UnixStream) {
        let (server, client) = UnixStream::pair().expect("socket pair");
        let (commands, received) = mpsc::channel::<Command>();
        let log = Arc::new(Mutex::new(Log::default()));
        let shared = log.clone();
        std::thread::spawn(move || {
            let mut display = Display::<State>::new().expect("display");
            let mut handle = display.handle();
            handle.create_global::<State, WlCompositor, ()>(6, ());
            handle.create_global::<State, WlShm, ()>(1, ());
            handle.create_global::<State, WlSeat, ()>(5, ());
            handle.create_global::<State, XdgWmBase, ()>(6, ());
            handle.create_global::<State, ZxdgExporterV2, ()>(1, ());
            handle.create_global::<State, ZxdgImporterV2, ()>(1, ());
            handle.create_global::<State, XdgActivationV1, ()>(1, ());
            handle.create_global::<State, WlDataDeviceManager, ()>(3, ());
            handle.create_global::<State, ZwpTextInputManagerV3, ()>(1, ());
            if shell.subsurfaces {
                handle.create_global::<State, WlSubcompositor, ()>(1, ());
            }
            if shell.viewports {
                handle.create_global::<State, WpViewporter, ()>(1, ());
            }
            if shell.decorates.is_some() {
                handle.create_global::<State, ZxdgDecorationManagerV1, ()>(1, ());
            }
            handle.insert_client(server, Arc::new(NoData)).expect("client");
            let mut state = State { log: shared, serial: 100, decorates: shell.decorates, ..Default::default() };
            loop {
                match received.recv_timeout(Duration::from_millis(1)) {
                    Ok(command) => command(&mut state),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                display.dispatch_clients(&mut state).expect("dispatch");
                display.flush_clients().ok();
            }
        });
        (Self { log, commands }, client)
    }

    fn command(&self, command: impl FnOnce(&mut State) + Send + 'static) {
        self.commands.send(Box::new(command)).expect("the compositor runs");
    }

    pub fn surface(&self, id: u32) -> Surface {
        self.log.lock().expect("log").surfaces.get(&id).cloned().unwrap_or_default()
    }

    /// How many pictures the client has shown, on all its surfaces.
    pub fn pictures(&self) -> usize {
        self.log.lock().expect("log").surfaces.values().map(|surface| surface.pictures).sum()
    }

    /// How many buffers of this size the client holds. A window's are those of its swapchain.
    pub fn buffers(&self, width: u32, height: u32) -> usize {
        self.log.lock().expect("log").buffers.values().filter(|size| **size == (width, height)).count()
    }

    /// Keeps every frame callback back until this is called with `false`.
    pub fn withhold_frames(&self, withhold: bool) {
        self.command(move |state| {
            state.withhold = withhold;
            if !withhold {
                state.withheld.drain(..).for_each(|callback| callback.done(0));
            }
        });
    }

    /// Tells a surface the scale to draw at.
    pub fn prefer_scale(&self, id: u32, factor: i32) {
        self.command(move |state| {
            let surface = state.surfaces.iter().find(|surface| surface.id().protocol_id() == id);
            surface.unwrap().preferred_buffer_scale(factor);
        });
    }

    /// Tells every surface made from now on this scale, before anything else.
    pub fn prefer_scale_of_new_surfaces(&self, factor: i32) {
        self.command(move |state| state.scale = Some(factor));
    }

    /// Configures the newest toplevel.
    pub fn configure_toplevel(&self, width: i32, height: i32, suspended: bool) {
        self.command(move |state| state.configure(width, height, suspended));
    }

    /// Configures the toplevel of a surface to be in `states`.
    pub fn configure_state(&self, id: u32, width: i32, height: i32, states: &[xdg_toplevel::State]) {
        let states = states.to_vec();
        self.command(move |state| {
            let at = state.toplevels.iter().rposition(|(xdg, _)| surface_id(xdg) == id).expect("the toplevel");
            state.configure_at(at, width, height, states);
        });
    }

    /// Sends configures in one go, some with who decorates the window from it on.
    pub fn configure_burst(&self, id: u32, burst: &[(Option<Mode>, i32, i32, &[xdg_toplevel::State])]) {
        let burst: Vec<_> = burst.iter().map(|(mode, w, h, states)| (*mode, *w, *h, states.to_vec())).collect();
        self.command(move |state| {
            let at = state.toplevels.iter().position(|(xdg, _)| surface_id(xdg) == id).expect("a toplevel");
            for (mode, width, height, states) in burst {
                if let Some(mode) = mode {
                    let decorates = |d: &&Decoration| d.toplevel == state.toplevels[at].1;
                    state.decorations.iter().find(decorates).expect("a decoration").object.configure(mode);
                }
                state.configure_at(at, width, height, states);
            }
        });
    }

    /// Keeps back who decorates a window until this is called with `false`.
    pub fn hold_answers(&self, hold: bool) {
        self.command(move |state| {
            state.hold_answers = hold;
            if !hold {
                (0..state.decorations.len()).for_each(|at| state.answer(at));
            }
        });
    }

    /// Names who decorates a window without the configure that makes it hold.
    pub fn name_mode(&self, id: u32, mode: Mode) {
        self.command(move |state| {
            let (_, toplevel) = state.toplevels.iter().find(|(xdg, _)| surface_id(xdg) == id).expect("the toplevel");
            let decoration = state.decorations.iter().find(|d| d.toplevel == *toplevel).expect("its decoration");
            decoration.object.configure(mode);
        });
    }

    fn ask_state<R: Send + 'static>(&self, f: impl FnOnce(&mut State) -> R + Send + 'static) -> R {
        let (sender, receiver) = mpsc::channel();
        self.command(move |state| {
            let _ = sender.send(f(state));
        });
        receiver.recv().expect("the compositor runs")
    }

    /// The surfaces of the toplevels that are open, the newest last.
    pub fn toplevels(&self) -> Vec<u32> {
        self.ask_state(|state| {
            state.toplevels.iter().filter(|(_, top)| top.is_alive()).map(|(xdg, _)| surface_id(xdg)).collect()
        })
    }

    /// How many subsurfaces of a surface show something.
    pub fn shown_children(&self, id: u32) -> usize {
        self.ask_state(move |state| {
            let of = |child: &&(WlSurface, WlSubsurface, (i32, i32))| {
                child.1.is_alive()
                    && state.mapped.contains(&child.0.id())
                    && state.parents.get(&child.1.id()).is_some_and(|parent| parent.id().protocol_id() == id)
            };
            state.children.iter().filter(of).count()
        })
    }

    /// Presses and lets go of a pointer button over the newest toplevel.
    pub fn press(&self, serial: u32) {
        self.command(move |state| {
            let surface =
                state.toplevels.last().expect("a toplevel").0.data::<WlSurface>().expect("its surface").clone();
            for pointer in &state.pointers {
                pointer.enter(serial - 1, &surface, 5., 5.);
                pointer.frame();
                for (at, pressed) in [(0, wl_pointer::ButtonState::Pressed), (1, wl_pointer::ButtonState::Released)] {
                    pointer.button(serial + at, at, 0x110, pressed);
                    pointer.frame();
                }
            }
        });
    }

    /// Plugs in a keyboard.
    pub fn add_keyboard(&self) {
        self.command(|state| {
            let capabilities =
                wl_seat::Capability::Pointer | wl_seat::Capability::Touch | wl_seat::Capability::Keyboard;
            state.seats.iter().for_each(|seat| seat.capabilities(capabilities));
        });
    }

    /// Whether the client has a keyboard and a text input.
    pub fn takes_text(&self) -> bool {
        let (sender, receiver) = mpsc::channel();
        self.command(move |state| {
            let _ = sender.send(!state.keyboards.is_empty() && !state.text_inputs.is_empty());
        });
        receiver.recv().expect("the compositor runs")
    }

    /// Gives the newest toplevel the keyboard and the input method.
    pub fn focus(&self) {
        self.command(|state| {
            let toplevel = state.toplevels.last().expect("a toplevel").0.data::<WlSurface>().expect("its surface");
            state.keyboards.iter().for_each(|keyboard| keyboard.enter(1, toplevel, Vec::new()));
            state.text_inputs.iter_mut().for_each(|text| text.enter(toplevel));
        });
    }

    /// Moves the keyboard and the input method between two toplevels, counted from the first. What the input method
    /// did last, `pending`, gets no `done`.
    pub fn refocus(&self, from: usize, to: usize, first: Leaves, pending: impl Fn(&ZwpTextInputV3) + Send + 'static) {
        self.command(move |state| {
            let surface = |index: usize| state.toplevels[index].0.data::<WlSurface>().expect("its surface").clone();
            let (from, to) = (surface(from), surface(to));
            state.serial += 2;
            let text_leaves = || {
                for text in &state.text_inputs {
                    pending(&text.input);
                    text.input.leave(&from);
                }
            };
            if first == Leaves::TextInput {
                text_leaves();
            }
            for keyboard in &state.keyboards {
                keyboard.leave(state.serial - 1, &from);
                keyboard.enter(state.serial, &to, Vec::new());
            }
            if first == Leaves::Keyboard {
                text_leaves();
            }
            state.text_inputs.iter_mut().for_each(|text| text.enter(&to));
        });
    }

    /// Gives the keyboard a layout, in xkb's text format.
    pub fn keymap(&self, keymap: &str) {
        let mut file = tempfile::tempfile().expect("a file");
        file.write_all(&[keymap.as_bytes(), b"\0"].concat()).expect("the keymap");
        let size = keymap.len() as u32 + 1;
        self.command(move |state| {
            let format = wl_keyboard::KeymapFormat::XkbV1;
            state.keyboards.iter().for_each(|keyboard| keyboard.keymap(format, file.as_fd(), size));
        });
    }

    /// Presses a key and lets it go, with these modifiers held around it.
    pub fn key(&self, code: Option<u32>, modifiers: u32) {
        self.command(move |state| {
            for keyboard in &state.keyboards {
                state.serial += 4;
                keyboard.modifiers(state.serial - 3, modifiers, 0, 0, 0);
                if let Some(code) = code {
                    keyboard.key(state.serial - 2, 0, code, wl_keyboard::KeyState::Pressed);
                    keyboard.key(state.serial - 1, 1, code, wl_keyboard::KeyState::Released);
                }
                keyboard.modifiers(state.serial, 0, 0, 0, 0);
            }
        });
    }

    /// Presses a key, and in the same breath ends what [`Self::pend`] began.
    pub fn key_and_done(&self, code: u32) {
        self.command(move |state| {
            state.serial += 1;
            for keyboard in &state.keyboards {
                keyboard.key(state.serial, 0, code, wl_keyboard::KeyState::Pressed);
            }
            state.text_inputs.iter().for_each(|text| text.input.done(text.commits));
            for keyboard in &state.keyboards {
                keyboard.key(state.serial, 1, code, wl_keyboard::KeyState::Released);
            }
        });
    }

    /// What an input method does the next time a text input is enabled, before the compositor reads on.
    pub fn answer_enable(&self, events: impl FnOnce(&ZwpTextInputV3) + Send + 'static) {
        self.command(move |state| state.answer = Some(Box::new(events)));
    }

    /// What an input method does at once: `events`, and the `done` behind them.
    pub fn compose(&self, events: impl Fn(&ZwpTextInputV3) + Send + 'static) {
        self.compose_behind(0, events);
    }

    /// What an input method does without a `done` yet.
    pub fn pend(&self, events: impl Fn(&ZwpTextInputV3) + Send + 'static) {
        self.command(move |state| state.text_inputs.iter().for_each(|text| events(&text.input)));
    }

    /// [`Self::compose`] by one that has not heard of the client's last `commits`.
    pub fn compose_behind(&self, commits: u32, events: impl Fn(&ZwpTextInputV3) + Send + 'static) {
        self.command(move |state| {
            for text in &state.text_inputs {
                events(&text.input);
                text.input.done(text.commits - commits);
            }
        });
    }

    /// Reads nothing of the client's until `events` are sent, which is once the sender is dropped.
    pub fn compose_late(&self, events: impl Fn(&ZwpTextInputV3) + Send + 'static) -> mpsc::Sender<()> {
        let (sender, receiver) = mpsc::channel();
        self.command(move |state| {
            let _ = receiver.recv();
            for text in &state.text_inputs {
                events(&text.input);
                text.input.done(text.commits);
            }
        });
        sender
    }

    /// How often the client enabled its text input, since it was last entered.
    pub fn enabled(&self) -> usize {
        self.of_text(|text| text.enabled)
    }

    /// How many commits its text input had.
    pub fn text_commits(&self) -> u32 {
        self.of_text(|text| text.commits)
    }

    fn of_text<T: Default + Send + 'static>(&self, read: fn(&TextInput) -> T) -> T {
        let (sender, receiver) = mpsc::channel();
        self.command(move |state| {
            let _ = sender.send(state.text_inputs.first().map(read).unwrap_or_default());
        });
        receiver.recv().expect("the compositor runs")
    }

    /// Holds a pointer button down over the newest toplevel.
    pub fn hold(&self, serial: u32, x: f64, y: f64) {
        self.command(move |state| {
            let toplevel = state.toplevels.last().expect("a toplevel").0.data::<WlSurface>().expect("its surface");
            for pointer in &state.pointers {
                pointer.enter(serial - 1, toplevel, x, y);
                pointer.frame();
                pointer.button(serial, 0, 0x110, wl_pointer::ButtonState::Pressed);
                pointer.frame();
            }
        });
    }

    /// Moves the pointer, which a held button keeps in its window's hands outside of it too.
    pub fn point(&self, x: f64, y: f64) {
        self.command(move |state| {
            for pointer in &state.pointers {
                pointer.motion(1, x, y);
                pointer.frame();
            }
        });
    }

    /// What the client let be done with each drag it started.
    pub fn given(&self) -> Vec<DndAction> {
        self.log.lock().expect("log").given.clone()
    }

    /// The types the client offered its newest data in.
    pub fn types(&self) -> Vec<String> {
        self.log.lock().expect("log").types.clone()
    }

    /// Asks the client for its newest data, which comes once the client has written all of it.
    pub fn ask(&self, mime_type: &str) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        let mime_type = mime_type.to_string();
        self.command(move |state| {
            let (mut read, write) = std::io::pipe().expect("a pipe");
            state.source.as_ref().expect("data").send(mime_type, write.as_fd());
            std::thread::spawn(move || {
                let mut data = String::new();
                read.read_to_string(&mut data).expect("text");
                let _ = tx.send(data);
            });
        });
        rx
    }

    /// Does something with a finger on the newest toplevel. Its id is that of the finger before.
    pub fn finger(&self, does: Finger) {
        self.command(move |state| {
            let toplevel = state.toplevels.last().expect("a toplevel").0.data::<WlSurface>().expect("its surface");
            state.down = match does {
                Finger::Down(serial, ..) | Finger::DownOnChild(serial, ..) => Some(serial),
                Finger::Motion(..) => state.down,
                Finger::Up(_) | Finger::Cancel => None,
            };
            for touch in &state.touches {
                match does {
                    Finger::Down(serial, x, y) => touch.down(serial, 0, toplevel, 0, x, y),
                    Finger::DownOnChild(serial, at, x, y) => {
                        let child = state.children.iter().find(|child| child.2 == at).expect("a subsurface there");
                        touch.down(serial, 0, &child.0, 0, x, y);
                    }
                    Finger::Motion(x, y) => touch.motion(0, 0, x, y),
                    Finger::Up(serial) => touch.up(serial, 0, 0),
                    Finger::Cancel => touch.cancel(),
                }
                touch.frame();
            }
        });
    }

    /// Drags a file of another app, which lets `source` be done with it, onto the newest toplevel.
    pub fn drag_file(&self, source: DndAction) {
        self.drag_file_as(source, &["text/uri-list"]);
    }

    /// The same, of an app that offers the file in `types`.
    pub fn drag_file_as(&self, source: DndAction, types: &'static [&'static str]) {
        self.command(move |state| {
            let toplevel = state.toplevels.last().expect("a toplevel").0.data::<WlSurface>().expect("its surface");
            let device = state.data_devices.last().expect("a data device");
            let handle = device.handle().upgrade().expect("the display");
            let client = device.client().expect("the client");
            let offer = client.create_resource::<WlDataOffer, _, State>(&handle.into(), 3, ()).expect("an offer");
            device.data_offer(&offer);
            for mime_type in types {
                offer.offer(mime_type.to_string());
            }
            offer.source_actions(source);
            state.serial += 1;
            device.enter(state.serial, toplevel, 20., 20., Some(&offer));
            state.log.lock().expect("log").action = None;
            state.drag = Some(Drag { offer, source, target: DndAction::empty(), preferred: DndAction::empty() });
        });
    }

    pub fn hold_control(&self, control: bool) {
        self.command(move |state| {
            state.control = control;
            state.agree();
        });
    }

    pub fn drop_file(&self) {
        self.command(|state| state.data_devices.last().expect("a data device").drop());
    }

    /// What the source and the target of the drag agree on.
    pub fn drag_action(&self) -> Option<DndAction> {
        self.log.lock().expect("log").action
    }

    /// What the source of the last drop heard was done, once.
    pub fn take_finished(&self) -> Option<DndAction> {
        self.log.lock().expect("log").finished.take()
    }

    /// Puts the text of another application on the clipboard. It answers a paste after a while.
    pub fn copy(&self, text: &'static str, after: Duration) {
        self.drip(text, after, Duration::ZERO);
    }

    /// [`Compositor::copy`], of an application that writes the text again and again. It answers one
    /// paste at a time, in the order they were asked for.
    pub fn drip(&self, text: &'static str, every: Duration, during: Duration) {
        let (pastes, asked) = mpsc::channel::<File>();
        std::thread::spawn(move || {
            for mut pipe in asked {
                let start = Instant::now();
                loop {
                    std::thread::sleep(every);
                    // A reader that gave up has closed its end.
                    if pipe.write_all(text.as_bytes()).is_err() || start.elapsed() >= during {
                        break;
                    }
                }
            }
        });
        let (sender, receiver) = mpsc::channel();
        self.command(move |state| {
            let device = state.data_devices.last();
            if let Some(device) = device {
                let client = device.client().expect("the client");
                let handle = DisplayHandle::from(device.handle().upgrade().expect("the display"));
                let offer = client
                    .create_resource::<WlDataOffer, _, State>(&handle, device.version(), pastes)
                    .expect("an offer");
                device.data_offer(&offer);
                offer.offer("text/plain;charset=utf-8".into());
                device.selection(Some(&offer));
            }
            let _ = sender.send(device.is_some());
        });
        assert!(receiver.recv().expect("the compositor runs"), "the client has a data device");
    }

    /// Whether the client has placed a subsurface there.
    pub fn has_child(&self, at: (i32, i32)) -> bool {
        self.ask_state(move |state| state.children.iter().any(|child| child.2 == at))
    }

    pub fn handover(&self) -> Handover {
        self.log.lock().expect("log").handover.clone()
    }

    /// The serials that moved a window, which takes a finger that is still down, or had a popup take the input.
    pub fn grabs(&self) -> Vec<u32> {
        self.log.lock().expect("log").grabs.clone()
    }
}

/// The id of the surface that has this role.
fn surface_id(xdg: &XdgSurface) -> u32 {
    xdg.data::<WlSurface>().expect("its surface").id().protocol_id()
}

#[derive(Clone, Copy)]
pub enum Finger {
    Down(u32, f64, f64),
    /// On the subsurface that was placed there.
    DownOnChild(u32, (i32, i32), f64, f64),
    Motion(f64, f64),
    Up(u32),
    Cancel,
}

impl State {
    /// As Mutter agrees: Control takes a copy where both sides let it, and otherwise the target's wish.
    fn agree(&mut self) {
        let Some(drag) = &self.drag else { return };
        let both = drag.source & drag.target;
        let action = if self.control && both.contains(DndAction::Copy) {
            DndAction::Copy
        } else if both.contains(drag.preferred) {
            drag.preferred
        } else {
            both
        };
        if self.log.lock().expect("log").action.replace(action) != Some(action) {
            drag.offer.action(action);
        }
    }

    fn configure(&mut self, width: i32, height: i32, suspended: bool) {
        let states = if suspended { vec![xdg_toplevel::State::Suspended] } else { Vec::new() };
        self.configure_at(self.toplevels.len().checked_sub(1).expect("a toplevel"), width, height, states);
    }

    fn configure_at(&mut self, at: usize, width: i32, height: i32, states: Vec<xdg_toplevel::State>) {
        self.serial += 1;
        let (surface, toplevel) = &self.toplevels[at];
        let bytes = states.iter().flat_map(|state| (*state as u32).to_ne_bytes()).collect();
        toplevel.configure(width, height, bytes);
        surface.configure(self.serial);
        self.configured.insert(toplevel.id(), (width, height, states));
    }

    /// Says who decorates a window, which takes a configure. One not configured yet hears it with
    /// its first.
    fn answer(&mut self, at: usize) {
        let Decoration { toplevel, .. } = &self.decorations[at];
        let Some((width, height, states)) = self.configured.get(&toplevel.id()).cloned() else { return };
        let toplevel = self.toplevels.iter().position(|(_, top)| top == toplevel).expect("a toplevel");
        self.decide(at);
        self.configure_at(toplevel, width, height, states);
    }

    fn decide(&self, at: usize) {
        let Decoration { object, asked, .. } = &self.decorations[at];
        let itself = self.decorates == Some(Decorates::Itself);
        object.configure(if itself { Mode::ServerSide } else { *asked });
    }

    fn commit(&mut self, surface: &WlSurface) {
        let pending = self.pending.entry(surface.id()).or_default();
        let callbacks = std::mem::take(&mut pending.callbacks);
        let attached = pending.attached.take();
        if let Some(Some(buffer)) = attached {
            self.mapped.insert(surface.id());
            let picture = buffer.data::<BufferData>().map(BufferData::read);
            let mut log = self.log.lock().expect("log");
            let entry = log.surfaces.entry(surface.id().protocol_id()).or_default();
            entry.pictures += 1;
            entry.first = entry.first.or(picture.as_ref().map(|picture| (picture.width, picture.height)));
            entry.last = picture;
            drop(log);
            buffer.release();
        } else if attached.is_some() {
            self.mapped.remove(&surface.id());
        } else if self.unconfigured && self.toplevels.last().is_some_and(|(xdg, _)| xdg.data() == Some(surface)) {
            self.unconfigured = false;
            let toplevel = &self.toplevels.last().expect("a toplevel").1;
            if let Some(at) = self.decorations.iter().position(|decoration| decoration.toplevel == *toplevel) {
                self.decide(at);
            }
            self.configure(0, 0, false);
        }
        if self.withhold {
            self.withheld.extend(callbacks);
        } else {
            callbacks.into_iter().for_each(|callback| callback.done(0));
        }
    }
}

struct NoData;

impl ClientData for NoData {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

struct BufferData {
    file: Arc<File>,
    offset: u64,
    width: u32,
    height: u32,
    stride: u32,
}

impl BufferData {
    fn read(&self) -> Picture {
        let mut pixels = vec![0; (self.width * self.height * 4) as usize];
        for (y, row) in pixels.chunks_exact_mut(self.width as usize * 4).enumerate() {
            let at = self.offset + y as u64 * u64::from(self.stride);
            self.file.read_exact_at(row, at).expect("the buffer is in its pool");
        }
        Picture { width: self.width, height: self.height, pixels }
    }
}

macro_rules! global {
    ($($interface:ty => |$resource:ident| $bound:expr;)*) => {$(
        impl GlobalDispatch<$interface, ()> for State {
            fn bind(
                _: &mut Self, _: &DisplayHandle, _: &Client, new: New<$interface>, _: &(), init: &mut DataInit<'_, Self>,
            ) {
                let $resource = init.init(new, ());
                $bound
            }
        }
    )*};
}

global! {
    WlCompositor => |_compositor| {};
    WlShm => |shm| {
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    };
    ZwpTextInputManagerV3 => |_manager| {};
    XdgWmBase => |_base| {};
    WlSubcompositor => |_subcompositor| {};
    ZxdgExporterV2 => |_exporter| {};
    ZxdgImporterV2 => |_importer| {};
    XdgActivationV1 => |_activation| {};
    ZxdgDecorationManagerV1 => |_manager| {};
    WpViewporter => |_viewporter| {};
    WlDataDeviceManager => |_manager| {};
}

impl GlobalDispatch<WlSeat, ()> for State {
    fn bind(state: &mut Self, _: &DisplayHandle, _: &Client, new: New<WlSeat>, _: &(), init: &mut DataInit<'_, Self>) {
        let seat = init.init(new, ());
        seat.capabilities(wl_seat::Capability::Pointer | wl_seat::Capability::Touch);
        state.seats.push(seat);
    }
}

macro_rules! requests {
    ($($interface:ty, $data:ty => |$state:ident, $resource:ident, $request:ident, $from:ident, $init:ident| $handle:expr;)*) => {$(
        impl Dispatch<$interface, $data> for State {
            fn request(
                $state: &mut Self, _: &Client, $resource: &$interface, $request: <$interface as Resource>::Request,
                $from: &$data, _: &DisplayHandle, $init: &mut DataInit<'_, Self>,
            ) {
                $handle
            }
        }
    )*};
}

requests! {
    WlCompositor, () => |state, _compositor, request, _data, init| match request {
        wl_compositor::Request::CreateSurface { id } => {
            let surface = init.init(id, ());
            if let Some(factor) = state.scale {
                surface.preferred_buffer_scale(factor);
            }
            state.surfaces.push(surface);
        }
        wl_compositor::Request::CreateRegion { id } => drop(init.init(id, ())),
        _ => {}
    };
    WlSurface, () => |state, surface, request, _data, init| match request {
        wl_surface::Request::Attach { buffer, .. } => {
            state.pending.entry(surface.id()).or_default().attached = Some(buffer);
        }
        wl_surface::Request::Frame { callback } => {
            let callback = init.init(callback, ());
            state.pending.entry(surface.id()).or_default().callbacks.push(callback);
        }
        wl_surface::Request::Commit => state.commit(surface),
        _ => {}
    };
    WlShm, () => |_state, _shm, request, _data, init| if let wl_shm::Request::CreatePool { id, fd, .. } = request {
        init.init(id, Arc::new(File::from(fd)));
    };
    WlShmPool, Arc<File> => |state, _pool, request, file, init| {
        if let wl_shm_pool::Request::CreateBuffer { id, offset, width, height, stride, .. } = request {
            let data = BufferData {
                file: file.clone(),
                offset: offset as u64,
                width: width as u32,
                height: height as u32,
                stride: stride as u32,
            };
            let size = (data.width, data.height);
            let buffer = init.init(id, data);
            state.log.lock().expect("log").buffers.insert(buffer.id(), size);
        }
    };
    WlSeat, () => |state, _seat, request, _data, init| match request {
        wl_seat::Request::GetPointer { id } => state.pointers.push(init.init(id, ())),
        wl_seat::Request::GetKeyboard { id } => state.keyboards.push(init.init(id, ())),
        wl_seat::Request::GetTouch { id } => state.touches.push(init.init(id, ())),
        _ => {}
    };
    ZwpTextInputManagerV3, () => |state, _manager, request, _data, init| {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            state.text_inputs.push(TextInput { input: init.init(id, ()), commits: 0, enables: false, enabled: 0 });
        }
    };
    ZwpTextInputV3, () => |state, input, request, _data, _init| {
        let Some(text) = state.text_inputs.iter_mut().find(|text| text.input == *input) else { return };
        match request {
            zwp_text_input_v3::Request::Enable => text.enables = true,
            zwp_text_input_v3::Request::Commit => {
                text.commits += 1;
                if std::mem::take(&mut text.enables) {
                    text.enabled += 1;
                    if let Some(answer) = state.answer.take() {
                        answer(&text.input);
                        text.input.done(text.commits);
                    }
                }
            }
            _ => {}
        }
    };
    WlDataDeviceManager, () => |state, _manager, request, _data, init| match request {
        wl_data_device_manager::Request::CreateDataSource { id } => {
            state.source = Some(init.init(id, ()));
            state.log.lock().expect("log").types.clear();
        }
        wl_data_device_manager::Request::GetDataDevice { id, .. } => state.data_devices.push(init.init(id, ())),
        _ => {}
    };
    WlDataOffer, () => |state, offer, request, _data, _init| match request {
        wl_data_offer::Request::Receive { mime_type, fd } => {
            let data = if mime_type == "text/uri-list" { "file:///tmp/a%20file\r\n" } else { "key" };
            File::from(fd).write_all(data.as_bytes()).expect("the client reads it");
        }
        wl_data_offer::Request::SetActions { dnd_actions, preferred_action } => {
            if let Some(drag) = state.drag.as_mut().filter(|drag| drag.offer == *offer) {
                drag.target = dnd_actions.into_result().expect("known actions");
                drag.preferred = preferred_action.into_result().expect("a known action");
                state.agree();
            }
        }
        wl_data_offer::Request::Finish => {
            let mut log = state.log.lock().expect("log");
            log.finished = log.action;
        }
        _ => {}
    };
    WlDataOffer, mpsc::Sender<File> => |_state, _offer, request, pastes, _init| {
        if let wl_data_offer::Request::Receive { fd, .. } = request {
            let _ = pastes.send(File::from(fd));
        }
    };
    WlSubcompositor, () => |state, _subcompositor, request, _data, init| {
        if let wl_subcompositor::Request::GetSubsurface { id, surface, parent } = request {
            let subsurface = init.init(id, ());
            state.parents.insert(subsurface.id(), parent);
            state.children.push((surface, subsurface, (0, 0)));
        }
    };
    WlSubsurface, () => |state, subsurface, request, _data, _init| if let wl_subsurface::Request::SetPosition { x, y } = request {
        state.children.iter_mut().filter(|child| child.1 == *subsurface).for_each(|child| child.2 = (x, y));
    };
    XdgWmBase, () => |_state, _base, request, _data, init| match request {
        xdg_wm_base::Request::GetXdgSurface { id, surface } => drop(init.init(id, surface)),
        xdg_wm_base::Request::CreatePositioner { id } => drop(init.init(id, ())),
        _ => {}
    };
    XdgSurface, WlSurface => |state, xdg, request, surface, init| match request {
        xdg_surface::Request::GetToplevel { id } => {
            let toplevel = init.init(id, ());
            state.toplevels.push((xdg.clone(), toplevel));
            // The id may have been another window's.
            state.log.lock().expect("log").surfaces.entry(surface.id().protocol_id()).or_default().asked.clear();
            state.unconfigured = true;
        }
        xdg_surface::Request::GetPopup { id, .. } => drop(init.init(id, ())),
        xdg_surface::Request::AckConfigure { serial } => {
            let id = surface.id().protocol_id();
            state.log.lock().expect("log").surfaces.entry(id).or_default().acked = Some(serial);
        }
        _ => {}
    };
}

impl Dispatch<WlBuffer, BufferData> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlBuffer,
        _: wl_buffer::Request,
        _: &BufferData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(state: &mut Self, _: ClientId, buffer: &WlBuffer, _: &BufferData) {
        state.log.lock().expect("log").buffers.remove(&buffer.id());
    }
}

requests! {
    WlDataDevice, () => |_state, _device, _request, _data, _init| {};
    WlDataSource, () => |state, _source, request, _data, _init| match request {
        wl_data_source::Request::Offer { mime_type } => state.log.lock().expect("log").types.push(mime_type),
        wl_data_source::Request::SetActions { dnd_actions } => {
            state.log.lock().expect("log").given.push(dnd_actions.into_result().expect("known actions"));
        }
        _ => {}
    };
    WlRegion, () => |_state, _region, _request, _data, _init| {};
    WlCallback, () => |_state, _callback, _request, _data, _init| {};
    WlPointer, () => |_state, _pointer, _request, _data, _init| {};
    WlKeyboard, () => |_state, _keyboard, _request, _data, _init| {};
    WlTouch, () => |_state, _touch, _request, _data, _init| {};
    XdgToplevel, () => |state, _toplevel, request, _data, _init| match request {
        xdg_toplevel::Request::Move { serial, .. } if state.down == Some(serial) => {
            state.log.lock().expect("log").grabs.push(serial);
        }
        _ => {}
    };
    XdgPopup, () => |state, _popup, request, _data, _init| if let xdg_popup::Request::Grab { serial, .. } = request {
        state.log.lock().expect("log").grabs.push(serial);
    };
    XdgPositioner, () => |_state, _positioner, _request, _data, _init| {};
}

requests! {
    ZxdgDecorationManagerV1, () => |state, _manager, request, _data, init| {
        if let zxdg_decoration_manager_v1::Request::GetToplevelDecoration { id, toplevel } = request {
            // Until the client asks.
            state.decorations.push(Decoration { object: init.init(id, ()), toplevel, asked: Mode::ClientSide });
        }
    };
    ZxdgToplevelDecorationV1, () => |state, object, request, _data, _init| match request {
        zxdg_toplevel_decoration_v1::Request::SetMode { mode } => {
            let asked = mode.into_result().expect("a known mode");
            let at = state.decorations.iter().position(|d| d.object == *object).expect("the decoration");
            state.decorations[at].asked = asked;
            let toplevel = &state.decorations[at].toplevel;
            let (xdg, _) = state.toplevels.iter().find(|(_, top)| top == toplevel).expect("a toplevel");
            state.log.lock().expect("log").surfaces.entry(surface_id(xdg)).or_default().asked.push(asked);
            if !state.hold_answers {
                state.answer(at);
            }
        }
        zxdg_toplevel_decoration_v1::Request::Destroy => state.decorations.retain(|d| d.object != *object),
        _ => {}
    };
    WpViewporter, () => |_state, _viewporter, request, _data, init| {
        if let wp_viewporter::Request::GetViewport { id, .. } = request {
            init.init(id, ());
        }
    };
    WpViewport, () => |_state, _viewport, _request, _data, _init| {};
}

/// The serial and the surface a token is asked for with.
type Asked = Mutex<(u32, u32)>;

requests! {
    ZxdgExporterV2, () => |state, _exporter, request, _data, init| {
        if let zxdg_exporter_v2::Request::ExportToplevel { id, surface } = request {
            let surface = surface.id().protocol_id();
            init.init(id, ()).handle(format!("window-{surface}"));
            let handover = &mut state.log.lock().expect("log").handover;
            handover.exported.push(surface);
            handover.exports += 1;
        }
    };
    ZxdgImporterV2, () => |_state, _importer, request, _data, init| {
        if let zxdg_importer_v2::Request::ImportToplevel { id, handle } = request {
            init.init(id, handle);
        }
    };
    ZxdgImportedV2, String => |state, _imported, request, handle, _init| {
        if let zxdg_imported_v2::Request::SetParentOf { surface } = request {
            let child = (handle.clone(), surface.id().protocol_id());
            state.log.lock().expect("log").handover.children.push(child);
        }
    };
    XdgActivationV1, () => |state, _activation, request, _data, init| match request {
        xdg_activation_v1::Request::GetActivationToken { id } => drop(init.init(id, Asked::default())),
        xdg_activation_v1::Request::Activate { token, surface } => {
            state.log.lock().expect("log").handover.activated.push((token, surface.id().protocol_id()));
        }
        _ => {}
    };
    XdgActivationTokenV1, Asked => |state, token, request, asked, _init| {
        let mut asked = asked.lock().expect("token");
        match request {
            xdg_activation_token_v1::Request::SetSerial { serial, .. } => asked.0 = serial,
            xdg_activation_token_v1::Request::SetSurface { surface } => asked.1 = surface.id().protocol_id(),
            xdg_activation_token_v1::Request::Commit => {
                token.done(format!("token-{}", asked.0));
                state.log.lock().expect("log").handover.tokens.push(*asked);
            }
            _ => {}
        }
    };
}

impl Dispatch<ZxdgExportedV2, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZxdgExportedV2,
        _: <ZxdgExportedV2 as Resource>::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &ZxdgExportedV2, _: &()) {
        state.log.lock().expect("log").handover.exports -= 1;
    }
}
