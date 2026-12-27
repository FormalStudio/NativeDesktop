//! A file preview: pictures, video, audio, PDF, Markdown, source, tables, archives and fonts,
//! with zoom, gestures and playback controls. One [`Preview`] shows the current item of a list
//! the app owns, in a window of its own ([`open`]), in a pane of the app's window, or over that
//! window's content.
//!
//! ```ignore
//! let preview = cx.new(|cx| Preview::new(Form::Window, cx));
//! preview.update(cx, |p, cx| {
//!     p.set_actions([ItemAction::open(Some("Loupe"))], cx);
//!     p.on_event(|event, cx| { /* open the item, load the next ones */ });
//!     p.set_items([Item::file("photo.heic"), Item::file("notes.md")], cx);
//! });
//! nd::preview::open(&preview, window.id(), cx);
//! ```

mod document;
mod item;
mod keys;
mod look;
mod page;
mod readers;
mod sound;
mod transport;
mod zoom;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use nd_core::WindowId;
use nd_core::time::Instant;
use nd_preview::{Cancel, Content as Shown, Loaded, Tags};
pub use nd_preview::{Data, FileStamp, FileState, Kind, Poster, Trouble, kind_of, mime_of};

pub use self::item::{Arrow, COPY, Content, Event, Item, ItemAction, ItemIcon, OPEN, SAVE};

use self::document::{Body, Document};
use self::page::{Asked, Look, Page, Read, Reading, Screen};
use self::readers::Readers;
use self::sound::Sound;
use self::transport::{Ask, Loudness, Transport};
use crate::components::media::{ImageZoomed, VideoEnded, VideoFailed, VideoProgress, VideoReady, ZoomTo, image_view};
use crate::components::video;
use crate::prelude::*;
use nd_ui::Resized;

/// How long the controls stay after the pointer rests, as in Sushi.
const REST: Duration = Duration::from_millis(1500);
/// How often the rest is looked at: it may last a part of this longer.
const LOOK: Duration = Duration::from_millis(300);
/// How long an action's button says it worked.
const CONFIRMED: Duration = Duration::from_millis(1500);
/// Items passed over faster than this are not read.
const SETTLE: Duration = Duration::from_millis(50);
/// A wait shorter than this shows no spinner.
const PATIENCE: Duration = Duration::from_millis(300);
/// How often a read under way is looked at.
const CHECK: Duration = Duration::from_millis(250);
/// Turning the fingers this far turns the picture by a quarter.
const TURN: f32 = 45.;

const MINIMUM: (f32, f32) = (420., 360.);
/// The least a window opens at where the window under it has the room.
const COMFORTABLE: (f32, f32) = (640., 480.);

/// Where a preview is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// In a pane: the content and what controls it. Nothing plays until asked to, and Space
    /// plays.
    Pane,
    /// In a window of its own, from [`open`].
    Window,
    /// Over the content of the app's window, inside a `cover(..)`: with its own header.
    Overlay,
}

/// What holds for every preview until the app quits.
#[derive(Clone, Copy, Debug, Default)]
struct Session {
    loud: Loudness,
    source: bool,
    size: Option<nd_core::Size>,
}

fn session(cx: &App) -> Session {
    cx.try_global::<Session>().copied().unwrap_or_default()
}

fn remember(cx: &mut App, change: impl FnOnce(&mut Session)) {
    let mut s = session(cx);
    change(&mut s);
    cx.set_global(s);
}

type Handler = Rc<dyn Fn(&Event, &mut App)>;

/// A [`poster`] under way, given up once nothing holds this.
#[must_use = "dropping it gives the poster up"]
pub struct PosterTask {
    reading: Reading,
    done: Rc<Cell<Option<PosterDone>>>,
}

type PosterDone = Box<dyn FnOnce(Result<Poster, Trouble>, &mut App)>;

#[cfg(not(target_arch = "wasm32"))]
static POSTERS: readers::Queue = readers::Queue::new(3);

/// Nothing that the app gave stays, also while the threads that would find that out are held up.
impl Drop for PosterTask {
    fn drop(&mut self) {
        self.reading.0.cancel();
        drop(self.done.take());
        #[cfg(not(target_arch = "wasm32"))]
        POSTERS.prune();
    }
}

/// Takes one picture of the video `data` off the UI thread and calls `done` with it on the UI's:
/// the key frame nearest to `at`, or the first frame at zero, no side longer than `side` pixels.
/// Nothing is kept, so cache what comes. Three videos are read at once and the others wait, which
/// makes it cheap to ask for what is on screen and to drop the task of what scrolled away. `done`
/// is not called for one that was dropped.
///
/// The video is decoded in the helper, in its sandbox. A thread of the app's own can call
/// `nd_preview::poster`, which blocks. There is no poster on macOS, Windows and the web:
/// [`Trouble::Unsupported`].
pub fn poster(
    data: Data,
    at: Duration,
    side: u32,
    done: impl FnOnce(Result<Poster, Trouble>, &mut App) + 'static,
) -> PosterTask {
    let cancel = Cancel::default();
    let reads = cancel.clone();
    let work = move || nd_preview::poster(&data, at, side, &reads);
    let kept: Rc<Cell<Option<PosterDone>>> = Rc::new(Cell::new(Some(Box::new(done))));
    let asks = kept.clone();
    let done = move |poster, cx: &mut App| {
        if let Some(done) = asks.take() {
            done(poster, cx);
        }
    };
    #[cfg(target_arch = "wasm32")]
    off_the_ui(work, done);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (tx, rx) = futures_channel::oneshot::channel();
        POSTERS.push(cancel.clone(), move || drop(tx.send(work())));
        when_sent(rx, done);
    }
    PosterTask { reading: Reading(cancel), done: kept }
}

/// The file preview. See the [module's docs](self).
pub struct Preview {
    form: Form,
    key: SharedString,
    items: Vec<Item>,
    index: usize,
    place: Option<(usize, usize)>,
    pages: HashMap<SharedString, Page>,
    /// The requests whose app knows that the file is not in the state they ask for.
    told: HashMap<SharedString, Asked>,
    turns: u64,
    actions: Vec<ItemAction>,
    confirmed: Option<(SharedString, SharedString, u64)>,
    /// The action that failed last, and what the user is told of it.
    failed: Option<(SharedString, SharedString)>,
    on_event: Option<Handler>,
    window: Option<WindowId>,
    /// The title that window has.
    titled: SharedString,
    space_closes: bool,
    arrows_ask: bool,
    autoplay: bool,
    focused: bool,
    transport: Transport,
    sound: Option<Sound>,
    /// The controls over a picture or a video show.
    controls: bool,
    over_controls: bool,
    /// How long nothing has moved, and whether a timer looks at that.
    rested: Duration,
    watching: bool,
    /// Waiting took long enough to say so.
    slow: bool,
    /// A timer looks after the reads under way, and one begins those that wait.
    tending: bool,
    settling: bool,
    width: f32,
    /// Where a swipe has the current page, and whether the fingers still hold it.
    travel: f32,
    held: bool,
    /// The pages move to their places, as after a step. A resize has them there at once.
    glides: bool,
    turned: f32,
}

impl Preview {
    pub fn new(form: Form, cx: &mut Context<Self>) -> Self {
        keys::bind(cx);
        Self {
            form,
            key: format!("nd-preview-{:?}", cx.entity_id()).into(),
            items: Vec::new(),
            index: 0,
            place: None,
            pages: HashMap::new(),
            told: HashMap::new(),
            turns: 0,
            actions: Vec::new(),
            confirmed: None,
            failed: None,
            on_event: None,
            window: None,
            titled: SharedString::default(),
            space_closes: form == Form::Window,
            arrows_ask: false,
            autoplay: form != Form::Pane,
            focused: false,
            transport: Transport::default(),
            sound: None,
            controls: true,
            over_controls: false,
            rested: Duration::ZERO,
            watching: false,
            slow: false,
            tending: false,
            settling: false,
            width: 0.,
            travel: 0.,
            held: false,
            glides: false,
            turned: 0.,
        }
    }

    /// Calls `handler` with every [`Event`], once the update that caused it is over.
    pub fn on_event(&mut self, handler: impl Fn(&Event, &mut App) + 'static) {
        self.on_event = Some(Rc::new(handler));
    }

    pub fn set_actions(&mut self, actions: impl IntoIterator<Item = ItemAction>, cx: &mut Context<Self>) {
        self.actions = actions.into_iter().collect();
        cx.notify();
    }

    /// Whether Space closes the preview. It does in a window; an app that opens a preview over
    /// its window with Space turns it on there. Off, Space plays and pauses.
    pub fn set_space_closes(&mut self, closes: bool) {
        self.space_closes = closes;
    }

    /// Whether the arrow keys and swipes to the side send [`Event::Arrow`] and do nothing else, for an
    /// app that is told the next file only when it asks for it.
    pub fn set_arrows_ask(&mut self, ask: bool) {
        self.arrows_ask = ask;
    }

    /// Whether video and audio play once they are the current item. They do outside a pane.
    pub fn set_autoplay(&mut self, autoplay: bool) {
        self.autoplay = autoplay;
    }

    /// The place to give as "3 of 120" for an app that hands over only the items around the
    /// current one. `None` counts the items.
    pub fn set_place(&mut self, place: Option<(usize, usize)>, cx: &mut Context<Self>) {
        self.place = place;
        cx.notify();
    }

    /// Replaces the items. The current one stays by its id, with its zoom and playback; when it
    /// is gone the item now in its place is current. Changed content of an item is read again, and so
    /// is a [`Data::File`] in another state.
    pub fn set_items(&mut self, items: impl IntoIterator<Item = Item>, cx: &mut Context<Self>) {
        let was = self.current().cloned();
        self.items = items.into_iter().collect();
        let at = was.as_ref().and_then(|w| self.items.iter().position(|i| i.id == w.id));
        self.index = at.unwrap_or(self.index.min(self.items.len().saturating_sub(1)));
        self.moved(was.map(|w| w.id), cx);
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn current(&self) -> Option<&Item> {
        self.items.get(self.index)
    }

    /// Makes the item `id` the current one, when it is among the items.
    pub fn show(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(at) = self.items.iter().position(|i| i.id == id) {
            let was = self.current().map(|i| i.id.clone());
            self.index = at;
            self.moved(was, cx);
        }
    }

    /// Moves `by` items on. False at either end of the list.
    pub fn step(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(to) = self.index.checked_add_signed(by).filter(|i| *i < self.items.len()) else { return false };
        if to != self.index {
            let was = self.current().map(|i| i.id.clone());
            self.index = to;
            self.moved(was, cx);
        }
        to < self.items.len()
    }

    /// Reads the current item again: its file changed. What is on screen stays until the new content is
    /// there. A read under way that goes on for long is given up for this one, which is then let finish.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.current().cloned() else { return };
        self.told.remove(&item.id);
        self.request(&item, true, cx);
        cx.notify();
    }

    /// Shows for a moment on `action`'s button that it worked, with `label` in place of its own.
    pub fn confirm(&mut self, action: &str, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.turns += 1;
        let turn = self.turns;
        self.failed = None;
        self.confirmed = Some((action.to_owned().into(), label.into(), turn));
        later(CONFIRMED, cx, move |this, cx| {
            if this.confirmed.as_ref().is_some_and(|c| c.2 == turn) {
                this.confirmed = None;
                cx.notify();
            }
        });
        cx.notify();
    }

    /// Says over the content that `action` failed, `message` telling the user how. It stays until
    /// it is dismissed, an action works or another item comes.
    pub fn fail(&mut self, action: &str, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.confirmed = self.confirmed.take().filter(|c| c.0 != action);
        self.failed = Some((action.to_owned().into(), message.into()));
        cx.notify();
    }

    /// Whether video or audio plays.
    pub fn is_playing(&self) -> bool {
        self.transport.playing
    }

    /// The window [`open`] gave the preview.
    pub fn window_id(&self) -> Option<WindowId> {
        self.window
    }

    /// Stops playback, lets the items go and closes the preview's window.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.window {
            cx.close_window(window);
        }
        self.closed(cx);
    }

    fn closed(&mut self, cx: &mut Context<Self>) {
        self.window = None;
        self.focused = false;
        self.items.clear();
        self.index = 0;
        self.pages.clear();
        self.told.clear();
        self.sound = None;
        self.transport = Transport::default();
        self.emit(Event::Close, cx);
        cx.notify();
    }

    fn emit(&self, event: Event, cx: &mut App) {
        if let Some(handler) = self.on_event.clone() {
            cx.defer(move |cx| handler(&event, cx));
        }
    }

    fn moved(&mut self, was: Option<SharedString>, cx: &mut Context<Self>) {
        let now = self.current().map(|i| i.id.clone());
        if was != now {
            self.sound = None;
            self.travel = 0.;
            self.held = false;
            self.glides = true;
            self.turned = 0.;
            self.slow = false;
            self.failed = None;
            let duration = self.current().and_then(|i| i.duration);
            self.transport = Transport::new(self.autoplay, duration);
            self.reveal(cx);
            self.drop_loose();
            if let Some(id) = now {
                self.emit(Event::Current(id.clone()), cx);
                later(PATIENCE, cx, move |this, cx| {
                    if this.current().is_some_and(|i| i.id == id) {
                        this.slow = true;
                        cx.notify();
                    }
                });
            }
        }
        self.read(cx);
        // One that was read before the user came to it.
        if was != self.current().map(|i| i.id.clone()) && self.screen().is_some() {
            self.begin(cx);
        }
        cx.notify();
    }

    /// The item whose name goes with what is on screen: the current one, as it was when that was read.
    fn shown(&self) -> Option<&Item> {
        self.screen().map(Screen::labelled).or_else(|| self.current())
    }

    /// Gives the window the name of what is on screen.
    fn retitle(&mut self, cx: &mut Context<Self>) {
        let (Some(window), Some(name)) = (self.window, self.shown().map(|i| i.name.clone())) else { return };
        if self.titled != name {
            self.titled = name.clone();
            cx.set_window_title(window, name);
        }
    }

    /// Takes the current item off the screen when its player would open a file that may be another one by
    /// now, and says whether it did: it has to be read then.
    fn drop_loose(&mut self) -> bool {
        self.page_mut().and_then(|page| page.screen.take_if(|screen| screen.is_loose())).is_some()
    }

    /// The player has opened what the read `turn` found.
    fn opened(&mut self, turn: u64, cx: &mut Context<Self>) {
        self.look(turn, true, cx);
    }

    /// The player has opened what the read `turn` found, or `is_played` says that it cannot. Where it was
    /// told no more than a path, what is there now is looked at, and read again when the request does not
    /// allow it, or when it is not what was read and does not play.
    fn look(&mut self, turn: u64, is_played: bool, cx: &mut Context<Self>) {
        let number = self.turns + 1;
        let Some(screen) = self.screen_mut().filter(|screen| screen.turn == turn) else { return };
        if !screen.is_loose() || screen.asked.data.path().is_none() {
            if !is_played {
                self.unplayable(cx);
            }
            return;
        }
        screen.look = Some(Look { number, is_played, since: Instant::now(), is_begun: false });
        let id = screen.item.id.clone();
        self.turns = number;
        if !is_played {
            self.sound = None;
        }
        self.begin_look(&id, cx);
        self.tend(cx);
    }

    /// Begins the look that waits for `id`, when there is a thread for it. [`tend`](Self::tend) asks again.
    fn begin_look(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let readers = Readers::of(cx);
        let Some(screen) = self.pages.get_mut(id).and_then(|page| page.screen.as_mut()) else { return };
        let Some(look) = screen.look.as_mut().filter(|look| !look.is_begun && readers.has_room()) else { return };
        let Some(path) = screen.asked.data.path().map(std::path::Path::to_path_buf) else { return };
        look.is_begun = true;
        let (me, of, number) = (cx.weak_entity(), id.clone(), look.number);
        let has_started = readers.run(
            move || FileStamp::at(path),
            move |now, cx| {
                let _ = me.update(cx, |this, cx| this.looked(&of, number, Some(now), cx));
            },
        );
        if !has_started {
            self.looked(id, number, None, cx);
        }
    }

    /// The look `number` found the file of `id` in the state `now`, or did not get to it.
    fn looked(&mut self, id: &SharedString, number: u64, now: Option<Option<FileStamp>>, cx: &mut Context<Self>) {
        let is_current = self.current().is_some_and(|i| i.id == *id);
        let Some(page) = self.pages.get_mut(id) else { return };
        let is_changing = page.is_changing();
        let Some(screen) = page.screen.as_mut() else { return };
        let Some(look) = screen.look.take_if(|look| look.number == number) else { return };
        let is_other =
            now.is_some_and(|now| !screen.asked.allows(now) || !look.is_played && now != screen.found && !is_changing);
        // Before the user comes to one that is not current, it is read again anyway.
        if !is_current {
            return;
        }
        if is_other {
            page.written += u32::from(!look.is_played);
            self.sound = None;
            self.again(id, cx);
        } else if look.is_played {
            page.written = 0;
        } else {
            self.unplayable(cx);
        }
    }

    /// The items to have at hand: the current one, and outside a pane the ones a swipe reaches.
    fn near(&self) -> std::ops::Range<usize> {
        let reach = usize::from(self.form != Form::Pane);
        self.index.saturating_sub(reach)..(self.index + reach + 1).min(self.items.len())
    }

    /// Asks for what is near, and lets go of the rest.
    fn read(&mut self, cx: &mut Context<Self>) {
        let near: Vec<Item> = self.items[self.near()].to_vec();
        self.pages.retain(|id, _| near.iter().any(|i| i.id == *id && i.data().is_some()));
        let items = &self.items;
        self.told
            .retain(|id, asked| items.iter().any(|i| i.id == *id && Asked::of(i).is_some_and(|now| now == *asked)));
        for item in near {
            self.request(&item, false, cx);
        }
        if self.content().is_none() {
            self.sound = None;
        }
        self.retitle(cx);
    }

    /// Asks for the content of `item`, by name if `is_forced`. A request that differs from the newest one
    /// ends the read of that and takes what does not fit it off the screen, and only the read that it
    /// starts can put anything there. The same request again waits for the read under way.
    fn request(&mut self, item: &Item, is_forced: bool, cx: &mut Context<Self>) {
        let Some(asked) = Asked::of(item) else { return };
        let is_current = self.current().is_some_and(|i| i.id == item.id);
        let page = self.pages.entry(item.id.clone()).or_insert_with(|| Page::new(item.clone(), asked.clone()));
        let (is_new, is_known) = (page.asked != asked, asked.is_known());
        page.asked = asked;
        let was = std::mem::replace(&mut page.item, item.clone());
        if is_new {
            page.written = 0;
        } else if let Some(read) = &mut page.reading {
            if read.begun.is_some() && (is_forced || !is_known) {
                read.due = Some(is_forced || read.due == Some(true));
                if !is_known {
                    read.item.get_or_insert(was);
                }
            }
            read.is_forced |= is_forced;
            return;
        }
        let last = page.reading.take();
        if let Some(screen) = &mut page.screen {
            screen.before.take_if(|before| !before.fits(&page.asked));
            if screen.answers(&page.asked) && !is_forced && last.is_none() {
                (screen.item, screen.asked) = (page.item.clone(), page.asked.clone());
                return;
            }
            // The user may come to one beside the current item before it is read, and is not to see what
            // it was. The picture that the user still sees may do where the one after it does not.
            if !is_current && is_new || !screen.fits(&page.asked) {
                page.screen = screen.before.take().filter(|_| is_current).map(|before| *before);
            }
        }
        self.turns += 1;
        let turn = self.turns;
        let cancel = Reading(Cancel::default());
        let since = Instant::now();
        let read = Read { turn, cancel, since, begun: None, is_forced, due: None, item: None, is_second: false };
        page.reading = Some(read);
        self.settle(cx);
        self.tend(cx);
    }

    /// Begins what waits to be read, once more changes had their time to come. One timer runs at a time, and
    /// a change does not put it off.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.settling, true) {
            return;
        }
        later(SETTLE, cx, |this, cx| {
            this.settling = false;
            for id in this.in_turn() {
                this.dispatch(&id, cx);
            }
        });
    }

    /// The items that something is kept of, the one that the user looks at first.
    fn in_turn(&self) -> Vec<SharedString> {
        let current = self.current().map(|i| &i.id);
        let mut ids: Vec<_> = self.pages.keys().cloned().collect();
        ids.sort_by_key(|id| Some(id) != current);
        ids
    }

    /// Begins the read that waits for `id`, when there is a thread for it. [`tend`](Self::tend) asks again.
    fn dispatch(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let readers = Readers::of(cx);
        if !readers.has_room() {
            return;
        }
        let Some(page) = self.pages.get_mut(id) else { return };
        let Some(turn) = page.reading.as_ref().map(|read| read.turn) else { return };
        let Some((job, cancel)) = page.begin(turn) else { return };
        let (me, of) = (cx.weak_entity(), id.clone());
        let has_started = readers.start(job, cancel, move |loaded, cx| {
            let _ = me.update(cx, |this, cx| match loaded {
                Some(loaded) => this.loaded(&of, turn, loaded, cx),
                None => this.unchanged(&of, turn, cx),
            });
        });
        if !has_started {
            self.give_up(id, turn, Trouble::Ended, cx);
        }
    }

    /// Looks after the reads under way until there are none, and gives up those that take too long:
    /// nothing else ends a call that hangs. One timer runs at a time.
    fn tend(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.tending, true) {
            return;
        }
        later(CHECK, cx, |this, cx| {
            this.tending = false;
            let readers = Readers::of(cx);
            for id in this.in_turn() {
                this.begin_look(&id, cx);
                let Some(page) = this.pages.get(&id) else { continue };
                if let Some(look) = page.screen.as_ref().and_then(|screen| screen.look.as_ref())
                    && look.since.elapsed() >= readers.patience
                {
                    let number = look.number;
                    this.looked(&id, number, None, cx);
                }
                let Some(read) = this.pages.get(&id).and_then(|page| page.reading.as_ref()) else { continue };
                // The threads are asked for once more before it is given up.
                if read.begun.is_none() && read.since.elapsed() >= SETTLE {
                    this.dispatch(&id, cx);
                }
                let Some(page) = this.pages.get_mut(&id) else { continue };
                let Some(read) = &page.reading else { continue };
                let (turn, waited) = (read.turn, read.begun.unwrap_or(read.since).elapsed());
                let most = if read.begun.is_some() { readers.deadline } else { readers.patience };
                if waited >= most {
                    this.give_up(&id, turn, Trouble::TooLong, cx);
                } else if let Some(is_forced) = read.due
                    && !read.is_second
                    && waited >= readers.patience
                {
                    page.reading = None;
                    let item = page.item.clone();
                    this.request(&item, is_forced, cx);
                    if let Some(read) = this.pages.get_mut(&id).and_then(|page| page.reading.as_mut()) {
                        read.is_second = true;
                    }
                }
            }
            let is_waited_for = |page: &Page| {
                page.reading.is_some() || page.screen.as_ref().is_some_and(|screen| screen.look.is_some())
            };
            if this.pages.values().any(is_waited_for) {
                this.tend(cx);
            }
        });
    }

    /// Ends the read `turn` of `id` without a result, which comes too late if it ever does.
    fn give_up(&mut self, id: &SharedString, turn: u64, trouble: Trouble, cx: &mut Context<Self>) {
        self.loaded(id, turn, Loaded { content: Err(trouble), stamp: None, is_changing: false, file: None }, cx);
    }

    /// Reads the item `id` once more after it failed.
    fn again(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get_mut(id) else { return };
        page.screen = None;
        let item = page.item.clone();
        self.told.remove(id);
        self.request(&item, true, cx);
        self.retitle(cx);
        cx.notify();
    }

    /// Reads what is waiting to be read on this thread, for a test with no host to do it.
    #[doc(hidden)]
    pub fn read_now(&mut self, cx: &mut Context<Self>) {
        let near: Vec<SharedString> = self.items[self.near()].iter().map(|i| i.id.clone()).collect();
        for id in near {
            let Some(page) = self.pages.get(&id) else { continue };
            let Some(read) = &page.reading else { continue };
            let (turn, job, cancel) = (read.turn, page.job(), read.cancel.0.clone());
            let loaded = (Readers::of(cx).read)(&job, &cancel);
            self.loaded(&id, turn, loaded, cx);
        }
    }

    /// The read `turn` of `id` found the file as it is on screen.
    fn unchanged(&mut self, id: &SharedString, turn: u64, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get_mut(id) else { return };
        let Some(read) = page.reading.take_if(|read| read.turn == turn) else { return };
        let due = match &mut page.screen {
            Some(screen) if screen.is_of(&page.asked, screen.found) => {
                (screen.item, screen.asked) = (read.item.unwrap_or_else(|| page.item.clone()), page.asked.clone());
                read.due
            }
            // It was taken off meanwhile.
            _ => Some(true),
        };
        if let Some(is_forced) = due {
            let item = page.item.clone();
            self.request(&item, is_forced, cx);
        }
        self.retitle(cx);
        cx.notify();
    }

    /// The read `turn` of `id` found `loaded`, which goes on screen if nothing else was asked for since.
    fn loaded(&mut self, id: &SharedString, turn: u64, loaded: Loaded, cx: &mut Context<Self>) {
        let is_current = self.current().is_some_and(|i| i.id == *id);
        let Some(page) = self.pages.get_mut(id) else { return };
        let Some(read) = page.reading.take_if(|read| read.turn == turn) else { return };
        let Loaded { content, stamp: found, is_changing, file } = loaded;
        let item = read.item.unwrap_or_else(|| page.item.clone());
        let asked = page.asked.clone();
        let is_news = (is_changing || matches!(content, Err(Trouble::Changed))) && self.told.get(id) != Some(&asked);
        if is_news {
            self.told.insert(id.clone(), asked.clone());
        }
        let last = page.screen.take_if(|screen| screen.content.is_ok() && content.is_ok());
        page.screen = Some(match last {
            // The file is as it was.
            Some(screen) if !read.is_forced && !is_changing && screen.is_of(&asked, found) => {
                Screen { item, asked, ..screen }
            }
            last => {
                if let (true, Ok(Shown::Image(source))) = (read.is_forced, &content) {
                    crate::components::media::ImagePipeline::global().forget_failure(source);
                }
                let picture = content.as_ref().ok().and_then(|content| page::picture(content, [0; 4]));
                let mut last = last.filter(|_| picture.is_some());
                let mut before = last.as_mut().and_then(|screen| screen.before.take());
                let quarters = last.as_ref().map_or(0, |screen| screen.quarters);
                let same = last.take_if(|screen| !is_changing && !screen.is_changing && screen.picture() == picture);
                // The picture that the user sees stays until the new one is decoded.
                before = last.filter(|screen| screen.is_drawn).map(Box::new).or(before);
                let (drawing, is_drawn, zoom, zoomed) = same.map_or((turn, false, None, None), |screen| {
                    (screen.drawing, screen.is_drawn, screen.zoom, screen.zoomed)
                });
                let folder = asked.data.path().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf);
                let mut document = |body: Body| {
                    let folder = folder.clone();
                    Some(cx.new(|cx| Document::new(body, folder, cx)))
                };
                let (mut shown, mut source) = (None, None);
                // The document has what it draws; the screen keeps only what kind it is.
                let content = content.map(|content| {
                    Box::new(match content {
                        Shown::Markdown(md, text) => {
                            (shown, source) = (document(Body::Markdown(md)), document(Body::Text(text)));
                            Shown::Nothing
                        }
                        Shown::Table(rows, text) => {
                            (shown, source) = (document(Body::Table(rows)), document(Body::Text(text)));
                            Shown::Nothing
                        }
                        Shown::Text(file) => {
                            shown = document(Body::Text(file));
                            Shown::Nothing
                        }
                        Shown::Archive(listing) => {
                            shown = document(Body::Names(listing));
                            Shown::Nothing
                        }
                        Shown::Pdf(pages) => {
                            shown = document(Body::Pages(pages));
                            Shown::Nothing
                        }
                        other => other,
                    })
                });
                Screen {
                    item,
                    asked,
                    found,
                    is_changing,
                    content,
                    turn,
                    drawing,
                    file: file.filter(|_| picture.is_some() && !is_drawn),
                    document: shown,
                    source,
                    quarters,
                    zoom,
                    zoomed,
                    is_drawn,
                    before,
                    look: None,
                }
            }
        });
        let is_replaced = page.screen.as_ref().is_some_and(|screen| screen.turn == turn);
        let due = read.due.map(|is_forced| (page.item.clone(), is_forced));
        if is_news {
            self.emit(Event::Changed(id.clone()), cx);
        }
        if is_current && is_replaced {
            self.sound = None;
            self.begin(cx);
        }
        if let Some((item, is_forced)) = due {
            self.request(&item, is_forced, cx);
        }
        self.retitle(cx);
        cx.notify();
    }

    /// The picture `drawing` of `id` is on screen, or why it is not.
    fn drawn(&mut self, id: &SharedString, drawing: u64, result: Result<(), Trouble>, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get_mut(id) else { return };
        let Some(screen) = page.screen.as_mut().filter(|screen| screen.drawing == drawing) else { return };
        screen.file = None;
        if !matches!(result, Err(Trouble::Changed)) {
            screen.before = None;
        }
        match result {
            Ok(()) => {
                screen.is_drawn = true;
                page.written = 0;
            }
            // That version is gone, so the one that is there now is read.
            Err(Trouble::Changed) => {
                page.written += 1;
                let item = page.item.clone();
                self.request(&item, true, cx);
            }
            Err(trouble) => screen.content = Err(trouble),
        }
        cx.notify();
    }

    /// What is on screen of the current item.
    fn screen(&self) -> Option<&Screen> {
        self.pages.get(&self.current()?.id)?.screen.as_ref()
    }

    fn page_mut(&mut self) -> Option<&mut Page> {
        let id = self.items.get(self.index)?.id.clone();
        self.pages.get_mut(&id)
    }

    fn screen_mut(&mut self) -> Option<&mut Screen> {
        self.page_mut()?.screen.as_mut()
    }

    fn content(&self) -> Option<&Shown> {
        self.screen()?.content()
    }

    fn plays(&self) -> bool {
        matches!(self.content(), Some(Shown::Video(_) | Shown::Audio(..)))
    }

    fn pictured(&self) -> bool {
        matches!(self.content(), Some(Shown::Image(_) | Shown::Font(_)))
    }

    /// The document on screen, its source with the session set to show that.
    fn document(&self, cx: &App) -> Option<Entity<Document>> {
        let screen = self.screen()?;
        screen.source.clone().filter(|_| session(cx).source).or_else(|| screen.document.clone())
    }

    /// The current item's content came. What plays does so from its start, a song by itself where a
    /// film has its view.
    fn begin(&mut self, cx: &mut Context<Self>) {
        if self.plays() {
            let duration = self.current().and_then(|i| i.duration);
            self.transport = Transport::new(self.transport.playing, duration);
        }
        if let Some(Shown::Audio(tags, _)) = self.content() {
            self.transport.duration =
                tags.duration.map(nd_core::time::Duration::from_secs_f64).or(self.transport.duration);
            self.follow(cx);
        }
    }

    /// Brings the sound in line with the transport.
    fn sound(&mut self, cx: &mut Context<Self>) {
        let is_song = matches!(self.content(), Some(Shown::Audio(..)));
        if is_song && self.sound.is_none() && self.transport.playing && self.drop_loose() {
            return self.read(cx);
        }
        self.follow(cx);
    }

    /// The same for a song that was read just now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(Shown::Audio(_, file)) = self.content() else { return };
        let file = file.clone();
        let loud = session(cx).loud.heard();
        match &mut self.sound {
            Some(sound) => sound.follow(&self.transport, loud),
            None if self.transport.playing => {
                let Some(turn) = self.screen().map(|screen| screen.turn) else { return };
                self.sound = Some(Sound::play(file, turn, &self.transport, loud, cx));
            }
            None => {}
        }
    }

    fn heard(&mut self, event: &crate::system::AudioEvent, cx: &mut Context<Self>) {
        use crate::system::{AudioEvent, AudioState};
        let AudioEvent::State { state, position, duration, .. } = event else { return };
        if duration.is_some() {
            self.transport.duration = *duration;
        }
        match state {
            AudioState::Playing | AudioState::Paused => self
                .transport
                .progressed(VideoProgress { position: position.as_secs_f64(), playing: *state == AudioState::Playing }),
            AudioState::Ended => {
                self.sound = None;
                self.transport.finished();
            }
            AudioState::Stopped => {}
            AudioState::Error => {
                if let Some(turn) = self.sound.as_ref().map(|sound| sound.turn) {
                    self.look(turn, false, cx);
                }
            }
        }
        cx.notify();
    }

    fn unplayable(&mut self, cx: &mut Context<Self>) {
        self.sound = None;
        self.transport.playing = false;
        if let Some(screen) = self.screen_mut() {
            screen.content = Err(Trouble::Unsupported);
        }
        if let Some(id) = self.current().map(|i| i.id.clone()) {
            self.emit(Event::CannotPlay(id), cx);
        }
        cx.notify();
    }

    fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        match ask {
            Ask::Play(on) => self.transport.play(on),
            Ask::Seek(to) => self.transport.seek_to(to),
            Ask::Volume(to) => remember(cx, |s| s.loud.set(to)),
            Ask::Mute(on) => remember(cx, |s| s.loud.muted = on),
            Ask::Fullscreen(on) => {
                if let Some(window) = self.window {
                    cx.set_window_fullscreen(window, on);
                }
            }
        }
        self.sound(cx);
        self.reveal(cx);
        cx.notify();
    }

    fn zoom_to(&mut self, to: ZoomTo, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal(cx);
        if let Some(document) = self.document(cx) {
            document.update(cx, |d, cx| d.set(to, None, window, cx));
        } else if self.pictured()
            && let Some(screen) = self.screen_mut()
        {
            screen.zoom = Some((screen.zoom.map_or(1, |(n, _)| n + 1), to));
        }
        cx.notify();
    }

    fn turn(&mut self, quarters: i32, cx: &mut Context<Self>) {
        if self.pictured()
            && let Some(screen) = self.screen_mut()
        {
            screen.quarters = (screen.quarters + quarters).rem_euclid(4);
            self.reveal(cx);
            cx.notify();
        }
    }

    /// Whether a control has the keyboard, and not the content.
    fn on_control(&self, window: WindowId, cx: &App) -> bool {
        cx.focused(window) != cx.node_with_id(window, &self.key).map(|(node, _)| node)
    }

    /// Shows the controls, until the pointer has rested.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        if !self.controls {
            self.controls = true;
            cx.notify();
        }
        self.rested = Duration::ZERO;
        self.rest(cx);
    }

    /// Hides the controls once nothing has moved for [`REST`]. One timer runs at a time, however
    /// many movements come.
    fn rest(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.watching, true) {
            return;
        }
        later(LOOK, cx, |this, cx| {
            this.watching = false;
            this.rested += LOOK;
            // Someone at the controls with the keyboard, or the pointer, keeps them.
            let keyed = this.window.is_some_and(|w| cx.focus_visible(w) && this.on_control(w, cx));
            if this.over_controls || keyed || (this.plays() && !this.transport.playing) {
                return;
            }
            if this.rested < REST {
                this.rest(cx);
                return;
            }
            this.controls = false;
            cx.notify();
        });
    }

    fn swiped(&mut self, e: &SwipePageEvent, cx: &mut Context<Self>) {
        let (previous, next) = (self.index > 0, self.index + 1 < self.items.len());
        let over = matches!(e.phase, GesturePhase::Ended | GesturePhase::Cancelled);
        self.held = !over;
        self.glides = true;
        if self.arrows_ask {
            self.travel = if over { 0. } else { zoom::follow(e.travel, true, true) };
            match zoom::turns(e.direction, e.end, true, true) {
                0 => {}
                by => _ = self.along(by, cx),
            }
            cx.notify();
            return;
        }
        self.travel = if over { 0. } else { zoom::follow(e.travel, previous, next) };
        self.step(zoom::turns(e.direction, e.end, previous, next), cx);
        cx.notify();
    }

    fn rotated(&mut self, e: &RotateEvent, cx: &mut Context<Self>) {
        if e.phase == GesturePhase::Began {
            self.turned = 0.;
        }
        self.turned += e.degrees;
        while self.turned.abs() > TURN {
            let way = self.turned.signum();
            self.turned -= way * 90.;
            self.turn(-(way as i32), cx);
        }
    }

    fn run(&mut self, action: &str, cx: &mut Context<Self>) -> bool {
        let Some(item) = self.current() else { return false };
        let ready = item.data().is_some();
        let Some(found) = self.actions.iter().find(|a| a.id == action && (ready || a.any_state)) else { return false };
        let event = Event::Action { item: item.id.clone(), action: found.id.clone() };
        self.emit(event, cx);
        true
    }
}

/// Runs `f` on the preview once `delay` has passed.
fn later(delay: Duration, cx: &mut Context<Preview>, f: impl FnOnce(&mut Preview, &mut Context<Preview>) + 'static) {
    let me = cx.weak_entity();
    let run = move |cx: &mut App| {
        let _ = me.update(cx, f);
    };
    // A browser has no thread to sleep out a delay.
    #[cfg(target_arch = "wasm32")]
    {
        if delay <= SETTLE {
            cx.defer(run);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    crate::system::after(delay, run);
}

/// Calls `done` on the UI's thread with what `rx` is sent, if it is.
#[cfg(not(target_arch = "wasm32"))]
fn when_sent<T: Send + 'static>(rx: futures_channel::oneshot::Receiver<T>, done: impl FnOnce(T, &mut App) + 'static) {
    crate::system::spawn(rx, move |result, cx| {
        if let Ok(value) = result {
            done(value, cx);
        }
    });
}

/// Runs `work` on a thread of its own, where one slow file holds up no other task, then `done`
/// on the UI's. False where the system gives no thread.
fn off_the_ui<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T, &mut App) + 'static,
) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        crate::system::spawn(async move { work() }, done);
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (tx, rx) = futures_channel::oneshot::channel();
        let started = std::thread::Builder::new().name("nd-preview".into()).spawn(move || {
            let _ = tx.send(work());
        });
        let has_started = started.is_ok();
        if has_started {
            when_sent(rx, done);
        }
        has_started
    }
}

/// Opens `preview` in a window of its own over `parent`, sized for its current item the first
/// time and as the user left it after that. A preview that has a window keeps it. The window is
/// there once the update that asked for it is over, when `parent` has a size to be read.
pub fn open(preview: &Entity<Preview>, parent: WindowId, cx: &mut App) {
    present(preview, Some(parent), move |options| options.kind(WindowKind::Floating { parent }), cx);
}

/// As [`open`], for a program that shows files for another one: over `parent`, that program's
/// window, with the focus that its `activation_token` gives. Both are read on Linux.
pub fn open_for(
    preview: &Entity<Preview>,
    parent: Option<ForeignParent>,
    activation_token: Option<String>,
    cx: &mut App,
) {
    let place = |mut options: WindowOptions| {
        (options.parent, options.activation_token) = (parent, activation_token);
        options
    };
    present(preview, None, place, cx);
}

fn present(
    preview: &Entity<Preview>,
    parent: Option<WindowId>,
    place: impl FnOnce(WindowOptions) -> WindowOptions + 'static,
    cx: &mut App,
) {
    let preview = preview.clone();
    cx.defer(move |cx| {
        if preview.read(cx).window.is_some() {
            return;
        }
        let over = parent.and_then(|parent| cx.window(parent)).map(|w| w.viewport_size());
        let over = over.unwrap_or(nd_core::Size { width: 1200., height: 800. });
        let (title, fit) = {
            let p = preview.read(cx);
            let title = p.shown().map(|i| i.name.clone()).unwrap_or_default();
            (title, session(cx).size.unwrap_or_else(|| size_for(p.current(), over)))
        };
        let options = WindowOptions::main("nd-preview")
            .title(title.clone())
            .size(size(px(fit.width), px(fit.height)))
            .min_size(size(px(MINIMUM.0), px(MINIMUM.1)));
        let options = place(options);
        let (root, me) = (preview.clone(), preview.downgrade());
        let id = cx
            .open_window(options, move |window, _| {
                window.on_should_close(move |_, cx| {
                    let _ = me.update(cx, |this, cx| this.closed(cx));
                    true
                });
                window.on_frame_changed(|window, cx| {
                    if !cx.window_fullscreen(window.id()) {
                        let size = window.viewport_size();
                        remember(cx, |s| s.size = Some(size));
                    }
                });
                root
            })
            .id();
        preview.update(cx, |p, cx| {
            (p.window, p.titled) = (Some(id), title);
            p.retitle(cx);
        });
    });
}

/// The icon of an item's type.
fn glyph_of(item: &Item) -> Icon {
    match kind_of(&item.name, &item.mime, &[]) {
        Kind::Image => Icon::Image,
        Kind::Video => Icon::Video,
        Kind::Audio => Icon::Music,
        Kind::Pdf | Kind::Markdown | Kind::Text | Kind::Table => Icon::FileText,
        Kind::Archive => Icon::Archive,
        Kind::Font | Kind::Other => Icon::File,
    }
}

/// The content size for a window that starts at `item`, over one of `over`: at least two thirds
/// of it, so a small first item leaves room for a larger one after it.
fn size_for(item: Option<&Item>, over: nd_core::Size) -> nd_core::Size {
    let most = ((over.width - 64.).max(MINIMUM.0), (over.height - 64.).max(MINIMUM.1));
    let least = ((over.width * 2. / 3.).max(COMFORTABLE.0), (over.height * 2. / 3.).max(COMFORTABLE.1));
    let (w, h) = match item.and_then(|i| i.pixels).filter(|(w, h)| *w > 0 && *h > 0) {
        Some((w, h)) => {
            let scale = (most.0 / w as f32).min((most.1 - 96.) / h as f32).min(1.);
            (w as f32 * scale, h as f32 * scale + 96.)
        }
        None => least,
    };
    nd_core::Size { width: w.max(least.0).min(most.0), height: h.max(least.1).min(most.1) }
}

/// What to tell of a file that is not shown.
fn words_for(trouble: Trouble) -> &'static str {
    match trouble {
        Trouble::NotOpened => "This file can\u{2019}t be opened",
        Trouble::Changed => "This file has changed",
        Trouble::TooLarge => "This file is too large to show",
        Trouble::Unsupported => "This kind of file isn\u{2019}t supported",
        Trouble::Damaged => "This file is damaged",
        Trouble::Locked => "This file is locked with a password",
        Trouble::TooLong => "This file took too long to read",
        Trouble::Ended => "Something went wrong while reading this file",
    }
}

/// `button` doing `f`: by a click, after which the keys work for the content, and by
/// Space and Return for who came to it with Tab.
fn control(
    button: Button,
    enabled: bool,
    cx: &Context<Preview>,
    f: impl Fn(&mut Preview, &mut Window, &mut Context<Preview>) + 'static,
) -> Button {
    let f = Rc::new(f);
    let (space, press) = (f.clone(), f.clone());
    button
        .disabled(!enabled)
        .tab_stop(enabled)
        .on_action(cx.listener(move |this, _: &keys::Space, window, cx| space(this, window, cx)))
        .on_action(cx.listener(move |this, _: &keys::Press, window, cx| press(this, window, cx)))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            f(this, window, cx);
            // A pane leaves the keyboard with the list beside it.
            if this.form != Form::Pane {
                window.focus(this.key.clone());
            }
        }))
}

/// The preview's keys on `el`.
fn keyed<E: InteractiveElement>(el: E, cx: &Context<Preview>) -> E {
    macro_rules! on {
        ($el:expr, $($action:ident => |$this:ident, $window:ident, $cx:ident| $body:expr;)+) => {
            $el$(.on_action(cx.listener(|$this: &mut Preview, _: &keys::$action, $window: &mut Window, $cx| {
                $this.reveal($cx);
                // What the key does nothing for goes on to the app.
                if !$body {
                    $cx.propagate();
                }
            })))+
        };
    }
    let el = on!(el.key_context(keys::CONTEXT),
        Space => |this, _window, cx| if this.space_closes { this.close(cx); true } else { this.toggle_play(cx) };
        Leave => |this, window, cx| match this.form {
            Form::Window if cx.window_fullscreen(window.id()) => { this.ask(Ask::Fullscreen(false), cx); true }
            Form::Pane => false,
            _ => { this.close(cx); true }
        };
        Close => |this, _window, cx| if this.form == Form::Window { this.close(cx); true } else { false };
        Next => |this, _window, cx| this.along(1, cx);
        Previous => |this, _window, cx| this.along(-1, cx);
        Down => |this, _window, cx| this.up_or_down(1, cx);
        Up => |this, _window, cx| this.up_or_down(-1, cx);
        PageDown => |this, _window, cx| this.scroll(1., true, cx);
        PageUp => |this, _window, cx| this.scroll(-1., true, cx);
        Start => |this, _window, cx| this.jump_to_end(false, cx);
        End => |this, _window, cx| this.jump_to_end(true, cx);
        SeekOn => |this, _window, cx| this.seek(true, cx);
        SeekBack => |this, _window, cx| this.seek(false, cx);
        PlayPause => |this, _window, cx| this.toggle_play(cx);
        Mute => |this, _window, cx| if this.plays() { let on = !session(cx).loud.muted; this.ask(Ask::Mute(on), cx); true } else { false };
        Fullscreen => |this, window, cx| if this.form == Form::Window { let on = !cx.window_fullscreen(window.id()); this.ask(Ask::Fullscreen(on), cx); true } else { false };
        ZoomIn => |this, window, cx| { this.zoom_to(ZoomTo::In, window, cx); true };
        ZoomOut => |this, window, cx| { this.zoom_to(ZoomTo::Out, window, cx); true };
        ZoomFit => |this, window, cx| { this.zoom_to(ZoomTo::Fit, window, cx); true };
        ZoomActual => |this, window, cx| { this.zoom_to(ZoomTo::Actual, window, cx); true };
        TurnRight => |this, _window, cx| { this.turn(1, cx); true };
        TurnLeft => |this, _window, cx| { this.turn(-1, cx); true };
        Louder => |this, _window, cx| this.louder(0.1, cx);
        Quieter => |this, _window, cx| this.louder(-0.1, cx);
        Press => |this, _window, cx| this.run(OPEN, cx);
        Copy => |this, _window, cx| this.run(COPY, cx);
        Save => |this, _window, cx| this.run(SAVE, cx);
        Open => |this, _window, cx| this.run(OPEN, cx);
        Around => |_this, _window, _cx| false;
    );
    el.on_action(cx.listener(|this, run: &keys::Run, _, cx| {
        this.run(&run.0, cx);
    }))
}

impl Preview {
    fn toggle_play(&mut self, cx: &mut Context<Self>) -> bool {
        let plays = self.plays();
        if plays {
            self.ask(Ask::Play(!self.transport.playing), cx);
        }
        plays
    }

    fn seek(&mut self, on: bool, cx: &mut Context<Self>) -> bool {
        let plays = self.plays();
        if plays {
            self.transport.seek_by(on);
            self.sound(cx);
            cx.notify();
        }
        plays
    }

    fn louder(&mut self, by: f32, cx: &mut Context<Self>) -> bool {
        let plays = self.plays();
        if plays {
            self.ask(Ask::Volume((session(cx).loud.heard() + by).clamp(0., 1.)), cx);
        }
        plays
    }

    /// An arrow to the side: through the list, or along what plays when it stands alone.
    fn along(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        if self.arrows_ask {
            self.emit(Event::Arrow(if by > 0 { Arrow::Right } else { Arrow::Left }), cx);
            return true;
        }
        if self.items.len() > 1 {
            self.step(by, cx);
            return true;
        }
        self.seek(by > 0, cx)
    }

    /// Up or down: through the list as well, or along the document that stands alone.
    fn up_or_down(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        if self.arrows_ask {
            self.emit(Event::Arrow(if by > 0 { Arrow::Down } else { Arrow::Up }), cx);
            return true;
        }
        if self.items.len() > 1 {
            self.step(by, cx);
            return true;
        }
        self.scroll(3. * by as f32, false, cx)
    }

    fn scroll(&mut self, by: f32, page: bool, cx: &mut Context<Self>) -> bool {
        let document = self.document(cx);
        if let Some(document) = &document {
            document.update(cx, |d, cx| d.scroll(by, page, cx));
        }
        document.is_some()
    }

    fn jump_to_end(&mut self, end: bool, cx: &mut Context<Self>) -> bool {
        if let Some(document) = self.document(cx) {
            document.update(cx, |d, cx| d.scroll_to_end(end, cx));
            return true;
        }
        let plays = self.plays();
        if let (true, Some(length)) = (plays, self.transport.duration) {
            self.ask(Ask::Seek(if end { length } else { Default::default() }), cx);
        }
        plays
    }

    /// The file that a drag of `item` carries out of the window. A press on the controls over it
    /// is for them.
    fn carried(&self, item: &Item) -> Option<std::path::PathBuf> {
        match item.data()? {
            data if !self.over_controls => data.path().map(std::path::Path::to_path_buf),
            _ => None,
        }
    }

    /// One item's page: what stands in for its content, or the content.
    fn sheet(&self, item: &Item, current: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let screen = self.pages.get(&item.id).and_then(|page| page.screen.as_ref());
        match (&item.content, screen) {
            (Content::Failed(why), _) => {
                let id = item.id.clone();
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(
                        status_page("Couldn\u{2019}t load").compact().icon(Icon::File).description(why.clone()).child(
                            button("nd-preview-retry", "Try again").on_click(
                                cx.listener(move |this, _: &ClickEvent, _, cx| this.emit(Event::Retry(id.clone()), cx)),
                            ),
                        ),
                    )
                    .into_any_element()
            }
            (Content::Absent, _) => self.waiting(item, None, theme),
            (Content::Loading(part), _) => self.waiting(item, Some(*part), theme),
            (Content::Ready(_), Some(screen)) => {
                let item = &screen.item;
                let content = match &screen.content {
                    Ok(content) => &**content,
                    Err(trouble) => return self.plain(item, Some(*trouble), cx),
                };
                let document = screen.source.clone().filter(|_| session(cx).source).or_else(|| screen.document.clone());
                match (document, content) {
                    (Some(document), _) => self.leaf(document, theme),
                    (None, Shown::Image(_)) => self.pictures(screen, [0; 4], current, cx),
                    (None, Shown::Font(_)) => {
                        let ink: Rgba = theme.text.primary.into();
                        let ink = [ink.r, ink.g, ink.b, ink.a].map(|c| (c * 255.).round() as u8);
                        self.pictures(screen, ink, current, cx)
                    }
                    (None, Shown::Video(file)) if current => self.film(item, file, screen.turn, cx),
                    (None, Shown::Video(_)) => self.waiting(item, None, theme),
                    (None, Shown::Audio(tags, _)) => self.song(item, tags, current, cx),
                    (None, _) => self.plain(item, None, cx),
                }
            }
            (Content::Ready(_), None) => self.waiting(item, (self.slow && current).then_some(None), theme),
        }
    }

    /// A document's ground: the pane's own, or a sheet over a window's content.
    fn leaf(&self, document: Entity<Document>, theme: &Theme) -> AnyElement {
        if self.form != Form::Overlay {
            return document.into_any_element();
        }
        h_flex()
            .size_full()
            .justify_center()
            .px(theme.spacing.lg)
            .child(
                div()
                    .h_full()
                    .w_full()
                    .max_w(theme.spacing.content_width * 1.25)
                    .rounded(theme.radius.lg)
                    .overflow_hidden()
                    .bg(theme.surface.view)
                    .child(document),
            )
            .into_any_element()
    }

    /// What stands in for content that is not here, `progress` telling how it is coming along.
    fn waiting(&self, item: &Item, progress: Option<Option<f32>>, theme: &Theme) -> AnyElement {
        let stand_in = item.stand_in.clone().map(|picture| {
            let mut img = image(picture).contain().alt(item.name.clone()).size_full();
            if let Some((w, h)) = item.pixels {
                img = img.max_w(px(w as f32)).max_h(px(h as f32));
            }
            div().absolute().inset_0().flex().items_center().justify_center().child(img)
        });
        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .children(stand_in)
            .children(progress.map(|part| {
                let ring = match part {
                    Some(part) => crate::prelude::progress(Some(part)).circular(),
                    None => spinner(),
                };
                look::bar(theme).p(theme.spacing.sm).child(ring.label("Loading"))
            }))
            .into_any_element()
    }

    /// The item's icon, name and facts: for a file with nothing to show, or one that is in
    /// `trouble`.
    fn plain(&self, item: &Item, trouble: Option<Trouble>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let side = if self.form == Form::Pane { 96. } else { 128. };
        let picture = match &item.icon {
            Some(ItemIcon::Picture(picture)) => {
                image(picture.clone()).contain().w(px(side)).h(px(side)).into_any_element()
            }
            Some(ItemIcon::Icon(glyph)) => icon(*glyph, side).text_color(theme.text.tertiary).into_any_element(),
            None => icon(glyph_of(item), side).text_color(theme.text.tertiary).into_any_element(),
        };
        let line = |s: SharedString| {
            label(s).secondary().text_size(theme.type_scale.footnote).wraps().text_center().into_any_element()
        };
        v_flex()
            .id("nd-preview-plain")
            .size_full()
            .items_center()
            .justify_center()
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .child(div().drag_out_files(self.carried(item)).child(picture))
            .when(self.form != Form::Pane, |d| {
                d.child(
                    label(item.name.clone())
                        .text_size(theme.type_scale.title)
                        .font_weight(FontWeight::SEMIBOLD)
                        .wraps()
                        .text_center(),
                )
                .children(item.facts.iter().cloned().map(line))
            })
            .children(trouble.map(|t| line(words_for(t).into())))
            .when(trouble.is_some_and(Trouble::may_pass), |d| {
                let id = item.id.clone();
                let again = button(format!("nd-preview-again-{id}"), "Try again");
                d.child(again.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.again(&id, cx))))
            })
            .into_any_element()
    }

    /// The picture of `screen`, over the one that shows until it is drawn. Each has a view of its own, so
    /// what a view shows and tells is of one picture.
    fn pictures(&self, screen: &Screen, ink: [u8; 4], current: bool, cx: &Context<Self>) -> AnyElement {
        let all = screen.before.as_deref().into_iter().chain([screen]);
        let layers = all.filter_map(|screen| {
            let source = page::picture(screen.content()?, ink)?;
            let id = format!("nd-preview-layer-{}-{}", screen.drawing, screen.item.id);
            Some(div().id(id).absolute().inset_0().child(self.picture(screen, source, current, cx)))
        });
        div().size_full().relative().children(layers).into_any_element()
    }

    fn picture(&self, screen: &Screen, source: ImageSource, current: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (item, drawing) = (&screen.item, screen.drawing);
        let (loaded, failed, zoomed) = (item.id.clone(), item.id.clone(), item.id.clone());
        let mut view = image_view(source.turned(screen.quarters))
            .id(format!("nd-preview-picture-{drawing}-{}", item.id))
            .alt(item.name.clone())
            .on_load(cx.listener(move |this, _: &ImageLoaded, _, cx| this.drawn(&loaded, drawing, Ok(()), cx)))
            .on_error(cx.listener(move |this, e: &ImageFailed, _, cx| {
                this.drawn(&failed, drawing, Err(Trouble::of(&e.error)), cx);
            }))
            .on_zoom(cx.listener(move |this, e: &ImageZoomed, _, cx| {
                let screen = this.pages.get_mut(&zoomed).and_then(|page| page.screen.as_mut());
                if let Some(screen) = screen.and_then(|screen| screen.of(drawing)) {
                    screen.zoomed = Some(*e);
                    cx.notify();
                }
            }))
            .size_full();
        if let Some((request, to)) = screen.zoom {
            view = view.zoom(request, to);
        }
        // A picture larger than its place is moved about by a drag.
        let whole = screen.zoomed.is_none_or(|z| z.fitted);
        div()
            .size_full()
            .relative()
            .drag_out_files(self.carried(item).filter(|_| whole))
            .child(view)
            .when(!screen.is_drawn && screen.before.is_none(), |d| {
                let progress = (self.slow && current).then_some(None);
                d.child(div().absolute().inset_0().child(self.waiting(item, progress, theme)))
            })
            .into_any_element()
    }

    fn film(&self, item: &Item, file: &nd_preview::OnDisk, turn: u64, cx: &Context<Self>) -> AnyElement {
        let loud = session(cx).loud;
        let is_on_screen = move |this: &Self| this.screen().is_some_and(|screen| screen.turn == turn);
        // What was read again has another player: one opens its source once.
        let mut player = video(file.source().to_string_lossy().into_owned())
            .id(format!("nd-preview-video-{turn}"))
            .playing(self.transport.playing)
            .muted(loud.muted)
            .volume(loud.volume)
            .alt(item.name.clone())
            .on_ready(cx.listener(move |this, e: &VideoReady, _, cx| {
                if is_on_screen(this) {
                    this.transport.duration = e.duration.map(nd_core::time::Duration::from_secs_f64);
                    this.opened(turn, cx);
                    cx.notify();
                }
            }))
            .on_progress(cx.listener(move |this, e: &VideoProgress, _, cx| {
                if is_on_screen(this) {
                    this.transport.progressed(*e);
                    cx.notify();
                }
            }))
            .on_end(cx.listener(move |this, _: &VideoEnded, _, cx| {
                if is_on_screen(this) {
                    this.transport.finished();
                    this.reveal(cx);
                    cx.notify();
                }
            }))
            .on_error(cx.listener(move |this, _: &VideoFailed, _, cx| {
                this.look(turn, false, cx);
            }))
            .size_full();
        if let Some((request, seconds)) = self.transport.seek {
            player = player.seek(request, seconds);
        }
        div()
            .size_full()
            .drag_out_files(self.carried(item))
            .when(self.form == Form::Window, |d| {
                d.on_double_tap(cx.listener(|this, _: &DoubleTapEvent, window, cx| {
                    let on = !cx.window_fullscreen(window.id());
                    this.ask(Ask::Fullscreen(on), cx);
                }))
            })
            .child(player)
            .into_any_element()
    }

    fn song(&self, item: &Item, tags: &Tags, current: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let pane = self.form == Form::Pane;
        let side = px(if pane { 160. } else { 240. });
        let own = item.icon.clone().and_then(|i| if let ItemIcon::Picture(picture) = i { Some(picture) } else { None });
        let art = tags.cover.clone().or(item.stand_in.clone()).or(own);
        let art = match art {
            Some(cover) => image(cover)
                .contain()
                .alt(item.name.clone())
                .w(side)
                .h(side)
                .rounded(theme.radius.lg)
                .into_any_element(),
            None => div()
                .w(side)
                .h(side)
                .rounded(theme.radius.lg)
                .bg(theme.surface.raised)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Music, side.as_f32() * 0.4).text_color(theme.text.secondary))
                .into_any_element(),
        };
        let title = tags.title.clone().map_or(item.name.clone(), SharedString::from);
        let by: Vec<String> = [tags.artist.clone(), tags.album.clone()].into_iter().flatten().collect();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .child(div().drag_out_files(self.carried(item)).child(art))
            .child(
                v_flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        label(title)
                            .text_size(if pane { theme.type_scale.headline } else { theme.type_scale.title })
                            .font_weight(FontWeight::SEMIBOLD)
                            .wraps()
                            .text_center(),
                    )
                    .when(!by.is_empty(), |d| d.child(label(by.join(" \u{b7} ")).secondary().wraps().text_center())),
            )
            .when(current, |d| {
                let controls = transport::controls(&self.transport, session(cx).loud, None, pane, cx);
                d.child(div().id("nd-preview-controls").w_full().max_w(px(480.)).child(controls))
            })
            .into_any_element()
    }

    /// The buttons that turn a picture.
    fn turns(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let turn = |id: &'static str, glyph, name: &'static str, by: i32| {
            let button = icon_button(id, glyph).bezel(Bezel::Borderless).tooltip(name);
            control(button, true, cx, move |this, _, cx| this.turn(by, cx)).into_any_element()
        };
        vec![
            turn("nd-preview-left", Icon::RotateCcw, "Rotate left", -1),
            turn("nd-preview-right", Icon::RotateCw, "Rotate right", 1),
        ]
    }

    /// Turning a picture from the header, as in Quick Look, which has no controls over one.
    fn turns_above(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        if look::is_quick_look() && self.pictured() { self.turns(cx) } else { Vec::new() }
    }

    /// What went wrong with an action.
    fn failure(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (_, message) = self.failed.as_ref()?;
        let dismiss = cx.listener(|this, _: &crate::components::BannerActionClicked, _, cx| {
            this.failed = None;
            cx.notify();
        });
        Some(banner("nd-preview-failed", message.clone()).action("Dismiss").on_action(dismiss).into_any_element())
    }

    /// The controls over a video or a picture, that fade once the pointer rests.
    fn over(&self, fullscreen: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let row = match self.content()? {
            Shown::Video(_) => {
                let fullscreen = (self.form == Form::Window).then_some(fullscreen);
                let narrow = self.width < 480.;
                vec![transport::controls(&self.transport, session(cx).loud, fullscreen, narrow, cx)]
            }
            Shown::Image(_) | Shown::Font(_) if self.form != Form::Pane && !look::is_quick_look() => {
                let zoom = |id: &'static str, glyph, name: &'static str, to: ZoomTo| {
                    let button = icon_button(id, glyph).bezel(Bezel::Borderless).tooltip(name);
                    control(button, true, cx, move |this, window, cx| this.zoom_to(to, window, cx)).into_any_element()
                };
                let percent = self.screen().and_then(|s| s.zoomed).map_or(1., |z| z.zoom) * 100.;
                let mut row = self.turns(cx);
                row.extend(look::divider(theme));
                row.extend([
                    zoom("nd-preview-zoom-out", Icon::Minus, "Zoom out", ZoomTo::Out),
                    label(format!("{percent:.0}%"))
                        .id("nd-preview-zoom")
                        .text_size(theme.type_scale.footnote)
                        .text_center()
                        .w(theme.control.large * 1.5)
                        .into_any_element(),
                    zoom("nd-preview-zoom-in", Icon::Plus, "Zoom in", ZoomTo::In),
                ]);
                row
            }
            _ => return None,
        };
        let wide = matches!(self.content(), Some(Shown::Video(_)));
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .when(!(wide && look::is_docked()), |d| d.p(theme.spacing.md))
                .flex()
                .justify_center()
                .opacity(if self.controls { 1. } else { 0. })
                .when(!cx.reduce_motion(), |d| d.animate(Animation::normal()))
                .child(
                    look::controls(theme, wide)
                        .id("nd-preview-controls")
                        .on_hover(cx.listener(|this, over: &bool, _, cx| {
                            this.over_controls = *over;
                            this.reveal(cx);
                        }))
                        .children(row),
                )
                .into_any_element(),
        )
    }

    /// The pages side by side, the current one in view, and the controls over them.
    fn pager(&self, fullscreen: bool, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let gap = theme.spacing.lg.as_f32();
        let glides = self.glides && !self.held && !cx.reduce_motion();
        let pages = self.near().map(|i| {
            let item = &self.items[i];
            let at = (i as f32 - self.index as f32) * (self.width + gap) + self.travel;
            div()
                .id(format!("nd-preview-page-{}", item.id))
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .offset(px(at), px(0.))
                .when(glides, |d| d.animate(Animation::natural()))
                .child(self.sheet(item, i == self.index, cx))
        });
        let (me, pointer) = (cx.weak_entity(), cx.weak_entity());
        let root = self.key.clone();
        div()
            .id("nd-preview-pager")
            .relative()
            .size_full()
            .overflow_hidden()
            .on_resize(cx.listener(|this, e: &Resized, _, cx| {
                if this.width != e.width {
                    this.width = e.width;
                    this.glides = false;
                    cx.notify();
                }
            }))
            .on_pointer_move(move |_, cx| {
                let _ = pointer.update(cx, |this, cx| this.reveal(cx));
            })
            .when(self.items.len() > 1 || self.arrows_ask, |d| {
                d.on_swipe_page(cx.listener(|this, e: &SwipePageEvent, _, cx| this.swiped(e, cx)))
            })
            .when(self.pictured(), |d| d.on_rotate(cx.listener(|this, e: &RotateEvent, _, cx| this.rotated(e, cx))))
            .when(!self.actions.is_empty(), |d| {
                d.context_menu(move |menu, window, cx| {
                    // The menu's actions start at the focused element.
                    window.focus(root.clone());
                    let Some(me) = me.upgrade() else { return menu };
                    let this = me.read(cx);
                    let ready = this.current().is_some_and(|i| i.data().is_some());
                    let fits = this.actions.iter().filter(|a| ready || a.any_state);
                    fits.fold(menu, |menu, a| menu.item(a.label.clone(), keys::Run(a.id.clone())))
                })
            })
            .children(pages)
            .children(self.over(fullscreen, cx))
    }

    /// Rendered or Source, for an item that has both.
    fn modes(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.screen()?.source.as_ref()?;
        Some(
            segmented("nd-preview-mode", ["Rendered", "Source"])
                .selected(usize::from(session(cx).source))
                .label("Show")
                .on_change(cx.listener(|_, e: &SelectChanged, _, cx| {
                    let source = e.index == 1;
                    remember(cx, |s| s.source = source);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn steps(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        if self.items.len() < 2 {
            return Vec::new();
        }
        let step = |id: &'static str, glyph, name: &'static str, by: isize, able: bool| {
            let button = icon_button(id, glyph).bezel(Bezel::Borderless).tooltip(name);
            control(button, able, cx, move |this, _, cx| {
                this.step(by, cx);
            })
            .into_any_element()
        };
        vec![
            step("nd-preview-previous", Icon::ChevronLeft, "Previous", -1, self.index > 0),
            step("nd-preview-next", Icon::ChevronRight, "Next", 1, self.index + 1 < self.items.len()),
        ]
    }

    fn buttons(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let ready = self.current().is_some_and(|i| i.data().is_some());
        self.actions
            .iter()
            .map(|a| {
                let done = self.confirmed.as_ref().filter(|c| c.0 == a.id);
                let label = done.map_or(a.label.clone(), |c| c.1.clone());
                let id = format!("nd-preview-{}", a.id);
                let run = a.id.clone();
                let button = match a.icon {
                    Some(glyph) if look::is_docked() && self.form == Form::Window => {
                        let glyph = if done.is_some() { Icon::Check } else { glyph };
                        button(id, label).icon(glyph).bezel(Bezel::Borderless)
                    }
                    Some(glyph) => icon_button(id, if done.is_some() { Icon::Check } else { glyph })
                        .bezel(Bezel::Borderless)
                        .tooltip(label),
                    None if look::is_docked() && self.form == Form::Window => {
                        button(id, label).bezel(Bezel::Borderless)
                    }
                    None => button(id, label),
                };
                control(button, ready || a.any_state, cx, move |this, _, cx| {
                    this.run(&run, cx);
                })
                .into_any_element()
            })
            .collect()
    }

    /// The facts and the place in the list, under the content.
    fn footer(&self, item: &Item, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let place = self.place.or((self.items.len() > 1).then_some((self.index + 1, self.items.len())));
        // The page itself says the facts where there is nothing else to show.
        let plain = self.screen().is_some_and(|screen| match screen.content() {
            Some(content) => matches!(content, Shown::Nothing) && screen.document.is_none(),
            None => true,
        });
        let facts = if plain { String::new() } else { item.facts.join(" \u{b7} ") };
        if place.is_none() && facts.is_empty() {
            return None;
        }
        let quiet =
            |s: String| text(s).text_size(theme.type_scale.footnote).text_color(theme.text.secondary).tabular_nums();
        Some(
            h_flex()
                .w_full()
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .gap(theme.spacing.md)
                .items_center()
                .drag_out_files(self.carried(item))
                .child(div().flex_1().min_w_0().child(quiet(facts).id("nd-preview-facts").truncate()))
                .children(place.map(|(at, of)| quiet(format!("{at} of {of}")).id("nd-preview-place").flex_none()))
                .into_any_element(),
        )
    }

    fn windowed(&mut self, item: &Item, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let fullscreen = cx.window_fullscreen(window.id());
        let mut header = toolbar().title(item.name.clone());
        for step in self.steps(cx) {
            header = header.navigation(step);
        }
        header = header.flexible_space();
        for end in self.modes(cx).into_iter().chain(self.turns_above(cx)).chain(self.buttons(cx)) {
            header = header.item(end);
        }
        let content = v_flex()
            .id(self.key.clone())
            .focusable()
            .size_full()
            .when(fullscreen, |d| {
                let dark = matches!(self.content(), Some(Shown::Video(_) | Shown::Image(_)));
                d.bg(if dark { nd_gpui::gpui::black() } else { cx.theme().surface.base })
            })
            .children(self.failure(cx))
            .child(div().flex_1().min_h_0().w_full().child(self.pager(fullscreen, cx)))
            .when(!fullscreen, |d| d.children(self.footer(item, cx)));
        let shell = scaffold().when(!fullscreen, |s| s.toolbar(header)).content(content);
        keyed(shell, cx).into_any_element()
    }

    fn paned(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let inset = theme.spacing.sm;
        let root = v_flex()
            .id(self.key.clone())
            .focusable()
            .size_full()
            .children(self.modes(cx).map(|modes| h_flex().w_full().justify_center().p(inset).child(modes)))
            .children(self.failure(cx))
            .child(div().flex_1().min_h_0().w_full().child(self.pager(false, cx)));
        keyed(root, cx).into_any_element()
    }

    fn overlaid(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let header = h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .gap(theme.spacing.sm)
            .p(theme.spacing.md)
            .theme(|t| t.appearance(Appearance::Dark))
            .children(self.steps(cx))
            .child(div().flex_1().min_w_0().child(
                text(item.name.clone()).font_weight(FontWeight::SEMIBOLD).text_color(nd_gpui::gpui::white()).truncate(),
            ))
            .children(self.modes(cx))
            .children(self.turns_above(cx))
            .children(self.buttons(cx))
            .child(
                icon_button("nd-preview-close", Icon::X)
                    .bezel(Bezel::Borderless)
                    .tooltip("Close")
                    .focusable()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            );
        let root = v_flex()
            .id(self.key.clone())
            .focusable()
            .size_full()
            .child(header)
            .children(self.failure(cx))
            .child(div().flex_1().min_h_0().w_full().pb(theme.spacing.md).child(self.pager(false, cx)));
        keyed(root, cx).into_any_element()
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(item) = self.shown().cloned() else { return div().size_full().into_any_element() };
        if self.form != Form::Pane && !std::mem::replace(&mut self.focused, true) {
            window.focus(self.key.clone());
        }
        match self.form {
            Form::Window => self.windowed(&item, window, cx),
            Form::Pane => self.paned(cx),
            Form::Overlay => self.overlaid(&item, cx),
        }
    }
}

#[cfg(all(test, feature = "test"))]
mod tests;
