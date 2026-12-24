use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::Accessor;
use nd_components::ImageSource;

use crate::input::Input;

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

pub(crate) fn read(input: Input<'_>) -> Option<Tags> {
    let probe = Probe::new(input.open().ok()?).guess_file_type().ok()?;
    let file = probe.options(ParseOptions::new()).read().ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let duration = file.properties().duration().as_secs_f64();
    let text = |value: Option<std::borrow::Cow<'_, str>>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let cover = tag.and_then(|tag| {
        let pictures = tag.pictures();
        let front = pictures.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pictures.first())?;
        let bytes = front.data();
        (bytes.len() <= MAX_COVER).then(|| ImageSource::bytes(format!("cover:{}", input.data.key()), bytes))
    });
    Some(Tags {
        title: text(tag.and_then(|t| t.title())),
        artist: text(tag.and_then(|t| t.artist())),
        album: text(tag.and_then(|t| t.album())),
        duration: (duration > 0.).then_some(duration),
        cover,
    })
}
