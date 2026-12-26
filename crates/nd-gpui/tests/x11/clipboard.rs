//! A paste of what another X11 client copied, on gpui-pre and on gpui-fast.
#![cfg(target_os = "linux")]

mod server;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use nd_gpui::gpui::{AsyncApp, ClipboardEntry, ClipboardItem};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
    SelectionRequestEvent, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

const URIS: &str = "text/uri-list";
const GNOME: &str = "x-special/gnome-copied-files";
const PNG: &str = "image/png";
const TEXT: &str = "UTF8_STRING";
const NOW: Duration = Duration::ZERO;

/// A type, its bytes, and how long the owner takes to hand them over.
type Kind = (&'static str, &'static [u8], Duration);

/// Another application copies. It answers one request at a time.
fn copy(kinds: &[Kind]) {
    let kinds = kinds.to_vec();
    let (tell, copied) = mpsc::channel();
    std::thread::spawn(move || {
        let (x, screen) = x11rb::connect(None).expect("an X server");
        let own = x.generate_id().unwrap();
        let root = x.setup().roots[screen].root;
        x.create_window(0, own, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
        let atom = |name: &str| x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
        let offered: Vec<_> = kinds.iter().map(|kind| atom(kind.0)).collect();
        let targets = atom("TARGETS");
        x.set_selection_owner(own, atom("CLIPBOARD"), x11rb::CURRENT_TIME).unwrap().check().unwrap();
        tell.send(()).unwrap();
        while let Ok(event) = x.wait_for_event() {
            let Event::SelectionRequest(SelectionRequestEvent { time, requestor, selection, target, property, .. }) =
                event
            else {
                continue;
            };
            let mut answer = property;
            if target == targets {
                x.change_property32(PropMode::REPLACE, requestor, property, AtomEnum::ATOM, &offered).unwrap();
            } else if let Some(index) = offered.iter().position(|offered| *offered == target) {
                let (_, bytes, after) = kinds[index];
                std::thread::sleep(after);
                x.change_property8(PropMode::REPLACE, requestor, property, target, bytes).unwrap();
            } else {
                answer = x11rb::NONE;
            }
            let notify = SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time,
                requestor,
                selection,
                target,
                property: answer,
            };
            x.send_event(false, requestor, EventMask::NO_EVENT, notify).unwrap();
            x.flush().unwrap();
        }
    });
    copied.recv().expect("the copy");
}

/// The kinds a read gave, the files with their paths.
fn kinds(item: Option<ClipboardItem>) -> Vec<String> {
    let entries = item.map(|item| item.entries).unwrap_or_default();
    let kind = |entry: ClipboardEntry| match entry {
        ClipboardEntry::String(text) => format!("text {}", text.text()),
        ClipboardEntry::Image(image) => format!("picture {}", image.bytes().len()),
        ClipboardEntry::ExternalPaths(files) => format!("files {:?}", files.paths()),
    };
    entries.into_iter().map(kind).collect()
}

async fn paste(cx: &AsyncApp) -> Vec<String> {
    kinds(cx.update(|cx| cx.read_from_clipboard_async()).await.expect("a clipboard"))
}

async fn read_all(cx: &AsyncApp) -> Vec<String> {
    kinds(cx.update(|cx| cx.read_all_from_clipboard_async()).await.expect("a clipboard"))
}

#[test]
fn a_read_gives_the_files_text_and_picture_of_one_copy() {
    server::app("a_read_gives_the_files_text_and_picture_of_one_copy", async |cx| {
        copy(&[(URIS, b"file:///tmp/a%0Ab\r\nfile:///tmp/a%0Ab\r\n", NOW), (TEXT, b"/tmp/a", NOW), (PNG, b"png", NOW)]);
        assert_eq!(paste(cx).await, [r#"files ["/tmp/a\nb"]"#, "picture 3"]);
        assert_eq!(read_all(cx).await, [r#"files ["/tmp/a\nb"]"#, "picture 3", "text /tmp/a"]);
        copy(&[(GNOME, b"cut\nfile:///tmp/c", NOW)]);
        assert_eq!(paste(cx).await, [r#"files ["/tmp/c"]"#]);
        copy(&[(TEXT, b"cells", NOW), (PNG, b"png", NOW)]);
        assert_eq!(read_all(cx).await, ["picture 3", "text cells"]);
        copy(&[(URIS, b"https://example.org/\r\n", NOW), (TEXT, b"a link", NOW)]);
        assert_eq!(paste(cx).await, ["text a link"]);
    });
}

#[test]
fn files_that_cannot_be_read_are_told_from_none() {
    server::app("files_that_cannot_be_read_are_told_from_none", async |cx| {
        copy(&[(URIS, b"", NOW)]);
        assert_eq!(paste(cx).await, ["files []"]);
        copy(&[(URIS, b"file:///tmp/a", Duration::from_secs(20))]);
        let start = Instant::now();
        assert_eq!(paste(cx).await, ["files []"]);
        assert!(start.elapsed() < Duration::from_secs(12), "{:?}", start.elapsed());
    });
}

#[test]
fn a_copy_made_during_a_read_is_not_part_of_it() {
    server::app("a_copy_made_during_a_read_is_not_part_of_it", async |cx| {
        copy(&[(URIS, b"file:///tmp/old", Duration::from_secs(1)), (TEXT, b"old", NOW)]);
        let read = cx.update(|cx| cx.read_from_clipboard_async());
        cx.background_executor().timer(Duration::from_millis(400)).await;
        copy(&[(URIS, b"file:///tmp/new", NOW), (TEXT, b"new", NOW)]);
        assert_eq!(kinds(read.await.expect("a clipboard")), ["files []"]);
        assert_eq!(paste(cx).await, [r#"files ["/tmp/new"]"#, "text new"]);

        // One made before the read has begun on its thread.
        copy(&[(URIS, b"file:///tmp/old", NOW), (TEXT, b"old", NOW)]);
        let read = cx.update(|cx| {
            let read = cx.read_from_clipboard_async();
            copy(&[(URIS, b"file:///tmp/new", NOW), (TEXT, b"new", NOW)]);
            read
        });
        let read = kinds(read.await.expect("a clipboard"));
        assert!(!read.iter().any(|kind| kind.contains("new")), "{read:?}");
    });
}
