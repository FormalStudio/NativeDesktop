//! The client of the desktop's file preview on a bus where a stranger answers every call first. One
//! test, since the client and the bus address are the process's.

#![cfg(target_os = "linux")]

#[path = "../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use forging_bus::{ForgingBus, NO_OWNER, STRANGER, bus_answers, member, refuses, returns, signal};
use nd_system::file_preview::{Event, Request, available, show};
use zbus::message::Message;

const NAME: &str = "org.dwerg.FilePreview";
const VIEWER: &str = ":1.50";

fn moved(from: &str, index: u32) -> Message {
    signal(from, "/org/dwerg/FilePreview", "org.dwerg.FilePreview1", "Moved", &index)
}

/// A bus with the viewer, which moves to its second file. The stranger says it is on the first.
fn with_viewer(forged: impl Fn(&Message) -> Option<Message>) -> impl Fn(&Message) -> Vec<Message> {
    move |call| match member(call).as_str() {
        "Show" => vec![
            returns(call, STRANGER, &()),
            moved(STRANGER, 0),
            returns(call, VIEWER, &()),
            moved(STRANGER, 0),
            moved(VIEWER, 1),
        ],
        _ => forged(call).into_iter().chain(bus_answers(call, &[(NAME, VIEWER)])).collect(),
    }
}

fn first_heard() -> Event {
    let (tx, rx) = mpsc::channel();
    let files = vec!["/tmp/0".into(), "/tmp/1".into()];
    show(Request { files, ..Default::default() }, move |event| _ = tx.send(event));
    rx.recv_timeout(Duration::from_secs(10)).expect("an event")
}

/// Waits until the client has left the bus as it was and found it again.
fn reconnects(bus: &ForgingBus) {
    let started = Instant::now();
    while bus.connected() == 0 {
        available();
        assert!(started.elapsed() < Duration::from_secs(10), "the client did not connect again");
    }
}

#[test]
fn a_stranger_that_answers_for_the_bus_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let race_owner = |call: &Message| (member(call) == "GetNameOwner").then(|| returns(call, STRANGER, &STRANGER));
    let race_error = |call: &Message| (member(call) == "GetNameOwner").then(|| refuses(call, STRANGER, NO_OWNER));
    let bus = ForgingBus::start(dir.path(), with_viewer(race_owner));
    // SAFETY: the bus's thread reads no environment, and no other runs yet.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address) };

    assert_eq!(first_heard(), Event::Moved(1), "the stranger said that it is the viewer");
    bus.restart(with_viewer(race_error));
    reconnects(&bus);
    assert_eq!(first_heard(), Event::Moved(1), "the stranger said that there is no viewer");

    // Whether there is one.
    let forge = |yes: bool, call: &Message| match (member(call).as_str(), yes) {
        ("GetNameOwner", true) => Some(returns(call, STRANGER, &STRANGER)),
        ("GetNameOwner", false) => Some(refuses(call, STRANGER, NO_OWNER)),
        ("NameHasOwner", _) => Some(returns(call, STRANGER, &yes)),
        ("ListActivatableNames", true) => Some(returns(call, STRANGER, &vec![NAME])),
        ("ListActivatableNames", false) => Some(returns(call, STRANGER, &Vec::<String>::new())),
        _ => None,
    };
    bus.restart(move |call| forge(true, call).into_iter().chain(bus_answers(call, &[])).collect());
    reconnects(&bus);
    assert!(!available(), "the stranger said that there is a viewer");
    bus.restart(with_viewer(move |call| forge(false, call)));
    reconnects(&bus);
    assert!(available(), "the stranger said that there is none");
}
