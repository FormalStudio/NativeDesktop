//! Tier 3 test of a page's file chooser: `examples/browser` with Chromium in a private headless labwc,
//! where a click on a file input has to reach the desktop portal with what the page asks for.
//!
//! Needs `browser` built next to this test (`cargo build -p browser`) or `ND_BROWSER_BIN`.

#![cfg(target_os = "linux")]

mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::probe::Probe;
use ndshell::hyprland::PrivateBus;
use ndshell::labwc::Labwc;
use ndshell::wayland::VirtualInput;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

/// The name of each filter, and its patterns: 0 is a glob, 1 a MIME type.
type Filters = Vec<(String, Vec<(u32, String)>)>;

/// The input asks for the next kind of file each time it is clicked.
const PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>Files</title>
<input type=file style="position:fixed;inset:0;width:100%;height:100%">
<script>
const kinds = [".JpG", ".txt,application/pdf", "image/*", "image/png,*/*", "text/csv,text/yaml", ".md,application/yaml"];
let next = 0;
document.querySelector("input").addEventListener("click", e => e.target.accept = kinds[next++ % kinds.length]);
</script>"#;

/// The user of this portal cancels every dialog.
struct Portal(Arc<Mutex<Vec<Filters>>>);

#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl Portal {
    async fn open_file(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        _parent: String,
        _title: String,
        mut options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let failed = |e: String| zbus::fdo::Error::Failed(e);
        let filters = options.remove("filters").map(Filters::try_from).transpose();
        self.0.lock().unwrap().push(filters.map_err(|e| failed(e.to_string()))?.unwrap_or_default());
        let sender = header.sender().map(|s| s.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
        let token = options.remove("handle_token").and_then(|token| String::try_from(token).ok()).unwrap_or_default();
        let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let answer = (1u32, HashMap::<&str, Value<'_>>::new());
        conn.emit_signal(None::<()>, path.as_str(), "org.freedesktop.portal.Request", "Response", &answer)
            .await
            .map_err(|e| failed(e.to_string()))?;
        OwnedObjectPath::try_from(path).map_err(|e| failed(e.to_string()))
    }
}

/// `examples/browser`, built into the same target dir as this test.
fn browser_bin() -> PathBuf {
    if let Some(bin) = std::env::var_os("ND_BROWSER_BIN") {
        return bin.into();
    }
    let exe = std::env::current_exe().unwrap();
    let bin = exe.parent().and_then(|deps| deps.parent()).unwrap().join("browser");
    assert!(bin.exists(), "build browser first (cargo build -p browser); looked at {bin:?}");
    bin
}

#[test]
fn real_page_says_which_files_its_chooser_shows_cef() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("page.html");
    std::fs::write(&page, PAGE).unwrap();
    let bus = PrivateBus::bare(dir.path()).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let _portal = zbus::blocking::connection::Builder::address(bus.address())
        .and_then(|b| b.name("org.freedesktop.portal.Desktop"))
        .and_then(|b| b.serve_at("/org/freedesktop/portal/desktop", Portal(asked.clone())))
        .and_then(|b| b.build())
        .unwrap_or_else(|e| panic!("the portal: {e}"));
    let labwc = Labwc::start().expect("headless labwc");
    let mut command = labwc.command(browser_bin());
    command.env("DBUS_SESSION_BUS_ADDRESS", bus.address());
    let url = format!("file://{}", page.display());
    let env = [("BROWSER_URL", url.as_str()), ("ND_WEBVIEW_ENGINE", "cef"), ("ND_CEF_STYLE", "alloy")];
    let mut probe = Probe::launch(command, &env);
    let mut input = VirtualInput::connect_socket(&labwc.wayland_socket(), (1280, 720)).expect("a pointer");

    let every = |of: &Filters| of.is_empty();
    let has = |of: &Filters, all: &[(u32, &str)]| {
        let [(name, shown), (other, rest)] = &of[..] else { return false };
        assert_eq!((name.as_str(), other.as_str()), ("Supported Files", "All Files"));
        assert_eq!(rest[..], [(0, "*".to_owned())]);
        all.iter().all(|(kind, pattern)| shown.iter().any(|(k, p)| k == kind && p == pattern))
    };
    let picture = (0, "*.[jJ][pP][gG]");
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        let asked = asked.lock().unwrap().clone();
        let one = |all: &[(u32, &str)]| asked.iter().any(|of| has(of, all) && of[0].1.len() == all.len());
        if one(&[picture])
            && one(&[(0, "*.[tT][xX][tT]"), (0, "*.[pP][dD][fF]"), (1, "application/pdf")])
            && asked.iter().any(|of| has(of, &[picture, (0, "*.[pP][nN][gG]"), (1, "image/*")]))
            && one(&[(0, "*.[cC][sS][vV]"), (1, "text/yaml")])
            // Chromium keeps to itself that it knows no extension for a type.
            && one(&[(0, "*.[mM][dD]")])
            && asked.iter().any(every)
        {
            break;
        }
        let exited = probe.child.try_wait().unwrap();
        assert!(exited.is_none() && Instant::now() < end, "{exited:?}, asked for {asked:?}:\n{}", probe.log());
        input.click(785., 405.).unwrap();
        std::thread::sleep(Duration::from_millis(700));
    }
    let _ = probe.child.kill();
    let _ = probe.child.wait();
}
