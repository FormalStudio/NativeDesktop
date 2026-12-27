//! The platform's audio player under a preview's transport.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use nd_preview::OnDisk;

use super::Preview;
use super::transport::Transport;
use crate::prelude::*;
use crate::system::{PlayOptions, Player, PlayerId, SystemEvent};

/// Which preview each player plays for. System events have one handler for the app's life.
#[derive(Clone, Default)]
struct Players(Rc<RefCell<HashMap<PlayerId, WeakEntity<Preview>>>>);

pub(super) struct Sound {
    /// The read that found its file.
    pub turn: u64,
    player: Player,
    players: Players,
    _file: OnDisk,
    playing: bool,
    volume: f32,
    seek: Option<u64>,
}

impl Sound {
    /// Plays the `file` that the read `turn` found.
    pub fn play(file: OnDisk, turn: u64, transport: &Transport, volume: f32, cx: &mut Context<Preview>) -> Self {
        let players = cx.try_global::<Players>().cloned().unwrap_or_else(|| {
            let players = Players::default();
            cx.set_global(players.clone());
            let all = players.clone();
            crate::system::on_event(&crate::system::system(), move |event, cx| {
                let SystemEvent::Audio { player, event, .. } = event else { return };
                let preview = all.0.borrow().get(player).cloned();
                if let Some(preview) = preview {
                    let _ = preview.update(cx, |p, cx| p.heard(event, cx));
                }
            });
            players
        });
        let options = PlayOptions::path(file.source()).volume(volume);
        let (player, started) = crate::system::system().audio().play(options);
        players.0.borrow_mut().insert(player.id(), cx.weak_entity());
        let (me, id) = (cx.weak_entity(), player.id());
        crate::system::spawn(started, move |result, cx| {
            let _ = me.update(cx, |p, cx| {
                if p.sound.as_ref().is_some_and(|s| s.player.id() == id) {
                    p.look(turn, result.is_ok(), cx);
                }
            });
        });
        let mut sound = Self { turn, player, players, _file: file, playing: true, volume, seek: None };
        sound.follow(transport, volume);
        sound
    }

    /// Tells the player what changed since it was last told.
    pub fn follow(&mut self, transport: &Transport, volume: f32) {
        if self.volume != volume {
            self.volume = volume;
            drop(self.player.set_volume(volume));
        }
        if let Some((request, seconds)) = transport.seek
            && self.seek.replace(request) != Some(request)
        {
            drop(self.player.seek(std::time::Duration::from_secs_f64(seconds)));
        }
        if self.playing != transport.playing {
            self.playing = transport.playing;
            drop(if self.playing { self.player.resume() } else { self.player.pause() });
        }
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.players.0.borrow_mut().remove(&self.player.id());
        drop(self.player.stop());
    }
}
