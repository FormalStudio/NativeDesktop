//! A poster where the app is told of its GStreamer plugins by the environment, as one from Nix is.
//! One test, since it changes the environment of its process.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use nd_preview::{Cancel, Data, poster};

#[test]
fn a_poster_takes_the_apps_plugins_and_leaves_the_users_registry_alone() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let line =
        "videotestsrc num-buffers=3 ! video/x-raw,width=64,height=64,framerate=3/1 ! jpegenc ! avimux ! filesink";
    let made = Command::new("gst-launch-1.0")
        .arg("-q")
        .args(line.split(' '))
        .arg(format!("location={}", at("a.avi").display()))
        .status();
    // The plugins that match the gst-launch on the path: a Nix shell names its own in the variable, and
    // the system's would be of another GStreamer.
    let named = std::env::var_os("GST_PLUGIN_SYSTEM_PATH_1_0");
    let named: Vec<_> = named.iter().flat_map(std::env::split_paths).filter(|folder| folder.is_dir()).collect();
    let system = ["/usr/lib/gstreamer-1.0", "/usr/lib/x86_64-linux-gnu/gstreamer-1.0", "/usr/lib64/gstreamer-1.0"];
    let system = system.into_iter().map(Path::new).find(|folder| folder.is_dir());
    let folders = if named.is_empty() { system.into_iter().map(Path::to_path_buf).collect() } else { named };
    if folders.is_empty() || !made.is_ok_and(|made| made.success()) {
        eprintln!("no GStreamer here");
        return;
    }
    // The same plugins in a place that only the variable tells of.
    std::fs::create_dir(at("plugins")).unwrap();
    for plugin in folders.iter().flat_map(|folder| std::fs::read_dir(folder).unwrap()) {
        let plugin = plugin.unwrap();
        let _ = std::os::unix::fs::symlink(plugin.path(), at("plugins").join(plugin.file_name()));
    }
    std::fs::write(at("user.bin"), "the user's").unwrap();
    // SAFETY: no other thread runs yet.
    unsafe {
        std::env::remove_var("ND_APP_DATA_DIR");
        std::env::set_var("XDG_CACHE_HOME", at("cache"));
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", at("plugins"));
        std::env::set_var("GST_REGISTRY", at("user.bin"));
    }
    nd_helper::set_program(env!("CARGO_BIN_EXE_nd-preview-helper"));
    let taken = poster(&Data::Path(at("a.avi")), Duration::ZERO, 64, &Cancel::default());
    assert_eq!(taken.map(|p| (p.width, p.height)), Ok((64, 64)));
    assert_eq!(std::fs::read(at("user.bin")).unwrap(), b"the user's");
    let own = nd_core::paths::app_cache_dir(&nd_core::paths::executable()).join("gstreamer.bin");
    let own = std::fs::read(own).unwrap();
    let plugins = at("plugins").display().to_string();
    assert!(own.windows(plugins.len()).any(|bytes| bytes == plugins.as_bytes()));
}
