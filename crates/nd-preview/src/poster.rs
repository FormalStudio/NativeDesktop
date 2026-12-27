//! One picture of a video, taken in the helper by the same guarded player that shows videos.

#[cfg(target_os = "linux")]
use std::ffi::OsString;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use nd_components::ImageSource;
use nd_components::media::{NO_PICTURE, not_read};
#[cfg(target_os = "linux")]
use nd_core::paths::{app_cache_dir, executable};
use nd_helper::{Bounds, Message, Pool};
use serde::{Deserialize, Serialize};

use crate::data::Data;
use crate::document::{TRIES, has_changed};
use crate::input::{Cancel, Held};
use crate::reader::{self, DEADLINE};
use crate::trouble::Trouble;

pub(crate) const POSTER: &str = "poster";
/// A picture of the largest size there is, a few times over: as it is decoded and as it is turned.
static TAKERS: Pool = Pool::new(POSTER, 2 << 30);

/// The longest side a poster is asked for with.
const LONGEST: u32 = 4096;
/// How many are taken at once, each in a helper of its own. A folder of videos waits.
const AT_ONCE: usize = 3;
/// How often one that waits looks whether it is still wanted.
const LOOK: Duration = Duration::from_millis(50);
/// Seconds: a year.
const LONGEST_FILM: f64 = 366. * 86_400.;

/// A picture of a video, upright.
#[derive(Clone, Debug, PartialEq)]
pub struct Poster {
    pub width: u32,
    pub height: u32,
    /// Opaque sRGB in RGBA, row by row.
    pub rgba: Arc<[u8]>,
    /// The size the video itself is shown at.
    pub film: (u32, u32),
    /// Where the file says it.
    pub duration: Option<Duration>,
}

impl Poster {
    /// The picture for an `image()` or an item's stand-in. `key` names it in the image cache, so
    /// two different posters must not share one.
    pub fn image(&self, key: impl Into<String>) -> ImageSource {
        let mut file = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        file.extend(self.rgba.as_chunks::<4>().0.iter().flat_map(|p| &p[..3]));
        ImageSource::bytes(key.into(), file)
    }
}

#[derive(Serialize, Deserialize)]
struct Question {
    at: Duration,
    side: u32,
    /// The helper is a process of its own.
    is_apart: bool,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    size: (u32, u32),
    film: (u32, u32),
    seconds: Option<f64>,
}

/// The picture of the video `data` at the key frame nearest to `at`, or its first one at zero, no
/// side longer than `side` pixels (4096 at the most) and never larger than the video. It blocks,
/// for a thread that is not the UI's, until it is done or `cancel` ends it. Nothing is kept: the
/// caller caches what it gets.
///
/// A video that is written meanwhile is read anew, up to three times, and then taken as it comes. No more
/// of it is read than it had when it was opened, which its [`FileState`](crate::FileState) allows.
///
/// One that was cancelled is [`Trouble::Ended`], which says nothing of the file.
///
/// The helper decodes it, in the sandbox and under the limits that hold for playback. An app
/// without a helper gets none, and neither do macOS, Windows and the web:
/// [`Trouble::Unsupported`].
pub fn poster(data: &Data, at: Duration, side: u32, cancel: &Cancel) -> Result<Poster, Trouble> {
    take(data, at, side.clamp(1, LONGEST), cancel)
        .map_err(|error| if cancel.is_cancelled() { Trouble::Ended } else { Trouble::of(&error) })
}

fn take(data: &Data, at: Duration, side: u32, cancel: &Cancel) -> Result<Poster, String> {
    if !cfg!(target_os = "linux") {
        return Err(NO_PICTURE.into());
    }
    reader::serve();
    #[cfg(target_os = "linux")]
    nd_helper::give(POSTER, variables());
    let _turn = Turn::wait(cancel)?;
    let not_opened = |e: std::io::Error| not_read(data.path().unwrap_or(std::path::Path::new("")), &e);
    let mut tries = 1;
    loop {
        let held = Held::open(data).map_err(not_opened)?.ok_or(NO_PICTURE)?;
        let (head, _) = held.head(nd_media::HEAD).map_err(not_opened)?;
        if !nd_media::is_media(&head) {
            return Err(NO_PICTURE.into());
        }
        let poster = taken(&held, at, side, cancel);
        let is_written = matches!(&held, Held::File(file) if has_changed(file));
        if !is_written || tries == TRIES || cancel.is_cancelled() {
            return poster;
        }
        tries += 1;
    }
}

fn taken(held: &Held, at: Duration, side: u32, cancel: &Cancel) -> Result<Poster, String> {
    let bounds = Bounds { deadline: DEADLINE, head: 1024, body: u64::from(side) * u64::from(side) * 4 };
    let mut failed = None;
    let question = |is_apart| {
        held.message(&Question { at, side, is_apart }).unwrap_or_else(|e| {
            failed = Some(e);
            Message::default()
        })
    };
    let answer = TAKERS.ask(question, &bounds, || !cancel.is_cancelled()).ok_or("cancelled")?;
    if let Some(why) = failed {
        return Err(why);
    }
    let answer = answer?;
    checked(answer.head()?, answer.body, side).ok_or_else(|| "the helper sent no picture".into())
}

/// What the helper needs to find GStreamer's plugins where the app does. The registry, which is what
/// GStreamer knows of them, is written again whenever they differ, so the helper has one of its own
/// and never writes the user's.
#[cfg(target_os = "linux")]
fn variables() -> Vec<(&'static str, OsString)> {
    const PLUGINS: [&str; 6] = [
        "GST_PLUGIN_PATH",
        "GST_PLUGIN_PATH_1_0",
        "GST_PLUGIN_SYSTEM_PATH",
        "GST_PLUGIN_SYSTEM_PATH_1_0",
        "GST_PLUGIN_SCANNER",
        "GST_PLUGIN_SCANNER_1_0",
    ];
    let registry = app_cache_dir(&executable()).join("gstreamer.bin");
    let own = [
        ("GST_REGISTRY", registry.into_os_string()),
        // GStreamer's converters compile themselves as they start, and a confined helper makes no
        // code.
        ("ORC_CODE", "backup".into()),
    ];
    let told = PLUGINS.into_iter().filter_map(|name| Some((name, std::env::var_os(name)?)));
    told.chain(own).collect()
}

/// The poster in an answer, when it is one no larger than was asked for.
fn checked(answer: Answer, rgba: Vec<u8>, side: u32) -> Option<Poster> {
    let Answer { size: (width, height), film, seconds } = answer;
    let fits = (1..=side).contains(&width) && (1..=side).contains(&height);
    if !fits || rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return None;
    }
    let seconds = seconds.filter(|s| s.is_finite() && *s > 0.).map(|s| s.min(LONGEST_FILM));
    let film = (film.0.clamp(1, 1 << 24), film.1.clamp(1, 1 << 24));
    Some(Poster { width, height, rgba: rgba.into(), film, duration: seconds.map(Duration::from_secs_f64) })
}

/// One of the [`AT_ONCE`], given back at the end.
struct Turn;

static TURNS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

impl Turn {
    fn wait(cancel: &Cancel) -> Result<Self, String> {
        let mut taken = TURNS.0.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            cancel.check()?;
            if *taken < AT_ONCE {
                *taken += 1;
                return Ok(Self);
            }
            taken = TURNS.1.wait_timeout(taken, LOOK).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *TURNS.0.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        TURNS.1.notify_one();
    }
}

/// In the helper, before it is confined.
#[cfg(target_os = "linux")]
pub(crate) fn serve() -> nd_helper::Serve {
    use nd_components::media::TOO_LARGE;
    use nd_media::{NoStill, Stills};

    let stills = Stills::prepare();
    Box::new(move |message: Message| {
        let Question { at, side, is_apart } = message.head()?;
        let stills = stills.as_ref().ok().filter(|_| is_apart).ok_or(NO_PICTURE)?;
        let still = match message.file {
            Some(file) => stills.take(file, message.length, at, side),
            None => stills.take_bytes(message.body, at, side),
        };
        let still = still.map_err(|why| match why {
            NoStill::TooLarge => TOO_LARGE,
            NoStill::NotPlayed => NO_PICTURE,
            NoStill::Damaged => "the video cannot be read",
        })?;
        let answer = Answer {
            size: (still.width, still.height),
            film: still.film,
            seconds: still.duration.map(|d| d.as_secs_f64()),
        };
        Ok(Message::new(&answer, still.rgba))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_no_larger_than_was_asked_for() {
        let check =
            |size, pixels: usize, seconds| checked(Answer { size, film: (0, u32::MAX), seconds }, vec![0; pixels], 8);
        let fine = check((8, 2), 64, Some(1.5)).unwrap();
        assert_eq!((fine.film, fine.duration), ((1, 1 << 24), Some(Duration::from_millis(1500))));
        assert_eq!(check((1, 1), 4, Some(f64::INFINITY)).unwrap().duration, None);
        assert!(check((1, 1), 4, Some(f64::MAX)).unwrap().duration.is_some());
        for (size, pixels) in [((9, 1), 36), ((0, 1), 0), ((8, 8), 255), ((8, 8), 260), ((u32::MAX, u32::MAX), 4)] {
            assert!(check(size, pixels, None).is_none(), "{size:?}");
        }
    }

    /// The service as the helper runs it, which gets the whole file and is told how much of it counts.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_film_is_read_no_further_than_the_question_says() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.webm");
        let line = "videotestsrc num-buffers=4 ! video/x-raw,width=64,height=64,framerate=4/1 ! vp8enc ! webmmux";
        let made = std::process::Command::new("gst-launch-1.0")
            .arg("-q")
            .args(line.split_whitespace())
            .args(["!", "filesink", &format!("location={}", path.display())])
            .status();
        if !made.is_ok_and(|made| made.success()) {
            eprintln!("no film is made here");
            return;
        }
        let mut serves = serve();
        let mut ask = |length| {
            let question = Question { at: Duration::ZERO, side: 64, is_apart: true };
            serves(Message::with_file(&question, std::fs::File::open(&path).unwrap(), length)).is_ok()
        };
        assert!(ask(std::fs::metadata(&path).unwrap().len()) && !ask(64));
    }

    #[test]
    fn who_waits_for_a_turn_stops_when_nobody_wants_it() {
        let cancel = Cancel::default();
        let turns: Vec<_> = (0..AT_ONCE).map(|_| Turn::wait(&cancel).unwrap()).collect();
        let waits = cancel.clone();
        let waiting = std::thread::spawn(move || Turn::wait(&waits).is_err());
        cancel.cancel();
        assert!(waiting.join().unwrap());
        drop(turns);
        assert!(Turn::wait(&Cancel::default()).is_ok());
    }
}
