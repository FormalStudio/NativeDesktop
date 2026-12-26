//! The readers that run in a helper process ([`nd_helper`]): what a file makes them do is bounded
//! by its memory limit and its deadline, and what they find is checked here before it is used.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use nd_components::ImageSource;
use nd_helper::{Bounds, Helper, Message, Pool};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::input::{Cancel, Held, Source};
#[cfg(target_os = "linux")]
use crate::poster;
use crate::{archive, audio, font, pdf, writing};

pub(crate) const PDF: &str = "pdf";
pub(crate) const FONT: &str = "font";
const ARCHIVE: &str = "archive";
const TAGS: &str = "tags";
const TEXT: &str = "text";

const MEMORY: u64 = 1 << 30;
pub(crate) const DEADLINE: Duration = Duration::from_secs(15);
pub(crate) static TAGGERS: Pool = Pool::new(TAGS, 256 << 20);
pub(crate) static WRITERS: Pool = Pool::new(TEXT, MEMORY);

/// A part of a document that ended this many helpers is not drawn again. The others are.
const TRIES: u32 = 3;
const MAX_BYTES: u64 = 256 << 20;
const CLOSED: &str = "closed";

/// Makes this executable able to read files as a helper: before [`nd_helper::enter`].
pub fn serve() {
    nd_helper::register(PDF, || serving(pdf::Document::open, pdf::Document::draw));
    nd_helper::register(FONT, || serving(font::Document::open, font::Document::draw));
    nd_helper::register(TAGS, || Box::new(|m| audio::tags(Source::of(m).map_err(|e| e.to_string())?)));
    nd_helper::register(TEXT, || Box::new(writing::parse));
    #[cfg(target_os = "linux")]
    nd_helper::register(poster::POSTER, poster::serve);
    nd_helper::register(ARCHIVE, || {
        archive::prepare();
        Box::new(|m| {
            let name: String = m.head()?;
            Ok(Message::new(&archive::list(Source::of(m).map_err(|e| e.to_string())?, &name), Vec::new()))
        })
    });
}

#[derive(Serialize, Deserialize)]
enum Question<D> {
    Open,
    Draw { what: D, width: u32, height: u32 },
}

type OpenFile<S, A> = fn(Vec<u8>) -> Result<(S, A), String>;
type DrawPart<S, D> = fn(&mut S, D, u32, u32) -> Result<Vec<u8>, String>;

/// Opens one document and then draws parts of it.
fn serving<S: Send + 'static, A: Serialize + 'static, D: DeserializeOwned + 'static>(
    open: OpenFile<S, A>,
    draw: DrawPart<S, D>,
) -> nd_helper::Serve {
    let mut document = None;
    Box::new(move |m: Message| match m.head::<Question<D>>()? {
        Question::Open => {
            let (opened, about) = open(Source::of(m).map_err(|e| e.to_string())?.whole(MAX_BYTES)?)?;
            document = Some(opened);
            Ok(Message::new(&about, Vec::new()))
        }
        Question::Draw { what, width, height } => {
            let document = document.as_mut().ok_or("nothing is open")?;
            Ok(Message::new(&(), draw(document, what, width, height)?))
        }
    })
}

/// A document open in a helper. The last clone closes it, whatever it is at.
#[derive(Clone)]
pub(crate) struct Opened(Arc<Owner>);

struct Owner(Arc<Reader>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct Reader {
    service: &'static str,
    held: Held,
    closed: AtomicBool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    helper: Option<Helper>,
    /// The helpers each part has ended, by its picture's key.
    lost: HashMap<String, u32>,
}

impl Opened {
    /// Opens `held` with `service`, which says what it found.
    pub fn open<A: DeserializeOwned>(service: &'static str, held: Held, cancel: &Cancel) -> Result<(Self, A), String> {
        let reader = Reader { service, held, closed: AtomicBool::new(false), state: Mutex::default() };
        let opened = Self(Arc::new(Owner(Arc::new(reader))));
        let (helper, about) = opened.0.0.start(|| !cancel.is_cancelled())?;
        opened.0.0.state().helper = Some(helper);
        Ok((opened, about.head()?))
    }

    /// `what` of the document as a picture, `size` pixels at 100%. It holds on to the document
    /// no longer than this does, or a picture in a cache would keep the helper.
    pub fn picture<D>(&self, key: String, size: (u32, u32), what: D) -> ImageSource
    where
        D: Serialize + Clone + Send + Sync + 'static,
    {
        let reader: Weak<Reader> = Arc::downgrade(&self.0.0);
        ImageSource::drawn(key.clone(), size, move |width, height| {
            let reader = reader.upgrade().ok_or(CLOSED)?;
            let bounds = Bounds { deadline: DEADLINE, head: 1024, body: u64::from(width) * u64::from(height) * 4 };
            reader.ask(&key, &Question::Draw { what: what.clone(), width, height }, &bounds)
        })
    }
}

impl Reader {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(helper) = self.state().helper.take() {
            helper.stop();
        }
    }

    fn start(&self, wanted: impl Fn() -> bool) -> Result<(Helper, Message), String> {
        let helper = Helper::start(self.service, MEMORY)?;
        let bounds = Bounds { deadline: DEADLINE, head: 2 << 20, body: 0 };
        let answer = helper.ask(self.held.message(&Question::<()>::Open)?, &bounds, wanted).ok_or(CLOSED)??;
        Ok((helper, answer))
    }

    /// The helper that has the document open, started if there is none.
    fn running(&self) -> Result<Helper, String> {
        if let Some(helper) = self.state().helper.clone() {
            return Ok(helper);
        }
        // Without the lock, for `close` not to wait on a slow start.
        let (helper, _) = self.start(|| self.is_open())?;
        // The other parts on screen are of the file as it was.
        #[cfg(not(target_arch = "wasm32"))]
        if let Held::File(file) = &self.held {
            file.check().map_err(|e| nd_components::media::not_read(file.path(), &e))?;
        }
        let mut state = self.state();
        if !self.is_open() {
            return Err(CLOSED.to_owned());
        }
        Ok(state.helper.get_or_insert(helper).clone())
    }

    fn ask<D: Serialize>(&self, key: &str, question: &Question<D>, bounds: &Bounds) -> Result<Vec<u8>, String> {
        loop {
            if self.state().lost.get(key).is_some_and(|lost| *lost >= TRIES) {
                return Err(nd_helper::TOO_LONG.to_owned());
            }
            let helper = self.running()?;
            let answer = helper.ask(Message::new(question, Vec::new()), bounds, || self.is_open()).ok_or(CLOSED)?;
            if answer.is_err() && !helper.is_alive() {
                let mut state = self.state();
                if state.helper.as_ref().is_some_and(|h| h.is_same(&helper)) {
                    state.helper = None;
                }
                if !self.is_open() {
                    return Err(CLOSED.to_owned());
                }
                // Another part ended it while this one waited for its turn.
                if answer.as_ref().is_err_and(|e| e == nd_helper::GONE) {
                    continue;
                }
                *state.lost.entry(key.to_owned()).or_default() += 1;
            }
            return answer.map(|m| m.body);
        }
    }
}

/// Lists an archive in a helper of its own. `None` for one that lists nothing.
pub(crate) fn listing(held: &Held, name: &str, cancel: &Cancel) -> Result<Option<archive::Listing>, String> {
    let helper = Helper::start(ARCHIVE, MEMORY)?;
    let bounds = Bounds { deadline: DEADLINE, head: 16 << 20, body: 0 };
    let answer = helper.ask(held.message(&name)?, &bounds, || !cancel.is_cancelled()).ok_or("cancelled")??;
    Ok(answer.head::<Option<archive::Listing>>()?.and_then(archive::Listing::checked))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    use super::*;

    static BAD_AT_WORK: AtomicUsize = AtomicUsize::new(0);

    fn open(_: Vec<u8>) -> Result<((), ()), String> {
        Ok(((), ()))
    }

    fn draw(_: &mut (), is_bad: bool, _: u32, _: u32) -> Result<Vec<u8>, String> {
        if is_bad {
            BAD_AT_WORK.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(5));
        }
        Ok(vec![7])
    }

    #[test]
    fn a_page_that_waits_behind_bad_ones_is_drawn_and_not_charged_for_them() {
        nd_helper::register("test", || serving(open, draw));
        let held = Held::Bytes(Arc::from([0u8; 1]));
        let (opened, ()) = Opened::open("test", held, &Cancel::default()).unwrap();
        let reader = &opened.0.0;
        let ask = |key: &str, is_bad: bool| {
            let bounds = Bounds { deadline: Duration::from_millis(700), head: 64, body: 64 };
            reader.ask(key, &Question::Draw { what: is_bad, width: 1, height: 1 }, &bounds)
        };
        std::thread::scope(|threads| {
            let bad = threads.spawn(|| ask("bad", true));
            let end = Instant::now() + Duration::from_secs(20);
            while BAD_AT_WORK.load(Ordering::SeqCst) == 0 {
                assert!(Instant::now() < end, "it is asked");
                std::thread::sleep(Duration::from_millis(5));
            }
            let others = [("worse", true), ("good", false), ("fine", false)];
            let others = others.map(|(key, is_bad)| (is_bad, threads.spawn(move || ask(key, is_bad))));
            assert_eq!(bad.join().unwrap().unwrap_err(), nd_helper::TOO_LONG);
            for (is_bad, answer) in others {
                let answer = answer.join().unwrap();
                assert_eq!(answer, if is_bad { Err(nd_helper::TOO_LONG.to_owned()) } else { Ok(vec![7]) });
            }
        });
        let charged = HashMap::from([("bad".to_owned(), 1), ("worse".to_owned(), 1)]);
        assert_eq!(reader.state().lost, charged);
    }
}
