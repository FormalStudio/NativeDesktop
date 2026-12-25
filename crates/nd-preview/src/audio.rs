use std::borrow::Cow;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::Accessor;
use nd_components::ImageSource;
use nd_helper::{Bounds, Message};
use serde::{Deserialize, Serialize};

use crate::input::{Cancel, Held, Source};
use crate::reader::{DEADLINE, TAGGERS};

/// What a song says of itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
    pub cover: Option<ImageSource>,
}

/// A cover larger than this is left out.
const MAX_COVER: usize = 32 << 20;
const MAX_NAME: usize = 500;
/// Seconds: a year.
const LONGEST: f64 = 366. * 86_400.;

/// Title, artist and album, and the seconds it lasts. A cover comes behind it.
#[derive(Default, Serialize, Deserialize)]
struct Found {
    names: [Option<String>; 3],
    duration: Option<f64>,
}

pub(crate) fn read(held: &Held, key: &str, cancel: &Cancel) -> Option<Tags> {
    let bounds = Bounds { deadline: DEADLINE, head: 64 << 10, body: MAX_COVER as u64 };
    let question = held.message(&()).ok()?;
    let answer = TAGGERS.ask(|_| question, &bounds, || !cancel.is_cancelled())?.ok()?;
    let found: Found = answer.head().ok()?;
    let [title, artist, album] = found.names.map(|name| name.map(clipped).filter(|name| !name.is_empty()));
    let duration = found.duration.filter(|d| d.is_finite() && *d > 0.).map(|d| d.min(LONGEST));
    let cover = (!answer.body.is_empty()).then(|| ImageSource::bytes(format!("cover:{key}"), answer.body));
    Some(Tags { title, artist, album, duration, cover })
}

fn clipped(name: impl AsRef<str>) -> String {
    name.as_ref().trim().chars().take(MAX_NAME).collect()
}

/// In the helper.
pub(crate) fn tags(source: Source) -> Result<Message, String> {
    let probe = Probe::new(source).guess_file_type().map_err(|e| e.to_string())?;
    let file = probe.read().map_err(|e| e.to_string())?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let text = |value: Option<Cow<'_, str>>| value.map(clipped);
    let cover = tag.and_then(|tag| {
        let pictures = tag.pictures();
        pictures.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pictures.first())
    });
    let found = Found {
        names: [
            text(tag.and_then(|t| t.title())),
            text(tag.and_then(|t| t.artist())),
            text(tag.and_then(|t| t.album())),
        ],
        duration: Some(file.properties().duration().as_secs_f64()),
    };
    let cover = cover.map(|picture| picture.data()).filter(|data| data.len() <= MAX_COVER);
    Ok(Message::new(&found, cover.unwrap_or_default().to_vec()))
}
