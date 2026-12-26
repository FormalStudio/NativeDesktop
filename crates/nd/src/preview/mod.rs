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
mod readers;
mod sound;
mod transport;
mod zoom;

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use nd_core::WindowId;
use nd_core::time::Instant;
use nd_preview::{Cancel, Content as Shown, Loaded, OpenedFile, Tags};
pub use nd_preview::{Data, FileStamp, FileState, Kind, Poster, Trouble, kind_of, mime_of};

pub use self::item::{Arrow, COPY, Content, Event, Item, ItemAction, ItemIcon, OPEN, SAVE};

use self::document::{Body, Document};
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

/// Ends a read nobody waits for once nothing holds this.
struct Reading(Cancel);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// A [`poster`] under way, given up once nothing holds this.
#[must_use = "dropping it gives the poster up"]
pub struct PosterTask {
    _reading: Reading,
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
    let (reads, asks) = (cancel.clone(), cancel.clone());
    off_the_ui(
        move || nd_preview::poster(&data, at, side, &reads),
        move |poster, cx| {
            if !asks.is_cancelled() {
                done(poster, cx);
            }
        },
    );
    PosterTask { _reading: Reading(cancel) }
}

/// What an item asks to be read.
#[derive(Clone, Debug)]
struct Asked {
    data: Data,
    name: SharedString,
    mime: SharedString,
}

impl PartialEq for Asked {
    fn eq(&self, other: &Self) -> bool {
        self.is_called_as(other) && same(&self.data, &other.data)
    }
}

impl Asked {
    fn of(item: &Item) -> Option<Self> {
        Some(Self { data: item.data()?.clone(), name: item.name.clone(), mime: item.mime.clone() })
    }

    /// Its name and type have a say in what kind of file it is.
    fn is_called_as(&self, other: &Self) -> bool {
        self.name == other.name && self.mime == other.mime
    }

    /// Whether it is about one file, in whatever state.
    fn is_about(&self, other: &Data) -> bool {
        self.data.path().map_or_else(|| same(&self.data, other), |path| Some(path) == other.path())
    }

    /// Whether the file may be shown in the state `found`.
    fn allows(&self, found: FileStamp) -> bool {
        !matches!(&self.data, Data::File { state, .. } if !state.allows(found))
    }
}

/// A read of a page, from when it is waited for until it has ended or is given up.
struct Read {
    load: u64,
    cancel: Reading,
    since: Instant,
    /// What it reads, once it does: until then it is to read the newest.
    asked: Option<Asked>,
    /// It was asked for by name, so what was found before counts for nothing.
    is_forced: bool,
}

/// An item's content as far as it is read, kept while the item is the current one or next to it.
/// What the item asks for, what is being read and what was read are three things: a file may change
/// between any two of them.
struct Page {
    /// The newest the item asked for.
    asked: Asked,
    reading: Option<Read>,
    /// What the state is of: what was asked for then, and the version of the file that was found.
    read: Option<(Asked, Option<FileStamp>)>,
    /// The read the state is from.
    load: u64,
    /// The current picture was read and is not on screen yet, since then.
    drawing: Option<Instant>,
    /// It was asked for while a read was under way. One read ends before the next one starts: a file
    /// that is written faster than it is read would show nothing otherwise.
    is_due: bool,
    /// It is to be read again, whatever was found before.
    is_forced: bool,
    /// The app knows that the file is not in the state it asked for.
    is_told: bool,
    /// The file of a picture, open until that is on screen.
    file: Option<OpenedFile>,
    state: State,
    document: Option<Entity<Document>>,
    /// The source of Markdown or a table.
    source: Option<Entity<Document>>,
    quarters: i32,
    zoom: Option<(u64, ZoomTo)>,
    zoomed: Option<ImageZoomed>,
    /// The picture is on screen, so nothing stands in for it.
    shown: bool,
}

impl Page {
    fn new(asked: Asked) -> Self {
        Self {
            asked,
            reading: None,
            read: None,
            load: 0,
            drawing: None,
            is_due: false,
            is_forced: false,
            is_told: false,
            file: None,
            state: State::Reading,
            document: None,
            source: None,
            quarters: 0,
            zoom: None,
            zoomed: None,
            shown: false,
        }
    }

    fn content(&self) -> Option<&Shown> {
        match &self.state {
            State::Ready(content) => Some(content),
            _ => None,
        }
    }

    /// Whether what was read is what the item asks for now.
    fn is_answered(&self) -> bool {
        self.read.as_ref().is_some_and(|(asked, found)| match &self.asked.data {
            Data::File { state, .. } => self.asked.is_called_as(asked) && *found == state.stamp,
            _ => self.asked == *asked,
        })
    }

    /// The read that is waited for begins, of the newest that was asked for.
    fn begin_read(&mut self) -> Option<(u64, Asked, Cancel)> {
        let read = self.reading.as_mut().filter(|read| read.asked.is_none())?;
        self.is_due = false;
        read.is_forced = std::mem::take(&mut self.is_forced);
        read.since = Instant::now();
        read.asked = Some(self.asked.clone());
        Some((read.load, self.asked.clone(), read.cancel.0.clone()))
    }
}

enum State {
    Reading,
    Ready(Box<Shown>),
    Failed(Trouble),
}

/// The file preview. See the [module's docs](self).
pub struct Preview {
    form: Form,
    key: SharedString,
    items: Vec<Item>,
    index: usize,
    place: Option<(usize, usize)>,
    pages: HashMap<SharedString, Page>,
    loads: u64,
    actions: Vec<ItemAction>,
    confirmed: Option<(SharedString, SharedString, u64)>,
    /// The action that failed last, and what the user is told of it.
    failed: Option<(SharedString, SharedString)>,
    on_event: Option<Handler>,
    window: Option<WindowId>,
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
    /// A timer looks after the reads under way.
    tending: bool,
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
            loads: 0,
            actions: Vec::new(),
            confirmed: None,
            failed: None,
            on_event: None,
            window: None,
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

    /// Reads the current item again: its file changed. What it held stays until the new content
    /// is there. A read under way ends first.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current().map(|i| i.id.clone()) else { return };
        if let Some(page) = self.pages.get_mut(&id) {
            (page.is_forced, page.is_told) = (true, false);
            self.start(&id, cx);
        } else {
            self.read(cx);
        }
    }

    /// Shows for a moment on `action`'s button that it worked, with `label` in place of its own.
    pub fn confirm(&mut self, action: &str, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.loads += 1;
        let turn = self.loads;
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
            // Nobody draws the picture of an item that was left, so nothing else ends that.
            if let Some(was) = was {
                if let Some(page) = self.pages.get_mut(&was) {
                    page.drawing = None;
                }
                self.ended(&was, cx);
            }
            if let (Some(window), Some(item)) = (self.window, self.current()) {
                let name = item.name.clone();
                cx.set_window_title(window, name);
            }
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
        cx.notify();
    }

    /// The items to have at hand: the current one, and outside a pane the ones a swipe reaches.
    fn near(&self) -> std::ops::Range<usize> {
        let reach = usize::from(self.form != Form::Pane);
        self.index.saturating_sub(reach)..(self.index + reach + 1).min(self.items.len())
    }

    /// Starts reading what is near and not read, and lets go of the rest. The current item in a new state
    /// keeps what it shows until that is read, as in [`reload`](Self::reload).
    fn read(&mut self, cx: &mut Context<Self>) {
        let near: Vec<Item> = self.items[self.near()].to_vec();
        let current = self.current().map(|i| i.id.clone());
        self.pages.retain(|id, page| {
            near.iter().any(|i| i.id == *id && i.data().is_some_and(|data| page.asked.is_about(data)))
        });
        for item in near {
            let Some(asked) = Asked::of(&item) else { continue };
            let page = self.pages.entry(item.id.clone()).or_insert_with(|| Page::new(asked.clone()));
            if page.asked != asked {
                (page.asked, page.is_told) = (asked, false);
            }
            if page.is_answered() {
                continue;
            }
            // The user may come to it before it is read, and is not to see what it was.
            if current.as_ref() != Some(&item.id) && page.read.is_some() {
                *page = Page { is_told: page.is_told, ..Page::new(page.asked.clone()) };
            }
            self.start(&item.id, cx);
        }
    }

    /// Reads the item `id` once the list has settled on it, and once the read under way has ended.
    fn start(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.loads += 1;
        let (load, id) = (self.loads, id.clone());
        let Some(page) = self.pages.get_mut(&id) else { return };
        page.is_due = true;
        if page.reading.is_some() || page.drawing.is_some() {
            return;
        }
        let cancel = Reading(Cancel::default());
        page.reading = Some(Read { load, cancel, since: Instant::now(), asked: None, is_forced: false });
        later(SETTLE, cx, move |this, cx| this.dispatch(&id, load, cx));
        self.tend(cx);
    }

    /// Begins the read `load`, when there is a thread for it. [`tend`](Self::tend) asks again.
    fn dispatch(&mut self, id: &SharedString, load: u64, cx: &mut Context<Self>) {
        let readers = Readers::of(cx);
        let page = self.pages.get_mut(id).filter(|p| p.reading.as_ref().is_some_and(|r| r.load == load));
        let Some((load, asked, cancel)) = page.filter(|_| readers.has_room()).and_then(Page::begin_read) else {
            return;
        };
        let (me, of) = (cx.weak_entity(), id.clone());
        let has_started = readers.start(asked, cancel, move |loaded, cx| {
            let _ = me.update(cx, |this, cx| this.loaded(&of, load, loaded, cx));
        });
        if !has_started {
            self.give_up(id, Trouble::Ended, cx);
        }
    }

    /// Looks after the reads and drawings under way until there are none, and gives up those that take
    /// too long: nothing else ends a call that hangs. One timer runs at a time.
    fn tend(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.tending, true) {
            return;
        }
        later(CHECK, cx, |this, cx| {
            this.tending = false;
            let readers = Readers::of(cx);
            for id in this.pages.keys().cloned().collect::<Vec<_>>() {
                let Some(page) = this.pages.get_mut(&id) else { continue };
                if page.drawing.is_some_and(|since| since.elapsed() >= readers.deadline) {
                    page.drawing = None;
                    this.ended(&id, cx);
                    continue;
                }
                let Some(read) = &page.reading else { continue };
                let (load, waited, waits) = (read.load, read.since.elapsed(), read.asked.is_none());
                if waited >= if waits { readers.patience } else { readers.deadline } {
                    this.give_up(&id, Trouble::TooLong, cx);
                } else if waits && waited >= SETTLE {
                    this.dispatch(&id, load, cx);
                }
            }
            if this.pages.values().any(|p| p.reading.is_some() || p.drawing.is_some()) {
                this.tend(cx);
            }
        });
    }

    /// Ends the read under way of `id` without what it is of, which comes too late if it ever does.
    fn give_up(&mut self, id: &SharedString, trouble: Trouble, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get_mut(id) else { return };
        page.begin_read();
        if let Some(load) = page.reading.as_ref().map(|read| read.load) {
            self.loaded(id, load, Loaded { content: Err(trouble), stamp: None, file: None }, cx);
        }
    }

    /// The read of `id` has ended, and what it found is on screen where it is to be. What was asked for
    /// meanwhile is read now, unless that is what was found.
    fn ended(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let page = self.pages.get(id).filter(|p| p.reading.is_none() && p.drawing.is_none());
        if page.is_some_and(|p| p.is_forced || p.is_due && !p.is_answered()) {
            self.start(id, cx);
        }
    }

    /// Reads the item `id` once more after it failed.
    fn again(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get_mut(id) else { return };
        (page.state, page.shown, page.drawing) = (State::Reading, false, None);
        page.is_forced = true;
        self.start(id, cx);
        cx.notify();
    }

    /// Reads what is waiting to be read on this thread, for a test with no host to do it.
    #[doc(hidden)]
    pub fn read_now(&mut self, cx: &mut Context<Self>) {
        let near: Vec<SharedString> = self.items[self.near()].iter().map(|i| i.id.clone()).collect();
        for id in near {
            if let Some((load, asked, cancel)) = self.pages.get_mut(&id).and_then(Page::begin_read) {
                let loaded = (Readers::of(cx).read)(&asked, &cancel);
                self.loaded(&id, load, loaded, cx);
            }
        }
    }

    fn loaded(&mut self, id: &SharedString, load: u64, loaded: Loaded, cx: &mut Context<Self>) {
        let is_current = self.current().is_some_and(|i| i.id == *id);
        let Some(page) = self.pages.get_mut(id) else { return };
        let Some(read) = page.reading.take_if(|read| read.load == load) else { return };
        let Some(asked) = read.asked.clone() else { return };
        let Loaded { content, stamp, file } = loaded;
        // The newest limit holds for a read that began before it, too.
        if matches!(content, Err(Trouble::Changed)) || file.as_ref().is_some_and(|f| !page.asked.allows(f.stamp())) {
            if page.asked != asked {
                page.is_due = true;
            } else if !std::mem::replace(&mut page.is_told, true) {
                self.emit(Event::Changed(id.clone()), cx);
            }
            return self.ended(id, cx);
        }
        let is_ready = matches!((&page.state, &content), (State::Ready(_), Ok(_)));
        let is_on_screen = is_ready
            && stamp.is_some()
            && page.read.as_ref().is_some_and(|(was, found)| *found == stamp && was.is_called_as(&asked));
        page.read = Some((asked, stamp));
        if is_on_screen && !read.is_forced {
            return self.ended(id, cx);
        }
        if let (true, Ok(Shown::Image(source))) = (read.is_forced, &content) {
            crate::components::media::ImagePipeline::global().forget_failure(source);
        }
        let is_shown =
            |now: &ImageSource| page.shown && matches!(page.content(), Some(Shown::Image(source)) if source == now);
        let is_drawn = matches!(&content, Ok(Shown::Image(now)) if !is_shown(now));
        page.drawing = (is_current && is_drawn).then(Instant::now);
        page.file = file.filter(|_| is_drawn);
        page.load = load;
        (page.document, page.source) = (None, None);
        // The picture on screen stays until the new one is decoded.
        page.shown &= matches!(content, Ok(Shown::Image(_) | Shown::Font(_)));
        let folder = page.asked.data.path().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf);
        let mut document = |body: Body| {
            let folder = folder.clone();
            Some(cx.new(|cx| Document::new(body, folder, cx)))
        };
        // The document has what it draws; the page keeps only what kind it is.
        let shown = content.map(|content| match content {
            Shown::Markdown(md, source) => {
                page.document = document(Body::Markdown(md));
                page.source = document(Body::Text(source));
                Shown::Nothing
            }
            Shown::Table(rows, source) => {
                page.document = document(Body::Table(rows));
                page.source = document(Body::Text(source));
                Shown::Nothing
            }
            Shown::Text(file) => {
                page.document = document(Body::Text(file));
                Shown::Nothing
            }
            Shown::Archive(listing) => {
                page.document = document(Body::Names(listing));
                Shown::Nothing
            }
            Shown::Pdf(pages) => {
                page.document = document(Body::Pages(pages));
                Shown::Nothing
            }
            other => other,
        });
        page.state = shown.map_or_else(State::Failed, |shown| State::Ready(Box::new(shown)));
        if is_current {
            self.sound = None;
            self.begin(cx);
        }
        if is_drawn {
            self.tend(cx);
        }
        self.ended(id, cx);
        cx.notify();
    }

    /// The current item's content.
    fn page(&self) -> Option<&Page> {
        self.pages.get(&self.current()?.id)
    }

    fn page_mut(&mut self) -> Option<&mut Page> {
        let id = self.items.get(self.index)?.id.clone();
        self.pages.get_mut(&id)
    }

    fn content(&self) -> Option<&Shown> {
        self.page()?.content()
    }

    fn plays(&self) -> bool {
        matches!(self.content(), Some(Shown::Video(_) | Shown::Audio(..)))
    }

    fn pictured(&self) -> bool {
        matches!(self.content(), Some(Shown::Image(_) | Shown::Font(_)))
    }

    /// The document on screen, its source with the session set to show that.
    fn document(&self, cx: &App) -> Option<Entity<Document>> {
        let page = self.page()?;
        page.source.clone().filter(|_| session(cx).source).or_else(|| page.document.clone())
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
            if self.transport.playing {
                self.sound(cx);
            }
        }
    }

    /// Brings the sound in line with the transport.
    fn sound(&mut self, cx: &mut Context<Self>) {
        let Some(Shown::Audio(_, file)) = self.content() else { return };
        let file = file.clone();
        let loud = session(cx).loud.heard();
        match &mut self.sound {
            Some(sound) => sound.follow(&self.transport, loud),
            None if self.transport.playing => self.sound = Some(Sound::play(file, &self.transport, loud, cx)),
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
            AudioState::Error => self.unplayable(cx),
        }
        cx.notify();
    }

    fn unplayable(&mut self, cx: &mut Context<Self>) {
        self.sound = None;
        self.transport.playing = false;
        if let Some(page) = self.page_mut() {
            page.state = State::Failed(Trouble::Unsupported);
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
            && let Some(page) = self.page_mut()
        {
            page.zoom = Some((page.zoom.map_or(1, |(n, _)| n + 1), to));
        }
        cx.notify();
    }

    fn turn(&mut self, quarters: i32, cx: &mut Context<Self>) {
        if self.pictured()
            && let Some(page) = self.page_mut()
        {
            page.quarters = (page.quarters + quarters).rem_euclid(4);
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

/// Whether what was read of `a` is of `b` too.
fn same(a: &Data, b: &Data) -> bool {
    match (a, b) {
        (Data::Bytes { key: a, .. }, Data::Bytes { key: b, .. }) => a == b,
        (Data::Bytes { .. }, _) | (_, Data::Bytes { .. }) => false,
        _ => a == b,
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
        if delay == SETTLE {
            cx.defer(run);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    crate::system::after(delay, run);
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
            crate::system::spawn(rx, move |result, cx| {
                if let Ok(value) = result {
                    done(value, cx);
                }
            });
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
            let title = p.current().map(|i| i.name.clone()).unwrap_or_default();
            (title, session(cx).size.unwrap_or_else(|| size_for(p.current(), over)))
        };
        let options = WindowOptions::main("nd-preview")
            .title(title)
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
        preview.update(cx, |p, _| p.window = Some(id));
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
        let page = self.pages.get(&item.id);
        match (&item.content, page.map(|p| &p.state)) {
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
            (Content::Ready(_), Some(State::Failed(trouble))) => self.plain(item, Some(*trouble), cx),
            (Content::Ready(_), Some(State::Ready(content))) => {
                let page = page.expect("its state is");
                let document = page.source.clone().filter(|_| session(cx).source).or_else(|| page.document.clone());
                match (document, &**content) {
                    (Some(document), _) => self.leaf(document, theme),
                    (None, Shown::Image(source)) => self.picture(item, page, source.clone(), current, cx),
                    (None, Shown::Font(specimen)) => {
                        let ink: Rgba = theme.text.primary.into();
                        let ink = [ink.r, ink.g, ink.b, ink.a].map(|c| (c * 255.).round() as u8);
                        self.picture(item, page, specimen.picture(ink), current, cx)
                    }
                    (None, Shown::Video(file)) if current => self.film(item, file, page.load, cx),
                    (None, Shown::Video(_)) => self.waiting(item, None, theme),
                    (None, Shown::Audio(tags, _)) => self.song(item, tags, current, cx),
                    (None, _) => self.plain(item, None, cx),
                }
            }
            (Content::Ready(_), _) => self.waiting(item, (self.slow && current).then_some(None), theme),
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

    fn picture(&self, item: &Item, page: &Page, source: ImageSource, current: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let on = |f: fn(&mut Page)| {
            let id = item.id.clone();
            move |this: &mut Self| {
                if let Some(page) = this.pages.get_mut(&id) {
                    f(page);
                }
            }
        };
        let loaded = on(|p| (p.shown, p.drawing, p.file) = (true, None, None));
        let (shown, failing) = (item.id.clone(), item.id.clone());
        let zoomed = item.id.clone();
        let mut view = image_view(source.turned(page.quarters))
            .id(format!("nd-preview-picture-{}", item.id))
            .alt(item.name.clone())
            .on_load(cx.listener(move |this, _: &ImageLoaded, _, cx| {
                loaded(this);
                this.ended(&shown, cx);
                cx.notify();
            }))
            .on_error(cx.listener(move |this, e: &ImageFailed, _, cx| {
                let trouble = Trouble::of(&e.error);
                if let Some(page) = this.pages.get_mut(&failing) {
                    (page.drawing, page.file) = (None, None);
                    // That version is gone, so the one that is there now is read.
                    if trouble == Trouble::Changed {
                        page.is_forced = true;
                    } else {
                        page.state = State::Failed(trouble);
                    }
                }
                this.ended(&failing, cx);
                cx.notify();
            }))
            .on_zoom(cx.listener(move |this, e: &ImageZoomed, _, cx| {
                if let Some(page) = this.pages.get_mut(&zoomed) {
                    page.zoomed = Some(*e);
                    cx.notify();
                }
            }))
            .size_full();
        if let Some((request, to)) = page.zoom {
            view = view.zoom(request, to);
        }
        // A picture larger than its place is moved about by a drag.
        let whole = page.zoomed.is_none_or(|z| z.fitted);
        div()
            .size_full()
            .relative()
            .drag_out_files(self.carried(item).filter(|_| whole))
            .child(view)
            .when(!page.shown, |d| {
                let progress = (self.slow && current).then_some(None);
                d.child(div().absolute().inset_0().child(self.waiting(item, progress, theme)))
            })
            .into_any_element()
    }

    fn film(&self, item: &Item, file: &nd_preview::OnDisk, load: u64, cx: &Context<Self>) -> AnyElement {
        let loud = session(cx).loud;
        // What was read again has another player: one opens its source once.
        let mut player = video(file.source().to_string_lossy().into_owned())
            .id(format!("nd-preview-video-{load}"))
            .playing(self.transport.playing)
            .muted(loud.muted)
            .volume(loud.volume)
            .alt(item.name.clone())
            .on_ready(cx.listener(|this, e: &VideoReady, _, cx| {
                this.transport.duration = e.duration.map(nd_core::time::Duration::from_secs_f64);
                cx.notify();
            }))
            .on_progress(cx.listener(|this, e: &VideoProgress, _, cx| {
                this.transport.progressed(*e);
                cx.notify();
            }))
            .on_end(cx.listener(|this, _: &VideoEnded, _, cx| {
                this.transport.finished();
                this.reveal(cx);
                cx.notify();
            }))
            .on_error(cx.listener(|this, _: &VideoFailed, _, cx| this.unplayable(cx)))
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
                let percent = self.page().and_then(|p| p.zoomed).map_or(1., |z| z.zoom) * 100.;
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
        self.page()?.source.as_ref()?;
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
        let plain = self.page().is_some_and(|p| match &p.state {
            State::Ready(content) => matches!(**content, Shown::Nothing) && p.document.is_none(),
            State::Failed(_) => true,
            _ => false,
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
        let Some(item) = self.current().cloned() else { return div().size_full().into_any_element() };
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
mod tests {
    use super::*;
    use crate::test::TestApp;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, Mutex, PoisonError};

    #[test]
    fn a_read_ends_before_the_next_one_and_is_given_up_once_its_item_goes() {
        let mut cx = TestApp::new();
        let p = cx.new(|cx| Preview::new(Form::Pane, cx));
        let item = |id: &'static str| {
            Item::new(id, id, Content::Ready(Data::Bytes { key: id.into(), bytes: Arc::from(&b"text"[..]) }))
        };
        let reading = |p: &Entity<Preview>, cx: &TestApp, id: &str| {
            p.read(cx).pages.get(id).and_then(|p| p.reading.as_ref()).map(|r| r.cancel.0.clone()).expect("a read")
        };
        p.update(&mut cx, |p, cx| p.set_items([item("a.txt")], cx));
        let first = reading(&p, &cx, "a.txt");
        assert!(!first.is_cancelled());
        p.update(&mut cx, |p, cx| p.reload(cx));
        assert!(!first.is_cancelled() && p.read(&cx).pages.get("a.txt").is_some_and(|p| p.is_forced));
        p.update(&mut cx, |p, cx| p.set_items([item("b.txt")], cx));
        assert!(first.is_cancelled());
        let second = reading(&p, &cx, "b.txt");
        drop(p);
        cx.run_until_idle();
        assert!(second.is_cancelled());
    }
    /// What waits for a host is one list for the process, so the tests that run it take turns.
    static HOST: Mutex<()> = Mutex::new(());

    /// Runs the host's part of the app until `is_so`, with the timers and threads it has outside a test.
    fn until(cx: &mut TestApp, what: &str, mut is_so: impl FnMut(&mut TestApp) -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !is_so(cx) {
            assert!(std::time::Instant::now() < end, "{what}");
            crate::system::run_pending(cx);
            cx.run_until_idle();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Readers that hang on files whose names start with "stuck" until the flag is set, and how many do.
    fn hanging(cx: &mut TestApp, most: usize) -> (Arc<AtomicBool>, Arc<AtomicUsize>) {
        let (freed, hung) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (is_free, count) = (freed.clone(), hung.clone());
        let read = move |asked: &Asked, _: &Cancel| {
            let stamp = asked.data.path().and_then(FileStamp::at);
            if asked.name.starts_with("stuck") && !is_free.load(SeqCst) {
                count.fetch_add(1, SeqCst);
                while !is_free.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                count.fetch_sub(1, SeqCst);
            }
            Loaded { content: Ok(Shown::Nothing), stamp, file: None }
        };
        let (patience, deadline) = (Duration::from_millis(300), Duration::from_millis(600));
        cx.set_global(Readers { read: Arc::new(read), most, patience, deadline, ..Readers::default() });
        (freed, hung)
    }

    fn trouble(p: &Entity<Preview>, cx: &TestApp) -> Option<Trouble> {
        match p.read(cx).page()?.state {
            State::Failed(trouble) => Some(trouble),
            _ => None,
        }
    }

    #[test]
    fn a_read_that_hangs_holds_up_no_newer_one_and_comes_too_late() {
        let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("a.txt");
        let seen = |name: &'static str| {
            let state = FileState { stamp: FileStamp::at(&path), most: u64::MAX };
            Item::new("a", name, Content::Ready(Data::File { path: path.clone(), state }))
        };
        let mut cx = TestApp::new();
        let (freed, hung) = hanging(&mut cx, 8);
        let p = cx.new(|cx| Preview::new(Form::Pane, cx));
        std::fs::write(&path, "one").expect("a file");
        p.update(&mut cx, |p, cx| p.set_items([seen("stuck.txt")], cx));
        until(&mut cx, "the first hangs", |_| hung.load(SeqCst) == 1);
        std::fs::write(&path, "the second").expect("a file");
        let newest = FileStamp::at(&path);
        p.update(&mut cx, |p, cx| p.set_items([seen("free.txt")], cx));
        let found = |p: &Entity<Preview>, cx: &TestApp| p.read(cx).page().and_then(|p| p.read.clone()?.1);
        until(&mut cx, "the newest is read", |cx| found(&p, cx) == newest);
        assert!(hung.load(SeqCst) == 1 && trouble(&p, &cx).is_none());
        freed.store(true, SeqCst);
        until(&mut cx, "the first ends", |_| hung.load(SeqCst) == 0);
        std::thread::sleep(Duration::from_millis(50));
        crate::system::run_pending(&mut cx);
        cx.run_until_idle();
        assert_eq!(found(&p, &cx), newest);
    }

    #[test]
    fn files_that_hang_take_so_many_threads_and_no_more() {
        let _host = HOST.lock().unwrap_or_else(PoisonError::into_inner);
        let mut cx = TestApp::new();
        let (freed, hung) = hanging(&mut cx, 2);
        let p = cx.new(|cx| Preview::new(Form::Pane, cx));
        let item = |id: &'static str| {
            Item::new(id, id, Content::Ready(Data::Bytes { key: id.into(), bytes: Arc::from(&b"text"[..]) }))
        };
        p.update(&mut cx, |p, cx| p.set_items(["stuck1", "stuck2", "stuck3", "a.txt"].map(item), cx));
        for n in [1, 2] {
            until(&mut cx, "it hangs", |_| hung.load(SeqCst) == n);
            p.update(&mut cx, |p, cx| p.step(1, cx));
        }
        for _ in 0..2 {
            until(&mut cx, "it says so", |cx| trouble(&p, cx) == Some(Trouble::TooLong));
            assert_eq!(hung.load(SeqCst), 2);
            p.update(&mut cx, |p, cx| p.step(1, cx));
        }
        freed.store(true, SeqCst);
        until(&mut cx, "they end", |_| hung.load(SeqCst) == 0);
        p.update(&mut cx, |p, cx| p.again(&"a.txt".into(), cx));
        until(&mut cx, "it is read", |cx| p.read(cx).page().is_some_and(|p| matches!(p.state, State::Ready(_))));
    }
}
