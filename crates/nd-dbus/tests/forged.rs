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

/// A program that knows a request's token can answer in the portal's place, so none may be told from
/// the ones before it, nor from the process and the time.
#[test]
fn a_requests_token_says_nothing_of_the_next_one() {
    let tokens: Vec<u128> = std::iter::repeat_with(RequestToken::new)
        .take(64)
        .map(|token| {
            let digits = token.as_str().strip_prefix("nd_").expect("a token of ours");
            assert_eq!(digits.len(), 32, "{digits}");
            u128::from_str_radix(digits, 16).expect("sixteen bytes in hex")
        })
        .collect();
    // Each bit is set in about half of random ones: all alike in 64 of them is one chance in 2^56.
    let (set, clear) = tokens.iter().fold((0, 0), |(set, clear), token| (set | token, clear | !token));
    assert_eq!((set, clear), (u128::MAX, u128::MAX), "a part of every token is the same");
    // A counter hidden in any part of them has the same step each time.
    let steps: std::collections::HashSet<_> = tokens.windows(2).map(|two| two[1].wrapping_sub(two[0])).collect();
    assert_eq!(steps.len(), 63);
}

#[test]
fn only_the_portal_says_what_the_user_chose() {
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    let token = RequestToken::new();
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

/// The portal answers 1 when the user closed the dialog, and 2 when it could not ask at all.
#[test]
fn a_portal_that_could_not_ask_is_no_user_who_cancelled() {
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    let answer = |code: u32| {
        let token = RequestToken::new();
        let path = format!("/org/freedesktop/portal/desktop/request/{}/{}", APP[1..].replace('.', "_"), token.as_str());
        let conn = connect(move |call| {
            let mut messages: Vec<Message> = bus_answers(call, &[(PORTAL, OWNER)]).into_iter().collect();
            if member(call) == "Choose" {
                let none: HashMap<&str, Value<'_>> = HashMap::new();
                messages.push(returns(call, OWNER, &zbus::zvariant::ObjectPath::try_from(path.as_str()).unwrap()));
                messages.push(signal(OWNER, &path, "org.freedesktop.portal.Request", "Response", &(code, none)));
            }
            messages
        });
        block_on(portal_request(&conn, "org.freedesktop.portal.Test", "Choose", &token, &()))
    };
    assert!(matches!(answer(1), Ok(None)));
    assert!(answer(2).is_err());
}
