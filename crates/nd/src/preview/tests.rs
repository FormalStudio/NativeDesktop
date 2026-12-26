use super::page::Job;
use super::*;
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
        std::thread::sleep(Duration::from_millis(1100));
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

/// A request, as the test remembers it.
#[derive(Clone, Debug)]
struct Request {
    file: usize,
    /// The write that the file was looked at after.
    write: usize,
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
    random: Random,
    /// The writes to each file, by length.
    writes: [Vec<u64>; 3],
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
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            writes: Default::default(),
            requests: Vec::new(),
            newest: [0; 2],
            items: [words("one"), words("two")],
            taken: Vec::new(),
            done: Vec::new(),
        };
        for file in 0..FILES.len() {
            trial.write(file);
        }
        trial.ask(1);
        trial.ask(0);
        trial
    }

    fn path(&self, file: usize) -> PathBuf {
        self.dir.path().join(FILES[file])
    }

    /// Writes a file anew: over itself, longer or shorter, or by putting another in its place. No two
    /// writes of it have one length, so none has the stamp of another.
    fn write(&mut self, file: usize) {
        let write = self.writes[file].len();
        let least = if self.random.below(2) == 0 { 60 } else { 1000 };
        let length = least + write;
        self.writes[file].push(length as u64);
        let words = format!("body-{}-{write}-end ", FILES[file]);
        let words = format!("{words}{}", "z".repeat(length - words.len()));
        let path = self.path(file);
        if self.random.below(2) == 0 {
            std::fs::write(&path, words).expect("a file");
        } else {
            let next = self.dir.path().join("next");
            std::fs::write(&next, words).expect("a file");
            std::fs::rename(next, path).expect("replaced");
        }
    }

    /// Looks at a file and asks for it as an item, as the last time or under another name and type.
    fn ask(&mut self, to: usize) {
        let last = self.requests.get(self.newest[to]).filter(|_| self.requests.len() > 1).cloned();
        let (file, name, mime) = match last {
            Some(last) if self.random.below(3) > 0 => (last.file, last.name, last.mime),
            _ => {
                let (name, mime) =
                    [("a.txt", "text/plain"), ("a.md", "text/markdown"), ("b.txt", "text/plain")][self.random.below(3)];
                (if to == 1 { 2 } else { self.random.below(2) }, name, mime)
            }
        };
        let most = if self.random.below(2) == 0 { SHORT } else { u64::MAX };
        let write = self.writes[file].len() - 1;
        let facts = format!("asked-{}-end", self.requests.len());
        let item = seen(&self.path(file), name, mime, most).facts([facts]);
        self.items[to] = Item { id: ["one", "two"][to].into(), ..item };
        self.newest[to] = self.requests.len();
        self.requests.push(Request { file, write, name, mime, most });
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
        [(0, "one"), (1, "two")].map(|(to, id)| {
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
            assert_eq!(shown.file, file, "{screen}");
            assert!(self.writes[file][write] <= newest.most || write == newest.write, "{newest:?}: {screen}");
            assert_eq!(found.source.is_some(), newest.mime == "text/markdown", "{screen}");
            assert_eq!(found.found.expect("a stamp").length(), self.writes[file][write], "{screen}");
            Some(write)
        })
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
            6 => self.p.update(&mut self.cx, |p, cx| p.reload(cx)),
            7..=9 => self.take(),
            10..=12 => self.run(),
            _ => self.deliver(),
        }
    }

    /// Nothing is written any more, and all that was asked is read.
    fn settle(&mut self) {
        self.ask(0);
        self.ask(1);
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
            for _ in 0..80 {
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
