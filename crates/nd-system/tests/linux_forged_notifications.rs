//! Notifications and live activities on a bus where a stranger answers every call first, and claims
//! clicks. One test, since the native backend and the bus address are the process's.

#![cfg(target_os = "linux")]

#[path = "../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use forging_bus::{ForgingBus, STRANGER, bus_answers, member, returns, signal, wants_answer};
use futures_executor::block_on;
use nd_system::{
    Activity, ActivityEnd, ActivityId, ActivityKind, ActivityReach, Events, Notification, NotificationId, System,
    SystemEvent,
};
use zbus::message::Message;
use zbus::zvariant::{ObjectPath, Structure};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const JOBS: &str = "org.kde.JobViewServer";
const SERVER: &str = ":1.50";
/// The notification's id, and the one that the stranger gives.
const ID: u32 = 80;
const FORGED: u32 = 66;

fn clicked(from: &str, id: u32, action: &str) -> Message {
    signal(from, "/org/freedesktop/Notifications", NOTIFICATIONS, "ActionInvoked", &(id, action))
}

fn next_event(events: &mut Events) -> SystemEvent {
    let started = Instant::now();
    loop {
        if let Some(event) = events.try_next() {
            return event;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "no event");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the stranger answers for the bus, and a server with live activities or none.
fn notifies(live: bool) -> impl Fn(&Message) -> Vec<Message> {
    move |call| match member(call).as_str() {
        "GetNameOwner" => {
            let owner = bus_answers(call, &[(NOTIFICATIONS, SERVER)]).unwrap();
            vec![returns(call, STRANGER, &STRANGER), owner]
        }
        "GetCapabilities" => {
            let real = if live { vec!["body", "x-dwerg-live-1"] } else { vec!["body"] };
            vec![returns(call, STRANGER, &vec!["body-markup"]), returns(call, SERVER, &real)]
        }
        "Notify" => vec![
            returns(call, STRANGER, &FORGED),
            clicked(STRANGER, FORGED, "forged"),
            returns(call, SERVER, &ID),
            clicked(STRANGER, ID, "forged"),
            clicked(SERVER, ID, "real"),
        ],
        _ => bus_answers(call, &[(NOTIFICATIONS, SERVER)]).into_iter().collect(),
    }
}

#[test]
fn a_stranger_that_answers_for_a_server_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let bus = ForgingBus::start(dir.path(), notifies(false));
    // SAFETY: the bus's thread reads no environment, and no other runs yet.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address) };
    let sys = System::native();
    let (mut events, activities) = (sys.events(), sys.activities());

    let id = block_on(sys.notifications().show(Notification::new("Hello").body("there"))).unwrap();
    let click = |id: NotificationId| SystemEvent::NotificationClicked { id, action: Some("real".into()), data: None };
    assert_eq!(next_event(&mut events), click(id));

    bus.restart(notifies(true));
    let copy = || Activity::new("a", ActivityKind::Task, "Copying");
    assert_eq!(block_on(activities.reach()).unwrap(), ActivityReach::Live);
    block_on(activities.set(copy())).unwrap();
    let action = |name: &str| SystemEvent::Activity { id: ActivityId("a".into()), action: Some(name.into()) };
    assert_eq!(next_event(&mut events), action("real"));

    // Plasma's jobs, under the path that Plasma gave.
    let updated: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = updated.clone();
    bus.restart(move |call| {
        let path = |path| ObjectPath::try_from(path).unwrap();
        match member(call).as_str() {
            "GetNameOwner" => {
                vec![returns(call, STRANGER, &STRANGER), bus_answers(call, &[(JOBS, SERVER)]).unwrap()]
            }
            "requestView" => {
                vec![returns(call, STRANGER, &path("/forged")), returns(call, SERVER, &path("/real"))]
            }
            "update" => {
                assert!(!wants_answer(call));
                log.lock().unwrap().push(call.header().path().unwrap().to_string());
                let cancel = |from| signal(from, "/real", "org.kde.JobViewV3", "cancelRequested", &());
                let pause = signal(STRANGER, "/real", "org.kde.JobViewV3", "suspendRequested", &());
                vec![pause, cancel(SERVER)]
            }
            _ => bus_answers(call, &[(JOBS, SERVER)]).into_iter().collect(),
        }
    });
    let started = Instant::now();
    while block_on(activities.reach()).unwrap() != ActivityReach::Progress {
        assert!(started.elapsed() < Duration::from_secs(10), "no jobs");
    }
    block_on(activities.set(copy())).unwrap();
    assert_eq!(next_event(&mut events), action("cancel"));
    assert_eq!(updated.lock().unwrap()[0], "/real");
    block_on(activities.end(ActivityId("a".into()), ActivityEnd::Cancelled)).unwrap();

    // A server that reads markup gets every body escaped, and one that does not gets it as it is.
    let raw = "<a href='http://x'>file</a> & co";
    let escaped = "&lt;a href='http://x'&gt;file&lt;/a&gt; &amp; co";
    for (capability, expected) in [("body-markup", escaped), ("body", raw)] {
        let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
        let (log, answers) = (bodies.clone(), notifies(true));
        bus.restart(move |call| match member(call).as_str() {
            "GetCapabilities" => vec![returns(call, SERVER, &vec![capability, "x-dwerg-live-1"])],
            "Notify" => {
                let body = call.body();
                let body: Structure = body.deserialize().unwrap();
                log.lock().unwrap().push(String::try_from(body.fields()[4].try_clone().unwrap()).unwrap());
                answers(call)
            }
            _ => answers(call),
        });
        let started = Instant::now();
        // The question is what connects it again.
        while block_on(activities.reach()).unwrap() != ActivityReach::Live || bus.connected() == 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "no live activities");
        }
        block_on(activities.set(Activity { detail: Some(raw.into()), ..copy() })).unwrap();
        block_on(activities.end(ActivityId("a".into()), ActivityEnd::Done(Notification::new("Copied").body(raw))))
            .unwrap();
        block_on(sys.notifications().show(Notification::new("Hello").body(raw))).unwrap();
        assert_eq!(*bodies.lock().unwrap(), [expected; 3], "{capability}: an activity, its end and a notification");
    }
}
