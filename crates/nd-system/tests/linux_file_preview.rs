//! Tier 2 on Linux: the client of the desktop's file preview over a session bus of the test's own,
//! with a scripted viewer and a stranger beside it. One test, since the client and the bus address are
//! the process's.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use nd_system::file_preview::{Event, Request, available, close, show};
use ndshell::hyprland::PrivateBus;
use zbus::blocking::{Connection, connection};
use zbus::message::{Message, Type};
use zbus::names::UniqueName;
use zbus::object_server::ResponseDispatchNotifier;
use zbus::zvariant::OwnedValue;

const NAME: &str = "org.dwerg.FilePreview";
const PATH: &str = "/org/dwerg/FilePreview";
const INTERFACE: &str = "org.dwerg.FilePreview1";

#[derive(Debug)]
enum Call {
    Show { sender: String, uris: Vec<String>, index: u32, parent: String, options: HashMap<String, OwnedValue> },
    Close { sender: String },
}

/// A call and whether its answer is out: a signal sent before that is about the files before.
type Received = (Call, Arc<AtomicBool>);

#[derive(Clone, Default)]
struct Viewer {
    calls: Arc<Mutex<Vec<Received>>>,
    refuses: Arc<Mutex<bool>>,
    takes: Arc<Mutex<Duration>>,
    /// The number of the call it was asked with last.
    asked: Arc<AtomicU32>,
}

#[zbus::interface(name = "org.dwerg.FilePreview1")]
impl Viewer {
    fn show(
        &self,
        uris: Vec<String>,
        index: u32,
        parent: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<ResponseDispatchNotifier<()>> {
        self.asked.store(header.primary().serial_num().get(), Ordering::SeqCst);
        std::thread::sleep(*self.takes.lock().unwrap());
        if *self.refuses.lock().unwrap() {
            return Err(zbus::fdo::Error::InvalidArgs("not these".into()));
        }
        let sender = header.sender().unwrap().to_string();
        let answered = Arc::new(AtomicBool::new(false));
        let call = Call::Show { sender, uris, index, parent, options };
        self.calls.lock().unwrap().push((call, answered.clone()));
        let (answer, is_out) = ResponseDispatchNotifier::new(());
        std::thread::spawn(move || {
            futures_executor::block_on(is_out);
            answered.store(true, Ordering::SeqCst);
        });
        Ok(answer)
    }

    fn close(&self, #[zbus(header)] header: zbus::message::Header<'_>) {
        let call = Call::Close { sender: header.sender().unwrap().to_string() };
        self.calls.lock().unwrap().push((call, Arc::new(AtomicBool::new(true))));
    }
}

impl Viewer {
    fn serve(&self) -> Connection {
        connection::Builder::session()
            .and_then(|b| b.serve_at(PATH, self.clone()))
            .and_then(|b| b.name(NAME))
            .and_then(|b| b.allow_name_replacements(true).replace_existing_names(true).build())
            .unwrap()
    }

    fn next(&self) -> Call {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut calls = self.calls.lock().unwrap();
            if calls.first().is_some_and(|(_, answered)| answered.load(Ordering::SeqCst)) {
                return calls.remove(0).0;
            }
            drop(calls);
            assert!(Instant::now() < deadline, "the viewer was not called");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The caller of the next `Show`, whose files are `count` from the one ending in `first`.
    fn shown(&self, count: usize, first: &str, at: u32) -> String {
        match self.next() {
            Call::Show { sender, uris, index, .. } => {
                assert_eq!((uris.len(), index), (count, at));
                assert!(uris[0].ends_with(first), "{}", uris[0]);
                sender
            }
            other => panic!("{other:?}"),
        }
    }
}

fn files(count: usize) -> Vec<PathBuf> {
    (0..count).map(|i| format!("/tmp/{i} \u{fc}.png").into()).collect()
}

fn ask(request: Request) -> mpsc::Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    show(request, move |event| _ = tx.send(event));
    rx
}

fn heard(events: &mpsc::Receiver<Event>) -> Event {
    events.recv_timeout(Duration::from_secs(10)).expect("an event")
}

/// Sends the app messages from a connection of its own until dropped.
struct Forger {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Forger {
    fn start(app: &str, messages: impl Fn(UniqueName<'static>) -> Vec<Message> + Send + 'static) -> Self {
        let (stop, app) = (Arc::new(AtomicBool::new(false)), UniqueName::try_from(app.to_owned()).unwrap());
        let (stops, (ready, started)) = (stop.clone(), mpsc::channel());
        let thread = std::thread::spawn(move || {
            let stranger = Connection::session().unwrap();
            let bus = zbus::blocking::fdo::DBusProxy::new(&stranger).unwrap();
            while !stops.load(Ordering::SeqCst) {
                for message in messages(app.clone()) {
                    stranger.send(&message).unwrap();
                }
                // The bus has passed on all of those once it answers.
                bus.get_id().unwrap();
                let _ = ready.send(());
            }
        });
        started.recv().unwrap();
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for Forger {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap();
    }
}

/// An answer to the call with that serial, of the type given, from whoever sends it.
fn answer(kind: Type, serial: NonZeroU32, to: UniqueName<'static>) -> Message {
    // The builder makes answers only to a message it is given.
    let call = Message::method_call(PATH, "Show").unwrap().sender(to).unwrap().serial(serial).build(&()).unwrap();
    match kind {
        Type::Error => Message::error(&call.header(), "org.example.No").unwrap().build(&"no").unwrap(),
        _ => Message::method_return(&call.header()).unwrap().build(&()).unwrap(),
    }
}

/// Long enough for what must not arrive.
fn hears_nothing(events: &mpsc::Receiver<Event>) {
    assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn files_go_to_the_desktops_viewer_and_only_it_is_heard() {
    let dir = tempfile::tempdir().unwrap();
    let address = format!("unix:path={}", dir.path().join("bus").display());
    // SAFETY: no thread of this test runs yet, and the other test reads no environment.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
    let two = || Request { files: files(2), ..Default::default() };

    // No bus, then a bus without a viewer.
    assert!(!available());
    assert_eq!(heard(&ask(two())), Event::NoViewer);
    let _daemon = PrivateBus::bare(dir.path()).unwrap();
    assert!(!available());
    assert_eq!(heard(&ask(two())), Event::NoViewer);
    // Its answer comes after the `Close` that follows an error, which the viewer below must not get.
    assert!(!available());

    let viewer = Viewer::default();
    let server = viewer.serve();
    assert!(available());
    let events = ask(Request {
        files: files(3),
        index: 1,
        parent: Some("wayland:abc".into()),
        activation_token: Some("token".into()),
    });
    let Call::Show { sender: app, uris, index, parent, options } = viewer.next() else { panic!("not a Show") };
    assert_eq!((index, parent.as_str()), (1, "wayland:abc"));
    assert_eq!(uris, ["file:///tmp/0%20%C3%BC.png", "file:///tmp/1%20%C3%BC.png", "file:///tmp/2%20%C3%BC.png"]);
    assert_eq!(String::try_from(options["activation-token"].try_clone().unwrap()).unwrap(), "token");
    assert!(bool::try_from(&options["keep-open"]).unwrap());

    // Only the viewer counts, and only an index that exists.
    let signal = |from: &Connection, to: Option<&str>, name: &str, index: u32| match name {
        "Moved" => from.emit_signal(to, PATH, INTERFACE, name, &index).unwrap(),
        _ => from.emit_signal(to, PATH, INTERFACE, name, &"user").unwrap(),
    };
    let stranger = Connection::session().unwrap();
    signal(&stranger, Some(&app), "Moved", 0);
    signal(&stranger, Some(&app), "Closed", 0);
    let forged = (NAME, server.unique_name().unwrap().as_str(), "");
    stranger
        .emit_signal(Some(app.as_str()), "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged", &forged)
        .unwrap();
    signal(&server, Some(&app), "Moved", 3);
    hears_nothing(&events);
    signal(&server, Some(&app), "Moved", 2);
    assert_eq!(heard(&events), Event::Moved(2));

    // New files take the place of the old, whose listener hears no more.
    let next = ask(two());
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    signal(&server, Some(&app), "Moved", 1);
    assert_eq!(heard(&next), Event::Moved(1));
    hears_nothing(&events);
    signal(&server, Some(&app), "Closed", 0);
    assert_eq!(heard(&next), Event::Closed);
    signal(&server, Some(&app), "Moved", 0);
    hears_nothing(&next);
    // It is not the app's any more, so there is nothing to close.
    close();

    // The app closes it, also before the viewer has answered.
    let events = ask(two());
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    signal(&server, Some(&app), "Moved", 1);
    assert_eq!(heard(&events), Event::Moved(1));
    close();
    assert!(matches!(viewer.next(), Call::Close { sender } if sender == app));
    *viewer.takes.lock().unwrap() = Duration::from_millis(300);
    let events = ask(two());
    close();
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    assert!(matches!(viewer.next(), Call::Close { sender } if sender == app));
    hears_nothing(&events);
    *viewer.takes.lock().unwrap() = Duration::ZERO;

    // Of very many files the viewer gets those around the one to show.
    let events = ask(Request { files: files(25_000), index: 12_345, ..Default::default() });
    viewer.shown(10_000, "/7345%20%C3%BC.png", 5_000);
    signal(&server, Some(&app), "Moved", 5_001);
    assert_eq!(heard(&events), Event::Moved(12_346));

    // One that refuses is none, and closes what it showed before.
    *viewer.refuses.lock().unwrap() = true;
    assert_eq!(heard(&ask(two())), Event::NoViewer);
    assert!(matches!(viewer.next(), Call::Close { .. }));
    *viewer.refuses.lock().unwrap() = false;

    // One that dies takes the preview with it, and the next call finds the new one.
    let events = ask(two());
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    drop(server);
    assert_eq!(heard(&events), Event::Closed);
    let server = viewer.serve();
    let events = ask(two());
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    hears_nothing(&events);

    // Nobody but the viewer answers for it.
    *viewer.takes.lock().unwrap() = Duration::from_millis(300);
    for kind in [Type::MethodReturn, Type::Error] {
        // It knows the number of the call, and goes on as the viewer does whose answer was taken.
        let asked = viewer.asked.clone();
        let forger = Forger::start(&app, move |to| {
            let Some(serial) = NonZeroU32::new(asked.load(Ordering::SeqCst)) else { return Vec::new() };
            let moved = Message::signal(PATH, INTERFACE, "Moved").unwrap().destination(to.clone()).unwrap();
            vec![answer(kind, serial, to), moved.build(&1u32).unwrap()]
        });
        let events = ask(two());
        viewer.shown(2, "/0%20%C3%BC.png", 0);
        hears_nothing(&events);
        drop(forger);
        signal(&server, Some(&app), "Moved", 1);
        assert_eq!(heard(&events), Event::Moved(1), "{kind:?}");
    }
    *viewer.takes.lock().unwrap() = Duration::ZERO;

    // Messages nobody asked for keep nothing back, while they come and after. Each round brings many
    // times what a stream holds, and ends once the client has read them: without that bound the bus
    // would queue ever more for a client that reads slower than the stranger writes.
    let batches = Arc::new(AtomicU32::new(0));
    let left = batches.clone();
    let junk = move |to: UniqueName<'static>| {
        if left.load(Ordering::SeqCst) == 0 {
            return Vec::new();
        }
        left.fetch_sub(1, Ordering::SeqCst);
        let one = Message::signal("/a", "a.b", "C").unwrap().destination(to).unwrap().build(&()).unwrap();
        vec![one; 200]
    };
    let flood = Forger::start(&app, junk);
    // `available` gives up after a second, which a busy machine can take for one answer.
    let soon_available = || {
        let started = Instant::now();
        while !available() {
            assert!(started.elapsed() < Duration::from_secs(10), "the client is stuck");
        }
    };
    for _ in 0..20 {
        batches.store(5, Ordering::SeqCst);
        soon_available();
        let events = ask(two());
        viewer.shown(2, "/0%20%C3%BC.png", 0);
        signal(&server, Some(&app), "Moved", 1);
        assert_eq!(heard(&events), Event::Moved(1));
        while batches.load(Ordering::SeqCst) > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    drop(flood);
    soon_available();

    // One that hangs is none, and what it opens in the end is closed.
    *viewer.takes.lock().unwrap() = Duration::from_secs(8);
    let events = ask(two());
    assert_eq!(heard(&events), Event::NoViewer);
    *viewer.takes.lock().unwrap() = Duration::ZERO;
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    assert!(matches!(viewer.next(), Call::Close { sender } if sender == app));
    hears_nothing(&events);

    // One that loses the name while it takes the files opens them all the same, and is told to close.
    *viewer.takes.lock().unwrap() = Duration::from_secs(1);
    viewer.asked.store(0, Ordering::SeqCst);
    let events = ask(two());
    let started = Instant::now();
    while viewer.asked.load(Ordering::SeqCst) == 0 {
        assert!(started.elapsed() < Duration::from_secs(10), "the viewer was not asked");
        std::thread::sleep(Duration::from_millis(5));
    }
    let successor = Viewer::default();
    let taken_over = successor.serve();
    viewer.shown(2, "/0%20%C3%BC.png", 0);
    assert!(matches!(viewer.next(), Call::Close { sender } if sender == app));
    assert_eq!(heard(&events), Event::NoViewer);

    // So is one that loses it while it shows them.
    let events = ask(two());
    successor.shown(2, "/0%20%C3%BC.png", 0);
    signal(&taken_over, Some(&app), "Moved", 1);
    assert_eq!(heard(&events), Event::Moved(1));
    let _last = Viewer::default().serve();
    assert_eq!(heard(&events), Event::Closed);
    assert!(matches!(successor.next(), Call::Close { sender } if sender == app));
}

#[test]
fn a_request_does_not_print_its_token() {
    let request = Request { activation_token: Some("secret".into()), ..Default::default() };
    assert!(!format!("{request:?}").contains("secret"));
}
