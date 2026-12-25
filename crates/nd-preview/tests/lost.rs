//! Pictures whose helper is lost before it answers, by nothing in the file.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
use std::time::Duration;

use nd_components::ImageSource;
use nd_components::media::{DecodeRequest, ImageFit, ImagePipeline};

#[test]
fn a_chat_of_pictures_shows_whole_though_helpers_are_lost() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("helper");
    // The first three are lost: one ends when it has said that it is ready, the others before.
    let script = r#"#!/bin/sh
echo >> DIR/starts
case $(/usr/bin/wc -l < DIR/starts) in
1|3) exit 1;;
2) printf '\300'; exit 1;;
esac
exec HELPER "$@"
"#;
    let script = script.replace("DIR", dir.path().to_str().unwrap());
    std::fs::write(&program, script.replace("HELPER", env!("CARGO_BIN_EXE_nd-preview-helper"))).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    nd_helper::set_program(program);
    let (tx, rx) = mpsc::channel();
    for i in 0..12u8 {
        let tx = tx.clone();
        let file = [b"P6\n2 2\n255\n".as_slice(), &[i; 12]].concat();
        let request = DecodeRequest::at(ImageSource::bytes(format!("p{i}"), file), 64., 64., 1., ImageFit::Cover);
        ImagePipeline::global().load(request, move |r| {
            let _ = tx.send((i, r.map(|d| d.frames[0].rgba[0])));
        });
    }
    let mut shown: Vec<_> = (0..12).map(|_| rx.recv_timeout(Duration::from_secs(30)).unwrap()).collect();
    shown.sort();
    assert_eq!(shown, (0..12).map(|i| (i, Ok(i))).collect::<Vec<_>>());
}
