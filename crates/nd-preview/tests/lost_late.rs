//! A picture that keeps its helper busy and then ends it.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nd_components::ImageSource;
use nd_components::media::{DecodeRequest, ImageFit, ImagePipeline};

#[test]
fn a_picture_that_ends_its_helper_late_is_not_given_to_another() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("helper");
    // It says that it is ready, reads the start of its question and is gone three seconds later.
    let script = r#"#!/bin/sh
echo >> DIR/starts
printf '\300'
/usr/bin/head -c 1 > /dev/null
/usr/bin/sleep 3
"#;
    std::fs::write(&program, script.replace("DIR", dir.path().to_str().unwrap())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    nd_helper::set_program(program);
    let file = b"P6\n2 2\n255\nabcabcabcabc".to_vec();
    let request = DecodeRequest::at(ImageSource::bytes("late", file), 64., 64., 1., ImageFit::Cover);
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    ImagePipeline::global().load(request.clone(), move |r| drop(tx.send(r.map(|_| ()))));
    assert!(rx.recv_timeout(Duration::from_secs(60)).unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    // The one that gives up on it after a second, and the one that has the time.
    assert_eq!(std::fs::read_to_string(dir.path().join("starts")).unwrap().lines().count(), 2);
    let wait = ImagePipeline::global().retry_in(&request).unwrap();
    assert!(wait > Duration::from_secs(30), "{wait:?}");
}
