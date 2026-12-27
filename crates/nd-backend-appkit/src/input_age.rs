//! Input acts only on what was on screen when it was made (`nd_gpui::gpui::Shown`): a press or key
//! that waited while the app was busy is dropped when what it was meant for is gone. One monitor
//! sees every event before the window it goes to, panels and alerts included.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use block2::RcBlock;
use nd_core::NodeId;
use nd_gpui::gpui::Shown;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSEventType, NSText, NSTextField, NSWindow};
use objc2_core_foundation::{CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, kCFRunLoopCommonModes};
use objc2_foundation::{MainThreadMarker, NSPoint, NSPointInRect, NSProcessInfo, NSRect};

use crate::{AppKitBackend, NdWindow};

/// Core Animation commits what a run loop turn changed from an observer of this order.
const CORE_ANIMATION_COMMIT: isize = 2_000_000;

/// How many screens that differ are kept.
const KEPT_SCREENS: usize = 64;

const RETURN: u16 = 36;
const ENTER: u16 = 76;
const SPACE: u16 = 49;
const DELETE: u16 = 51;
const FORWARD_DELETE: u16 = 117;

/// Something input acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Node(NodeId),
    /// A row of the native list in a window, by the hash of its id.
    Row(isize, u64),
}

/// A visible part of a window, and what a press there acts on, from the outside in.
#[derive(Clone, PartialEq)]
pub(crate) struct Spot {
    pub bounds: NSRect,
    pub path: Rc<[Target]>,
}

/// The spots of each window, by its number, from the back to the front.
pub(crate) type Screen = HashMap<isize, Vec<Spot>>;

fn hit(spots: Option<&Vec<Spot>>, at: NSPoint) -> Option<Rc<[Target]>> {
    let spot = spots?.iter().rev().find(|spot| NSPointInRect(at, spot.bounds))?;
    Some(spot.path.clone())
}

/// The screens before this one, each with when the next took its place.
#[derive(Default)]
struct Screens {
    past: VecDeque<(Instant, Screen)>,
    /// What was on screen until then is not known any more.
    forgotten: Option<Instant>,
}

enum At<'a> {
    Forgotten,
    Past(&'a Screen),
    Current,
}

impl Screens {
    fn replaced(&mut self, screen: Screen, at: Instant) {
        if let Some((until, _)) = self.past.back_mut().filter(|(_, last)| *last == screen) {
            *until = at;
            return;
        }
        if self.past.len() == KEPT_SCREENS {
            self.forgotten = self.past.pop_front().map(|(until, _)| until);
        }
        self.past.push_back((at, screen));
    }

    fn at(&self, made: Instant) -> At<'_> {
        if self.forgotten.is_some_and(|until| made < until) {
            return At::Forgotten;
        }
        let past = self.past.iter().find(|(until, _)| made < *until);
        past.map_or(At::Current, |(_, screen)| At::Past(screen))
    }
}

/// Where a window's keys go.
#[derive(Clone, Default, PartialEq)]
struct KeysTo {
    /// It is the window that has the keyboard.
    key: bool,
    /// The address of the first responder, or of the field whose shared editor that is.
    responder: usize,
    acting: Vec<NodeId>,
    /// The row Return picks while the focus stays in a field.
    row: Option<u64>,
}

impl KeysTo {
    fn same_place(&self, other: &Self) -> bool {
        (self.key, self.responder, &self.acting) == (other.key, other.responder, &other.acting)
    }
}

/// An activating key held down.
struct HeldKey {
    made: Instant,
    window: isize,
    on: KeysTo,
}

/// What a key going down may do.
#[derive(Clone, Copy, PartialEq)]
enum KeyUse {
    Acts,
    /// It is text for the editor that has the focus, and nothing else.
    Types,
    Nothing,
}

type Backend = Box<dyn Fn() -> Option<AppKitBackend>>;

#[derive(Default)]
pub(crate) struct InputAge {
    backend: RefCell<Option<Backend>>,
    /// Each with its generation: another one is another thing to act on.
    shown: RefCell<Shown<(Target, u64)>>,
    windows: RefCell<Shown<isize>>,
    generations: RefCell<HashMap<NodeId, u64>>,
    /// The screen as it was before this turn changed it.
    before: RefCell<Option<Screen>>,
    drew: Cell<bool>,
    screens: RefCell<Screens>,
    /// Where the keys of each window go, and since when the user could know.
    keys: RefCell<HashMap<isize, (KeysTo, Instant)>>,
    /// The input that may have moved the keys since they were last looked at.
    turned: Cell<Option<Instant>>,
    held: RefCell<HashMap<u16, HeldKey>>,
    only_types: Cell<bool>,
    /// The button whose press was dropped, until its release.
    dropped_press: Cell<Option<isize>>,
    monitor: RefCell<Option<Retained<AnyObject>>>,
    observer: RefCell<Option<CFRetained<CFRunLoopObserver>>>,
}

impl Drop for InputAge {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.get_mut().take() {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        if let Some(observer) = self.observer.get_mut().take() {
            observer.invalidate();
        }
    }
}

pub(crate) fn is_return(event: &NSEvent) -> bool {
    matches!(event.keyCode(), RETURN | ENTER)
}

/// When `event` was made. Both clocks count from the start of the system and stand still while it
/// sleeps, so one reading of the two holds for good, and keeps events in their order.
fn made(event: &NSEvent) -> Instant {
    static READ: OnceLock<(Instant, f64)> = OnceLock::new();
    let (instant, uptime) = READ.get_or_init(|| (Instant::now(), NSProcessInfo::processInfo().systemUptime()));
    let now = Instant::now();
    let stamp = event.timestamp();
    // An event an app makes can say 0.
    if stamp <= 0. {
        return now;
    }
    let apart = Duration::try_from_secs_f64((stamp - uptime).abs()).unwrap_or_default();
    let made = if stamp < *uptime { instant.checked_sub(apart) } else { instant.checked_add(apart) };
    made.map_or(now, |made| made.min(now))
}

fn windows() -> Vec<Retained<NSWindow>> {
    let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
    NSApplication::sharedApplication(mtm).windows().iter().filter(|window| window.isVisible()).collect()
}

fn keys_to(window: &NSWindow) -> KeysTo {
    let responder = window.firstResponder();
    let editor = responder.as_deref().and_then(|on| on.downcast_ref::<NSText>());
    // Every field of a window is edited by one shared view.
    let field = editor.and_then(|editor| unsafe { editor.delegate() });
    let field = field.as_deref().and_then(|field| {
        let field: &AnyObject = field.as_ref();
        field.downcast_ref::<NSTextField>()
    });
    let address = field.map(|field| std::ptr::from_ref(field).addr());
    let address = address.or_else(|| responder.as_deref().map(|on| std::ptr::from_ref(on).addr()));
    KeysTo {
        key: window.isKeyWindow(),
        responder: address.unwrap_or_default(),
        acting: window
            .downcast_ref::<NdWindow>()
            .and_then(NdWindow::router)
            .map(|r| r.key_targets())
            .unwrap_or_default(),
        row: field.and_then(crate::palette::chosen_row),
    }
}

impl InputAge {
    pub(crate) fn watch(self: &Rc<Self>, backend: impl Fn() -> Option<AppKitBackend> + 'static) {
        *self.backend.borrow_mut() = Some(Box::new(backend));
        let this = Rc::downgrade(self);
        let mask = NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown
            | NSEventMask::LeftMouseUp
            | NSEventMask::RightMouseUp
            | NSEventMask::OtherMouseUp
            | NSEventMask::KeyDown
            | NSEventMask::KeyUp;
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let admitted = this.upgrade().is_none_or(|this| this.admits(unsafe { event.as_ref() }));
            if admitted { event.as_ptr() } else { std::ptr::null_mut() }
        });
        *self.monitor.borrow_mut() = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };

        let this: Weak<Self> = Rc::downgrade(self);
        let block = RcBlock::new(move |_: *mut CFRunLoopObserver, _: CFRunLoopActivity| {
            if let Some(this) = this.upgrade() {
                this.turn_ended();
            }
        });
        let activity = CFRunLoopActivity::BeforeWaiting.0 | CFRunLoopActivity::Exit.0;
        // SAFETY: the main run loop runs the block, on the thread it was made on.
        let observer =
            unsafe { CFRunLoopObserver::with_handler(None, activity, true, CORE_ANIMATION_COMMIT + 1, Some(&block)) };
        if let Some(run_loop) = CFRunLoop::main() {
            run_loop.add_observer(observer.as_deref(), unsafe { kCFRunLoopCommonModes });
        }
        *self.observer.borrow_mut() = observer;
    }

    fn backend(&self) -> Option<AppKitBackend> {
        self.backend.borrow().as_ref().and_then(|backend| backend())
    }

    /// Called before views change: what is on screen now stays there until the turn's commit.
    pub(crate) fn changing(&self) {
        if self.before.borrow().is_none() {
            let screen = self.backend().and_then(|backend| backend.screen(&windows())).unwrap_or_default();
            *self.before.borrow_mut() = Some(screen);
        }
    }

    /// The app drew. What a view acts on can change without a change to the view.
    pub(crate) fn drew(&self) {
        self.drew.set(true);
    }

    /// Core Animation has put on screen what the turn changed.
    fn turn_ended(&self) {
        let now = Instant::now();
        let windows = windows();
        let before = self.before.take();
        if before.is_some() || self.drew.take() {
            if let Some(before) = before {
                self.screens.borrow_mut().replaced(before, now);
            }
            let routers = windows.iter().filter_map(|w| w.downcast_ref::<NdWindow>()?.router());
            let known: Vec<_> = routers.filter_map(|router| router.generations()).collect();
            if !known.is_empty() {
                *self.generations.borrow_mut() = known.into_iter().flatten().collect();
            }
            let targets = self.backend().map(|backend| backend.targets()).unwrap_or_default();
            self.shown.borrow_mut().frame(targets.into_iter().map(|target| (self.generation(target), now)));
        }
        self.windows.borrow_mut().frame(windows.iter().map(|w| (w.windowNumber(), now)));
        self.settle(&windows, now);
        self.only_types.set(false);
    }

    /// `target` as what it stands for.
    fn generation(&self, target: Target) -> (Target, u64) {
        let generation = match target {
            Target::Node(node) => self.generations.borrow().get(&node).copied().unwrap_or_default(),
            Target::Row(..) => 0,
        };
        (target, generation)
    }

    fn predates(&self, target: Target, made: Instant) -> bool {
        self.shown.borrow().predates(&self.generation(target), made)
    }

    /// Notes where the keys go. What the user's own input moved, they could follow with the next
    /// one at once; what the app moved counts from when it shows.
    fn settle(&self, windows: &[Retained<NSWindow>], now: Instant) {
        let turned = self.turned.take().unwrap_or(now);
        let mut keys = self.keys.borrow_mut();
        keys.retain(|number, _| windows.iter().any(|w| w.windowNumber() == *number));
        for window in windows {
            let to = keys_to(window);
            let known = keys.entry(window.windowNumber()).or_insert_with(|| (to.clone(), now));
            if known.0 != to {
                *known = (to, turned);
            }
        }
    }

    /// Whether the key being dispatched is only text for the editor that has the focus.
    pub(crate) fn only_types(&self) -> bool {
        self.only_types.get()
    }

    /// Whether the screen is the one it was at `at`.
    pub(crate) fn unchanged_since(&self, at: Instant) -> bool {
        self.before.borrow().is_none() && matches!(self.screens.borrow().at(at), At::Current)
    }

    fn admits(&self, event: &NSEvent) -> bool {
        self.settle(&windows(), Instant::now());
        self.only_types.set(false);
        match event.r#type() {
            NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown => {
                let made = made(event);
                let dropped = self.press_predates(event, made);
                self.dropped_press.set(dropped.then(|| event.buttonNumber()));
                self.turned.set(Some(made));
                !dropped
            }
            NSEventType::LeftMouseUp | NSEventType::RightMouseUp | NSEventType::OtherMouseUp => {
                let dropped = self.dropped_press.get() == Some(event.buttonNumber());
                if dropped {
                    self.dropped_press.set(None);
                }
                !dropped
            }
            NSEventType::KeyDown => {
                let allowed = self.use_of_key(event);
                self.only_types.set(allowed == KeyUse::Types);
                allowed != KeyUse::Nothing
            }
            NSEventType::KeyUp => {
                self.held.borrow_mut().remove(&event.keyCode());
                true
            }
            _ => true,
        }
    }

    fn window_predates(&self, window: &NSWindow, made: Instant) -> bool {
        window.isVisible() && self.windows.borrow().predates(&window.windowNumber(), made)
    }

    /// Whether what a press made at `made` lands on was not there, or was something else, then.
    fn press_predates(&self, event: &NSEvent, made: Instant) -> bool {
        let window = MainThreadMarker::new().and_then(|mtm| event.window(mtm));
        let (Some(window), Some(backend)) = (window, self.backend()) else { return false };
        if self.window_predates(&window, made) {
            return true;
        }
        if backend.pressed_nodes(event).iter().any(|node| self.predates(Target::Node(*node), made)) {
            return true;
        }
        let screens = self.screens.borrow();
        let past = match screens.at(made) {
            At::Forgotten => return true,
            At::Current => return false,
            At::Past(past) => past,
        };
        let (number, at) = (window.windowNumber(), event.locationInWindow());
        let now = backend.screen(std::slice::from_ref(&window));
        now.is_some_and(|now| hit(past.get(&number), at) != hit(now.get(&number), at))
    }

    fn keys_predate(&self, window: &NSWindow, made: Instant) -> bool {
        let number = window.windowNumber();
        let keys = self.keys.borrow();
        // A window that is not on screen has no history.
        let Some((to, since)) = keys.get(&number) else { return false };
        let predates = |target| self.predates(target, made);
        made < *since
            || to.row.is_some_and(|row| predates(Target::Row(number, row)))
            || self
                .backend()
                .is_some_and(|b| b.key_nodes(window, &to.acting).into_iter().map(Target::Node).any(predates))
    }

    /// An activating key acts on what had the keys when it was made, and its repeats only where it
    /// went down. One that edits text goes on doing that in the editor that has the focus.
    fn use_of_key(&self, event: &NSEvent) -> KeyUse {
        let code = event.keyCode();
        let made_at = made(event);
        if !matches!(code, RETURN | ENTER | SPACE | DELETE | FORWARD_DELETE) {
            self.turned.set(Some(made_at));
            return KeyUse::Acts;
        }
        let Some(window) = MainThreadMarker::new().and_then(|mtm| event.window(mtm)) else { return KeyUse::Acts };
        let editor = window.firstResponder().is_some_and(|on| on.downcast_ref::<NSText>().is_some());
        let edits = editor && !is_return(event);
        let otherwise = if edits { KeyUse::Types } else { KeyUse::Nothing };
        let number = window.windowNumber();
        let on = self.keys.borrow().get(&number).map(|(to, _)| to.clone()).unwrap_or_default();
        let mut made = made_at;
        if event.isARepeat() {
            match self.held.borrow().get(&code) {
                Some(down) if down.window == number && down.on.same_place(&on) => made = down.made,
                Some(_) => return KeyUse::Nothing,
                None => return otherwise,
            }
        }
        let allowed = if self.keys_predate(&window, made) { otherwise } else { KeyUse::Acts };
        if !event.isARepeat() {
            let down = HeldKey { made, window: number, on };
            self.held.borrow_mut().insert(code, down);
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use objc2_foundation::NSSize;

    use super::*;

    fn screen(rows: &[(f64, u64)]) -> Screen {
        let side = 10.;
        let spot = |(y, row): &(f64, u64)| Spot {
            bounds: NSRect::new(NSPoint::new(0., *y), NSSize::new(side, side)),
            path: Rc::new([Target::Row(1, *row)]),
        };
        HashMap::from([(1, rows.iter().map(spot).collect())])
    }

    fn row_at(screens: &Screens, y: f64, made: Instant) -> Option<Option<Target>> {
        match screens.at(made) {
            At::Past(past) => Some(hit(past.get(&1), NSPoint::new(5., y)).and_then(|path| path.last().copied())),
            _ => None,
        }
    }

    #[test]
    fn a_press_finds_the_screen_it_was_made_on() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut screens = Screens::default();
        screens.replaced(screen(&[(0., 1), (10., 2)]), at(10));
        screens.replaced(screen(&[(0., 1), (10., 2)]), at(20));
        screens.replaced(screen(&[(0., 2), (0., 3)]), at(30));
        assert_eq!(row_at(&screens, 5., at(5)), Some(Some(Target::Row(1, 1))));
        assert_eq!(row_at(&screens, 15., at(19)), Some(Some(Target::Row(1, 2))));
        // The one in front.
        assert_eq!(row_at(&screens, 5., at(20)), Some(Some(Target::Row(1, 3))));
        assert_eq!(row_at(&screens, 15., at(20)), Some(None));
        assert!(matches!(screens.at(at(30)), At::Current));
        for ms in 0..KEPT_SCREENS as u64 {
            screens.replaced(screen(&[(ms as f64, 1)]), at(40 + ms));
        }
        assert!(matches!(screens.at(at(29)), At::Forgotten));
        assert!(matches!(screens.at(at(35)), At::Past(_)));
    }
}
