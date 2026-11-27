//! Chromium's "Add <name>?" prompt for a Web Store install the app has already confirmed, as on
//! macOS (`mac/install_prompt.rs`): while an install is armed, the first new top-level X window
//! the size of a dialog is taken as the prompt. Its bounding and input shapes are emptied, which
//! hides it and keeps clicks off it while Views still counts it as shown, and its accept button
//! is pressed from the keyboard ([`press_accept`]). A prompt still up after [`HAND_BACK`]
//! is shown for the user to answer.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    ClipOrdering, ConnectionExt as _, EventMask, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, KeyButMask,
    KeyPressEvent, MapState, Window,
};
use x11rb::rust_connection::RustConnection;

/// Views keeps the accept button disabled for its first half second on screen.
const FIRST_PRESS: Duration = Duration::from_millis(1200);
const EVERY: Duration = Duration::from_millis(800);
const HAND_BACK: Duration = Duration::from_secs(8);
const TICK: Duration = Duration::from_millis(16);
const MIN_WIDTH: u16 = 200;
const MIN_HEIGHT: u16 = 80;
/// Chrome's dialogs are a fixed 448 wide plus their frame; a browser window an extension opens
/// while the install finishes (its welcome page) is wider, and a key there answers nothing.
const MAX_WIDTH: u16 = 640;
const XK_TAB: u32 = 0xff09;
const XK_SPACE: u32 = 0x20;

struct Armed {
    conn: RustConnection,
    root: Window,
    until: Instant,
    before: Vec<Window>,
    prompt: Option<(Window, Instant)>,
    last_press: Option<Instant>,
    presses: u32,
    generation: u64,
}

thread_local! {
    static ARMED: RefCell<Option<Armed>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

fn top_level(conn: &RustConnection, root: Window) -> Vec<Window> {
    conn.query_tree(root).ok().and_then(|c| c.reply().ok()).map(|r| r.children).unwrap_or_default()
}

/// The next prompt within `wait` is answered unseen.
pub(crate) fn arm(wait: Duration) {
    disarm();
    let (conn, screen) = match RustConnection::connect(None) {
        Ok(c) => c,
        Err(e) => return tracing::warn!("nd-cef: install prompt: X11: {e}"),
    };
    let root = conn.setup().roots[screen].root;
    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let before = top_level(&conn, root);
    ARMED.with(|a| {
        *a.borrow_mut() = Some(Armed {
            conn,
            root,
            until: Instant::now() + wait,
            before,
            prompt: None,
            last_press: None,
            presses: 0,
            generation,
        })
    });
    step(generation);
}

/// Stops watching; a prompt already taken and still up is handed back to the user.
pub(crate) fn disarm() {
    let Some(armed) = ARMED.with(|a| a.borrow_mut().take()) else { return };
    if let Some((prompt, _)) = armed.prompt
        && attributes(&armed.conn, prompt).is_some_and(|a| a.map_state == MapState::VIEWABLE)
    {
        tracing::warn!("nd-cef: Chromium's install prompt stayed up; it is shown for the user to answer");
        for kind in [SK::BOUNDING, SK::INPUT] {
            let _ = armed.conn.shape_mask(SO::SET, kind, prompt, 0, 0, x11rb::NONE);
        }
        let _ = armed.conn.flush();
    }
}

fn attributes(conn: &RustConnection, w: Window) -> Option<x11rb::protocol::xproto::GetWindowAttributesReply> {
    conn.get_window_attributes(w).ok()?.reply().ok()
}

fn step(generation: u64) {
    enum Next {
        Wait,
        Done,
    }
    let next = ARMED.with(|a| {
        let mut a = a.borrow_mut();
        let Some(armed) = a.as_mut().filter(|a| a.generation == generation) else { return None };
        let now = Instant::now();
        Some(match armed.prompt {
            None if now > armed.until => Next::Done,
            None => {
                if let Some(w) = find(armed) {
                    for kind in [SK::BOUNDING, SK::INPUT] {
                        let _ = armed.conn.shape_rectangles(SO::SET, kind, ClipOrdering::UNSORTED, w, 0, 0, &[]);
                    }
                    let _ = armed.conn.flush();
                    armed.prompt = Some((w, now));
                }
                Next::Wait
            }
            Some((_, taken)) if now.duration_since(taken) > HAND_BACK => Next::Done,
            Some((w, taken)) => {
                let due = now.duration_since(taken) >= FIRST_PRESS
                    && armed.last_press.is_none_or(|t| now.duration_since(t) >= EVERY);
                // Views unmaps and remaps the dialog while it sets up, so an unmapped prompt is
                // only an answered one once it was pressed.
                let shown = attributes(&armed.conn, w).is_some_and(|a| a.map_state == MapState::VIEWABLE);
                if !shown && armed.presses > 0 {
                    return Some(Next::Done);
                }
                if due && shown {
                    armed.last_press = Some(now);
                    armed.presses += 1;
                    press_accept(armed, w);
                }
                Next::Wait
            }
        })
    });
    match next {
        Some(Next::Wait) => crate::runtime::later(TICK, move || step(generation)),
        Some(Next::Done) => disarm(),
        None => {}
    }
}

/// A viewable top-level window that appeared since the install was armed, the size of a dialog.
fn find(armed: &Armed) -> Option<Window> {
    let fresh: Vec<Window> =
        top_level(&armed.conn, armed.root).into_iter().filter(|w| !armed.before.contains(w)).collect();
    fresh.into_iter().find(|&w| {
        let viewable = attributes(&armed.conn, w).is_some_and(|a| a.map_state == MapState::VIEWABLE);
        let geometry = armed.conn.get_geometry(w).ok().and_then(|c| c.reply().ok());
        viewable && geometry.is_some_and(|g| (MIN_WIDTH..=MAX_WIDTH).contains(&g.width) && g.height >= MIN_HEIGHT)
    })
}

/// The accept button by keyboard, as core key events sent to the prompt while it has the X focus
/// (Chromium reads keys only in its focused window). Chrome makes Cancel the install dialog's
/// default and focused button, and on Linux the accept button comes before it: Shift+Tab moves
/// there once, and Space presses it, again on later tries in case Views took the first press as
/// too soon after showing.
fn press_accept(armed: &Armed, w: Window) {
    let (Some(tab), Some(space)) = (keycode(&armed.conn, XK_TAB), keycode(&armed.conn, XK_SPACE)) else {
        return tracing::warn!("nd-cef: install prompt: no keycodes for Tab and Space");
    };
    let _ = armed.conn.set_input_focus(InputFocus::PARENT, w, x11rb::CURRENT_TIME);
    if armed.presses == 1 {
        key(armed, w, tab, u16::from(KeyButMask::SHIFT));
    }
    key(armed, w, space, 0);
    let _ = armed.conn.flush();
}

fn key(armed: &Armed, w: Window, code: u8, state: u16) {
    for kind in [KEY_PRESS_EVENT, KEY_RELEASE_EVENT] {
        let event = KeyPressEvent {
            response_type: kind,
            detail: code,
            sequence: 0,
            time: x11rb::CURRENT_TIME,
            root: armed.root,
            event: w,
            child: x11rb::NONE,
            root_x: 0,
            root_y: 0,
            event_x: 0,
            event_y: 0,
            state: state.into(),
            same_screen: true,
        };
        let _ = armed.conn.send_event(false, w, EventMask::NO_EVENT, event);
    }
}

fn keycode(conn: &RustConnection, keysym: u32) -> Option<u8> {
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn.get_keyboard_mapping(min, max - min + 1).ok()?.reply().ok()?;
    let per = usize::from(map.keysyms_per_keycode).max(1);
    let at = map.keysyms.chunks(per).position(|syms| syms.contains(&keysym))?;
    min.checked_add(u8::try_from(at).ok()?)
}
