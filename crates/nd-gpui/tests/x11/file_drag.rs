//! Files of another app over GPUI's X11 windows, on gpui-pre and on gpui-fast. The other app is a
//! client of its own that speaks XDND. The X server is a rootful Xwayland on a headless Weston, both
//! from the dev shell, never the one in `DISPLAY`.
#![cfg(target_os = "linux")]

use std::cell::{Cell, RefCell};
use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use nd_gpui::gpui::{
    App, AppContext as _, AsyncApp, Context, DispatchPhase, ExternalPaths, FileDropAction, FileDropEvent,
    InteractiveElement as _, IntoElement, MouseUpEvent, ParentElement as _, QuitMode, Render, Styled as _, Window,
    WindowOptions, canvas, div, rgb,
};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageData, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// What the window heard of the drag.
#[derive(Clone, Default)]
struct Target {
    /// The drop is to copy.
    copies: Rc<Cell<bool>>,
    /// The release was to copy.
    released: Rc<Cell<bool>>,
    drops: Rc<Cell<usize>>,
}

impl Render for Target {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (copies, released, drops) = (self.copies.clone(), self.released.clone(), self.drops.clone());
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
                    window.on_mouse_event(move |event: &MouseUpEvent, _, _, _| released.set(event.modifiers.control));
                },
            ),
        )
    }
}

/// The app the files come from.
struct Source {
    x: RustConnection,
    own: u32,
    over: u32,
    /// The last action the target answered with, and what it said it did in the end.
    answer: Cell<Option<u32>>,
    finished: Cell<Option<u32>>,
    /// The files were read.
    read: Cell<bool>,
    names: RefCell<Vec<(&'static str, u32)>>,
}

impl Source {
    fn new() -> Self {
        let (x, screen) = x11rb::connect(None).expect("an X server");
        let own = x.generate_id().unwrap();
        let root = x.setup().roots[screen].root;
        x.create_window(0, own, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
        let source = Self {
            x,
            own,
            over: 0,
            answer: Cell::default(),
            finished: Cell::default(),
            read: Cell::default(),
            names: RefCell::default(),
        };
        source.x.set_selection_owner(own, source.atom("XdndSelection"), x11rb::CURRENT_TIME).unwrap();
        let windows = source.x.query_tree(root).unwrap().reply().unwrap().children;
        let aware = source.atom("XdndAware");
        let takes = |w: &u32| {
            let property = source.x.get_property(false, *w, aware, AtomEnum::ANY, 0, 1).unwrap().reply();
            property.is_ok_and(|p| p.value_len > 0)
        };
        let over = windows.into_iter().rev().find(takes).expect("a window that takes drops");
        Self { over, ..source }
    }

    fn atom(&self, name: &'static str) -> u32 {
        if let Some((_, atom)) = self.names.borrow().iter().find(|(n, _)| *n == name) {
            return *atom;
        }
        let atom = self.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
        self.names.borrow_mut().push((name, atom));
        atom
    }

    fn send(&self, kind: &'static str, data: [u32; 4]) {
        let data = ClientMessageData::from([self.own, data[0], data[1], data[2], data[3]]);
        let event = ClientMessageEvent::new(32, self.over, self.atom(kind), data);
        self.x.send_event(false, self.over, EventMask::NO_EVENT, event).unwrap();
        self.x.flush().unwrap();
    }

    fn enter(&self) {
        self.x.warp_pointer(x11rb::NONE, self.over, 0, 0, 0, 0, 50, 50).unwrap();
        self.finished.set(None);
        self.send("XdndEnter", [5 << 24, self.atom("text/uri-list"), 0, 0]);
    }

    /// The pointer moved, with the keys held that ask for `action`.
    fn moved(&self, action: &'static str) {
        self.answer.set(None);
        self.send("XdndPosition", [0, 0, x11rb::CURRENT_TIME, self.atom(action)]);
    }

    /// Reads what came, and hands out the files.
    fn heard(&self) {
        while let Some(event) = self.x.poll_for_event().unwrap() {
            match event {
                Event::ClientMessage(e) if e.type_ == self.atom("XdndStatus") => {
                    self.answer.set(Some(e.data.as_data32()[4]));
                }
                Event::ClientMessage(e) if e.type_ == self.atom("XdndFinished") => {
                    self.finished.set(Some(e.data.as_data32()[2]));
                }
                Event::SelectionRequest(e) => {
                    let files = b"file:///tmp/a.txt\r\n";
                    self.x.change_property8(PropMode::REPLACE, e.requestor, e.property, e.target, files).unwrap();
                    let notify = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: e.time,
                        requestor: e.requestor,
                        selection: e.selection,
                        target: e.target,
                        property: e.property,
                    };
                    self.x.send_event(false, e.requestor, EventMask::NO_EVENT, notify).unwrap();
                    self.x.flush().unwrap();
                    self.read.set(true);
                }
                _ => {}
            }
        }
    }

    fn told(&self, action: &'static str) -> bool {
        self.heard();
        self.answer.get() == Some(self.atom(action))
    }
}

async fn until(cx: &AsyncApp, what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "never happened: {what}");
        cx.background_executor().timer(Duration::from_millis(5)).await;
    }
}

/// An X server that shows nothing anywhere, gone with the value.
struct Server {
    xwayland: Child,
    _weston: ndshell::weston::Weston,
    display: String,
}

impl Server {
    fn start() -> Self {
        let weston = ndshell::weston::Weston::start(1280, 800).expect("a headless Weston");
        // Xwayland makes the directory only where it runs as root.
        let _ = std::fs::create_dir("/tmp/.X11-unix");
        let mut xwayland = weston
            .command("Xwayland")
            .args(["-displayfd", "1", "-noreset", "-ac"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("Xwayland (the nd dev shell provides it)");
        let stdout = xwayland.stdout.take().expect("piped");
        // Holds the process before anything below can panic.
        let mut server = Self { xwayland, _weston: weston, display: String::new() };
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = tell.send(line);
        });
        let display = told.recv_timeout(Duration::from_secs(20)).expect("Xwayland names its display in time");
        assert!(!display.trim().is_empty(), "Xwayland did not start");
        server.display = format!(":{}", display.trim());
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.xwayland.kill();
        let _ = self.xwayland.wait();
    }
}

#[test]
fn a_target_that_moves_says_so_whatever_the_source_asks() {
    // The application gets a process of its own, with the server's name in its environment.
    const CHILD: &str = "ND_X11_TEST";
    if std::env::var_os(CHILD).is_none() {
        let server = Server::start();
        let output = Command::new(std::env::current_exe().expect("this test"))
            .args(["a_target_that_moves_says_so_whatever_the_source_asks", "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("DISPLAY", &server.display)
            .output()
            .expect("the test's process");
        let text = [output.stdout, output.stderr].concat();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&text));
        return;
    }
    // SAFETY: the process runs this one test, and nothing reads the environment beside it.
    unsafe {
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    }
    let finished = Rc::new(Cell::new(false));
    let done = finished.clone();
    nd_gpui::gpui_platform::application().run(move |cx: &mut App| {
        cx.set_quit_mode(QuitMode::Explicit);
        cx.spawn(async move |cx| {
            drags(cx).await;
            done.set(true);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(finished.get(), "the application quit before the test was done");
}

async fn drags(cx: &mut AsyncApp) {
    let target = Target::default();
    let view = target.clone();
    let window = cx.update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| view))).expect("a window");
    cx.background_executor().timer(Duration::from_millis(500)).await;
    let mut on = cx.clone();
    let mut does = move |action| {
        window.update(&mut on, |_, window, _| window.set_file_drop_action(action)).expect("the window is open")
    };
    let source = Source::new();

    // A window that takes no moves copies, whatever its target and the keys say.
    source.enter();
    source.moved("XdndActionMove");
    until(cx, "a copy", || source.told("XdndActionCopy")).await;
    does(Some(FileDropAction::Move));
    source.moved("XdndActionMove");
    until(cx, "still a copy", || source.told("XdndActionCopy")).await;
    assert!(!target.copies.get(), "its drops ask for nothing");
    source.send("XdndLeave", [0; 4]);

    window.update(cx, |_, window, _| window.set_takes_file_moves(true)).expect("the window is open");
    source.enter();
    source.moved("XdndActionCopy");
    until(cx, "the keys ask for a copy", || source.told("XdndActionCopy") && target.copies.get()).await;
    // The pointer rests, so the source says nothing that could be answered.
    does(Some(FileDropAction::Move));
    until(cx, "the target only moves", || source.told("XdndActionMove")).await;
    source.moved("XdndActionCopy");
    until(cx, "and does under Control", || source.told("XdndActionMove") && !target.copies.get()).await;
    does(None);
    until(cx, "the keys decide again", || source.told("XdndActionCopy")).await;
    source.moved("XdndActionMove");
    until(cx, "without them it moves", || source.told("XdndActionMove") && !target.copies.get()).await;
    does(Some(FileDropAction::Copy));
    until(cx, "the target only copies", || source.told("XdndActionCopy")).await;
    until(cx, "the files", || {
        source.heard();
        source.read.get()
    })
    .await;
    cx.background_executor().timer(Duration::from_millis(200)).await;
    source.send("XdndDrop", [0, x11rb::CURRENT_TIME, 0, 0]);
    until(cx, "the drop of a copy", || {
        source.heard();
        target.drops.get() == 1 && source.finished.get() == Some(source.atom("XdndActionCopy"))
    })
    .await;
    assert!(target.copies.get(), "the drop asks for the copy the target makes");

    source.read.set(false);
    source.enter();
    source.moved("XdndActionCopy");
    until(cx, "the next drag", || source.told("XdndActionCopy") && source.read.get()).await;
    does(Some(FileDropAction::Move));
    until(cx, "a move", || source.told("XdndActionMove")).await;
    cx.background_executor().timer(Duration::from_millis(200)).await;
    source.send("XdndDrop", [0, x11rb::CURRENT_TIME, 0, 0]);
    until(cx, "the drop of a move", || {
        source.heard();
        target.drops.get() == 2 && source.finished.get() == Some(x11rb::NONE)
    })
    .await;
    assert!(!target.copies.get());

    // Each drag starts with what its own source asks, whatever the last one ended with.
    does(None);
    cx.background_executor().timer(Duration::from_millis(200)).await;
    for (action, copies) in [("XdndActionMove", false), ("XdndActionCopy", true), ("XdndActionMove", false)] {
        let before = target.drops.get();
        source.read.set(false);
        source.enter();
        source.moved(action);
        until(cx, "the files of the next drag", || source.told(action) && source.read.get()).await;
        cx.background_executor().timer(Duration::from_millis(200)).await;
        source.send("XdndDrop", [0, x11rb::CURRENT_TIME, 0, 0]);
        until(cx, "its drop", || {
            source.heard();
            target.drops.get() > before && source.finished.get().is_some()
        })
        .await;
        assert_eq!(target.released.get(), copies, "a source that shows {action}");
    }
}
