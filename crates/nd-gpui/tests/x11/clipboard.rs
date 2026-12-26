//! A paste of what another X11 client copied, on gpui-pre and on gpui-fast.
#![cfg(target_os = "linux")]

mod server;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use nd_gpui::gpui::{AsyncApp, ClipboardEntry, ClipboardItem, ClipboardReadError};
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

/// Another application copies. It answers one request at a time, and tells of each it begins with.
fn copy(kinds: &[Kind]) -> mpsc::Receiver<&'static str> {
    copy_that_lists(kinds, Some(NOW))
}

/// [`copy`], of an application that takes its time to say what it has, or with `None` refuses to.
fn copy_that_lists(kinds: &[Kind], after: Option<Duration>) -> mpsc::Receiver<&'static str> {
    let kinds = kinds.to_vec();
    let (begin, begun) = mpsc::channel();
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
            if target == targets
                && let Some(after) = after
            {
                let _ = begin.send("TARGETS");
                std::thread::sleep(after);
                x.change_property32(PropMode::REPLACE, requestor, property, AtomEnum::ATOM, &offered).unwrap();
            } else if let Some(index) = offered.iter().position(|offered| *offered == target) {
                let (kind, bytes, after) = kinds[index];
                let _ = begin.send(kind);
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
    begun
}

/// Waits until the owner is asked for `kind`.
fn asked(begun: &mpsc::Receiver<&'static str>, kind: &str) {
    while begun.recv_timeout(Duration::from_secs(8)).expect("a request") != kind {}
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

type Read = Result<Vec<String>, ClipboardReadError>;

async fn paste_files(cx: &AsyncApp) -> Read {
    cx.update(|cx| cx.read_files_from_clipboard_async()).await.map(kinds)
}

async fn read_all(cx: &AsyncApp) -> Read {
    cx.update(|cx| cx.read_all_from_clipboard_async()).await.map(kinds)
}

const UNREAD: Read = Err(ClipboardReadError::Incomplete);

fn read(kinds: &[&str]) -> Read {
    Ok(kinds.iter().map(|kind| kind.to_string()).collect())
}

#[test]
fn a_read_gives_the_files_text_and_picture_of_one_copy() {
    server::app("a_read_gives_the_files_text_and_picture_of_one_copy", async |cx| {
        copy(&[(URIS, b"file:///tmp/a%0Ab\r\nfile:///tmp/a%0Ab\r\n", NOW), (TEXT, b"/tmp/a", NOW), (PNG, b"png", NOW)]);
        assert_eq!(paste_files(cx).await, read(&[r#"files ["/tmp/a\nb"]"#]));
        assert_eq!(paste(cx).await, ["picture 3"]);
        assert_eq!(read_all(cx).await, read(&[r#"files ["/tmp/a\nb"]"#, "picture 3", "text /tmp/a"]));
        copy(&[(GNOME, b"cut\nfile:///tmp/c", NOW)]);
        assert_eq!(paste_files(cx).await, read(&[r#"files ["/tmp/c"]"#]));
        copy(&[(TEXT, b"cells", NOW), (PNG, b"png", NOW)]);
        assert_eq!(read_all(cx).await, read(&["picture 3", "text cells"]));
        copy(&[(URIS, b"https://example.org/\r\n", NOW), (TEXT, b"a link", NOW)]);
        assert_eq!(paste_files(cx).await, read(&["text a link"]));
    });
}

#[test]
fn files_that_cannot_all_be_read_are_told_from_none() {
    server::app("files_that_cannot_all_be_read_are_told_from_none", async |cx| {
        for (kind, list) in [
            (URIS, &b""[..]),
            (URIS, b"file:///tmp/a\r\nfile:///tmp/b#part\r\n"),
            (GNOME, b"copy\nsmb://server/share/report.pdf"),
        ] {
            copy(&[(kind, list, NOW), (TEXT, b"/tmp/a", NOW)]);
            assert_eq!(paste_files(cx).await, UNREAD, "{kind} {list:?}");
            assert_eq!(read_all(cx).await, UNREAD, "{kind} {list:?}");
            assert_eq!(paste(cx).await, ["text /tmp/a"]);
        }
        copy(&[(URIS, b"file:///tmp/a", Duration::from_secs(20))]);
        let start = Instant::now();
        assert_eq!(paste_files(cx).await, UNREAD);
        assert!(start.elapsed() < Duration::from_secs(12), "{:?}", start.elapsed());
    });
}

#[test]
fn an_owner_that_does_not_say_what_it_has_is_asked_for_files_too() {
    server::app("an_owner_that_does_not_say_what_it_has_is_asked_for_files_too", async |cx| {
        let silent = |kinds: &[Kind]| copy_that_lists(kinds, None);
        for (kind, list) in [(URIS, &b"file:///tmp/a"[..]), (GNOME, b"copy\nfile:///tmp/a")] {
            silent(&[(kind, list, NOW), (TEXT, b"caption", NOW)]);
            assert_eq!(paste_files(cx).await, read(&[r#"files ["/tmp/a"]"#]), "{kind}");
            assert_eq!(read_all(cx).await, read(&[r#"files ["/tmp/a"]"#, "text caption"]), "{kind}");
        }
        silent(&[(URIS, b"smb://server/a", NOW), (GNOME, b"copy\nsmb://server/a", NOW), (TEXT, b"caption", NOW)]);
        assert_eq!(paste_files(cx).await, UNREAD);
        silent(&[(TEXT, b"caption", NOW)]);
        assert_eq!(paste_files(cx).await, read(&["text caption"]));
        assert_eq!(read_all(cx).await, read(&["text caption"]));
    });
}

#[test]
fn a_picture_without_bytes_is_not_read() {
    server::app("a_picture_without_bytes_is_not_read", async |cx| {
        copy(&[(URIS, b"file:///tmp/a", NOW), (TEXT, b"caption", NOW), (PNG, b"", NOW)]);
        assert_eq!(read_all(cx).await, UNREAD);
        assert_eq!(paste_files(cx).await, read(&[r#"files ["/tmp/a"]"#]));
    });
}

/// The owner answers one request at a time, and never the one for the files.
#[test]
fn a_read_of_the_text_does_not_ask_for_the_files() {
    server::app("a_read_of_the_text_does_not_ask_for_the_files", async |cx| {
        copy(&[(URIS, b"file:///tmp/a", Duration::from_secs(30)), (TEXT, b"plain", NOW)]);
        assert_eq!(paste(cx).await, ["text plain"]);
    });
}

#[test]
fn a_copy_made_during_a_read_is_not_part_of_it() {
    server::app("a_copy_made_during_a_read_is_not_part_of_it", async |cx| {
        let old = copy(&[(URIS, b"file:///tmp/old", Duration::from_secs(1)), (TEXT, b"old", NOW)]);
        let first = cx.update(|cx| cx.read_files_from_clipboard_async());
        asked(&old, URIS);
        copy(&[(URIS, b"file:///tmp/new", NOW), (TEXT, b"new", NOW)]);
        assert_eq!(first.await.map(kinds), UNREAD);
        assert_eq!(read_all(cx).await, read(&[r#"files ["/tmp/new"]"#, "text new"]));

        // Made while the owner of the first says what it has.
        let old = copy_that_lists(&[(URIS, b"file:///tmp/old", NOW)], Some(Duration::from_secs(1)));
        let first = cx.update(|cx| cx.read_files_from_clipboard_async());
        asked(&old, "TARGETS");
        copy(&[(TEXT, b"other", NOW)]);
        assert_eq!(first.await.map(kinds), UNREAD);

        // Made by this application, whose copies are not asked for over the connection.
        let old = copy(&[(URIS, b"file:///tmp/old", NOW), (TEXT, b"old", NOW), (PNG, b"png", Duration::from_secs(1))]);
        let first = cx.update(|cx| cx.read_all_from_clipboard_async());
        asked(&old, PNG);
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("own".into())));
        assert_eq!(first.await.map(kinds), UNREAD);
        assert_eq!(read_all(cx).await, read(&["text own"]));

        // Made while the read begins on its thread, which can be before it or behind it.
        copy(&[(URIS, b"file:///tmp/old", NOW), (TEXT, b"old", NOW)]);
        let first = cx.update(|cx| {
            let read = cx.read_all_from_clipboard_async();
            copy(&[(URIS, b"file:///tmp/new", NOW), (TEXT, b"new", NOW)]);
            read
        });
        let first = first.await.map(kinds);
        let whole = |name: &str| read(&[&format!("files [\"/tmp/{name}\"]"), &format!("text {name}")]);
        assert!([UNREAD, whole("old"), whole("new")].contains(&first), "{first:?}");
    });
}
