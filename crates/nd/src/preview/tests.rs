use super::page::Job;
use super::readers::Queue;
use super::*;
use crate::components::media::{ImageProps, ImageViewProps};
use crate::test::{TestApp, text};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};

/// What waits for a host is one list for the process, so the tests that run it take turns.
static HOST: Mutex<()> = Mutex::new(());

fn words(id: &'static str) -> Item {
    Item::new(id, id, Content::Ready(Data::Bytes { key: id.into(), bytes: Arc::from(&b"text"[..]) }))
}

/// An item of the file at `path` as it is now, to be read in any other state up to `most` bytes long.
fn seen(path: &Path, name: &str, mime: &str, most: u64) -> Item {
    let state = FileState { most, ..FileState::now(path) };
    let content = Content::Ready(Data::File { path: path.to_path_buf(), state });
    Item::new("one", name.to_owned(), content).mime(mime.to_owned())
}

/// Runs the host's part of the app until `is_so`, with the timers and threads it has outside a test.
fn until(cx: &mut TestApp, what: &str, mut is_so: impl FnMut(&mut TestApp) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while !is_so(cx) {
        assert!(std::time::Instant::now() < end, "{what}");
        crate::system::run_pending(cx);
        cx.run_until_idle();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn reading(p: &Entity<Preview>, cx: &TestApp, id: &str) -> Cancel {
    let page = p.read(cx).pages.get(id);
    page.and_then(|p| p.reading.as_ref()).map(|r| r.cancel.0.clone()).expect("a read")
}

/// A read as its thread has it: begun, and with its answer still to come.
struct Taken {
    id: SharedString,
    turn: u64,
    job: Job,
    cancel: Cancel,
}

/// Begins the read that waits for `id`, as its thread does.
fn take(p: &mut Preview, id: &str) -> Option<Taken> {
    let page = p.pages.get_mut(id)?;
    let turn = page.reading.as_ref()?.turn;
    let (job, cancel) = page.begin(turn)?;
    Some(Taken { id: id.to_owned().into(), turn, job, cancel })
}

fn run(taken: &Taken) -> Loaded {
    let Asked { data, name, mime } = &taken.job.asked;
    nd_preview::read(data, name, mime, &taken.cancel)
}

#[test]
fn another_request_ends_a_read_and_the_same_one_waits_for_it() {
    let mut cx = TestApp::new();
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    p.update(&mut cx, |p, cx| p.set_items([words("a.txt")], cx));
    let first = reading(&p, &cx, "a.txt");
    p.update(&mut cx, |p, cx| p.set_items([words("a.txt")], cx));
    assert!(!first.is_cancelled());
    let renamed = Item { name: "b.txt".into(), ..words("a.txt") };
    p.update(&mut cx, |p, cx| p.set_items([renamed], cx));
    assert!(first.is_cancelled());
    let second = reading(&p, &cx, "a.txt");
    p.update(&mut cx, |p, cx| p.set_items([words("c.txt")], cx));
    assert!(second.is_cancelled());
    let third = reading(&p, &cx, "c.txt");
    drop(p);
    cx.run_until_idle();
    assert!(third.is_cancelled());
}

#[test]
fn a_reload_during_a_read_shows_that_and_reads_again() {
    let mut cx = TestApp::new();
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    p.update(&mut cx, |p, cx| {
        p.set_items([words("a.txt")], cx);
        let taken = take(p, "a.txt").expect("a read");
        p.reload(cx);
        assert!(!taken.cancel.is_cancelled());
        p.loaded(&taken.id, taken.turn, run(&taken), cx);
        let shown = p.screen().expect("the first").turn;
        p.read_now(cx);
        assert!(p.screen().expect("the second").turn > shown);
        assert!(p.page_mut().expect("a page").reading.is_none());
    });
}

#[cfg(unix)]
#[test]
fn what_was_read_for_a_request_in_between_is_never_shown() {
    let mut cx = TestApp::new();
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let dir = tempfile::tempdir().expect("a folder");
    let link = dir.path().join("live.bin");
    let select = |name: &str, body: &str, mime: &str| {
        let (path, next) = (dir.path().join(name), dir.path().join("next"));
        if !path.exists() {
            std::fs::write(&path, body).expect("a file");
        }
        std::os::unix::fs::symlink(&path, &next).expect("a link");
        std::fs::rename(next, &link).expect("replaced");
        seen(&link, name, mime, u64::MAX)
    };
    p.update(&mut cx, |p, cx| {
        p.set_items([select("a.txt", "Alpha", "text/plain")], cx);
        p.read_now(cx);
        p.set_items([select("b.png", "Beta", "image/png")], cx);
        assert!(p.screen().is_none(), "a text is no picture");
        let between = take(p, "one").expect("a read");
        let found = run(&between);
        let last = select("a.txt", "Alpha", "text/plain");
        p.set_items([last.clone()], cx);
        p.loaded(&between.id, between.turn, found, cx);
        assert!(p.screen().is_none());
        p.read_now(cx);
        let screen = p.screen().expect("the last");
        assert!(screen.asked == Asked::of(&last).expect("a file") && screen.document.is_some());
    });
}

/// Readers that hang on files whose names start with "stuck" until the flag is set, and how many do.
fn hanging(cx: &mut TestApp, most: usize, deadline: Duration) -> (Arc<AtomicBool>, Arc<AtomicUsize>) {
    let (freed, hung) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (is_free, count) = (freed.clone(), hung.clone());
    let read = move |Job { asked, .. }: &Job, _: &Cancel| {
        let stamp = asked.data.path().and_then(FileStamp::at);
        if asked.name.starts_with("stuck") && !is_free.load(SeqCst) {
            count.fetch_add(1, SeqCst);
            while !is_free.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            count.fetch_sub(1, SeqCst);
        }
        Loaded { content: Ok(Shown::Nothing), stamp, is_changing: false, file: None }
    };
    let patience = Duration::from_millis(300);
    cx.set_global(Readers { read: Arc::new(read), most, patience, deadline, ..Readers::default() });
    (freed, hung)
}

fn trouble(p: &Entity<Preview>, cx: &TestApp) -> Option<Trouble> {
    p.read(cx).screen()?.content.as_ref().err().copied()
}

#[test]
fn a_read_that_hangs_holds_up_no_newer_one_and_comes_too_late() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.txt");
    let mut cx = TestApp::new();
    let (freed, hung) = hanging(&mut cx, 8, Duration::from_secs(600));
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    std::fs::write(&path, "one").expect("a file");
    p.update(&mut cx, |p, cx| p.set_items([seen(&path, "stuck.txt", "", u64::MAX)], cx));
    until(&mut cx, "the first hangs", |_| hung.load(SeqCst) == 1);
    std::fs::write(&path, "the second").expect("a file");
    let newest = FileStamp::at(&path);
    p.update(&mut cx, |p, cx| p.set_items([seen(&path, "free.txt", "", u64::MAX)], cx));
    let found = |p: &Entity<Preview>, cx: &TestApp| p.read(cx).screen().and_then(|screen| screen.found);
    until(&mut cx, "the newest is read", |cx| found(&p, cx) == newest);
    assert!(hung.load(SeqCst) == 1 && trouble(&p, &cx).is_none());
    std::fs::write(&path, "and a third").expect("a file");
    freed.store(true, SeqCst);
    until(&mut cx, "the first ends", |_| hung.load(SeqCst) == 0);
    std::thread::sleep(Duration::from_millis(50));
    crate::system::run_pending(&mut cx);
    cx.run_until_idle();
    assert_eq!(found(&p, &cx), newest);
}

#[test]
fn files_that_hang_take_so_many_threads_and_no_more() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let (freed, hung) = hanging(&mut cx, 2, Duration::from_millis(600));
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    p.update(&mut cx, |p, cx| p.set_items(["stuck1", "stuck2", "stuck3", "a.txt"].map(words), cx));
    for n in [1, 2] {
        until(&mut cx, "it hangs", |_| hung.load(SeqCst) == n);
        p.update(&mut cx, |p, cx| p.step(1, cx));
    }
    for _ in 0..2 {
        until(&mut cx, "it says so", |cx| trouble(&p, cx) == Some(Trouble::TooLong));
        assert_eq!(hung.load(SeqCst), 2);
        p.update(&mut cx, |p, cx| p.step(1, cx));
    }
    freed.store(true, SeqCst);
    until(&mut cx, "they end", |_| hung.load(SeqCst) == 0);
    p.update(&mut cx, |p, cx| p.again(&"a.txt".into(), cx));
    until(&mut cx, "it is read", |cx| p.read(cx).content().is_some());
}

/// A reader for the test's own answers.
fn answering(cx: &mut TestApp, answer: impl Fn(&Job) -> Loaded + Send + Sync + 'static) {
    cx.set_global(Readers { read: Arc::new(move |job, _| answer(job)), ..Readers::default() });
}

#[test]
fn a_file_that_is_written_all_the_time_is_shown_and_told_of_once() {
    let mut cx = TestApp::new();
    answering(&mut cx, |_| Loaded { content: Ok(Shown::Nothing), stamp: None, is_changing: true, file: None });
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let heard = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = heard.clone();
    p.update(&mut cx, |p, _| p.on_event(move |e, _| sink.borrow_mut().push(e.clone())));
    let show = |cx: &mut TestApp, id| {
        p.update(cx, |p, cx| {
            p.set_items([words(id)], cx);
            p.read_now(cx);
            assert!(p.content().is_some());
        });
        cx.run_until_idle();
    };
    let changed = |id: &'static str| heard.borrow().iter().filter(|e| **e == Event::Changed(id.into())).count();
    show(&mut cx, "a.log");
    show(&mut cx, "a.log");
    assert_eq!(changed("a.log"), 1);
    show(&mut cx, "b.log");
    show(&mut cx, "a.log");
    assert_eq!((changed("a.log"), changed("b.log")), (2, 1));
}

/// A song as an item of the test, which nothing plays.
fn song(id: &'static str) -> Item {
    let wave = b"RIFF\x24\0\0\0WAVEfmt ";
    Item::new(id, id, Content::Ready(Data::Bytes { key: id.into(), bytes: Arc::from(&wave[..]) }))
}

#[test]
fn a_song_that_was_read_beforehand_plays_once_the_user_comes_to_it() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let p = cx.new(|cx| Preview::new(Form::Window, cx));
    p.update(&mut cx, |p, cx| {
        p.set_items([words("a.txt"), song("b.wav")], cx);
        p.read_now(cx);
        assert!(p.sound.is_none());
        p.step(1, cx);
        assert!(matches!(p.content(), Some(Shown::Audio(..))));
        assert!(p.is_playing() && p.sound.is_some());
        p.set_autoplay(false);
        p.step(-1, cx);
        p.step(1, cx);
        assert!(!p.is_playing() && p.sound.is_none());
    });
}

/// Eight reads hang, seven go on hanging, and the one that waits has the thread of the eighth.
#[test]
fn a_thread_that_is_free_is_used() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let (hung, freed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (count, free) = (hung.clone(), freed.clone());
    let read = move |job: &Job, _: &Cancel| {
        let number: usize = job.asked.name.parse().expect("a number");
        count.fetch_add(1, SeqCst);
        while number < 8 && free.load(SeqCst) <= number {
            std::thread::sleep(Duration::from_millis(2));
        }
        count.fetch_sub(1, SeqCst);
        Loaded { content: Ok(Shown::Nothing), stamp: None, is_changing: false, file: None }
    };
    let patience = Duration::from_secs(10);
    cx.set_global(Readers { read: Arc::new(read), patience, ..Readers::default() });
    let running = Readers::of(&mut cx).running;
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    for (number, name) in ["0", "1", "2", "3", "4", "5", "6", "7", "8"].into_iter().enumerate() {
        p.update(&mut cx, |p, cx| p.set_items([words(name)], cx));
        if number < 8 {
            until(&mut cx, "it hangs", |_| hung.load(SeqCst) == number + 1);
        }
    }
    let waits = std::time::Instant::now();
    until(&mut cx, "the ninth would have begun", |_| waits.elapsed() > SETTLE * 3);
    assert!(hung.load(SeqCst) == 8 && running.load(SeqCst) == 8 && p.read(&cx).screen().is_none());
    freed.store(1, SeqCst);
    until(&mut cx, "the ninth is read", |cx| p.read(cx).screen().is_some());
    assert!(trouble(&p, &cx).is_none() && running.load(SeqCst) == 7);
    freed.store(8, SeqCst);
    until(&mut cx, "the threads end", |_| running.load(SeqCst) == 0);
}

/// Each read takes longer than a newer one of the same file waits for it.
#[test]
fn a_file_that_is_asked_for_all_the_time_is_shown() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    for slow in [20, 600] {
        let mut cx = TestApp::new();
        let read = move |_: &Job, _: &Cancel| {
            std::thread::sleep(Duration::from_millis(slow));
            Loaded { content: Ok(Shown::Nothing), stamp: None, is_changing: false, file: None }
        };
        let patience = Duration::from_millis(200);
        cx.set_global(Readers { read: Arc::new(read), patience, ..Readers::default() });
        let running = Readers::of(&mut cx).running;
        let p = cx.new(|cx| Preview::new(Form::Pane, cx));
        p.update(&mut cx, |p, cx| p.set_items([words("a.log")], cx));
        let mut turns = std::collections::HashSet::new();
        until(&mut cx, "it shows and is read again", |cx| {
            p.update(cx, |p, cx| p.reload(cx));
            turns.extend(p.read(cx).screen().map(|screen| screen.turn));
            turns.len() > 1
        });
        p.update(&mut cx, |p, cx| p.close(cx));
        until(&mut cx, "the threads end", |_| running.load(SeqCst) == 0);
    }
}

#[test]
fn what_waits_for_a_thread_has_none() {
    static QUEUE: Queue = Queue::new(3);
    static IS_FREE: AtomicBool = AtomicBool::new(false);
    static BEGUN: AtomicUsize = AtomicUsize::new(0);
    let here = std::thread::current().id();
    let (tx, rx) = std::sync::mpsc::channel();
    let tasks: Vec<_> = (0..14)
        .map(|n| {
            let (cancel, tx) = (Cancel::default(), tx.clone());
            QUEUE.push(cancel.clone(), move || {
                BEGUN.fetch_add(1, SeqCst);
                while !IS_FREE.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert_ne!(std::thread::current().id(), here);
                assert_ne!(n, 1, "one that panics keeps no other from its turn");
                tx.send(n).expect("the test");
            });
            cancel
        })
        .collect();
    while BEGUN.load(SeqCst) < 3 {
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(BEGUN.load(SeqCst), 3);
    for task in &tasks[3..12] {
        task.cancel();
    }
    IS_FREE.store(true, SeqCst);
    drop(tx);
    let mut done: Vec<i32> = [(); 4].map(|()| rx.recv_timeout(Duration::from_secs(20)).expect("its turn")).into();
    done.sort_unstable();
    assert_eq!(done, [0, 2, 12, 13]);
    assert!(rx.recv_timeout(Duration::from_secs(20)).is_err() && BEGUN.load(SeqCst) == 5);
}

/// A film that its player is told no more of than its path, in the state it was read in.
fn loose_films(cx: &mut TestApp) {
    answering(cx, |job| {
        let Asked { data, name, mime } = &job.asked;
        let mut loaded = nd_preview::read(data, name, mime, &Cancel::default());
        if let Ok(Shown::Video(film)) = &mut loaded.content {
            *film = nd_preview::OnDisk::by_path(&film.path);
        }
        loaded
    });
}

const FILM: &[u8] = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";

#[test]
fn a_film_that_cannot_be_pinned_is_never_one_that_was_read_beforehand() {
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("clip.mp4");
    std::fs::write(&path, FILM).expect("a film");
    loose_films(&mut cx);
    let p = cx.new(|cx| Preview::new(Form::Window, cx));
    p.update(&mut cx, |p, cx| {
        p.set_items([words("a.txt"), seen(&path, "clip.mp4", "video/mp4", 24)], cx);
        p.read_now(cx);
        std::fs::write(dir.path().join("next"), "another file, which is longer").expect("a file");
        std::fs::rename(dir.path().join("next"), &path).expect("replaced");
        p.step(1, cx);
        assert!(p.content().is_none(), "nothing plays before it is read");
        p.read_now(cx);
        assert!(matches!(p.screen().expect("why").content, Err(Trouble::Changed)));
    });
}

/// The file is another one by the time its player opens it.
#[test]
fn a_film_that_cannot_be_pinned_is_looked_at_once_its_player_has_it() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("clip.mp4");
    std::fs::write(&path, FILM).expect("a film");
    loose_films(&mut cx);
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let ready = |cx: &mut TestApp| {
        p.update(cx, |p, cx| {
            let turn = p.screen().expect("a film").turn;
            p.opened(turn, cx);
        });
    };
    p.update(&mut cx, |p, cx| {
        p.set_items([seen(&path, "clip.mp4", "video/mp4", 24)], cx);
        p.read_now(cx);
    });
    let turn = p.read(&cx).screen().expect("a film").turn;
    ready(&mut cx);
    let looks = std::time::Instant::now();
    until(&mut cx, "it was looked at", |_| looks.elapsed() > Duration::from_millis(100));
    assert!(p.read(&cx).plays() && p.read(&cx).screen().expect("a film").turn == turn);
    std::fs::write(&path, [FILM, b"and more"].concat()).expect("a file");
    ready(&mut cx);
    until(&mut cx, "it is taken off", |cx| trouble(&p, cx) == Some(Trouble::Changed));
}

/// It says that it cannot play what is not the file that was read any more.
#[test]
fn a_film_that_does_not_play_is_looked_at_before_that_is_said() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("clip.mp4");
    let trial = |cx: &mut TestApp, most: u64| {
        std::fs::write(&path, FILM).expect("a film");
        loose_films(cx);
        let p = cx.new(|cx| Preview::new(Form::Pane, cx));
        p.update(cx, |p, cx| {
            p.set_items([seen(&path, "clip.mp4", "video/mp4", most)], cx);
            p.read_now(cx);
        });
        p
    };
    let fails = |p: &Entity<Preview>, cx: &mut TestApp| {
        p.update(cx, |p, cx| {
            let turn = p.screen().expect("a film").turn;
            p.look(turn, false, cx);
        });
    };
    let mut cx = TestApp::new();
    let p = trial(&mut cx, 24);
    std::fs::write(&path, "a text, which is longer than that").expect("a file");
    fails(&p, &mut cx);
    until(&mut cx, "it is another one, and too long", |cx| trouble(&p, cx) == Some(Trouble::Changed));

    let p = trial(&mut cx, u64::MAX);
    let first = p.read(&cx).screen().expect("a film").turn;
    std::fs::write(&path, [FILM, b"and more"].concat()).expect("a file");
    fails(&p, &mut cx);
    let turn = |p: &Entity<Preview>, cx: &TestApp| p.read(cx).screen().map(|screen| screen.turn);
    until(&mut cx, "the one that is there is read", |cx| turn(&p, cx).is_some_and(|turn| turn > first));
    assert!(p.read(&cx).plays());
    fails(&p, &mut cx);
    until(&mut cx, "that one does not play", |cx| trouble(&p, cx) == Some(Trouble::Unsupported));
}

/// No thread is free, and the user goes from film to film.
#[test]
fn a_look_at_a_film_takes_a_reader_and_waits_for_one() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().expect("a folder");
    loose_films(&mut cx);
    let readers = Readers::of(&mut cx);
    readers.running.store(readers.most, SeqCst);
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let path = |n: u64| dir.path().join(format!("{n}.mp4"));
    for n in 0..16 {
        std::fs::write(path(n), FILM).expect("a film");
        p.update(&mut cx, |p, cx| {
            p.set_items([seen(&path(n), "clip.mp4", "video/mp4", 24)], cx);
            p.read_now(cx);
            let turn = p.screen().expect("a film").turn;
            p.opened(turn, cx);
        });
        std::fs::write(path(n), "a text, which is longer than that").expect("a file");
    }
    let look = |cx: &TestApp| p.read(cx).screen().and_then(|s| s.look.as_ref()).map(|look| look.is_begun);
    assert_eq!((look(&cx), readers.running.load(SeqCst)), (Some(false), readers.most));
    readers.running.store(readers.most - 1, SeqCst);
    until(&mut cx, "the last one is looked at", |cx| trouble(&p, cx) == Some(Trouble::Changed));
    until(&mut cx, "its thread ends", |_| readers.running.load(SeqCst) == readers.most - 1);
}

/// The player has the file itself where no limit was asked for, and goes on with what is appended.
#[cfg(target_os = "linux")]
#[test]
fn what_plays_without_a_limit_stops_when_one_is_asked_for() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().expect("a folder");
    for (name, mime, body) in [("a.mp4", "video/mp4", FILM), ("a.wav", "audio/wav", b"RIFF\x24\0\0\0WAVEfmt ")] {
        let path = dir.path().join(name);
        std::fs::write(&path, body).expect("a file");
        let p = cx.new(|cx| Preview::new(Form::Window, cx));
        p.update(&mut cx, |p, cx| {
            let most = body.len() as u64;
            let ask = |most| seen(&path, name, mime, most);
            let limited = ask(most);
            p.set_items([ask(u64::MAX)], cx);
            p.read_now(cx);
            assert!(p.plays() && p.is_playing(), "{name}");
            std::fs::File::options().append(true).open(&path).expect("it").set_len(5000).expect("longer");
            p.set_items([limited], cx);
            assert!(p.content().is_none() && p.sound.is_none(), "{name}");
            p.read_now(cx);
            assert!(!p.plays(), "{name}: it is longer than that");

            // One that has its limit goes on when there is a wider one, until that is read.
            p.set_items([ask(9000)], cx);
            p.read_now(cx);
            assert!(p.plays(), "{name}");
            p.set_items([ask(u64::MAX)], cx);
            assert!(p.plays(), "{name}");
        });
    }
}

/// An item that is only a path does not say that its file was written.
#[test]
fn a_file_that_is_only_a_path_is_looked_at_for_each_request() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.txt");
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    answering(&mut cx, move |job| {
        count.fetch_add(1, SeqCst);
        let Asked { data, name, mime } = &job.asked;
        nd_preview::read(data, name, mime, &Cancel::default())
    });
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let ask = |cx: &mut TestApp, facts: &'static str| {
        p.update(cx, |p, cx| p.set_items([Item::file(&path).facts([facts])], cx));
    };
    let shown = |cx: &TestApp| {
        let screen = p.read(cx).screen().expect("a text");
        (screen.item.facts[0].to_string(), screen.found, screen.turn)
    };
    let settled = |cx: &mut TestApp| {
        until(cx, "it is read", |cx| p.read(cx).pages.values().all(|page| page.reading.is_none()));
    };
    std::fs::write(&path, "alpha").expect("a file");
    ask(&mut cx, "first");
    settled(&mut cx);
    let (first, alpha) = (shown(&cx), FileStamp::at(&path));
    assert_eq!((&*first.0, first.1), ("first", alpha));

    // The same file has its new facts without being read.
    ask(&mut cx, "second");
    assert_eq!(shown(&cx), first, "the facts go with the content until it is looked at");
    settled(&mut cx);
    assert_eq!(shown(&cx), ("second".into(), alpha, first.2));
    assert_eq!(reads.load(SeqCst), 1);

    std::fs::write(&path, "beta, and more").expect("a file");
    ask(&mut cx, "third");
    assert_eq!(shown(&cx).0, "second");
    settled(&mut cx);
    assert_eq!((shown(&cx).0.as_str(), shown(&cx).1), ("third", FileStamp::at(&path)));

    // What a read found that had begun before the request has the facts of the one before it.
    std::fs::write(&path, "gamma").expect("a file");
    ask(&mut cx, "fourth");
    p.update(&mut cx, |p, cx| {
        let id = p.current().expect("it").id.clone();
        let taken = take(p, &id).expect("a read");
        let found = run(&taken);
        std::fs::write(&path, "delta, the last").expect("a file");
        p.set_items([Item::file(&path).facts(["fifth"])], cx);
        p.loaded(&taken.id, taken.turn, found, cx);
    });
    assert_eq!(shown(&cx).0, "fourth");
    settled(&mut cx);
    assert_eq!((shown(&cx).0.as_str(), shown(&cx).1), ("fifth", FileStamp::at(&path)));
}

/// Its threads come free after another request of the same item had waited for most of the time.
#[test]
fn another_request_waits_as_long_as_the_first() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cx = TestApp::new();
    let (freed, hung) = hanging(&mut cx, 1, Duration::from_secs(30));
    let patience = Duration::from_millis(1500);
    let readers = Readers { patience, ..Readers::of(&mut cx) };
    cx.set_global(readers.clone());
    let named = |name: &'static str| Item { name: name.into(), ..words("one") };
    let (p, other) = (cx.new(|cx| Preview::new(Form::Pane, cx)), cx.new(|cx| Preview::new(Form::Pane, cx)));
    p.update(&mut cx, |p, cx| p.set_items([named("stuck")], cx));
    until(&mut cx, "it hangs", |_| hung.load(SeqCst) == 1);
    other.update(&mut cx, |p, cx| p.set_items([named("a.txt")], cx));
    let waits = std::time::Instant::now();
    until(&mut cx, "it waits", |_| waits.elapsed() > patience * 7 / 10);
    assert!(trouble(&other, &cx).is_none());
    other.update(&mut cx, |p, cx| p.set_items([named("b.txt")], cx));
    until(&mut cx, "the first would be given up", |_| waits.elapsed() > patience + CHECK * 2);
    assert!(other.read(&cx).screen().is_none());
    freed.store(true, SeqCst);
    until(&mut cx, "it is answered", |cx| other.read(cx).screen().is_some());
    assert!(trouble(&other, &cx).is_none(), "a thread was free");
}

/// Three films hang, and the ones that wait behind them are not wanted any more.
#[test]
fn a_poster_that_nobody_wants_holds_nothing() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    static ARE_FREE: AtomicBool = AtomicBool::new(false);
    static HUNG: AtomicUsize = AtomicUsize::new(0);
    for _ in 0..3 {
        POSTERS.push(Cancel::default(), || {
            HUNG.fetch_add(1, SeqCst);
            while !ARE_FREE.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
        });
    }
    while HUNG.load(SeqCst) < 3 {
        std::thread::sleep(Duration::from_millis(2));
    }
    let bytes: Arc<[u8]> = Arc::from(FILM);
    let held = Arc::new(());
    let tasks: Vec<_> = (0..256)
        .map(|_| {
            let (data, held) = (Data::Bytes { key: "a".into(), bytes: bytes.clone() }, held.clone());
            poster(data, Duration::ZERO, 16, move |_, _| drop(held))
        })
        .collect();
    assert_eq!((Arc::strong_count(&held), Arc::strong_count(&bytes)), (257, 257));
    drop(tasks);
    let left = (Arc::strong_count(&held), Arc::strong_count(&bytes));
    ARE_FREE.store(true, SeqCst);
    assert_eq!(left, (1, 1));
}

/// Each change of an item waits for the ones after it, and none takes a thread for that.
#[cfg(target_os = "linux")]
#[test]
fn changes_in_a_row_share_one_timer() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let timers = || {
        let tasks = std::fs::read_dir("/proc/self/task").expect("threads").flatten();
        let names = tasks.filter_map(|task| std::fs::read_to_string(task.path().join("comm")).ok());
        names.filter(|name| name.trim() == "nd-after").count()
    };
    let mut cx = TestApp::new();
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let before = crate::system::alarms();
    for n in 0..64 {
        let item = Item { name: format!("{n}.txt").into(), ..words("one") };
        p.update(&mut cx, |p, cx| p.set_items([item], cx));
    }
    // One that begins the reads, one that looks after them, and the two of the window's controls.
    let more = crate::system::alarms().saturating_sub(before);
    assert!(more <= 4 && timers() <= 1, "{more} timers in {} threads", timers());
    until(&mut cx, "the last is read", |cx| p.read(cx).screen().is_some());
    assert_eq!(&*p.read(&cx).screen().expect("it").item.name, "63.txt");
}

/// The picture on its way is too long for a new request, and the one that the user sees is not.
#[test]
fn the_picture_that_is_seen_stays_when_only_the_next_one_is_refused() {
    let mut cx = TestApp::new();
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("a.png");
    let write = |length: usize| {
        std::fs::write(&path, [b"\x89PNG\r\n\x1a\n".as_slice(), &vec![0; length]].concat()).expect("a picture");
    };
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    p.update(&mut cx, |p, cx| {
        let ask = |most, facts| seen(&path, "a.png", "image/png", most).facts([facts]);
        write(2);
        p.set_items([ask(200, "seen")], cx);
        p.read_now(cx);
        let seen = p.screen().expect("a picture").drawing;
        p.drawn(&"one".into(), seen, Ok(()), cx);
        write(100);
        p.set_items([ask(200, "next")], cx);
        p.read_now(cx);
        assert!(p.screen().expect("the next").before.is_some());
        write(3);
        p.set_items([ask(11, "last")], cx);
        let screen = p.screen().expect("the one that is seen");
        assert_eq!((screen.drawing, screen.before.is_none(), &*screen.item.facts[0]), (seen, true, "seen"));
        p.read_now(cx);
        let screen = p.screen().expect("the last");
        assert_eq!(screen.before.as_ref().map(|before| before.drawing), Some(seen));
        assert_eq!((&*screen.item.facts[0], &*screen.labelled().facts[0]), ("last", "seen"));
    });
}

/// Each of these is another request, so what was read for the one before does not answer it.
#[test]
fn only_a_request_that_is_the_same_in_all_its_parts_is_answered_without_a_read() {
    let dir = tempfile::tempdir().expect("a folder");
    let (path, other) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    std::fs::write(&path, "text").expect("a file");
    std::fs::hard_link(&path, &other).expect("a link");
    let first = seen(&path, "a.txt", "text/plain", 9);
    let of = |data| Item { content: Content::Ready(data), ..first.clone() };
    let unknown = FileState { stamp: None, most: 9 };
    let mut cx = TestApp::new();
    let p = cx.new(|cx| Preview::new(Form::Pane, cx));
    let mut is_read = |last: &Item, next: &Item| {
        p.update(&mut cx, |p, cx| {
            p.close(cx);
            p.set_items([last.clone()], cx);
            p.read_now(cx);
            assert!(p.screen().is_some_and(|screen| screen.content.is_ok()));
            p.set_items([next.clone()], cx);
            p.page_mut().expect("a page").reading.is_some()
        })
    };
    assert!(!is_read(&first, &first));
    assert!(!is_read(&first, &first.clone().facts(["others"])));
    for next in [
        seen(&path, "a.txt", "text/plain", 10),
        seen(&other, "a.txt", "text/plain", 9),
        seen(&path, "b.txt", "text/plain", 9),
        seen(&path, "a.txt", "text/markdown", 9),
        of(Data::Path(path.clone())),
        of(Data::Bytes { key: "a".into(), bytes: Arc::from(&b"text"[..]) }),
    ] {
        assert!(is_read(&first, &next) && is_read(&next, &first), "{next:?}");
    }
    let unknown = of(Data::File { path: path.clone(), state: unknown });
    assert!(is_read(&first, &unknown) && is_read(&unknown, &unknown), "nothing is known of the file");
    assert!(!is_read(&unknown, &first), "it was found in the state that is asked for now");
}

/// Where a player only takes a path, what is there may be another file once the user comes to it.
#[test]
fn a_film_that_cannot_be_pinned_is_read_again_when_the_user_comes_to_it() {
    let mut cx = TestApp::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    answering(&mut cx, move |job| {
        let film = Shown::Video(nd_preview::OnDisk::by_path(Path::new("a.mp4")));
        let is_film = job.asked.name.ends_with(".mp4");
        count.fetch_add(usize::from(is_film), SeqCst);
        let content = Ok(if is_film { film } else { Shown::Nothing });
        Loaded { content, stamp: None, is_changing: false, file: None }
    });
    let p = cx.new(|cx| Preview::new(Form::Window, cx));
    p.update(&mut cx, |p, cx| {
        p.set_items(["a.txt", "b.mp4"].map(words), cx);
        p.read_now(cx);
        assert_eq!(reads.load(SeqCst), 1);
        p.step(1, cx);
        assert!(p.content().is_none(), "nothing plays before that");
        p.read_now(cx);
        assert!(p.plays() && reads.load(SeqCst) == 2);
        p.set_items(["a.txt", "b.mp4"].map(words), cx);
        assert!(p.plays());
    });
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

struct Main;

impl Render for Main {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

/// The longest a file may be that is not in the state it was asked for in, where there is a limit.
const SHORT: u64 = 200;
const FILES: [&str; 3] = ["p", "q", "r"];
/// Each file is in both under one name, as two links to it. A picture of another is beside each.
const FOLDERS: [&str; 2] = ["first", "second"];

/// A request, as the test remembers it.
#[derive(Clone, Debug)]
struct Request {
    file: usize,
    /// The write that the file was looked at after.
    write: usize,
    /// The folder it is in, or `None` for its bytes in memory.
    folder: Option<usize>,
    name: &'static str,
    mime: &'static str,
    most: u64,
}

/// A window, the files it shows and everything that was asked of it.
struct Trial {
    cx: TestApp,
    p: Entity<Preview>,
    window: WindowId,
    dir: tempfile::TempDir,
    /// The same without links in its path, which pictures are found by.
    root: PathBuf,
    random: Random,
    /// What was written to each file.
    writes: [Vec<String>; 3],
    requests: Vec<Request>,
    /// The newest request of each item.
    newest: [usize; 2],
    items: [Item; 2],
    taken: Vec<Taken>,
    done: Vec<(Taken, Loaded)>,
}

impl Trial {
    fn new(seed: u64) -> Self {
        let mut cx = TestApp::new();
        cx.set_reduce_motion(true);
        let main = cx.open_window(nd_core::Size { width: 1200., height: 800. }, |_, cx| cx.new(|_| Main)).id();
        let p = cx.new(|cx| Preview::new(Form::Window, cx));
        open(&p, main, &mut cx);
        cx.run_until_idle();
        let window = p.read(&cx).window_id().expect("a window");
        let mut trial = Self {
            cx,
            p,
            window,
            dir: tempfile::tempdir().expect("a folder"),
            root: PathBuf::new(),
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            writes: Default::default(),
            requests: Vec::new(),
            newest: [0; 2],
            items: [words("one"), words("two")],
            taken: Vec::new(),
            done: Vec::new(),
        };
        trial.root = trial.dir.path().canonicalize().expect("a folder");
        for folder in FOLDERS {
            let folder = trial.dir.path().join(folder);
            std::fs::create_dir(&folder).expect("a folder");
            std::fs::write(folder.join("beside.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").expect("a file");
        }
        for file in 0..FILES.len() {
            trial.write(file);
        }
        trial.ask(1);
        trial.ask(0);
        trial
    }

    fn path(&self, folder: usize, file: usize) -> PathBuf {
        self.dir.path().join(FOLDERS[folder]).join(FILES[file])
    }

    /// Writes a file anew: over itself, longer or shorter, or by putting another in its place. No two
    /// writes of it have one length, so none has the stamp of another.
    fn write(&mut self, file: usize) {
        let write = self.writes[file].len();
        let least = if self.random.below(2) == 0 { 60 } else { 1000 };
        let length = least + write;
        let words = format!("body-{}-{write}-end ![](beside.svg) ", FILES[file]);
        let words = format!("{words}{}", "z".repeat(length - words.len()));
        let paths = [0, 1].map(|folder| self.path(folder, file));
        if write > 0 && self.random.below(2) == 0 {
            std::fs::write(&paths[0], &words).expect("a file");
        } else {
            let next = self.dir.path().join("next");
            std::fs::write(&next, &words).expect("a file");
            std::fs::rename(&next, &paths[0]).expect("replaced");
            std::fs::hard_link(&paths[0], &next).expect("a link");
            std::fs::rename(&next, &paths[1]).expect("replaced");
        }
        self.writes[file].push(words);
    }

    /// Looks at a file and asks for it as an item, as the last time or under another name and type.
    fn ask(&mut self, to: usize) {
        let is_known = self.random.below(8) > 0;
        self.ask_for(to, is_known);
    }

    /// The same, with the state of the file known or not.
    fn ask_for(&mut self, to: usize, is_known: bool) {
        let last = self.requests.get(self.newest[to]).filter(|_| self.requests.len() > 1).cloned();
        let any = [SHORT, u64::MAX][self.random.below(2)];
        let (file, folder, name, mime, most) = match last {
            Some(last) if self.random.below(2) > 0 => (last.file, last.folder, last.name, last.mime, any),
            // The same file from somewhere else.
            Some(last) if self.random.below(2) > 0 => {
                (last.file, [None, Some(0), Some(1)][self.random.below(3)], last.name, last.mime, last.most)
            }
            _ => {
                let (name, mime) =
                    [("a.txt", "text/plain"), ("a.md", "text/markdown"), ("b.txt", "text/plain")][self.random.below(3)];
                let folder = [None, Some(0), Some(1)][self.random.below(3)];
                (if to == 1 { 2 } else { self.random.below(2) }, folder, name, mime, any)
            }
        };
        let write = self.writes[file].len() - 1;
        let facts = format!("asked-{}-end", self.requests.len());
        let item = match folder {
            // Now and then of a file that nothing is known of, which is no reason to take it for another.
            Some(folder) => {
                let mut item = seen(&self.path(folder, file), name, mime, most);
                if let Content::Ready(Data::File { state, .. }) = &mut item.content
                    && !is_known
                {
                    state.stamp = None;
                }
                item
            }
            None => {
                let bytes = self.writes[file][write].as_bytes().into();
                let data = Data::Bytes { key: format!("{}-{write}", FILES[file]), bytes };
                Item::new("one", name, Content::Ready(data)).mime(mime)
            }
        };
        self.items[to] = Item { id: ["one", "two"][to].into(), ..item.facts([facts]) };
        self.newest[to] = self.requests.len();
        self.requests.push(Request { file, write, folder, name, mime, most });
    }

    fn submit(&mut self) {
        let items = self.items.clone();
        self.p.update(&mut self.cx, |p, cx| p.set_items(items, cx));
    }

    fn take(&mut self) {
        let taken = self.p.update(&mut self.cx, |p, _| ["one", "two"].map(|id| take(p, id)));
        self.taken.extend(taken.into_iter().flatten());
    }

    fn run(&mut self) {
        if !self.taken.is_empty() {
            let taken = self.taken.swap_remove(self.random.below(self.taken.len()));
            let found = run(&taken);
            self.done.push((taken, found));
        }
    }

    fn deliver(&mut self) {
        if !self.done.is_empty() {
            let (taken, found) = self.done.swap_remove(self.random.below(self.done.len()));
            self.p.update(&mut self.cx, |p, cx| p.loaded(&taken.id, taken.turn, found, cx));
        }
    }

    /// Checks what is on screen against what was asked, for the item beside the current one too, and says
    /// which write of its file each shows.
    fn check(&mut self) -> [Option<usize>; 2] {
        self.cx.run_until_idle();
        let screen = text(&mut self.cx, self.window);
        let title = self.cx.window(self.window).expect("a window").title().to_string();
        let p = self.p.read(&self.cx);
        let asked = |item: &Item| {
            let number = item.facts[0].split('-').nth(1).and_then(|n| n.parse::<usize>().ok());
            &self.requests[number.expect("a request")]
        };
        let shown = p.shown().expect("an item");
        assert_eq!(title, asked(shown).name, "{screen}");
        assert!(screen.contains(asked(shown).name) && screen.contains(&*shown.facts[0]), "{screen}");
        let beside = self.cx.backend().find(|_, props| props.downcast_ref::<ImageProps>().is_some());
        let beside: Vec<_> = beside
            .into_iter()
            .filter_map(|node| {
                let source = self.cx.backend().props(node)?.downcast_ref::<ImageProps>()?.source.clone()?;
                source.file_path().and_then(|path| path.parent().map(Path::to_path_buf))
            })
            .collect();
        let mut folders = Vec::new();
        let shown = [(0, "one"), (1, "two")].map(|(to, id)| {
            let newest = &self.requests[self.newest[to]];
            let bodies: Vec<_> = [&[0, 1][..], &[2]][to]
                .iter()
                .filter_map(|file| {
                    let rest = screen.split_once(&format!("body-{}-", FILES[*file]))?.1;
                    Some((*file, rest.split_once("-end")?.0.parse::<usize>().ok()?))
                })
                .collect();
            let found = p.pages.get(id).and_then(|page| page.screen.as_ref());
            assert!(bodies.len() <= 1, "{screen}");
            let (file, write) = *bodies.first()?;
            let found = found.expect("what is on screen");
            let shown = asked(&found.item);
            assert_eq!((file, shown.name, shown.mime), (newest.file, newest.name, newest.mime), "{screen}");
            assert_eq!((shown.file, shown.folder), (file, newest.folder), "{screen}");
            let length = self.writes[file][write].len() as u64;
            assert!(write == newest.write || newest.folder.is_some() && length <= newest.most, "{newest:?}: {screen}");
            assert_eq!(found.source.is_some(), newest.mime == "text/markdown", "{screen}");
            assert_eq!(found.found.map(|stamp| stamp.length()), newest.folder.map(|_| length), "{screen}");
            if let (Some(folder), "text/markdown") = (newest.folder, newest.mime) {
                folders.push(self.root.join(FOLDERS[folder]));
            }
            Some(write)
        });
        assert!(beside.iter().all(|folder| folders.contains(folder)), "{beside:?} beside {folders:?}");
        assert!(folders.is_empty() || !beside.is_empty(), "{screen}");
        shown
    }

    fn step(&mut self) {
        match self.random.below(16) {
            0 | 1 => {
                let file = self.random.below(FILES.len());
                self.write(file);
            }
            2 | 3 => {
                let to = self.random.below(2);
                self.ask(to);
                self.submit();
            }
            // What the item asked for before, or the same again.
            4 => self.submit(),
            5 => {
                let to = ["one", "two"][self.random.below(2)];
                self.p.update(&mut self.cx, |p, cx| p.show(to, cx));
            }
            6 => {
                for _ in 0..=self.random.below(4) {
                    self.p.update(&mut self.cx, |p, cx| p.reload(cx));
                }
            }
            7..=9 => self.take(),
            10..=12 => self.run(),
            _ => self.deliver(),
        }
    }

    /// Nothing is written any more, and all that was asked is read.
    fn settle(&mut self) {
        self.ask_for(0, true);
        self.ask_for(1, true);
        self.submit();
        loop {
            self.take();
            while !self.taken.is_empty() {
                self.run();
            }
            if self.done.is_empty() {
                break;
            }
            while !self.done.is_empty() {
                self.deliver();
                self.check();
            }
        }
        for to in ["one", "two"] {
            self.p.update(&mut self.cx, |p, cx| p.show(to, cx));
            let index = self.p.read(&self.cx).index;
            let write = self.check()[index];
            let newest = &self.requests[self.newest[index]];
            assert_eq!(write, Some(newest.write));
            let facts = format!("asked-{}-end", self.newest[index]);
            assert!(text(&mut self.cx, self.window).contains(&facts), "the facts of the last request");
        }
    }
}

/// The screen never shows content under a name, a type, a state or a request that it was not read for,
/// and it settles on the last request: whatever is asked, written, read and answered in any order.
#[test]
fn the_screen_shows_only_what_was_read_for_what_is_asked() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut shown = 0;
    for seed in 1..=60 {
        let result = std::panic::catch_unwind(|| {
            let mut trial = Trial::new(seed);
            trial.submit();
            let mut shown = 0;
            for _ in 0..100 {
                trial.step();
                shown += trial.check().iter().flatten().count();
            }
            trial.settle();
            shown
        });
        match result {
            Ok(times) => shown += times,
            Err(why) => {
                eprintln!("the trial of seed {seed}");
                std::panic::resume_unwind(why);
            }
        }
    }
    assert!(shown > 3000, "something was on screen {shown} times");
}

/// A picture that is asked for, written, read, drawn and refused in any order. The user sees one that the
/// newest request allows, with the facts it was asked for with, whichever is on its way.
#[test]
fn the_picture_on_screen_is_one_that_is_allowed_and_has_its_own_facts() {
    let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut seen_drawn, mut seen_both) = (0, 0);
    for seed in 1..=60_u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut cx = TestApp::new();
        cx.set_reduce_motion(true);
        let main = cx.open_window(nd_core::Size { width: 1200., height: 800. }, |_, cx| cx.new(|_| Main)).id();
        let p = cx.new(|cx| Preview::new(Form::Window, cx));
        open(&p, main, &mut cx);
        cx.run_until_idle();
        let window = p.read(&cx).window_id().expect("a window");
        let dir = tempfile::tempdir().expect("a folder");
        let write = |to: usize, length: usize| {
            let picture = [b"\x89PNG\r\n\x1a\n".as_slice(), &vec![0; length]].concat();
            std::fs::write(dir.path().join(["a.png", "b.png"][to]), picture).expect("a picture");
        };
        write(0, 10);
        write(1, 11);
        let mut items: Vec<Item> = Vec::new();
        let (mut taken, mut done, mut drawn) = (Vec::<Taken>::new(), Vec::<(Taken, Loaded)>::new(), Vec::new());
        for step in 0..80 {
            let doing = if step == 0 { 2 } else { random.below(12) };
            match doing {
                0 | 1 => write(random.below(2), 12 + step + [0, 1000][random.below(2)]),
                2 | 3 => {
                    let last = items.last().map_or(0, |item| usize::from(&*item.name == "b.png"));
                    let to = if random.below(8) == 0 { 1 - last } else { last };
                    let name = ["a.png", "b.png"][to];
                    let most = [SHORT, u64::MAX, u64::MAX][random.below(3)];
                    let item = seen(&dir.path().join(name), name, "image/png", most);
                    items.push(item.facts([format!("asked-{}-end", items.len())]));
                    let item = items.last().cloned();
                    p.update(&mut cx, |p, cx| p.set_items(item, cx));
                }
                4 => p.update(&mut cx, |p, cx| p.reload(cx)),
                5 => {
                    let views = cx.backend().find(|_, props| props.downcast_ref::<ImageViewProps>().is_some());
                    if let Some(view) = views.last() {
                        cx.emit(*view, ImageLoaded { width: 1, height: 1, animated: false });
                        drawn = vec![*view];
                    }
                }
                _ => {}
            }
            // One step of a read, or all of them.
            if matches!(doing, 6 | 7 | 11) {
                taken.extend(p.update(&mut cx, |p, _| take(p, "one")));
            }
            if matches!(doing, 8 | 11) && !taken.is_empty() {
                let one = taken.swap_remove(random.below(taken.len()));
                let found = run(&one);
                done.push((one, found));
            }
            if doing > 8 && !done.is_empty() {
                let (one, found) = done.swap_remove(random.below(done.len()));
                p.update(&mut cx, |p, cx| p.loaded(&one.id, one.turn, found, cx));
            }
            cx.run_until_idle();
            let screen = text(&mut cx, window);
            let newest = Asked::of(items.last().expect("a request")).expect("a file");
            let views = cx.backend().find(|_, props| props.downcast_ref::<ImageViewProps>().is_some());
            drawn.retain(|view| views.contains(view));
            let stamp = |view| {
                let props = cx.backend().props(view).and_then(|p| p.downcast_ref::<ImageViewProps>()).expect("a view");
                let ImageSource::Opened(version) = &props.source else { panic!("{:?}", props.source) };
                assert_eq!(Some(&**version.path()), newest.data.path());
                version.stamp()
            };
            for view in &views {
                assert!(newest.allows(Some(stamp(*view))), "seed {seed}: {newest:?}");
            }
            assert!(views.len() <= 1 + drawn.len(), "seed {seed}: a picture that is not drawn shows for no other");
            let p = p.read(&cx);
            assert!(screen.contains(&*p.shown().expect("an item").facts[0]), "seed {seed}: {screen}");
            if let Some(view) = drawn.first() {
                let page = p.screen().expect("a picture");
                let seen = page.before.as_deref().unwrap_or(page);
                assert_eq!(seen.found, Some(stamp(*view)), "seed {seed}");
                assert!(screen.contains(&*seen.item.facts[0]), "seed {seed}: {screen}");
                seen_drawn += 1;
                seen_both += usize::from(views.len() == 2);
            }
        }
    }
    assert!(seen_drawn > 500 && seen_both > 100, "{seen_drawn} drawn, {seen_both} with another on its way");
}
