//! Showing a file in the file manager, on a bus where a stranger answers every call first. One test,
//! since the bus address and the path to programs are the process's.

#![cfg(target_os = "linux")]

#[path = "../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;

use std::os::unix::fs::PermissionsExt as _;
use std::sync::mpsc;
use std::time::Duration;

use forging_bus::{ForgingBus, STRANGER, bus_answers, member, refuses, returns};
use nd_system::System;
use zbus::message::Message;

const MANAGER: (&str, &str) = ("org.freedesktop.FileManager1", ":1.50");

#[test]
fn a_stranger_does_not_answer_for_the_file_manager() {
    let dir = tempfile::tempdir().unwrap();
    let opened = dir.path().join("opened");
    let program = dir.path().join("xdg-open");
    std::fs::write(&program, format!("#!/bin/sh\necho \"$1\" > {0}.part\nmv {0}.part {0}\n", opened.display()))
        .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, asked) = mpsc::channel();
    let bus = ForgingBus::start(dir.path(), move |call| match member(call).as_str() {
        "GetNameOwner" => vec![returns(call, STRANGER, &STRANGER), bus_answers(call, &[MANAGER]).unwrap()],
        "ShowItems" => {
            let _ = tx.send(call.header().destination().unwrap().to_string());
            vec![refuses(call, STRANGER, "org.example.Forged"), returns(call, MANAGER.1, &())]
        }
        _ => bus_answers(call, &[MANAGER]).into_iter().collect(),
    });
    let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap());
    // SAFETY: the bus's thread reads no environment, and no other runs yet.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address);
        std::env::set_var("PATH", path);
    }
    let file = dir.path().join("a");
    std::fs::write(&file, "").unwrap();
    let sys = System::native();
    sys.shell().reveal_path(&file).unwrap();
    assert_eq!(asked.recv_timeout(Duration::from_secs(10)).unwrap(), MANAGER.1);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!opened.exists(), "the stranger said that the file manager refused, so the folder opened as well");

    // Without a manager the folder opens, whatever a stranger says.
    bus.restart(|call: &Message| {
        let forged = (member(call) != "Hello").then(|| returns(call, STRANGER, &STRANGER));
        forged.into_iter().chain(bus_answers(call, &[])).collect()
    });
    sys.shell().reveal_path(&file).unwrap();
    let started = std::time::Instant::now();
    while !opened.exists() {
        assert!(started.elapsed() < Duration::from_secs(10), "the folder did not open");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(std::fs::read_to_string(opened).unwrap().trim(), dir.path().display().to_string());
}
