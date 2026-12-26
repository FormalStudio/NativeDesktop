//! A paste from an application that is slow to answer, on gpui-pre and on gpui-fast.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
#[allow(dead_code)]
mod harness;

use std::time::{Duration, Instant};

use compositor::Compositor;
use harness::{app, sleep, until};
use nd_gpui::gpui::{
    AppContext as _, AsyncApp, ClipboardEntry, ClipboardItem, ClipboardReadError, Context, Empty, IntoElement, Render,
    Window,
};

/// What a paste gives, how long that took, and the longest the application stood still meanwhile.
async fn paste(cx: &mut AsyncApp) -> (Option<String>, Duration, Duration) {
    let start = Instant::now();
    let read = cx.update(|cx| cx.read_from_clipboard_async());
    let mut still = start.elapsed();
    let read = cx.spawn(async move |_| (read.await.expect("a clipboard"), start.elapsed()));
    while !read.is_ready() {
        let tick = Instant::now();
        sleep(cx, Duration::from_millis(10)).await;
        still = still.max(tick.elapsed());
    }
    let (item, took) = read.await;
    (item.and_then(|item| item.text()), took, still)
}

async fn copied(compositor: &Compositor, cx: &AsyncApp, text: &'static str, after: Duration) {
    compositor.copy(text, after);
    sleep(cx, Duration::from_millis(200)).await;
}

#[test]
fn a_paste_from_a_slow_application_lets_this_one_run() {
    app("a_paste_from_a_slow_application_lets_this_one_run", async |compositor, cx| {
        copied(&compositor, cx, "from elsewhere", Duration::from_secs(3)).await;
        let (text, took, still) = paste(cx).await;
        assert_eq!(text.as_deref(), Some("from elsewhere"));
        assert!(took >= Duration::from_secs(3), "{took:?}");
        assert!(still < Duration::from_millis(1500), "stood still for {still:?}");
    });
}

#[test]
fn a_paste_that_gets_no_answer_ends_without_text() {
    app("a_paste_that_gets_no_answer_ends_without_text", async |compositor, cx| {
        copied(&compositor, cx, "too late", Duration::from_secs(20)).await;
        let (text, took, still) = paste(cx).await;
        assert_eq!(text, None);
        assert!(took >= Duration::from_secs(4) && took < Duration::from_secs(15), "{took:?}");
        assert!(still < Duration::from_millis(1500), "stood still for {still:?}");
        copied(&compositor, cx, "the next", Duration::ZERO).await;
        assert_eq!(paste(cx).await.0.as_deref(), Some("the next"));
    });
}

#[test]
fn a_paste_whose_answer_has_no_end_gives_up() {
    app("a_paste_whose_answer_has_no_end_gives_up", async |compositor, cx| {
        compositor.drip("drip", Duration::from_millis(200), Duration::from_secs(20));
        sleep(cx, Duration::from_millis(200)).await;
        let (text, took, _) = paste(cx).await;
        assert_eq!(text, None);
        assert!(took < Duration::from_secs(16), "{took:?}");
    });
}

/// A large picture from a slow machine, say.
#[test]
fn a_paste_that_takes_long_at_a_fair_rate_comes_whole() {
    app("a_paste_that_takes_long_at_a_fair_rate_comes_whole", async |compositor, cx| {
        let part = "x".repeat(200_000).leak();
        compositor.drip(part, Duration::from_millis(500), Duration::from_secs(12));
        sleep(cx, Duration::from_millis(200)).await;
        let (text, took, _) = paste(cx).await;
        assert!(took >= Duration::from_secs(12), "{took:?}");
        let len = text.expect("the text").len();
        assert!(len > 20 * part.len() && len.is_multiple_of(part.len()), "{len}");
    });
}

/// An application answers one paste at a time, and each has its own time for that.
#[test]
fn quick_pastes_each_get_their_answer() {
    app("quick_pastes_each_get_their_answer", async |compositor, cx| {
        copied(&compositor, cx, "from elsewhere", Duration::from_millis(2500)).await;
        let reads = cx.update(|cx| [(); 3].map(|()| cx.read_from_clipboard_async()));
        for read in reads {
            let item = read.await.expect("a clipboard");
            assert_eq!(item.and_then(|item| item.text()).as_deref(), Some("from elsewhere"));
        }
        // One that says nothing is not waited for three times over.
        copied(&compositor, cx, "too late", Duration::from_secs(20)).await;
        let start = Instant::now();
        let reads = cx.update(|cx| [(); 3].map(|()| cx.read_from_clipboard_async()));
        for read in reads {
            assert_eq!(read.await.expect("a clipboard"), None);
        }
        assert!(start.elapsed() < Duration::from_secs(7), "{:?}", start.elapsed());
    });
}

struct Nothing;

impl Render for Nothing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The compositor has not said yet that the selection changed hands.
#[test]
fn a_paste_right_behind_a_copy_gives_the_copy() {
    app("a_paste_right_behind_a_copy_gives_the_copy", async |compositor, cx| {
        let window = cx.update(|cx| cx.open_window(Default::default(), |_, cx| cx.new(|_| Nothing))).expect("a window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        copied(&compositor, cx, "old", Duration::ZERO).await;
        let taken =
            |cx: &mut AsyncApp| cx.update(|cx| cx.try_write_to_clipboard(ClipboardItem::new_string("own".into())));
        assert!(!taken(cx), "a window without the focus cannot copy");
        assert_eq!(paste(cx).await.0.as_deref(), Some("old"));
        compositor.press(490);
        sleep(cx, Duration::from_millis(200)).await;
        let read = cx.update(|cx| {
            assert!(cx.try_write_to_clipboard(ClipboardItem::new_string("own".into())));
            cx.read_from_clipboard_async()
        });
        assert_eq!(read.await.expect("a clipboard").and_then(|item| item.text()).as_deref(), Some("own"));
        copied(&compositor, cx, "newer", Duration::ZERO).await;
        assert_eq!(paste(cx).await.0.as_deref(), Some("newer"));
        window.update(cx, |_, window, _| window.remove_window()).expect("the window");
    });
}

const URIS: &str = "text/uri-list";
const GNOME: &str = "x-special/gnome-copied-files";
const PNG: &str = "image/png";
const TEXT: &str = "text/plain;charset=utf-8";
const NOW: Duration = Duration::ZERO;

async fn copied_kinds(compositor: &Compositor, cx: &AsyncApp, kinds: &[(&'static str, &'static [u8], Duration)]) {
    compositor.copy_kinds(kinds);
    sleep(cx, Duration::from_millis(200)).await;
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

async fn paste_kinds(cx: &AsyncApp) -> Vec<String> {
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
    app("a_read_gives_the_files_text_and_picture_of_one_copy", async |compositor, cx| {
        let files = b"file:///tmp/a%0Ab\r\nfile:///tmp/%FF\r\nfile:///tmp/a%0Ab\r\n";
        copied_kinds(&compositor, cx, &[(URIS, files, NOW), (TEXT, b"/tmp/a", NOW), (PNG, b"png", NOW)]).await;
        let files = r#"files ["/tmp/a\nb", "/tmp/\xFF"]"#;
        assert_eq!(paste_files(cx).await, read(&[files]));
        assert_eq!(paste_kinds(cx).await, ["text /tmp/a"]);
        assert_eq!(read_all(cx).await, read(&[files, "text /tmp/a", "picture 3"]));
        assert_eq!(cx.update(|cx| kinds(cx.read_from_clipboard())), ["text /tmp/a"]);
        assert_eq!(read_all(cx).await, read(&[files, "text /tmp/a", "picture 3"]), "also behind a read that is kept");
        copied_kinds(&compositor, cx, &[(GNOME, b"cut\nfile:///tmp/c", NOW)]).await;
        assert_eq!(paste_files(cx).await, read(&[r#"files ["/tmp/c"]"#]));
        copied_kinds(&compositor, cx, &[(TEXT, b"cells", NOW), (PNG, b"png", NOW)]).await;
        assert_eq!(paste_files(cx).await, read(&["text cells"]));
        assert_eq!(read_all(cx).await, read(&["text cells", "picture 3"]));
        copied_kinds(&compositor, cx, &[(URIS, b"https://example.org/\r\n", NOW), (TEXT, b"a link", NOW)]).await;
        assert_eq!(paste_files(cx).await, read(&["text a link"]));
    });
}

#[test]
fn files_that_cannot_all_be_read_are_told_from_none() {
    app("files_that_cannot_all_be_read_are_told_from_none", async |compositor, cx| {
        for (kind, list) in [
            (URIS, &b""[..]),
            (URIS, b"file:///tmp/a\r\nfile:///tmp/b#part\r\n"),
            (GNOME, b"copy\n"),
            (GNOME, b"copy\nsmb://server/share/report.pdf"),
        ] {
            copied_kinds(&compositor, cx, &[(kind, list, NOW), (TEXT, b"/tmp/a", NOW)]).await;
            assert_eq!(paste_files(cx).await, UNREAD, "{kind} {list:?}");
            assert_eq!(read_all(cx).await, UNREAD, "{kind} {list:?}");
            assert_eq!(paste_kinds(cx).await, ["text /tmp/a"]);
        }
        copied_kinds(&compositor, cx, &[(URIS, b"file:///tmp/a", Duration::from_secs(20))]).await;
        // The owner is waited for once, not once for each paste.
        let start = Instant::now();
        let reads = cx.update(|cx| [(); 3].map(|()| cx.read_files_from_clipboard_async()));
        for read in reads {
            assert_eq!(read.await.map(kinds), UNREAD);
        }
        assert!(start.elapsed() < Duration::from_secs(7), "{:?}", start.elapsed());
    });
}

#[test]
fn a_picture_that_cannot_be_read_is_not_left_out() {
    app("a_picture_that_cannot_be_read_is_not_left_out", async |compositor, cx| {
        copied_kinds(&compositor, cx, &[(TEXT, b"cells", NOW), (PNG, b"png", Duration::from_secs(20))]).await;
        assert_eq!(read_all(cx).await, UNREAD);
        let files = (URIS, &b"file:///tmp/a"[..], NOW);
        copied_kinds(&compositor, cx, &[files, (TEXT, b"caption", NOW), (PNG, b"", NOW)]).await;
        assert_eq!(read_all(cx).await, UNREAD, "a picture without bytes");
        assert_eq!(paste_files(cx).await, read(&[r#"files ["/tmp/a"]"#]));
    });
}

/// The owner answers one request at a time, and never the one for the files.
#[test]
fn a_read_of_the_text_does_not_ask_for_the_files() {
    app("a_read_of_the_text_does_not_ask_for_the_files", async |compositor, cx| {
        let never = Duration::from_secs(30);
        copied_kinds(&compositor, cx, &[(URIS, b"file:///tmp/a", never), (TEXT, b"plain", NOW)]).await;
        assert_eq!(paste_kinds(cx).await, ["text plain"]);
        assert_eq!(cx.update(|cx| kinds(cx.read_from_clipboard())), ["text plain"]);
    });
}

#[test]
fn a_full_read_does_not_settle_for_what_a_paste_gave() {
    app("a_full_read_does_not_settle_for_what_a_paste_gave", async |compositor, cx| {
        let slow = Duration::from_millis(700);
        copied_kinds(&compositor, cx, &[(URIS, b"file:///tmp/a", slow), (TEXT, b"caption", NOW), (PNG, b"png", NOW)])
            .await;
        let (files, all) = cx.update(|cx| (cx.read_files_from_clipboard_async(), cx.read_all_from_clipboard_async()));
        assert_eq!(files.await.map(kinds), read(&[r#"files ["/tmp/a"]"#]));
        assert_eq!(all.await.map(kinds), read(&[r#"files ["/tmp/a"]"#, "text caption", "picture 3"]));

        // The text that this application copied, copied by another with a picture.
        let window = cx.update(|cx| cx.open_window(Default::default(), |_, cx| cx.new(|_| Nothing))).expect("a window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        compositor.press(490);
        sleep(cx, Duration::from_millis(200)).await;
        assert!(cx.update(|cx| cx.try_write_to_clipboard(ClipboardItem::new_string("same".into()))));
        sleep(cx, Duration::from_millis(200)).await;
        copied_kinds(&compositor, cx, &[(TEXT, b"same", NOW), (PNG, b"png", NOW)]).await;
        assert_eq!(cx.update(|cx| kinds(cx.read_from_clipboard())), ["text same"]);
        assert_eq!(read_all(cx).await, read(&["text same", "picture 3"]));
        window.update(cx, |_, window, _| window.remove_window()).expect("the window");
    });
}

#[test]
fn a_copy_made_during_a_read_is_not_part_of_it() {
    app("a_copy_made_during_a_read_is_not_part_of_it", async |compositor, cx| {
        let slow = Duration::from_millis(700);
        let copy = [(URIS, &b"file:///tmp/old"[..], slow), (TEXT, b"old", slow), (PNG, b"png", slow)];
        copied_kinds(&compositor, cx, &copy).await;
        let old = cx.update(|cx| cx.read_all_from_clipboard_async());
        copied_kinds(&compositor, cx, &[(URIS, b"file:///tmp/new", NOW), (TEXT, b"new", NOW)]).await;
        let new = read_all(cx).await;
        assert_eq!(old.await.map(kinds), read(&[r#"files ["/tmp/old"]"#, "text old", "picture 3"]));
        assert_eq!(new, read(&[r#"files ["/tmp/new"]"#, "text new"]));
    });
}
