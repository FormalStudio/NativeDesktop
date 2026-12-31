//! What plays: a video's or a song's state, and the controls over it.

use nd_components::{PlaybackClock, VideoProgress, volume_icon};
use nd_core::time::Duration;
use nd_core::tr;
use nd_ui::Bezel;

use super::{Preview, control, look};
use crate::prelude::*;

/// How far a key moves playback, as in Quick Look.
pub(super) const SEEK: Duration = Duration::from_secs(5);

/// How loud, kept from one item to the next and for the session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Loudness {
    pub volume: f32,
    pub muted: bool,
}

impl Default for Loudness {
    fn default() -> Self {
        Self { volume: 1., muted: false }
    }
}

impl Loudness {
    /// What is heard, 0 while muted.
    pub fn heard(&self) -> f32 {
        if self.muted { 0. } else { self.volume }
    }

    /// The slider moved: any sound ends a mute, none is one.
    pub fn set(&mut self, volume: f32) {
        self.muted = volume <= 0.;
        if volume > 0. {
            self.volume = volume.min(1.);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Transport {
    pub playing: bool,
    pub clock: PlaybackClock,
    pub duration: Option<Duration>,
    /// The seek asked of the player last, under a number of its own.
    pub seek: Option<(u64, f64)>,
    ended: bool,
}

impl Default for Transport {
    fn default() -> Self {
        Self { playing: false, clock: PlaybackClock::paused(Duration::ZERO), duration: None, seek: None, ended: false }
    }
}

impl Transport {
    /// Set to play, or not, from the start. The clock waits for the player to say it runs.
    pub fn new(playing: bool, duration: Option<Duration>) -> Self {
        Self { playing, duration, ..Self::default() }
    }

    pub fn position(&self) -> Duration {
        self.clock.now(self.duration)
    }

    fn settle(&mut self, position: Duration) {
        self.clock = if self.playing { PlaybackClock::playing(position) } else { PlaybackClock::paused(position) };
    }

    /// Plays or pauses; at the end it starts over.
    pub fn play(&mut self, playing: bool) {
        let at = self.position();
        self.playing = playing;
        if playing && self.ended {
            self.seek_to(Duration::ZERO);
        } else {
            self.settle(at);
        }
    }

    pub fn seek_to(&mut self, to: Duration) {
        let to = self.duration.map_or(to, |d| to.min(d));
        self.ended = false;
        self.seek = Some((self.seek.map_or(1, |(n, _)| n + 1), to.as_secs_f64()));
        self.settle(to);
    }

    pub fn seek_by(&mut self, forward: bool) {
        let at = self.position();
        self.seek_to(if forward { at + SEEK } else { at.saturating_sub(SEEK) });
    }

    pub fn progressed(&mut self, p: VideoProgress) {
        // What the player reports from before a pause does not start it again.
        if p.playing == self.playing && !self.ended {
            self.settle(Duration::from_secs_f64(p.position.max(0.)));
        }
    }

    pub fn finished(&mut self) {
        self.playing = false;
        self.ended = true;
        self.settle(self.duration.unwrap_or_else(|| self.position()));
    }
}

/// What the controls ask for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Ask {
    Play(bool),
    Seek(Duration),
    Volume(f32),
    Mute(bool),
    Fullscreen(bool),
}

/// The controls: play, the seek bar with the times beside it, volume, and fullscreen where
/// `fullscreen` says whether it is on. In a row; on Windows the seek bar over the buttons, play in
/// the middle, as its media transport has them.
pub(super) fn controls(
    t: &Transport,
    loud: Loudness,
    fullscreen: Option<bool>,
    narrow: bool,
    cx: &Context<Preview>,
) -> AnyElement {
    let press = |id: &'static str, glyph: Icon, name: &'static str, what: Ask| {
        let button = icon_button(id, glyph).bezel(Bezel::Borderless).tooltip(name);
        control(button, true, cx, move |this, _, cx| this.ask(what, cx)).into_any_element()
    };
    let (glyph, name) = if t.playing { (Icon::Pause, tr!("Pause")) } else { (Icon::Play, tr!("Play")) };
    let play = press("nd-preview-play", glyph, name, Ask::Play(!t.playing));
    let seek = div()
        .flex_1()
        .min_w_0()
        .child(seek_bar("nd-preview-seek", t.clock).times_beside().duration(t.duration).step(SEEK).on_seek(
            cx.listener(|this, s: &Seeked, _, cx| {
                if s.phase == SeekPhase::Committed {
                    this.ask(Ask::Seek(s.position), cx);
                }
            }),
        ))
        .into_any_element();
    let mute = if loud.heard() == 0. { tr!("Unmute") } else { tr!("Mute") };
    let mut sound = vec![press("nd-preview-mute", volume_icon(loud.volume, loud.muted), mute, Ask::Mute(!loud.muted))];
    if !narrow {
        sound.push(
            div()
                .min_w(cx.theme().control.large * 2.)
                .flex_none()
                .child(
                    slider("nd-preview-volume", loud.heard())
                        .small()
                        .label(tr!("Volume"))
                        .on_change(cx.listener(|this, e: &SliderChanged, _, cx| this.ask(Ask::Volume(e.value), cx))),
                )
                .into_any_element(),
        );
    }
    let fullscreen = fullscreen.map(|on| {
        let (glyph, name) =
            if on { (Icon::Minimize, tr!("Leave fullscreen")) } else { (Icon::Maximize, tr!("Fullscreen")) };
        press("nd-preview-fullscreen", glyph, name, Ask::Fullscreen(!on))
    });
    let gap = cx.theme().spacing.xs;
    let row = || h_flex().w_full().items_center().gap(gap);
    if look::is_docked() {
        let side = || h_flex().flex_1().items_center().gap(gap);
        let buttons = row().child(side().children(sound)).child(play).child(side().justify_end().children(fullscreen));
        return v_flex().w_full().gap(gap).child(row().child(seek)).child(buttons).into_any_element();
    }
    row().child(play).child(seek).children(sound).children(fullscreen).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn seeks_stay_inside_the_length_and_are_told_apart() {
        let mut t = Transport { duration: Some(LONG), ..Transport::default() };
        t.seek_by(false);
        assert_eq!(t.seek, Some((1, 0.)));
        t.seek_to(LONG * 2);
        assert_eq!(t.seek, Some((2, 60.)));
        t.seek_by(false);
        assert_eq!((t.seek, t.position()), (Some((3, 55.)), Duration::from_secs(55)));
    }

    #[test]
    fn at_the_end_playing_starts_over() {
        let mut t = Transport { duration: Some(LONG), ..Transport::default() };
        t.play(true);
        t.finished();
        assert_eq!((t.playing, t.position()), (false, LONG));
        t.progressed(VideoProgress { position: 59.9, playing: false });
        assert_eq!(t.position(), LONG, "a late report does not move it back");
        t.play(true);
        assert_eq!(t.seek, Some((1, 0.)));
        assert!(t.playing);
    }

    #[test]
    fn a_report_from_before_a_pause_is_not_taken() {
        let mut t = Transport { duration: Some(LONG), ..Transport::default() };
        t.play(true);
        t.progressed(VideoProgress { position: 10., playing: true });
        t.play(false);
        let at = t.position();
        assert!(at >= Duration::from_secs(10) && at < Duration::from_secs(11));
        t.progressed(VideoProgress { position: 30., playing: true });
        assert_eq!(t.position(), at);
    }

    #[test]
    fn the_slider_ends_a_mute_and_zero_is_one() {
        let mut l = Loudness { muted: true, ..Loudness::default() };
        assert_eq!(l.heard(), 0.);
        l.set(0.4);
        assert_eq!((l.heard(), l.muted), (0.4, false));
        l.set(0.);
        assert_eq!((l.muted, l.volume), (true, 0.4), "unmuting goes back to what it was");
    }
}
