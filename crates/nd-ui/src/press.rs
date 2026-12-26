//! The press of the primary button, and the drag that grows from it.
//!
//! There is one press at a time in the whole app, numbered from the button (or finger) going down,
//! and one owner of it. Everything a backend queues carries the number of the press it came from,
//! and an own drag drops only on the release of the press it began with. Whatever else happens to
//! the press ends it: another press, a move without the button, a release in another window, the
//! loss of focus, a menu that takes the input. The end is queued behind what the press did before.
//!
//! A drag that the platform has, of this app or another, is no press's. It drops when the platform
//! says so ([`EventQueue::platform_dropped`]), whatever buttons and fingers do meanwhile.

use std::collections::VecDeque;

use nd_core::{NodeId, Point, WindowId};
use nd_gesture::KeyModifiers;

use crate::events::{Emit, EventQueue, Queued};

/// The press an event came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PressId(u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Owner {
    /// The backend says only when a press is lost. Its recognizers see to the rest.
    #[default]
    Unfollowed,
    /// The button is down. The app has the press, and the drag once one began.
    Held,
    /// The button went up in the window it went down in. What hears of that is still the press's.
    Released,
    /// The platform was asked to take the drag, and the backend has yet to hear whether it did.
    Offered,
    /// The platform has the drag, and only its end is the end.
    Handed,
    Over,
}

/// A press made while the platform has a drag. Nothing drags from it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stranger {
    #[default]
    None,
    Held,
    Released,
}

/// Which button a platform says is down during a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldButton {
    Primary,
    /// Some platforms name only the button that went down last.
    Other,
    None,
}

#[derive(Default)]
pub(crate) struct Press {
    number: u64,
    /// The platform window it was made in.
    window: u64,
    owner: Owner,
    stranger: Stranger,
    /// Another button than the primary one is down.
    other: bool,
    /// The widgets that drag from it.
    sources: Vec<NodeId>,
    /// The widgets of the presses that ended since the backend last asked.
    let_go: Option<Vec<NodeId>>,
}

type Events = VecDeque<Queued>;

impl Press {
    /// The press that is not over, for what comes from it.
    pub(crate) fn id(&self) -> Option<PressId> {
        (self.owner != Owner::Over && self.stranger == Stranger::None).then_some(PressId(self.number))
    }

    fn close(&mut self) -> PressId {
        self.let_go.get_or_insert_default().append(&mut self.sources);
        let id = PressId(self.number);
        match self.owner {
            Owner::Unfollowed => self.number += 1,
            _ => self.owner = Owner::Over,
        }
        id
    }

    /// Ends a press whose release has been heard by everything in the window.
    fn settle(&mut self, events: &mut Events) {
        if self.stranger == Stranger::Released {
            self.stranger = Stranger::None;
        }
        if self.owner == Owner::Released {
            events.push_back(Queued::PressOver(self.close()));
        }
    }

    fn lose(&mut self, events: &mut Events) {
        self.settle(events);
        if !matches!(self.owner, Owner::Handed | Owner::Over) {
            events.push_back(Queued::PressOver(self.close()));
        }
    }

    fn down(&mut self, window: u64, platforms: bool, events: &mut Events) {
        self.lose(events);
        if platforms || self.owner == Owner::Handed {
            self.stranger = Stranger::Held;
            return;
        }
        self.stranger = Stranger::None;
        self.number += 1;
        self.window = window;
        self.owner = Owner::Held;
    }

    fn moved(&mut self, held: HeldButton, events: &mut Events) {
        self.settle(events);
        let down = held == HeldButton::Primary || held == HeldButton::Other && self.other;
        if !down && self.owner == Owner::Held {
            self.lose(events);
        }
    }

    fn up(&mut self, window: u64, release: u64, events: &mut Events) {
        self.settle(events);
        if self.stranger == Stranger::Held || self.owner == Owner::Handed {
            self.stranger = Stranger::Released;
            return;
        }
        match self.owner {
            Owner::Held | Owner::Offered if self.window == window => {
                self.owner = Owner::Released;
                events.push_back(Queued::Released { press: PressId(self.number), release });
            }
            _ => self.lose(events),
        }
    }
}

/// What a backend says of the primary button. `window` is any number that tells its platform
/// windows apart. A backend that never calls [`press_down`](Self::press_down) says only when a
/// press is lost.
impl EventQueue {
    fn press<R>(&self, f: impl FnOnce(&mut Press, &mut Events) -> R) -> R {
        let mut queue = self.0.borrow_mut();
        let queue = &mut *queue;
        f(&mut queue.press, &mut queue.events)
    }

    pub(crate) fn press_id(&self) -> Option<PressId> {
        self.press(|p, _| p.id())
    }

    /// The app ended the drag of `press` itself.
    pub(crate) fn end_press(&self, press: PressId) {
        self.press(|p, _| {
            if p.id() == Some(press) && matches!(p.owner, Owner::Held | Owner::Offered | Owner::Released) {
                p.close();
            }
        });
    }

    /// The primary button went down in `window`, before anything there hears of it. `platforms` when
    /// the drag that is over the window is the platform's.
    pub fn press_down(&self, window: u64, platforms: bool) {
        self.press(|p, events| p.down(window, platforms, events));
    }

    /// The pointer moved with `held` down, before anything in the window hears of it.
    pub fn press_moved(&self, held: HeldButton) {
        self.press(|p, events| p.moved(held, events));
    }

    /// The primary button went up in `window`, before anything there hears of it. `release` is the
    /// number by which [`Backend::take_drop_release`](crate::backend::Backend::take_drop_release) knows
    /// what the screen showed then. [`settle_press`](Self::settle_press) follows once all of it has.
    pub fn press_up(&self, window: u64, release: u64) {
        self.press(|p, events| p.up(window, release, events));
    }

    /// Another button went down or up.
    pub fn other_button(&self, down: bool) {
        self.press(|p, _| p.other = down);
    }

    /// Everything has heard of the release.
    pub fn settle_press(&self) {
        self.press(Press::settle);
    }

    /// The press can no longer be followed: its window lost focus, or something took the input.
    /// A drag that the platform has goes on.
    pub fn press_lost(&self) {
        self.press(Press::lose);
    }

    /// Whether [`Emit::offer`] still waits for [`press_taken`](Self::press_taken).
    pub fn press_offered(&self) -> bool {
        self.press(|p, _| p.owner == Owner::Offered)
    }

    /// The platform's answer: it has the drag now, or the app keeps it.
    pub fn press_taken(&self, taken: bool) {
        self.press(|p, _| {
            if p.owner == Owner::Offered {
                p.owner = if taken { Owner::Handed } else { Owner::Held };
            }
        });
    }

    /// Whether the platform has the drag.
    pub fn press_handed(&self) -> bool {
        self.press(|p, _| p.owner == Owner::Handed)
    }

    /// The platform window `window` closed, and what the platform had of it can report no end.
    pub fn press_window_closed(&self, window: u64) {
        self.press(|p, events| {
            if p.window == window && p.owner == Owner::Handed {
                p.owner = Owner::Held;
            }
            if p.window == window {
                p.lose(events);
            }
        });
    }

    /// The platform dropped its drag at `at` of `to`, in the platform window `window`, before anything
    /// there hears of it. One of the app's own that is back where it began drops there. Nothing that is
    /// pressed does. `release` is as in [`press_up`](Self::press_up).
    pub fn platform_dropped(&self, window: u64, to: WindowId, at: Point, modifiers: KeyModifiers, release: u64) {
        self.press(|p, events| {
            p.lose(events);
            if p.owner == Owner::Handed && p.window == window {
                let press = p.close();
                events.push_back(Queued::Released { press, release });
                events.push_back(Queued::PlatformDrop { press, window: to, at, modifiers });
            }
        });
    }

    /// The platform's drag is over, with the pointer last seen at `at` in the window it began in. An own
    /// drag that did not drop ends there.
    pub fn platform_drag_over(&self, at: Point) {
        self.press(|p, events| {
            p.settle(events);
            if p.owner == Owner::Handed {
                events.push_back(Queued::PlatformDragOver(p.close(), at));
            }
        });
    }

    /// The platform window the held press was made in.
    pub fn press_window(&self) -> Option<u64> {
        self.press(|p, _| matches!(p.owner, Owner::Held | Owner::Released | Owner::Offered).then_some(p.window))
    }

    /// Where the pointer of the press is, for a drag whose source is gone: `App::drag_pointer`, in turn
    /// with what the sources report.
    pub fn press_pointer(&self, window: WindowId, at: Point, modifiers: KeyModifiers, released: bool) {
        self.press(|p, events| {
            if p.id().is_some() {
                events.push_back(Queued::Pointer { window, at, modifiers, released });
            }
        });
    }

    /// The widgets that armed a press which is over, once a press has ended since the last call.
    pub fn take_let_go(&self) -> Option<Vec<NodeId>> {
        self.press(|p, _| p.let_go.take())
    }
}

impl Emit {
    /// Has the node drag from the press that is held. False when none is.
    pub fn arm(&self) -> bool {
        let node = self.node();
        self.queue().press(|p, _| {
            let armed = p.owner == Owner::Held;
            if armed && !p.sources.contains(&node) {
                p.sources.push(node);
            }
            armed
        })
    }

    /// Asks for the node's drag to go to the platform. False when the press that is held is not one
    /// it [armed](Self::arm).
    pub fn offer(&self) -> bool {
        let node = self.node();
        self.queue().press(|p, _| {
            let held = p.owner == Owner::Held && p.sources.contains(&node);
            if held {
                p.owner = Owner::Offered;
            }
            held
        })
    }
}
