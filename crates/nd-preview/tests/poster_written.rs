//! Posters of a film that is written while they are taken. The helper is started through a script that
//! does the writing, which only a process of its own can be told to.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use nd_preview::{Cancel, Data, FileStamp, FileState, Trouble, poster};

fn film(to: &Path, color: &str) -> Option<Vec<u8>> {
    let line = format!(
        "videotestsrc pattern={color} num-buffers=6 ! video/x-raw,width=160,height=96,framerate=12/1 ! vp8enc ! \
         webmmux ! filesink location={}",
        to.display()
    );
    let made = Command::new("gst-launch-1.0").arg("-q").args(line.split_whitespace()).output();
    made.is_ok_and(|made| made.status.success()).then(|| std::fs::read(to).unwrap())
}

/// Has the helper started by a script that does `first` before it.
fn helper(dir: &Path, first: &str) {
    let script = dir.join("helper");
    let helper = env!("CARGO_BIN_EXE_nd-preview-helper");
    std::fs::write(&script, format!("#!/bin/sh\ncd '{}'\n{first}\nexec '{helper}' \"$@\"\n", dir.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    nd_helper::set_program(script);
}

/// Ends the helpers that this process has, for the next poster to start one.
fn stop_helpers() {
    let children = |task: std::fs::DirEntry| std::fs::read_to_string(task.path().join("children")).ok();
    let tasks = std::fs::read_dir("/proc/self/task").unwrap().flatten();
    for helper in tasks.filter_map(children).collect::<String>().split_whitespace() {
        assert!(Command::new("kill").arg(helper).status().unwrap().success());
    }
}

#[test]
fn a_poster_is_of_no_more_than_was_allowed_and_of_the_film_that_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let (Some(red), Some(_)) = (film(&at("red"), "red"), film(&at("blue"), "blue")) else {
        eprintln!("no film is made here");
        return;
    };
    let take = |data: &Data| poster(data, Duration::ZERO, 80, &Cancel::default());

    // It is written over once the helper starts, and read again.
    std::fs::write(at("live"), &red).unwrap();
    helper(dir.path(), "[ -e once ] || { : > once; /bin/cat blue > live; }");
    let taken = take(&Data::Path(at("live"))).unwrap();
    assert!(at("once").exists() && taken.rgba[2] > 200 && taken.rgba[0] < 60, "{:?}", &taken.rgba[..4]);

    // The first 64 bytes are within the limit and no film. The rest comes as the helper starts.
    std::fs::write(at("grows"), "before").unwrap();
    let state = FileState { most: 64, ..FileState::now(at("grows")) };
    std::fs::write(at("grows"), &red[..64]).unwrap();
    std::fs::write(at("rest"), &red[64..]).unwrap();
    stop_helpers();
    // Who asks a helper that was killed hears that it ended, and only then a new one is started.
    while take(&Data::Path(at("red"))) != Err(Trouble::Ended) {
        stop_helpers();
    }
    helper(dir.path(), "[ -e grown ] || { : > grown; /bin/cat rest >> grows; }");
    let data = Data::File { path: at("grows"), state };
    assert_eq!(take(&data), Err(Trouble::Changed));
    assert!(at("grown").exists() && std::fs::read(at("grows")).unwrap() == red);
    let now = FileState { stamp: FileStamp::at(at("grows")), most: 64 };
    assert!(take(&Data::File { path: at("grows"), state: now }).is_ok(), "the state that was asked for");
}
