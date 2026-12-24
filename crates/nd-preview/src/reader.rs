//! The readers that run in a helper process ([`nd_helper`]): what a PDF, a font or an archive
//! makes them do is bounded by its memory limit and its deadline, and by nothing in the file.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use nd_components::ImageSource;
use nd_helper::{Helper, Limits, Message};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::data::Data;
use crate::input::Cancel;
use crate::{archive, font, pdf};

pub(crate) const PDF: &str = "pdf";
pub(crate) const FONT: &str = "font";
pub(crate) const ARCHIVE: &str = "archive";

const LIMITS: Limits = Limits { memory: 1 << 30, deadline: Duration::from_secs(15) };
/// A document whose helper ended this often is not tried again.
const TRIES: u32 = 3;

/// Makes this executable able to read files as a helper: before [`nd_helper::enter`].
pub fn serve() {
    nd_helper::register(PDF, || serving(pdf::Document::open, pdf::Document::draw));
    nd_helper::register(FONT, || serving(font::Document::open, font::Document::draw));
    nd_helper::register(ARCHIVE, || {
        Box::new(|m| {
            let (file, name) = m.head::<(Option<PathBuf>, String)>()?;
            Ok(Message::new(&archive::list(&data_of(file, m.body), &name), Vec::new()))
        })
    });
}

fn data_of(path: Option<PathBuf>, bytes: Vec<u8>) -> Data {
    match path {
        Some(path) => Data::Path(path),
        None => Data::Bytes { key: String::new(), bytes: bytes.into() },
    }
}

/// The path of a file, or its bytes.
fn sent(data: &Data) -> (Option<PathBuf>, Vec<u8>) {
    match data {
        Data::Path(path) => (Some(std::path::absolute(path).unwrap_or_else(|_| path.clone())), Vec::new()),
        Data::Bytes { bytes, .. } => (None, bytes.to_vec()),
    }
}

#[derive(Serialize, Deserialize)]
enum Question<D> {
    Open(Option<PathBuf>),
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
        Question::Open(path) => {
            let bytes = match path {
                Some(path) => whole(&path)?,
                None => m.body,
            };
            let (opened, about) = open(bytes)?;
            document = Some(opened);
            Ok(Message::new(&about, Vec::new()))
        }
        Question::Draw { what, width, height } => {
            let document = document.as_mut().ok_or("nothing is open")?;
            Ok(Message::new(&(), draw(document, what, width, height)?))
        }
    })
}

const MAX_BYTES: u64 = 256 << 20;

fn whole(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut out = Vec::new();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    file.take(MAX_BYTES + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() as u64 > MAX_BYTES { Err("too large to show".to_owned()) } else { Ok(out) }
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
    data: Data,
    closed: AtomicBool,
    helper: Mutex<(Option<Helper>, u32)>,
}

impl Opened {
    /// Opens `data` with `service`, which says what it found.
    pub fn open<A: DeserializeOwned>(service: &'static str, data: &Data, cancel: &Cancel) -> Result<(Self, A), String> {
        let reader =
            Reader { service, data: data.clone(), closed: AtomicBool::new(false), helper: Mutex::new((None, 0)) };
        let opened = Self(Arc::new(Owner(Arc::new(reader))));
        let (helper, about) = opened.0.0.start(|| !cancel.is_cancelled())?;
        opened.0.0.helper().0 = Some(helper);
        Ok((opened, about.head()?))
    }

    /// `what` of the document as a picture, `size` pixels at 100%. It holds on to the document
    /// no longer than this does, or a picture in a cache would keep the helper.
    pub fn picture<D>(&self, key: String, size: (u32, u32), what: D) -> ImageSource
    where
        D: Serialize + Clone + Send + Sync + 'static,
    {
        let reader: Weak<Reader> = Arc::downgrade(&self.0.0);
        ImageSource::drawn(key, size, move |width, height| {
            let reader = reader.upgrade().ok_or("closed")?;
            reader.ask(&Question::Draw { what: what.clone(), width, height })
        })
    }
}

impl Reader {
    fn helper(&self) -> MutexGuard<'_, (Option<Helper>, u32)> {
        self.helper.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(helper) = self.helper().0.take() {
            helper.stop();
        }
    }

    fn start(&self, wanted: impl Fn() -> bool) -> Result<(Helper, Message), String> {
        serve();
        let helper = Helper::start(self.service, LIMITS)?;
        let (path, bytes) = sent(&self.data);
        let answer = helper.ask_while(Message::new(&Question::<()>::Open(path), bytes), wanted);
        let answer = answer.ok_or("closed")??;
        Ok((helper, answer))
    }

    fn ask<D: Serialize>(&self, question: &Question<D>) -> Result<Vec<u8>, String> {
        let helper = {
            let mut slot = self.helper();
            if slot.1 >= TRIES {
                return Err("this file takes too much to read".to_owned());
            }
            let running = slot.0.clone();
            match running {
                Some(helper) => helper,
                None => {
                    // The lock is let go of, for `close` not to wait on a slow start.
                    drop(slot);
                    let (helper, _) = self.start(|| self.is_open())?;
                    slot = self.helper();
                    if !self.is_open() {
                        return Err("closed".to_owned());
                    }
                    slot.0.get_or_insert(helper).clone()
                }
            }
        };
        let answer = helper.ask(Message::new(question, Vec::new()));
        // One that was stopped or crashed is replaced for the next question.
        if answer.is_err() && !helper.is_alive() {
            let mut slot = self.helper();
            if slot.0.as_ref().is_some_and(|h| h.is_same(&helper)) {
                *slot = (None, slot.1 + 1);
            }
        }
        answer.map(|m| m.body)
    }
}

/// Lists an archive in a helper of its own.
pub(crate) fn listing(data: &Data, name: &str, cancel: &Cancel) -> Option<archive::Listing> {
    serve();
    let helper = Helper::start(ARCHIVE, LIMITS).ok()?;
    let (path, bytes) = sent(data);
    let answer = helper.ask_while(Message::new(&(path, name), bytes), || !cancel.is_cancelled())?;
    answer.ok()?.head().ok()?
}
