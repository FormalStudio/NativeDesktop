//! One picture of a film. It is for a helper process: everything the film is read with is loaded
//! first, then the process is confined, and only then is a film opened.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::gst::{Api, Object, api};
use crate::guard::{FITTINGS, Guard, READERS};
use crate::source::Source;

/// A film's picture, upright, in straight RGBA.
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// The size the film is shown at when it is not scaled.
    pub film: (u32, u32),
    pub duration: Option<Duration>,
}

/// Why there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoStill {
    TooLarge,
    /// It has no picture, or one of no kind that is played.
    NotPlayed,
    Damaged,
}

/// Takes them. See the [module's docs](self).
pub struct Stills(&'static Api);

const ENDED: c_int = 1;
const PAUSED: c_int = 3;
/// `GST_FORMAT_TIME`.
const TIME: c_int = 3;
/// `GST_SEEK_FLAG_FLUSH`, `KEY_UNIT` and `SNAP_NEAREST`.
const NEAREST_KEY: c_int = 1 | 1 << 2 | 1 << 5 | 1 << 6;
/// `GST_MESSAGE_ERROR` and `GST_MESSAGE_ASYNC_DONE`.
const ERROR: c_uint = 1 << 1;
const SETTLED: c_uint = 1 << 21;
/// How often the guard is looked at.
const LOOK: Duration = Duration::from_millis(10);
/// How many looks in a row find it stuck before that counts: an error may still be on its way.
const STUCK: u32 = 20;

/// An object of ours, let go of at the end.
struct Own(&'static Api, Object);

impl Drop for Own {
    fn drop(&mut self) {
        // SAFETY: the one reference this holds.
        unsafe { (self.0.unref)(self.1) };
    }
}

/// The player, stopped at the end.
struct Player(Own);

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: a live element.
        unsafe { (self.0.0.state)(self.0.1, ENDED) };
    }
}

impl Stills {
    /// Loads GStreamer and what it reads films with, all but the graphics card's decoders: those
    /// need a device, which a confined process does not get.
    pub fn prepare() -> Result<Self, String> {
        let api = api()?;
        // SAFETY: GStreamer takes no arguments here, and each name is a string.
        unsafe {
            if (api.init)(null_mut(), null_mut(), null_mut()) == 0 {
                return Err("gstreamer does not start".into());
            }
            for name in READERS.iter().chain(&FITTINGS).chain(&["typefindfunctions"]) {
                let name = CString::new(*name).unwrap_or_default();
                let plugin = (api.load_plugin)(name.as_ptr());
                if !plugin.is_null() {
                    (api.unref)(plugin);
                }
            }
        }
        Ok(Self(api))
    }

    /// The picture of the film in the first `length` bytes of `file` at the key frame nearest to `at`, or
    /// its first one, no side longer than `side`.
    pub fn take(&self, file: File, length: u64, at: Duration, side: u32) -> Result<Still, NoStill> {
        self.of(Source::file(file, length).map_err(|_| NoStill::Damaged)?, at, side)
    }

    /// The same of a film in memory.
    pub fn take_bytes(&self, bytes: Vec<u8>, at: Duration, side: u32) -> Result<Still, NoStill> {
        self.of(Source::bytes(bytes), at, side)
    }

    fn of(&self, source: Source, at: Duration, side: u32) -> Result<Still, NoStill> {
        let api = self.0;
        let head = source.read(0, crate::HEAD).map_err(|_| NoStill::Damaged)?;
        if !crate::is_media(&head) {
            return Err(NoStill::NotPlayed);
        }
        let line = format!(
            "videoconvert name=first ! videoflip video-direction=auto ! videoscale ! \
             video/x-raw,format=RGBA,pixel-aspect-ratio=1/1,width=[1,{0}],height=[1,{0}] ! \
             appsink name=still max-buffers=1 sync=false enable-last-sample=false",
            side.max(1)
        );
        let line = CString::new(line).map_err(|_| NoStill::NotPlayed)?;
        // SAFETY: elements made here, each with one reference that is let go of at the end. The sink
        // is the player's.
        unsafe {
            let player = (api.make)(c"playbin".as_ptr(), null());
            if player.is_null() {
                return Err(NoStill::NotPlayed);
            }
            let player = Player(Own(api, (api.sink)(player)));
            let playbin = player.0.1;
            let guard = Guard::watch(playbin, true).map_err(|_| NoStill::NotPlayed)?;
            source.feed(playbin).map_err(|_| NoStill::NotPlayed)?;
            let sink = (api.bin)(line.as_ptr(), 1, null_mut());
            if sink.is_null() {
                return Err(NoStill::NotPlayed);
            }
            (api.set)(playbin, c"video-sink".as_ptr(), sink, null::<c_char>());
            let own = |name: &CStr| Own(api, (api.within)(sink, name.as_ptr()));
            let film = Film { api, guard, first: own(c"first"), still: own(c"still"), heard: Heard::by(api, playbin) };
            (api.state)(playbin, PAUSED);
            let mut sample = film.next()?;
            let mut length = 0;
            let is_known = (api.duration)(playbin, TIME, &mut length) != 0 && length > 0;
            let nanos = at.as_nanos().min(length.max(0) as u128) as i64;
            if nanos > 0 && (api.seek)(playbin, TIME, NEAREST_KEY, nanos) != 0 {
                match film.next() {
                    Ok(nearer) => sample = nearer,
                    // What a file has at that time may be cut off, and its size may not grow.
                    Err(why) if film.guard.refusal().is_some() => return Err(why),
                    Err(_) => {}
                }
            }
            let duration = is_known.then(|| Duration::from_nanos(length as u64));
            film.picture(&sample, side, duration).ok_or(NoStill::Damaged)
        }
    }
}

/// What a player said last. Its messages are taken as they are sent: a confined process can make
/// no pipe, without which a bus keeps none.
#[derive(Default)]
struct Heard(Mutex<Option<News>>, Condvar);

#[derive(Clone, Copy)]
enum News {
    Settled,
    Failed(NoStill),
}

impl Heard {
    /// # Safety
    /// `player` is a live pipeline.
    unsafe fn by(api: &Api, player: Object) -> Arc<Self> {
        let heard = Arc::new(Self::default());
        // SAFETY: the reference goes with the handler, which goes with the bus.
        unsafe {
            let bus = (api.bus)(player);
            (api.listen)(bus, Some(hear), Arc::into_raw(heard.clone()).cast_mut().cast(), Some(deaf));
            (api.unref)(bus);
        }
        heard
    }

    /// The news, or `None` after a while without any.
    fn wait(&self) -> Option<News> {
        let news = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut news, _) =
            self.1.wait_timeout_while(news, LOOK, |news| news.is_none()).unwrap_or_else(PoisonError::into_inner);
        news.take()
    }
}

unsafe extern "C" fn deaf(heard: *mut c_void) {
    // SAFETY: the reference `Heard::by` let go of, given back once.
    drop(unsafe { Arc::from_raw(heard.cast_const().cast::<Heard>()) });
}

unsafe extern "C" fn hear(_: Object, message: Object, heard: *mut c_void) -> c_int {
    /// `GST_BUS_DROP`.
    const TAKEN: c_int = 0;
    let Ok(api) = api() else { return TAKEN };
    // SAFETY: the message is ours to let go of. It starts as every small object of GStreamer's does,
    // and then has its type.
    unsafe {
        let news = match *message.byte_add(64).cast::<c_uint>() {
            SETTLED => Some(News::Settled),
            ERROR => Some(News::Failed(if is_unknown(api, message) { NoStill::NotPlayed } else { NoStill::Damaged })),
            _ => None,
        };
        (api.unref_small)(message);
        if let Some(news) = news {
            let heard = &*heard.cast_const().cast::<Heard>();
            let mut last = heard.0.lock().unwrap_or_else(PoisonError::into_inner);
            // What follows an error is not news.
            if !matches!(*last, Some(News::Failed(_))) {
                *last = Some(news);
            }
            heard.1.notify_one();
        }
    }
    TAKEN
}

/// Whether an error is about a format nothing here reads.
///
/// # Safety
/// `message` is a live one of an error.
unsafe fn is_unknown(api: &Api, message: Object) -> bool {
    /// From `GST_STREAM_ERROR_TYPE_NOT_FOUND` to `GST_STREAM_ERROR_CODEC_NOT_FOUND`.
    const UNKNOWN: std::ops::RangeInclusive<c_int> = 4..=6;
    /// `GST_CORE_ERROR_MISSING_PLUGIN`.
    const MISSING: c_int = 12;
    let mut fault = null_mut();
    // SAFETY: the message's error is a copy, freed here.
    unsafe {
        (api.fault)(message, &mut fault, null_mut());
        if fault.is_null() {
            return false;
        }
        let (domain, code) = ((*fault).domain, (*fault).code);
        (api.free_fault)(fault);
        domain == (api.stream_fault)() && UNKNOWN.contains(&code) || domain == (api.core_fault)() && code == MISSING
    }
}

struct Film {
    api: &'static Api,
    guard: Guard,
    first: Own,
    still: Own,
    heard: Arc<Heard>,
}

/// A picture with what describes it.
struct Sample(&'static Api, Object);

impl Drop for Sample {
    fn drop(&mut self) {
        // SAFETY: the one reference this holds.
        unsafe { (self.0.unref_small)(self.1) };
    }
}

impl Film {
    /// Waits for the picture the player stops at.
    fn next(&self) -> Result<Sample, NoStill> {
        let api = self.api;
        let mut stuck = 0;
        loop {
            let heard = self.heard.wait();
            if self.guard.refusal().is_some() {
                return Err(if self.guard.is_too_large() { NoStill::TooLarge } else { NoStill::NotPlayed });
            }
            let Some(news) = heard else {
                stuck = if self.guard.is_stuck() { stuck + 1 } else { 0 };
                if stuck == STUCK {
                    return Err(NoStill::Damaged);
                }
                continue;
            };
            // By now it is ready, or at its end, and the picture is there if there is one. It is not
            // taken before: a seek would take what is still to be heard for its own.
            // SAFETY: a live sink, and the sample is ours to let go of.
            let sample = unsafe { (api.preroll)(self.still.1, 0) };
            return match news {
                _ if !sample.is_null() => Ok(Sample(api, sample)),
                News::Settled => Err(NoStill::NotPlayed),
                News::Failed(why) => Err(why),
            };
        }
    }

    fn picture(&self, sample: &Sample, side: u32, duration: Option<Duration>) -> Option<Still> {
        let api = self.api;
        // SAFETY: the caps and the buffer are the sample's.
        unsafe {
            let caps = (api.sample_caps)(sample.1);
            if caps.is_null() {
                return None;
            }
            let (width, height) = api.shown(caps)?;
            let rgba = api.bytes((api.sample_buffer)(sample.1));
            let fits =
                width.max(height) <= side.max(1) && rgba.len() as u64 == u64::from(width) * u64::from(height) * 4;
            let pad = (api.pad)(self.first.1, c"sink".as_ptr());
            let caps = (api.caps)(pad);
            (api.unref)(pad);
            let film = (!caps.is_null()).then(|| Sample(api, caps)).and_then(|caps| api.shown(caps.1));
            let film = upright(film.unwrap_or((width, height)), (width, height));
            fits.then_some(Still { width, height, rgba, film, duration })
        }
    }
}

/// The size of a film as it is stored, turned if `shown` is its picture lying the other way.
fn upright((w, h): (u32, u32), shown: (u32, u32)) -> (u32, u32) {
    let off = |w: u32, h: u32| (u64::from(w) * u64::from(shown.1)).abs_diff(u64::from(h) * u64::from(shown.0));
    if off(h, w) < off(w, h) { (h, w) } else { (w, h) }
}

impl Api {
    /// The size of what `caps` describe on a screen whose pixels are square.
    ///
    /// # Safety
    /// `caps` are live and not empty.
    unsafe fn shown(&self, caps: Object) -> Option<(u32, u32)> {
        let (mut w, mut h, mut wide, mut high) = (0, 0, 1, 1);
        // SAFETY: fills the numbers where the caps have them.
        unsafe {
            let first = (self.structure)(caps, 0);
            (self.int)(first, c"width".as_ptr(), &mut w);
            (self.int)(first, c"height".as_ptr(), &mut h);
            (self.fraction)(first, c"pixel-aspect-ratio".as_ptr(), &mut wide, &mut high);
        }
        let stretched = i64::from(w) * i64::from(wide.max(1)) / i64::from(high.max(1));
        Some((u32::try_from(stretched).ok()?, u32::try_from(h).ok()?)).filter(|(w, h)| *w > 0 && *h > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_has_the_shape_of_its_picture() {
        assert_eq!(upright((1920, 1080), (640, 360)), (1920, 1080));
        assert_eq!(upright((1920, 1080), (360, 640)), (1080, 1920));
        assert_eq!(upright((101, 100), (50, 50)), (101, 100));
    }
}
