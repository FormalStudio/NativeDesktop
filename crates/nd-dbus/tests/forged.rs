//! Answers and signals of a stranger, which come before the real ones.
#![cfg(target_os = "linux")]

mod forging_bus;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use forging_bus::{APP, BUS, ForgingBus, NO_OWNER, STRANGER, bus_answers, member, refuses, returns, signal};
use futures_executor::block_on;
use nd_dbus::{Heard, RequestToken, Service, ask, is_there, listen, owner, portal_request};
use zbus::Connection;
use zbus::message::Message;
use zbus::zvariant::Value;

const NAME: &str = "org.example.Service";
const OWNER: &str = ":1.50";
const SERVICE: Service = Service { name: NAME, path: "/a", interface: "org.example.Service" };

fn connect(script: impl Fn(&Message) -> Vec<Message> + Send + Sync + 'static) -> Connection {
    let dir = tempfile::tempdir().unwrap();
    let bus = ForgingBus::start(dir.path(), script);
    let conn = zbus::connection::Builder::address(bus.address.as_str()).unwrap();
    block_on(conn.method_timeout(Duration::from_secs(5)).build()).unwrap()
}

/// The stranger's answers to one call, a return and an error.
fn forged(call: &Message, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> Vec<Message> {
    if member(call) == "Hello" {
        return Vec::new();
    }
    vec![returns(call, STRANGER, body), refuses(call, STRANGER, NO_OWNER)]
}

#[test]
fn only_the_bus_says_who_has_a_name() {
    let conn = connect(|call| {
        let mut messages = forged(call, &STRANGER);
        messages.extend(bus_answers(call, &[(NAME, OWNER)]));
        messages
    });
    assert_eq!(block_on(owner(&conn, NAME)).unwrap().as_deref(), Some(OWNER));
    assert_eq!(block_on(owner(&conn, "org.example.Nobody")).unwrap(), None);
    assert!(block_on(is_there(&conn, NAME)).unwrap());

    let conn = connect(|call| {
        let mut messages = if member(call) == "ListActivatableNames" {
            forged(call, &vec!["org.example.Nobody"])
        } else {
            forged(call, &STRANGER)
        };
        messages.extend(bus_answers(call, &[]));
        messages
    });
    assert!(!block_on(is_there(&conn, "org.example.Nobody")).unwrap());
}

#[test]
fn only_who_has_the_name_answers_for_it() {
    let started = AtomicBool::new(false);
    let conn = connect(move |call| {
        let mut messages = forged(call, &"forged");
        match member(call).as_str() {
            "StartServiceByName" => {
                started.store(true, Ordering::SeqCst);
                messages.push(returns(call, BUS, &1u32));
            }
            "Refuse" => messages.push(refuses(call, OWNER, "org.example.No")),
            "Greet" => messages.push(returns(call, OWNER, &"real")),
            _ if started.load(Ordering::SeqCst) => messages.extend(bus_answers(call, &[(NAME, OWNER)])),
            _ => messages.extend(bus_answers(call, &[])),
        }
        messages
    });
    let answer = block_on(SERVICE.call(&conn, "Greet", &())).unwrap();
    assert_eq!(answer.body().deserialize::<String>().unwrap(), "real");
    let refused = block_on(SERVICE.call(&conn, "Refuse", &()));
    assert!(matches!(refused, Err(zbus::Error::MethodError(name, ..)) if name == "org.example.No"));
}

#[test]
fn a_call_only_a_stranger_answers_runs_out() {
    let dir = tempfile::tempdir().unwrap();
    let bus = ForgingBus::start(dir.path(), |call| match member(call).as_str() {
        "Hello" => bus_answers(call, &[]).into_iter().collect(),
        _ => forged(call, &STRANGER),
    });
    let conn = zbus::connection::Builder::address(bus.address.as_str()).unwrap();
    let conn = block_on(conn.method_timeout(Duration::from_millis(200)).build()).unwrap();
    let late = block_on(ask(&conn, "GetNameOwner", &NAME)).unwrap_err();
    assert!(matches!(&late, zbus::Error::InputOutput(e) if e.kind() == std::io::ErrorKind::TimedOut), "{late}");
}

#[test]
fn a_listener_hears_the_owners_alone() {
    let ping = |from: &str, n: u32| signal(from, "/a", "org.example.Service", "Ping", &n);
    let change = |from: &str, old: &str, new: &str| {
        signal(from, "/org/freedesktop/DBus", BUS, "NameOwnerChanged", &(NAME, old, new))
    };
    let conn = connect(move |call| {
        let mut messages = forged(call, &STRANGER);
        messages.extend(bus_answers(call, &[(NAME, OWNER)]));
        if member(call) == "GetId" {
            messages.extend([ping(STRANGER, 1), change(STRANGER, OWNER, STRANGER), ping(STRANGER, 2)]);
            messages.extend([ping(OWNER, 3), change(BUS, OWNER, ""), ping(OWNER, 4)]);
        }
        messages
    });
    let mut listener = block_on(listen(&conn, &[NAME], &[])).unwrap();
    assert!(listener.runs(NAME));
    block_on(ask(&conn, "GetId", &())).unwrap();
    let heard = block_on(listener.next()).unwrap();
    let (message, name) = heard.signal(NAME, "org.example.Service").expect("the owner's signal");
    assert_eq!((message.body().deserialize::<u32>().unwrap(), name.as_str()), (3, "Ping"));
    let gone = block_on(listener.next()).unwrap();
    assert!(matches!(&gone, Heard::Owner { name: NAME, old: Some(old), new: None } if old == OWNER), "{gone:?}");
    assert!(!listener.runs(NAME));
}

#[test]
fn only_the_portal_says_what_the_user_chose() {
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    let (token, other) = (RequestToken::new(), RequestToken::new());
    assert_ne!(token.as_str(), other.as_str());
    let path = format!("/org/freedesktop/portal/desktop/request/{}/{}", APP[1..].replace('.', "_"), token.as_str());
    let conn = connect(move |call| {
        let mut messages = forged(call, &STRANGER);
        messages.extend(bus_answers(call, &[(PORTAL, OWNER)]));
        if member(call) == "Choose" {
            let response = |from: &str, token: u32| {
                let results = HashMap::from([("token", Value::from(token))]);
                signal(from, &path, "org.freedesktop.portal.Request", "Response", &(0u32, results))
            };
            messages.push(response(STRANGER, 666));
            messages.push(returns(call, OWNER, &zbus::zvariant::ObjectPath::try_from(path.as_str()).unwrap()));
            messages.push(response(OWNER, 7));
        }
        messages
    });
    let results = block_on(portal_request(&conn, "org.freedesktop.portal.Test", "Choose", &token, &())).unwrap();
    assert_eq!(u32::try_from(&results.expect("not cancelled")["token"]).unwrap(), 7);
}
