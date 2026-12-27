//! Tier 1: a preview's keys, list and controls over the recording backend.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use nd::components::media::{
    DecodeRequest, ImageFailed, ImageFit, ImageLoaded, ImagePipeline, ImageSource, ImageViewProps, VideoProps, ZoomTo,
    is_changed,
};
use nd::core::WindowId;
use nd::prelude::gpui::Keystroke;
use nd::prelude::*;
use nd::preview::{Arrow, Content, Data, Event, FileStamp, FileState, Form, Item, ItemAction, Preview};
use nd::test::{TestApp, by_test_id, click, text};

struct Main;

impl Render for Main {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

struct Pane(Entity<Preview>);

impl Render for Pane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

const ROOM: nd::core::Size = nd::core::Size { width: 1200., height: 800. };

type Heard = Rc<RefCell<Vec<Event>>>;

fn bytes(name: &str, bytes: &[u8]) -> Item {
    Item::new(
        name.to_owned(),
        name.to_owned(),
        Content::Ready(Data::Bytes { key: name.into(), bytes: Arc::from(bytes) }),
    )
}

fn notes(name: &str) -> Item {
    bytes(name, b"# Title\n\nSome *text*.\n")
}

fn film(name: &str) -> Item {
    bytes(name, b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom")
}

fn picture(name: &str) -> Item {
    bytes(name, b"\x89PNG\r\n\x1a\n")
}

fn preview(cx: &mut TestApp, form: Form, items: Vec<Item>) -> (Entity<Preview>, Heard) {
    // The test's clock stands still, and a motion with it.
    cx.set_reduce_motion(true);
    let heard = Heard::default();
    let sink = heard.clone();
    let preview = cx.new(|cx| Preview::new(form, cx));
    preview.update(cx, |p, cx| {
        p.on_event(move |e, _| sink.borrow_mut().push(e.clone()));
        p.set_actions([ItemAction::copy(), ItemAction::open(Some("Viewer"))], cx);
        p.set_items(items, cx);
        p.read_now(cx);
    });
    (preview, heard)
}

fn window(cx: &mut TestApp, items: Vec<Item>) -> (Entity<Preview>, WindowId, Heard) {
    let main = cx.open_window(ROOM, |_, cx| cx.new(|_| Main)).id();
    let (p, heard) = preview(cx, Form::Window, items);
    nd::preview::open(&p, main, cx);
    cx.run_until_idle();
    let id = p.read(cx).window_id().expect("a window");
    heard.borrow_mut().clear();
    (p, id, heard)
}

fn pane(cx: &mut TestApp, items: Vec<Item>) -> (Entity<Preview>, WindowId, Heard) {
    let (p, heard) = preview(cx, Form::Pane, items);
    let root = p.clone();
    let id = cx.open_window(ROOM, move |_, cx| cx.new(|_| Pane(root))).id();
    cx.run_until_idle();
    let key: SharedString = format!("nd-preview-{:?}", p.entity_id()).into();
    assert!(cx.focus_id(id, &key), "the pane takes the keys");
    cx.run_until_idle();
    heard.borrow_mut().clear();
    (p, id, heard)
}

fn press(cx: &mut TestApp, window: WindowId, key: &'static str) {
    let _ = cx.dispatch_keystroke(window, &Keystroke::parse(key).expect("a key"));
    cx.run_until_idle();
}

fn current(p: &Entity<Preview>, cx: &TestApp) -> String {
    p.read(cx).current().map(|i| i.id.to_string()).unwrap_or_default()
}

fn player(cx: &TestApp) -> VideoProps {
    let found = cx.backend().find(|_, props| props.downcast_ref::<VideoProps>().is_some());
    assert_eq!(found.len(), 1, "one player, none for the items beside it");
    cx.backend().props(found[0]).and_then(|p| p.downcast_ref::<VideoProps>()).cloned().expect("a player")
}

/// The pictures on screen, the one that shows first and the newest last.
fn views(cx: &TestApp) -> Vec<nd::core::NodeId> {
    cx.backend().find(|_, props| props.downcast_ref::<ImageViewProps>().is_some())
}

#[test]
fn space_and_escape_close_the_window() {
    for key in ["space", "escape", "secondary-w"] {
        let mut cx = TestApp::new();
        let (_, id, heard) = window(&mut cx, vec![film("a.mp4")]);
        press(&mut cx, id, key);
        assert!(cx.window(id).is_none(), "{key}");
        assert_eq!(*heard.borrow(), [Event::Close], "{key}");
    }
}

#[test]
fn space_plays_and_pauses_in_a_pane_and_nothing_plays_before() {
    let mut cx = TestApp::new();
    let (p, id, _) = pane(&mut cx, vec![film("a.mp4")]);
    assert!(!player(&cx).playing, "a selected video stays quiet");
    press(&mut cx, id, "space");
    assert!(p.read(&cx).is_playing() && player(&cx).playing);
    press(&mut cx, id, "k");
    assert!(!player(&cx).playing);
    press(&mut cx, id, "escape");
    assert!(cx.window(id).is_some());
}

#[test]
fn a_click_in_a_pane_leaves_the_keyboard_where_it_was() {
    let mut cx = TestApp::new();
    let (p, id, _) = pane(&mut cx, vec![film("a.mp4")]);
    let mute = cx.node_with_id(id, "nd-preview-mute").map(|(node, _)| node).expect("a control");
    assert!(cx.focus(id, mute));
    nd::test::click(&mut cx, id, "nd-preview-play");
    cx.run_until_idle();
    assert!(p.read(&cx).is_playing());
    assert_eq!(cx.focused(id), Some(mute));
}

#[test]
fn arrows_move_through_a_list_and_seek_a_lone_video() {
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![film("a.mp4"), notes("b.md")]);
    press(&mut cx, id, "left");
    assert_eq!(current(&p, &cx), "a.mp4", "the first is the end of the way");
    press(&mut cx, id, "right");
    assert_eq!(current(&p, &cx), "b.md");
    assert_eq!(*heard.borrow(), [Event::Current("b.md".into())]);
    press(&mut cx, id, "up");
    assert_eq!(current(&p, &cx), "a.mp4", "a document in a list holds no arrow back");

    let mut cx = TestApp::new();
    let (_, id, _) = window(&mut cx, vec![film("a.mp4").duration(std::time::Duration::from_secs(60))]);
    assert!(player(&cx).playing, "the window plays what it opens on");
    press(&mut cx, id, "p");
    press(&mut cx, id, "right");
    assert_eq!(player(&cx).seek.map(|(_, at)| at.round()), Some(5.));
    press(&mut cx, id, "left");
    assert_eq!(player(&cx).seek.map(|(_, at)| at.round()), Some(0.));
}

#[test]
fn the_current_item_stays_by_its_id_while_the_list_changes() {
    let mut cx = TestApp::new();
    let (p, _, heard) = window(&mut cx, vec![notes("a.md"), notes("b.md")]);
    p.update(&mut cx, |p, cx| p.show("b.md", cx));
    cx.run_until_idle();
    heard.borrow_mut().clear();
    p.update(&mut cx, |p, cx| p.set_items([notes("0.md"), notes("a.md"), notes("b.md"), notes("c.md")], cx));
    cx.run_until_idle();
    assert_eq!(current(&p, &cx), "b.md");
    assert!(heard.borrow().is_empty(), "nothing changed for the app");
    p.update(&mut cx, |p, cx| p.set_items([notes("0.md"), notes("a.md"), notes("c.md")], cx));
    cx.run_until_idle();
    assert_eq!(current(&p, &cx), "c.md", "the one now in its place");
    assert_eq!(*heard.borrow(), [Event::Current("c.md".into())]);
}

#[test]
fn an_item_on_its_way_waits_and_one_that_failed_is_tried_again() {
    let mut cx = TestApp::new();
    let away = |content| vec![Item::new("a", "a.jpg", content).pixels(400, 300)];
    let (p, id, heard) = window(&mut cx, away(Content::Loading(None)));
    press(&mut cx, id, "secondary-c");
    assert!(heard.borrow().is_empty(), "nothing to copy yet");
    p.update(&mut cx, |p, cx| p.set_items(away(Content::Failed("No connection".into())), cx));
    let why = nd::test::tree(&mut cx, id).iter().any(|n| n.value.as_deref() == Some("No connection"));
    assert!(why, "it says why");
    click(&mut cx, id, "nd-preview-retry");
    assert_eq!(*heard.borrow(), [Event::Retry("a".into())]);
}

#[test]
fn a_file_that_fails_says_why_and_can_be_read_again_where_that_may_help() {
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.md");
    let (p, id, _) = window(&mut cx, vec![Item::new("a", "a.md", Content::Ready(Data::Path(path.clone())))]);
    assert!(text(&mut cx, id).contains("This file can\u{2019}t be opened"));
    std::fs::write(&path, "Back again").unwrap();
    click(&mut cx, id, "nd-preview-again-a");
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    assert!(text(&mut cx, id).contains("Back again"));
    p.update(&mut cx, |p, cx| p.set_items([bytes("b.pdf", b"%PDF-1.4 and no more")], cx));
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    assert!(text(&mut cx, id).contains("This file is damaged"));
    assert!(by_test_id(&mut cx, id, "nd-preview-again-b.pdf").is_none(), "it stays damaged");
}

#[test]
fn actions_run_from_the_keys_and_the_buttons() {
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![notes("a.md")]);
    let action = |name: &str| Event::Action { item: "a.md".into(), action: name.to_owned().into() };
    press(&mut cx, id, "enter");
    press(&mut cx, id, "secondary-c");
    click(&mut cx, id, "nd-preview-copy");
    assert_eq!(*heard.borrow(), [action("open"), action("copy"), action("copy")]);
    assert!(text(&mut cx, id).contains("Open with Viewer"));
    p.update(&mut cx, |p, cx| p.confirm("copy", "Copied", cx));
    let button = by_test_id(&mut cx, id, "nd-preview-copy").expect("the button");
    assert_eq!(button.name, "Copied");
}

#[test]
fn source_shows_for_the_session_and_only_where_there_is_some() {
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![notes("a.md"), film("b.mp4")]);
    let mode = |cx: &mut TestApp| by_test_id(cx, id, "nd-preview-mode");
    let node = mode(&mut cx).expect("Markdown has a source").id;
    cx.emit(node, SelectChanged { index: 1 });
    cx.run_until_idle();
    assert_eq!(mode(&mut cx).and_then(|m| m.value), Some("Source".to_owned()));
    press(&mut cx, id, "right");
    assert!(mode(&mut cx).is_none(), "a video has none");
    p.update(&mut cx, |p, cx| p.set_items([notes("c.md")], cx));
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    assert_eq!(mode(&mut cx).and_then(|m| m.value), Some("Source".to_owned()));
}

#[test]
fn zoom_keys_reach_the_picture() {
    let mut cx = TestApp::new();
    let (_, id, _) = window(&mut cx, vec![picture("a.png")]);
    let asked = |cx: &TestApp| {
        let found = cx.backend().find(|_, props| props.downcast_ref::<ImageViewProps>().is_some());
        cx.backend().props(found[0]).and_then(|p| p.downcast_ref::<ImageViewProps>()).and_then(|p| p.zoom)
    };
    assert_eq!(asked(&cx), None, "it opens fitted");
    for (n, (key, to)) in
        [("+", ZoomTo::In), ("-", ZoomTo::Out), ("1", ZoomTo::Actual), ("0", ZoomTo::Fit)].into_iter().enumerate()
    {
        press(&mut cx, id, key);
        assert_eq!(asked(&cx), Some((n as u64 + 1, to)), "{key}");
    }
}

#[test]
fn a_mute_holds_from_one_video_to_the_next() {
    let mut cx = TestApp::new();
    let (_, id, _) = window(&mut cx, vec![film("a.mp4"), film("b.mp4")]);
    press(&mut cx, id, "m");
    assert!(player(&cx).muted);
    press(&mut cx, id, "right");
    assert!(player(&cx).muted);
}

#[test]
fn tab_walks_the_controls_and_space_is_theirs_there() {
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![film("a.mp4"), film("b.mp4")]);
    let button = |cx: &TestApp, key: &str| cx.node_with_id(id, key).map(|(node, _)| node).expect("a control");
    let (play, mute) = (button(&cx, "nd-preview-play"), button(&cx, "nd-preview-mute"));
    let mut seen = Vec::new();
    for _ in 0..12 {
        press(&mut cx, id, "tab");
        seen.push(cx.focused(id));
    }
    for control in [play, mute] {
        assert!(seen.contains(&Some(control)), "Tab reaches it: {seen:?}");
    }
    assert!(cx.focus(id, mute));
    press(&mut cx, id, "space");
    assert!(cx.window(id).is_some() && player(&cx).muted, "Space is the button's, and closes nothing");
    assert_eq!(current(&p, &cx), "a.mp4");
}

#[test]
fn shift_and_up_or_down_change_the_volume() {
    let mut cx = TestApp::new();
    let (_, id, _) = window(&mut cx, vec![film("a.mp4"), film("b.mp4")]);
    press(&mut cx, id, "shift-down");
    assert!((player(&cx).volume - 0.9).abs() < 1e-4);
    press(&mut cx, id, "shift-up");
    assert_eq!(player(&cx).volume, 1.);
}

#[test]
fn a_changed_file_is_read_again_and_its_old_content_stays_until_then() {
    let dir = tempfile::tempdir().expect("a folder");
    let (doc, pic) = (dir.path().join("a.md"), dir.path().join("b.png"));
    std::fs::write(&doc, "# First\n").expect("a file");
    std::fs::write(&pic, b"\x89PNG\r\n\x1a\n").expect("a file");
    let item = |path: &std::path::Path| {
        let name = path.file_name().expect("a name").to_string_lossy().into_owned();
        Item::new(name.clone(), name, Content::Ready(Data::Path(path.to_path_buf())))
    };
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![item(&doc), item(&pic)]);
    assert!(text(&mut cx, id).contains("First"));
    std::fs::write(&doc, "# Second\n").expect("a file");
    p.update(&mut cx, |p, cx| p.reload(cx));
    cx.run_until_idle();
    assert!(text(&mut cx, id).contains("First"), "no blank view while the file is read");
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    let now = text(&mut cx, id);
    assert!(now.contains("Second") && !now.contains("First"), "{now}");

    press(&mut cx, id, "right");
    let view = |cx: &TestApp| *views(cx).last().expect("a picture");
    let source = |cx: &TestApp| {
        cx.backend().props(view(cx)).and_then(|p| p.downcast_ref::<ImageViewProps>()).map(|p| p.source.clone())
    };
    cx.emit(view(&cx), ImageLoaded { width: 1, height: 1, animated: false });
    let was = source(&cx);
    std::fs::write(&pic, b"\x89PNG\r\n\x1a\nmore").expect("a file");
    p.update(&mut cx, |p, cx| p.reload(cx));
    cx.run_until_idle();
    assert_eq!(source(&cx), was, "the old picture stays");
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    assert_ne!(source(&cx), was, "the same path with new bytes is another picture");
}

/// An item of the file at `path` as it is now, to be read in any other state up to `most` bytes long.
fn seen(path: &std::path::Path, most: u64) -> Item {
    let state = FileState { stamp: FileStamp::at(path), most };
    Item { content: Content::Ready(Data::File { path: path.to_path_buf(), state }), ..Item::file(path) }
}

/// Whether `source` is the picture of `item`, in the state the item has it in.
fn is_of(source: &ImageSource, item: &Item) -> bool {
    match (source, &item.content) {
        (ImageSource::Opened(version), Content::Ready(Data::File { path, state })) => {
            Some(version.stamp()) == state.stamp && **version.path() == **path
        }
        _ => false,
    }
}

fn read_again(p: &Entity<Preview>, cx: &mut TestApp, items: Vec<Item>) {
    p.update(cx, |p, cx| p.set_items(items, cx));
    p.update(cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
}

#[test]
fn a_lower_limit_holds_for_the_next_read_of_the_same_state() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.md");
    std::fs::write(&path, "a").expect("a file");
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![seen(&path, u64::MAX)]);
    p.update(&mut cx, |p, cx| p.set_items([seen(&path, 1)], cx));
    std::fs::write(&path, "A long replacement").expect("a file");
    p.update(&mut cx, |p, cx| {
        p.reload(cx);
        p.read_now(cx);
    });
    cx.run_until_idle();
    let now = text(&mut cx, id);
    assert!(now.contains("has changed") && !now.contains("A long replacement"), "{now}");
    assert!(matches!(&heard.borrow()[..], [Event::Changed(_)]), "{:?}", heard.borrow());
}

#[test]
fn a_state_that_is_gone_is_told_once_and_the_right_one_is_read() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.md");
    std::fs::write(&path, "a").expect("a file");
    let gone = seen(&path, 1);
    std::fs::write(&path, "Replacement").expect("a file");
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![notes("b.md")]);
    for _ in 0..4 {
        read_again(&p, &mut cx, vec![notes("b.md"), gone.clone()]);
    }
    let changed = [Event::Changed(path.to_string_lossy().into_owned().into())];
    assert_eq!(*heard.borrow(), changed);
    read_again(&p, &mut cx, vec![notes("b.md"), seen(&path, 1)]);
    press(&mut cx, id, "right");
    assert!(text(&mut cx, id).contains("Replacement"));
    assert_eq!(heard.borrow().iter().filter(|e| **e == changed[0]).count(), 1);
}

#[test]
fn a_film_put_in_the_place_of_another_has_a_player_of_its_own() {
    let dir = tempfile::tempdir().expect("a folder");
    let (path, next) = (dir.path().join("a.mp4"), dir.path().join("b.mp4"));
    let film = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
    std::fs::write(&path, film).expect("a file");
    let mut cx = TestApp::new();
    let (p, _, _) = window(&mut cx, vec![seen(&path, 1)]);
    let playing = |cx: &TestApp| {
        let node = cx.backend().find(|_, props| props.downcast_ref::<VideoProps>().is_some())[0];
        (node, player(cx).source.expect("a source"))
    };
    let (node, source) = playing(&cx);
    std::fs::write(&next, [film.as_slice(), b"more"].concat()).expect("a file");
    std::fs::rename(&next, &path).expect("replaced");
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert_eq!(std::fs::read(&*source).expect("the source"), film, "the player has the one that was read");
    }
    read_again(&p, &mut cx, vec![seen(&path, 1)]);
    assert_ne!(playing(&cx).0, node);
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(std::fs::read(&*playing(&cx).1).expect("the source").ends_with(b"more"));
    }
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_back_to_its_first_file_shows_that_again() {
    let dir = tempfile::tempdir().expect("a folder");
    let at = |name: &str| dir.path().join(name);
    let path = at("a.md");
    std::fs::write(at("first"), "Alpha").expect("a file");
    std::fs::write(at("second"), "Beta").expect("a file");
    let link = |to: &str| {
        std::os::unix::fs::symlink(at(to), at("next")).expect("a link");
        std::fs::rename(at("next"), &path).expect("replaced");
    };
    link("first");
    let item = seen(&path, 100);
    link("second");
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![item]);
    assert!(text(&mut cx, id).contains("Beta"));
    link("first");
    read_again(&p, &mut cx, vec![seen(&path, 100)]);
    let now = text(&mut cx, id);
    assert!(now.contains("Alpha") && !now.contains("Beta"), "{now}");
}

#[test]
fn a_read_has_the_type_of_the_state_it_is_of() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.bin");
    let write = |words: &str| std::fs::write(&path, words).expect("a file");
    write("Original");
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![seen(&path, 100).mime("text/plain")]);
    write("In between");
    p.update(&mut cx, |p, cx| p.set_items([seen(&path, 100).mime("image/png")], cx));
    write("The last words");
    p.update(&mut cx, |p, cx| p.set_items([seen(&path, 100).mime("text/plain")], cx));
    // The timer that waits for the list to settle runs in the host's part of the app.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !text(&mut cx, id).contains("The last words") {
        assert!(std::time::Instant::now() < end, "{}", text(&mut cx, id));
        nd::system::run_pending(&mut cx);
        cx.run_until_idle();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn a_picture_whose_version_is_gone_is_read_as_it_is_now() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.png");
    let write =
        |n: usize| std::fs::write(&path, [b"\x89PNG\r\n\x1a\n".as_slice(), &vec![0; n]].concat()).expect("a file");
    write(1);
    let mut cx = TestApp::new();
    let (p, _, heard) = window(&mut cx, vec![seen(&path, 20)]);
    let view = |cx: &TestApp| *views(cx).last().expect("a picture");
    let source = |cx: &TestApp| {
        let props = cx.backend().props(view(cx)).and_then(|p| p.downcast_ref::<ImageViewProps>()).cloned();
        props.expect("a picture").source
    };
    cx.emit(view(&cx), ImageLoaded { width: 1, height: 1, animated: false });
    // A larger decode of it finds the file changed.
    let gone = source(&cx);
    let fail = |cx: &mut TestApp| {
        let request = DecodeRequest::at(gone.clone(), 64., 64., 1., ImageFit::Contain);
        let (tx, rx) = std::sync::mpsc::channel();
        ImagePipeline::global().load(request, move |loaded| drop(tx.send(loaded.err())));
        let error = rx.recv().expect("an answer").expect("no picture");
        cx.emit(view(cx), ImageFailed { error });
        p.update(cx, |p, cx| p.read_now(cx));
        cx.run_until_idle();
    };
    write(2);
    let now = seen(&path, 20);
    fail(&mut cx);
    assert!(is_of(&source(&cx), &now) && heard.borrow().is_empty());
}

#[test]
fn what_was_read_belongs_to_one_state_of_the_file_beside_the_current_one_too() {
    let dir = tempfile::tempdir().expect("a folder");
    let paths = ["a.md", "b.md"].map(|name| dir.path().join(name));
    let items = || paths.iter().map(|path| seen(path, u64::MAX)).collect::<Vec<_>>();
    let write = |to: usize, words: &str| std::fs::write(&paths[to], words).expect("a file");
    write(0, "Alpha one");
    write(1, "Beta one");
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, items());
    let read = |cx: &mut TestApp| {
        p.update(cx, |p, cx| p.read_now(cx));
        cx.run_until_idle();
    };

    write(1, "Beta, second");
    p.update(&mut cx, |p, cx| p.set_items(items(), cx));
    read(&mut cx);
    press(&mut cx, id, "right");
    let now = text(&mut cx, id);
    assert!(now.contains("Beta, second") && !now.contains("Beta one"), "{now}");

    write(1, "Beta, the third");
    p.update(&mut cx, |p, cx| p.set_items(items(), cx));
    cx.run_until_idle();
    assert!(text(&mut cx, id).contains("Beta, second"), "no blank view while the file is read");
    press(&mut cx, id, "left");
    read(&mut cx);
    press(&mut cx, id, "right");
    let now = text(&mut cx, id);
    assert!(now.contains("Beta, the third") && !now.contains("Beta, second"), "{now}");
}

#[test]
fn who_comes_to_an_item_that_changed_does_not_see_what_it_was() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("b.md");
    std::fs::write(&path, "Before").expect("a file");
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![notes("a.md"), seen(&path, u64::MAX)]);
    std::fs::write(&path, "Afterwards").expect("a file");
    p.update(&mut cx, |p, cx| p.set_items([notes("a.md"), seen(&path, u64::MAX)], cx));
    press(&mut cx, id, "right");
    assert!(!text(&mut cx, id).contains("Before"));
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    assert!(text(&mut cx, id).contains("Afterwards"));
}

#[test]
fn a_file_that_is_another_one_by_the_time_it_is_read_is_given_up_when_it_is_too_large() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.md");
    let mut cx = TestApp::new();
    let write = |words: &str| std::fs::write(&path, words).expect("a file");
    write("As allowed");
    let (p, id, heard) = window(&mut cx, vec![seen(&path, 20)]);
    assert!(text(&mut cx, id).contains("As allowed"));
    for (words, is_read) in [("Longer, as short allows", false), ("Short", true)] {
        write("Looked at");
        let item = seen(&path, 20);
        write(words);
        heard.borrow_mut().clear();
        p.update(&mut cx, |p, cx| p.set_items([item], cx));
        p.update(&mut cx, |p, cx| p.read_now(cx));
        cx.run_until_idle();
        assert_eq!(text(&mut cx, id).contains(words), is_read, "{words}");
        let changed = [Event::Changed(path.to_string_lossy().into_owned().into())];
        assert_eq!(*heard.borrow(), if is_read { &[][..] } else { &changed[..] }, "{words}");
    }
}

/// The newest picture.
fn drawn(cx: &TestApp) -> (nd::core::NodeId, ImageSource) {
    let node = *views(cx).last().expect("a picture");
    let props = cx.backend().props(node).and_then(|p| p.downcast_ref::<ImageViewProps>()).cloned();
    (node, props.expect("a picture").source)
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// A newer state is read at once, with the one before on its way to the screen or not, and what is
/// told of that one then counts for nothing.
#[test]
fn a_picture_that_changes_before_it_is_drawn_gives_way_to_the_newest() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.png");
    let mut cx = TestApp::new();
    std::fs::write(&path, PNG).expect("a file");
    let (p, _, _) = window(&mut cx, vec![seen(&path, u64::MAX)]);
    for n in 1..4 {
        std::fs::write(&path, [PNG, &vec![0; n]].concat()).expect("a file");
        let newest = seen(&path, u64::MAX);
        let node = drawn(&cx).0;
        p.update(&mut cx, |p, cx| {
            p.set_items([newest.clone()], cx);
            p.read_now(cx);
        });
        cx.emit(node, ImageFailed { error: "of the one before".into() });
        cx.run_until_idle();
        assert!(is_of(&drawn(&cx).1, &newest));
    }
}

/// The facts of a picture change with the picture itself, not while the one before still shows.
#[test]
fn the_facts_of_a_picture_come_with_it() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.png");
    let mut cx = TestApp::new();
    std::fs::write(&path, PNG).expect("a file");
    let (p, id, _) = window(&mut cx, vec![seen(&path, u64::MAX).facts(["the first"])]);
    let load = |cx: &mut TestApp| {
        let node = drawn(cx).0;
        cx.emit(node, ImageLoaded { width: 1, height: 1, animated: false });
        cx.run_until_idle();
    };
    load(&mut cx);
    std::fs::write(&path, [PNG, b"more"].concat()).expect("a file");
    read_again(&p, &mut cx, vec![seen(&path, u64::MAX).facts(["the second"])]);
    assert!(text(&mut cx, id).contains("the first"));
    load(&mut cx);
    let now = text(&mut cx, id);
    assert!(now.contains("the second") && !now.contains("the first"), "{now}");
}

/// A picture that is written on each time it is decoded is taken as it comes in the end.
#[test]
fn a_picture_that_is_written_all_the_time_still_shows() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.png");
    let mut cx = TestApp::new();
    std::fs::write(&path, PNG).expect("a file");
    let (p, _, heard) = window(&mut cx, vec![seen(&path, u64::MAX)]);
    let load = |source: ImageSource| {
        let request = DecodeRequest::at(source, 64., 64., 1., ImageFit::Contain);
        let (tx, rx) = std::sync::mpsc::channel();
        ImagePipeline::global().load(request, move |loaded| drop(tx.send(loaded.err())));
        rx.recv().expect("an answer").expect("no picture")
    };
    for n in 1..4 {
        std::fs::write(&path, [PNG, &vec![0; n]].concat()).expect("a file");
        let (node, source) = drawn(&cx);
        let error = load(source);
        assert_eq!(is_changed(&error), n < 3, "{error}");
        if n < 3 {
            assert!(heard.borrow().is_empty());
            cx.emit(node, ImageFailed { error });
            p.update(&mut cx, |p, cx| p.read_now(cx));
            cx.run_until_idle();
        }
    }
    assert!(matches!(&heard.borrow()[..], [Event::Changed(_)]), "{:?}", heard.borrow());
}

#[test]
fn a_refused_file_takes_the_old_content_with_it() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("live.bin");
    let write = |words: &str| std::fs::write(&path, words).expect("a file");
    write("OLD BODY");
    let named =
        |name: &'static str, mime: &str, most| Item { name: name.into(), ..seen(&path, most).mime(mime.to_owned()) };
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![named("old.txt", "text/plain", u64::MAX)]);
    assert!(text(&mut cx, id).contains("OLD BODY"));
    write("photo");
    let next = named("new.png", "image/png", 1).facts(["NEW FACTS"]);
    write("larger replacement");
    p.update(&mut cx, |p, cx| p.set_items([next], cx));
    cx.run_until_idle();
    let title = |cx: &TestApp| cx.window(id).expect("a window").title().to_string();
    assert!(!text(&mut cx, id).contains("OLD BODY") && title(&cx) == "new.png");
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    let now = text(&mut cx, id);
    assert!(now.contains("NEW FACTS") && now.contains("has changed") && !now.contains("OLD BODY"), "{now}");
    assert!(matches!(&heard.borrow()[..], [Event::Changed(_)]), "{:?}", heard.borrow());
}

#[test]
fn a_tighter_limit_takes_a_longer_file_off_the_screen() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("live.txt");
    std::fs::write(&path, "A").expect("a file");
    let (loose, strict) = (seen(&path, 100), seen(&path, 1));
    std::fs::write(&path, "Replacement").expect("a file");
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![loose]);
    assert!(text(&mut cx, id).contains("Replacement"));
    read_again(&p, &mut cx, vec![strict]);
    assert!(!text(&mut cx, id).contains("Replacement"));
    assert!(matches!(&heard.borrow()[..], [Event::Changed(_)]), "{:?}", heard.borrow());
}

#[test]
fn a_request_is_told_of_once_however_often_the_user_comes_back_to_it() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("live.txt");
    std::fs::write(&path, "A").expect("a file");
    let strict = seen(&path, 1);
    std::fs::write(&path, "Replacement").expect("a file");
    let mut cx = TestApp::new();
    let (p, _, heard) = window(&mut cx, vec![notes("b.md")]);
    let told = || heard.borrow().iter().filter(|e| matches!(e, Event::Changed(_))).count();
    read_again(&p, &mut cx, vec![notes("b.md"), strict, notes("c.md"), notes("d.md")]);
    for target in ["d.md", "b.md"] {
        p.update(&mut cx, |p, cx| {
            p.show(target, cx);
            p.read_now(cx);
        });
        cx.run_until_idle();
    }
    assert_eq!(told(), 1);
    p.update(&mut cx, |p, cx| {
        p.step(1, cx);
        p.reload(cx);
        p.read_now(cx);
    });
    cx.run_until_idle();
    assert_eq!(told(), 2, "a reload asks anew");
}

#[test]
fn the_window_has_the_name_of_what_is_on_screen() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("live.txt");
    std::fs::write(&path, "OLD BODY").expect("a file");
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![Item { name: "old.txt".into(), ..seen(&path, 1) }]);
    std::fs::write(&path, "NEW CONTENT").expect("a file");
    read_again(&p, &mut cx, vec![Item { name: "new.txt".into(), ..seen(&path, 1) }]);
    assert!(text(&mut cx, id).contains("NEW CONTENT"));
    assert_eq!(cx.window(id).expect("a window").title().to_string(), "new.txt");
}

#[test]
fn a_picture_left_before_it_is_drawn_is_read_again_when_it_changed() {
    let dir = tempfile::tempdir().expect("a folder");
    let paths = ["a.png", "b.png"].map(|name| dir.path().join(name));
    let write = |to: usize, n: usize| {
        std::fs::write(&paths[to], [b"\x89PNG\r\n\x1a\n".as_slice(), &vec![0; n]].concat()).expect("a file");
    };
    write(0, 1);
    write(1, 1);
    let items = || paths.iter().map(|path| seen(path, u64::MAX)).collect::<Vec<_>>();
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, items());
    write(0, 2);
    let newest = items();
    p.update(&mut cx, |p, cx| p.set_items(newest.clone(), cx));
    press(&mut cx, id, "right");
    p.update(&mut cx, |p, cx| p.read_now(cx));
    cx.run_until_idle();
    press(&mut cx, id, "left");
    let views = cx.backend().find(|_, props| props.downcast_ref::<ImageViewProps>().is_some());
    let sources: Vec<_> = views
        .iter()
        .filter_map(|node| cx.backend().props(*node)?.downcast_ref::<ImageViewProps>().map(|p| p.source.clone()))
        .collect();
    assert!(sources.iter().any(|source| is_of(source, &newest[0])), "{sources:?}");
}

#[test]
fn a_failed_action_says_so_until_it_is_dismissed_or_works() {
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![notes("a.md"), notes("b.md")]);
    let shown = |cx: &mut TestApp| text(cx, id).contains("The disk is full");
    let fail = |cx: &mut TestApp| {
        p.update(cx, |p, cx| p.fail("copy", "The disk is full", cx));
        cx.run_until_idle();
    };
    p.update(&mut cx, |p, cx| p.confirm("copy", "Copied", cx));
    fail(&mut cx);
    assert!(shown(&mut cx));
    let button = by_test_id(&mut cx, id, "nd-preview-copy").expect("the button");
    assert_eq!(button.name, "Copy", "it does not say that it worked too");
    let banner = by_test_id(&mut cx, id, "nd-preview-failed").expect("a banner").id;
    cx.emit(banner, nd::components::BannerActionClicked);
    cx.run_until_idle();
    assert!(!shown(&mut cx));
    fail(&mut cx);
    p.update(&mut cx, |p, cx| p.confirm("copy", "Copied", cx));
    cx.run_until_idle();
    assert!(!shown(&mut cx));
    fail(&mut cx);
    press(&mut cx, id, "right");
    assert!(!shown(&mut cx), "another item has not failed");
}

#[test]
fn a_long_list_draws_only_the_rows_in_view() {
    let mut cx = TestApp::new();
    let long: String = (0..16_000).map(|i| format!("- entry {i}\n")).collect();
    let (_, id, _) = window(&mut cx, vec![bytes("a.md", long.as_bytes())]);
    let drawn = text(&mut cx, id).matches("entry ").count();
    assert!((1..400).contains(&drawn), "{drawn}");
}

#[test]
fn the_arrows_ask_an_app_that_has_one_file_at_a_time() {
    let mut cx = TestApp::new();
    let (p, id, heard) = window(&mut cx, vec![film("a.mp4")]);
    p.update(&mut cx, |p, _| p.set_arrows_ask(true));
    for key in ["right", "left", "down", "up"] {
        press(&mut cx, id, key);
    }
    let asked = [Arrow::Right, Arrow::Left, Arrow::Down, Arrow::Up].map(Event::Arrow);
    assert_eq!(*heard.borrow(), asked);

    // So do swipes, which find no other item to go to.
    heard.borrow_mut().clear();
    let pager = by_test_id(&mut cx, id, "nd-preview-pager").expect("the pages").id;
    let swipes = [
        (SwipeDirection::Forward, SwipeEnd::Committed),
        (SwipeDirection::Back, SwipeEnd::Committed),
        (SwipeDirection::Forward, SwipeEnd::FellShort),
    ];
    for (direction, end) in swipes {
        let phase = if end == SwipeEnd::Committed { GesturePhase::Ended } else { GesturePhase::Cancelled };
        cx.emit(pager, SwipePageEvent { direction, progress: 1., travel: 0., phase, end: Some(end) });
        cx.run_until_idle();
    }
    assert_eq!(*heard.borrow(), [Arrow::Right, Arrow::Left].map(Event::Arrow));
}

#[test]
fn a_file_that_nothing_is_known_of_is_not_what_was_in_memory() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("note.txt");
    let next = seen(&path, 50);
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![Item { id: next.id.clone(), ..bytes("note.txt", b"In memory") }]);
    assert!(text(&mut cx, id).contains("In memory"));
    std::fs::write(&path, "On disk").expect("a file");
    read_again(&p, &mut cx, vec![Item { name: "note.txt".into(), ..next }]);
    let now = text(&mut cx, id);
    assert!(now.contains("On disk") && !now.contains("In memory"), "{now}");
}

#[test]
fn a_file_that_was_not_there_is_looked_for_each_time() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.txt");
    let item = seen(&path, 50);
    let mut cx = TestApp::new();
    let (p, id, _) = window(&mut cx, vec![item.clone()]);
    std::fs::write(&path, "Here now").expect("a file");
    read_again(&p, &mut cx, vec![item]);
    assert!(text(&mut cx, id).contains("Here now"));
}

#[test]
fn a_document_finds_its_pictures_beside_the_path_it_is_asked_for_by() {
    use nd::components::media::ImageProps;

    let dir = tempfile::tempdir().expect("a folder");
    // Pictures are found by a path without links in it.
    let root = dir.path().canonicalize().expect("a folder");
    let folders = ["first", "second"].map(|name| root.join(name));
    for folder in &folders {
        std::fs::create_dir(folder).expect("a folder");
        std::fs::write(folder.join("beside.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").expect("a file");
    }
    std::fs::write(folders[0].join("a.md"), "![](beside.svg)").expect("a file");
    std::fs::hard_link(folders[0].join("a.md"), folders[1].join("a.md")).expect("a link");
    let item = |to: usize| Item { id: "one".into(), name: "a.md".into(), ..seen(&folders[to].join("a.md"), 1) };
    let mut cx = TestApp::new();
    let (p, _, _) = window(&mut cx, vec![item(0)]);
    let shows = |cx: &TestApp, folder: &std::path::Path| {
        let of = |node| cx.backend().props(node)?.downcast_ref::<ImageProps>()?.source.clone();
        let all = cx.backend().find(|_, props| props.downcast_ref::<ImageProps>().is_some());
        all.into_iter().filter_map(of).any(|s| s.file_path().is_some_and(|p| p.starts_with(folder)))
    };
    assert!(shows(&cx, &folders[0]));
    read_again(&p, &mut cx, vec![item(1)]);
    assert!(shows(&cx, &folders[1]) && !shows(&cx, &folders[0]));
}

/// A picture that was drawn, and one in its place that is on its way.
#[test]
fn a_picture_shows_until_the_next_one_only_while_it_is_allowed() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.png");
    let loaded = ImageLoaded { width: 1, height: 1, animated: false };
    for how in ["reload", "limit", "rename", "changed", "failed"] {
        let mut cx = TestApp::new();
        std::fs::write(&path, [PNG, &[1; 100]].concat()).expect("a file");
        let (p, id, _) = window(&mut cx, vec![seen(&path, 200).facts(["The first"])]);
        let first = views(&cx)[0];
        cx.emit(first, loaded);
        cx.run_until_idle();
        std::fs::write(&path, [PNG, b"2"].concat()).expect("a file");
        read_again(&p, &mut cx, vec![seen(&path, 200).facts(["The second"])]);
        let both = views(&cx);
        assert!(both.len() == 2 && both[0] == first, "{how}: {both:?}");
        assert!(text(&mut cx, id).contains("The first"), "{how}");
        let shows_first = match how {
            "reload" => {
                p.update(&mut cx, |p, cx| {
                    p.reload(cx);
                    p.read_now(cx);
                });
                cx.run_until_idle();
                true
            }
            "limit" => {
                p.update(&mut cx, |p, cx| p.set_items([seen(&path, 9).facts(["The second"])], cx));
                cx.run_until_idle();
                assert!(!text(&mut cx, id).contains("The first"), "it goes at once");
                false
            }
            "rename" => {
                let item = Item { name: "b.png".into(), ..seen(&path, 200).facts(["The second"]) };
                p.update(&mut cx, |p, cx| p.set_items([item], cx));
                cx.emit(both[1], loaded);
                cx.run_until_idle();
                assert_eq!(cx.window(id).expect("a window").title().to_string(), "b.png");
                false
            }
            "changed" => {
                std::fs::write(&path, [PNG, b"333"].concat()).expect("a file");
                let error = {
                    let source = cx.backend().props(both[1]).and_then(|p| p.downcast_ref::<ImageViewProps>()).cloned();
                    let request = DecodeRequest::at(source.expect("a view").source, 64., 64., 1., ImageFit::Contain);
                    let (tx, rx) = std::sync::mpsc::channel();
                    ImagePipeline::global().load(request, move |loaded| drop(tx.send(loaded.err())));
                    rx.recv().expect("an answer").expect("no picture")
                };
                assert!(is_changed(&error));
                cx.emit(both[1], ImageFailed { error });
                cx.run_until_idle();
                true
            }
            _ => {
                cx.emit(both[1], ImageFailed { error: "damaged".into() });
                cx.run_until_idle();
                assert!(views(&cx).is_empty());
                false
            }
        };
        p.update(&mut cx, |p, cx| p.read_now(cx));
        cx.run_until_idle();
        let now = text(&mut cx, id);
        assert_eq!(now.contains("The first"), shows_first, "{how}: {now}");
        assert_eq!(now.contains("The second"), !shows_first, "{how}: {now}");
        assert_eq!(views(&cx).contains(&first), shows_first, "{how}");
        if let (true, Some(last)) = (shows_first, views(&cx).last()) {
            cx.emit(*last, loaded);
            cx.run_until_idle();
            assert!(views(&cx) == [*last] && text(&mut cx, id).contains("The second"), "{how}");
        }
    }
}
