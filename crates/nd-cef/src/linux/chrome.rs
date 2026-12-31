//! Chrome-style pages on Linux: a windowed browser in an X11 child window of the page's GPUI
//! window, which therefore runs on X11 (XWayland under a Wayland compositor:
//! `nd_backend_gpui::prefer_x11`). Chromium parents its own X window to a container of ours, so
//! the page moves, resizes, hides and clips by moving, resizing, unmapping and shaping the
//! container.
//!
//! The X server stacks a child window above everything its parent draws: the container's
//! bounding and input shapes are the two halves of [`crate::gpui::shape`].
//!
//! The container is created parked under the root window, unmapped, since Chromium needs its
//! parent before the page is in any window; it moves into the GPUI window when the page is first
//! drawn, and back to the root when the page closes, so Chromium's window outlives neither the
//! page nor its own close.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use cef::{BrowserSettings, CefString, Client, RequestContext, RuntimeStyle, WindowInfo, browser_host_create_browser};
use nd_core::tr;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, ImageFormat, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, KeyPressEvent, PropMode, Rectangle,
    StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub(crate) use crate::gpui::shape::shape;
use crate::gpui::shape::{R, Shape};

/// Chrome style parents Chromium's window to the page's, which takes an X11 window: in a Wayland
/// window the page is off-screen instead.
pub(crate) fn supported(style: nd_webview::CefStyle) -> nd_webview::CefStyle {
    if style == nd_webview::CefStyle::Chrome && !nd_backend_gpui::on_x11() {
        tracing::warn!(
            "nd-cef: Chrome style needs the window on X11; this page is off-screen. Set \
             `[webview.cef] style = \"chrome\"` for the app, which puts its windows on XWayland"
        );
        return nd_webview::CefStyle::Osr;
    }
    style
}

/// Whether Chromium can run an extension action on a page here: it needs the toolbar model a
/// Views-hosted browser has, and a page in a native parent window has none (Chromium
/// dereferences the missing toolbar).
pub(crate) fn extension_actions() -> Result<(), String> {
    Err("extension actions on Linux need a Views-hosted page, which nd does not create yet".into())
}

/// The X11 window GPUI draws `window` into.
pub(crate) fn parent(window: &nd_gpui::gpui::Window) -> Option<Window> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        _ => None,
    }
}

thread_local! {
    static CONN: RefCell<Option<Rc<X>>> = const { RefCell::new(None) };
    /// Containers of closed pages, until Chromium's browser in each is gone.
    static RELEASED: RefCell<HashMap<u64, Window>> = RefCell::default();
    static LIVE: Cell<usize> = const { Cell::new(0) };
    /// Chromium's windows whose page does not have the keyboard, and the GPUI window each is in.
    static KEYS_TO: RefCell<HashMap<Window, Window>> = RefCell::default();
    /// Chromium's windows and the page each draws.
    static PAGES: RefCell<HashMap<Window, u64>> = RefCell::default();
    /// The page the last button press landed in, until the pump focuses it.
    static PRESSED: Cell<Option<u64>> = const { Cell::new(None) };
    /// How many times X's events have been read.
    static READS: Cell<u64> = const { Cell::new(0) };
}

/// Forwards the keys Chromium's windows got without the keyboard (`X::forward_key`); the pump
/// calls it while a Chrome-style page is open.
pub(crate) fn forward_keys() {
    if let Some(x) = CONN.with(|c| c.borrow().clone()) {
        x.flush();
    }
    if let Some(page) = PRESSED.with(Cell::take).and_then(crate::page::get) {
        page.view.focus();
    }
}

/// nd-cef's own connection to the X server the app's windows are on.
struct X {
    conn: RustConnection,
    root: Window,
    depth: u8,
    visual: u32,
    colormap: u32,
}

fn x() -> Result<Rc<X>, String> {
    CONN.with(|c| {
        if let Some(x) = c.borrow().as_ref() {
            return Ok(x.clone());
        }
        let (conn, screen) = RustConnection::connect(None).map_err(|e| format!("X11: {e}"))?;
        let s = &conn.setup().roots[screen];
        let x =
            Rc::new(X { root: s.root, depth: s.root_depth, visual: s.root_visual, colormap: s.default_colormap, conn });
        // Raw presses on the root reach every client that selects them, where a press on
        // Chromium's window goes to Chromium alone. XI 2.1 delivers them during grabs too.
        let presses = xinput::EventMask {
            deviceid: xinput::Device::ALL_MASTER.into(),
            mask: vec![xinput::XIEventMask::RAW_BUTTON_PRESS],
        };
        if x.conn.xinput_xi_query_version(2, 2).ok().and_then(|c| c.reply().ok()).is_some() {
            let _ = x.conn.xinput_xi_select_events(x.root, &[presses]);
        }
        *c.borrow_mut() = Some(x.clone());
        Ok(x)
    })
}

impl X {
    /// Sends what is queued, and drops the errors of requests nobody waits on (a focus change
    /// to a window that just unmapped).
    fn flush(&self) {
        let _ = self.conn.flush();
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            match event {
                Event::XinputRawButtonPress(_) => self.note_press(),
                event => self.forward_key(event),
            }
        }
        READS.with(|r| r.set(r.get() + 1));
    }

    /// A press in a page's window gives that page nd's focus on the pump's next turn: Chromium
    /// takes focus as it creates its window, so the focus it reports says nothing of a click.
    fn note_press(&self) {
        let mut at = self.root;
        while let Some(reply) = self.conn.query_pointer(at).ok().and_then(|c| c.reply().ok()) {
            if reply.child == x11rb::NONE {
                return;
            }
            at = reply.child;
            if let Some(page) = PAGES.with(|p| p.borrow().get(&at).copied()) {
                // Chromium's window sits at the container's origin.
                let Some(inner) = self.conn.query_pointer(at).ok().and_then(|c| c.reply().ok()) else { return };
                let chrome = crate::page::get(page).and_then(|p| p.view.chrome());
                if chrome.is_some_and(|c| c.took_press(i32::from(inner.win_x), i32::from(inner.win_y))) {
                    PRESSED.with(|p| p.set(Some(page)));
                }
                return;
            }
        }
    }

    /// X hands a key to the window under the pointer when that is inside the focus window, so
    /// Chromium's window gets the keys over the page while GPUI's window has the focus, and
    /// drops them. They go on to the GPUI window as core events, as they would over any other
    /// element. Chromium selects keys through XInput2, which takes them from core delivery, so
    /// they are read the same way.
    fn forward_key(&self, event: Event) {
        let (kind, key) = match event {
            Event::XinputKeyPress(key) => (KEY_PRESS_EVENT, key),
            Event::XinputKeyRelease(key) => (KEY_RELEASE_EVENT, key),
            _ => return,
        };
        let Some(parent) = KEYS_TO.with(|k| k.borrow().get(&key.event).copied()) else { return };
        let point = |v: i32| (v >> 16) as i16;
        let state = key.mods.effective as u16 | (key.group.effective as u16) << 13;
        let core = KeyPressEvent {
            response_type: kind,
            detail: key.detail as u8,
            sequence: 0,
            time: key.time,
            root: key.root,
            event: parent,
            child: x11rb::NONE,
            root_x: point(key.root_x),
            root_y: point(key.root_y),
            event_x: 0,
            event_y: 0,
            state: state.into(),
            same_screen: true,
        };
        let _ = self.conn.send_event(false, parent, EventMask::NO_EVENT, core);
        let _ = self.conn.flush();
    }
}

/// Chrome-style pages open: Chromium's X events then need its loop run often (`pump`).
pub(crate) fn live() -> usize {
    LIVE.with(Cell::get)
}

#[derive(Default)]
struct St {
    /// The GPUI window the container is in; the root while parked.
    parent: Window,
    mapped: bool,
    frame: R,
    shape: Option<Shape>,
    /// Chromium's window and the size it was given: it only exists once the browser does, and
    /// does not follow the container on its own.
    browser: Option<(Window, i32, i32)>,
    /// The page has the keyboard: Chromium keeps the keys its window gets.
    keyboard: bool,
    /// The input shapes the container had since X's events were last read, by that read's
    /// count: a press is read a pump turn late, after an overlay it hit may have closed.
    inputs: Vec<(u64, Vec<R>)>,
    /// The page's background as an X pixel (0xRRGGBB), the container's own background: X fills
    /// what a resize exposes with it until Chromium draws there.
    edge: u32,
}

pub(crate) struct Chrome {
    page: u64,
    x: Rc<X>,
    container: Window,
    st: RefCell<St>,
}

impl Chrome {
    pub(crate) fn track_popup(&self, _id: &str, _anchor: nd_webview::extensions::Anchor) {}

    pub(crate) fn untrack_popup(&self) {}

    pub(crate) fn new(page: u64) -> Result<Rc<Self>, String> {
        let x = x()?;
        let container = x.conn.generate_id().map_err(|e| format!("X11: {e}"))?;
        // The screen's own visual, not the parent's: a GPUI window can be 32-bit ARGB, and
        // Chromium's GL surface cannot be parented under one.
        let edge = crate::page::canvas(page) & 0xff_ffff;
        let aux =
            CreateWindowAux::new().background_pixel(edge).border_pixel(0).colormap(x.colormap).override_redirect(1);
        x.conn
            .create_window(x.depth, container, x.root, 0, 0, 800, 600, 0, WindowClass::INPUT_OUTPUT, x.visual, &aux)
            .map_err(|e| format!("X11: {e}"))?;
        x.conn.sync().map_err(|e| format!("X11: {e}"))?;
        LIVE.with(|l| l.set(l.get() + 1));
        let st = St { parent: x.root, edge, ..St::default() };
        Ok(Rc::new(Self { page, x: x.clone(), container, st: RefCell::new(st) }))
    }

    /// Creates the page's browser, windowed in the container.
    pub(crate) fn create(
        &self,
        mut client: Client,
        settings: &BrowserSettings,
        mut context: Option<RequestContext>,
    ) -> Result<(), String> {
        // Asynchronous: a windowed browser's creation waits on Chromium's loop, which only runs
        // once this returns. The browser arrives through `on_after_created`.
        let created = browser_host_create_browser(
            Some(&self.window_info()),
            Some(&mut client),
            Some(&CefString::from("")),
            Some(settings),
            None,
            context.as_mut(),
        );
        if created == 0 {
            return Err("Chromium could not create the browser".into());
        }
        Ok(())
    }

    /// This page is the popup a Chrome-style opener is about to create, in the container.
    pub(crate) fn expect_popup(&self, info: &mut WindowInfo) {
        *info = self.window_info();
    }

    pub(crate) fn browser_created(&self) {}

    /// Chrome style takes the page base background from the Views theme, dark grey under a dark
    /// system theme, where Chrome shows a page with no colours of its own on white, or on its dark
    /// canvas when the page asks for a dark scheme (`page::canvas`). Each theme change sets it
    /// again, and a windowed browser has no delegate to hear of one (macOS's `on_theme_changed`),
    /// so every placement puts the page's canvas back once the theme has moved it.
    fn canvas_base(&self) {
        let canvas = crate::page::canvas(self.page);
        let mut browser =
            crate::page::get(self.page).and_then(|p| p.host()).and_then(|h| cef::ImplBrowserHost::browser(&h));
        if let Some(view) = cef::browser_view_get_for_browser(browser.as_mut())
            && cef::ImplView::background_color(&view) != canvas
        {
            cef::ImplView::set_background_color(&view, canvas);
        }
    }

    pub(crate) fn browser_closed(&self) {}

    /// How Chromium creates the page's browser: windowed, in the container, Chrome style.
    fn window_info(&self) -> WindowInfo {
        WindowInfo {
            parent_window: u64::from(self.container) as _,
            bounds: cef::Rect { x: 0, y: 0, width: 800, height: 600 },
            runtime_style: RuntimeStyle::CHROME,
            ..WindowInfo::default()
        }
    }

    fn browser_window(&self) -> Option<Window> {
        let host = crate::page::get(self.page)?.host()?;
        u32::try_from(cef::ImplBrowserHost::window_handle(&host)).ok().filter(|w| *w != 0)
    }

    /// The page is drawn at `frame` of GPUI window `parent` with `shape`. Returns whether the
    /// container or Chromium's window changed size, so a snapshot taken before is stale.
    pub(crate) fn place(&self, parent: Window, frame: R, shape: Shape) -> bool {
        let conn = &self.x.conn;
        let mut st = self.st.borrow_mut();
        if st.parent != parent {
            let _ = conn.reparent_window(self.container, parent, frame.x as i16, frame.y as i16);
            st.parent = parent;
            st.frame = R::default();
            st.mapped = false;
        }
        let mut resized = st.frame.w != frame.w || st.frame.h != frame.h;
        // Read before the resize, while Chromium's window still shows the page at its old size.
        if resized
            && let Some(edge) = st.browser.and_then(|(window, w, h)| self.read_edge(window, w, h))
            && edge != st.edge
        {
            let _ =
                conn.change_window_attributes(self.container, &ChangeWindowAttributesAux::new().background_pixel(edge));
            st.edge = edge;
        }
        if st.frame != frame {
            let aux = ConfigureWindowAux::new()
                .x(frame.x)
                .y(frame.y)
                .width(frame.w.max(1) as u32)
                .height(frame.h.max(1) as u32)
                .stack_mode(StackMode::ABOVE);
            let _ = conn.configure_window(self.container, &aux);
            st.frame = frame;
        }
        let browser = self.browser_window().map(|w| (w, frame.w, frame.h));
        let mut seen = None;
        if let Some((window, w, h)) = browser
            && st.browser != browser
        {
            let aux = ConfigureWindowAux::new().x(0).y(0).width(w.max(1) as u32).height(h.max(1) as u32);
            let _ = conn.configure_window(window, &aux);
            if st.browser.is_none_or(|(old, ..)| old != window) {
                let keys = xinput::EventMask {
                    deviceid: xinput::Device::ALL_MASTER.into(),
                    mask: vec![xinput::XIEventMask::KEY_PRESS | xinput::XIEventMask::KEY_RELEASE],
                };
                let _ = conn.xinput_xi_select_events(window, &[keys]);
                PAGES.with(|p| p.borrow_mut().insert(window, self.page));
                seen = Some(window);
            }
            st.browser = browser;
            resized = true;
        }
        if st.shape.as_ref() != Some(&shape) {
            let read = READS.with(Cell::get);
            st.inputs.retain(|(r, _)| *r == read);
            if let Some(old) = st.shape.take() {
                st.inputs.push((read, old.input));
            }
            let rects = |rs: &[R]| -> Vec<Rectangle> {
                rs.iter()
                    .map(|r| Rectangle { x: r.x as i16, y: r.y as i16, width: r.w as u16, height: r.h as u16 })
                    .collect()
            };
            let whole = [R::new(0, 0, frame.w, frame.h)];
            for (kind, region) in [(SK::BOUNDING, &shape.bounding), (SK::INPUT, &shape.input)] {
                let region = if region.as_slice() == whole { None } else { Some(rects(region)) };
                let _ = match region {
                    None => conn.shape_mask(SO::SET, kind, self.container, 0, 0, x11rb::NONE),
                    Some(rs) => conn.shape_rectangles(SO::SET, kind, ClipOrdering::UNSORTED, self.container, 0, 0, &rs),
                };
            }
            st.shape = Some(shape);
        }
        if !st.mapped {
            let _ = conn.map_window(self.container);
            st.mapped = true;
        }
        drop(st);
        if let Some(window) = seen {
            self.hand_back_focus(window, parent);
        }
        self.canvas_base();
        self.route_keys();
        self.x.flush();
        resized
    }

    /// The page is not drawn this frame: out of sight, its place kept.
    pub(crate) fn park(&self) {
        let mut st = self.st.borrow_mut();
        if std::mem::take(&mut st.mapped) {
            let _ = self.x.conn.unmap_window(self.container);
            self.x.flush();
        }
    }

    /// Chromium takes X's input focus as it shows its window (or X reverts it from there to the
    /// GPUI window the page is in), behind the window manager's back. When that GPUI window is
    /// not the one the manager has active, the focus goes back to that one: otherwise the app's
    /// own activation of the window the manager still has focused would do nothing.
    fn hand_back_focus(&self, window: Window, parent: Window) {
        let conn = &self.x.conn;
        let focus = conn.get_input_focus().ok().and_then(|c| c.reply().ok()).map(|f| f.focus);
        if self.st.borrow().keyboard || !focus.is_some_and(|f| [window, self.container, parent].contains(&f)) {
            return;
        }
        let Some(atom) = conn.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok().and_then(|c| c.reply().ok()) else {
            return;
        };
        let active = conn
            .get_property(false, self.x.root, atom.atom, AtomEnum::WINDOW, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut v| v.next()))
            .filter(|w| *w != x11rb::NONE && *w != parent);
        if let Some(active) = active {
            let _ = conn.set_input_focus(InputFocus::PARENT, active, x11rb::CURRENT_TIME);
        }
    }

    /// The keyboard goes to the page, or with `false` back to the GPUI window it is in.
    pub(crate) fn focus(&self, focused: bool) {
        self.st.borrow_mut().keyboard = focused;
        self.route_keys();
        let st = self.st.borrow();
        let target = if focused { self.browser_window() } else { Some(st.parent).filter(|w| *w != self.x.root) };
        if let (true, Some(target)) = (st.mapped || !focused, target) {
            let _ = self.x.conn.set_input_focus(InputFocus::PARENT, target, x11rb::CURRENT_TIME);
            self.x.flush();
        }
    }

    /// Whether a press at `(x, y)` in the container reached the page: inside its input shape now
    /// and in each one it had since X's events were last read.
    fn took_press(&self, x: i32, y: i32) -> bool {
        let st = self.st.borrow();
        let read = READS.with(Cell::get);
        let inside = |rs: &[R]| rs.iter().any(|r| R::new(x, y, 1, 1).intersect(*r).is_some());
        st.shape.as_ref().is_none_or(|s| inside(&s.input))
            && st.inputs.iter().filter(|(r, _)| *r == read).all(|(_, rs)| inside(rs))
    }

    /// Whether the keys Chromium's window gets go on to the GPUI window instead of the page.
    pub(crate) fn forwards_keys(&self) -> bool {
        let Some((browser, ..)) = self.st.borrow().browser else { return false };
        KEYS_TO.with(|k| k.borrow().contains_key(&browser))
    }

    /// Keeps `KEYS_TO` in step with whether the page has the keyboard.
    fn route_keys(&self) {
        let st = self.st.borrow();
        let Some((browser, ..)) = st.browser else { return };
        KEYS_TO.with(|k| match st.keyboard || st.parent == self.x.root {
            true => k.borrow_mut().remove(&browser),
            false => k.borrow_mut().insert(browser, st.parent),
        });
    }

    /// The page's background, as GPUI's colour: what shows where Chromium has not drawn yet.
    pub(crate) fn edge(&self) -> u32 {
        self.st.borrow().edge
    }

    /// The commonest colour down a column of Chromium's `w` by `h` window, in from its right
    /// edge past a scrollbar: the page's own background, which its canvas colour is not when
    /// the page paints one.
    fn read_edge(&self, window: Window, w: i32, h: i32) -> Option<u32> {
        let (x, h) = (i16::try_from((w - 24).max(0)).ok()?, u16::try_from(h).ok().filter(|h| *h > 0)?);
        let reply = self.x.conn.get_image(ImageFormat::Z_PIXMAP, window, x, 0, 1, h, !0).ok()?.reply().ok()?;
        let mut counts: HashMap<u32, usize> = HashMap::new();
        for p in reply.data.as_chunks::<4>().0 {
            *counts.entry(u32::from_le_bytes(*p) & 0xff_ffff).or_default() += 1;
        }
        counts.into_iter().max_by_key(|(_, n)| *n).map(|(pixel, _)| pixel)
    }

    /// What the page shows now, as GPUI's BGRA, for the holes overlays cut into it.
    pub(crate) fn snapshot(&self) -> Option<(Vec<u8>, u32, u32)> {
        let frame = self.st.borrow().frame;
        let (w, h) = (u16::try_from(frame.w).ok()?, u16::try_from(frame.h).ok()?);
        let source = self.browser_window().unwrap_or(self.container);
        let reply = self.x.conn.get_image(ImageFormat::Z_PIXMAP, source, 0, 0, w, h, !0).ok()?.reply().ok()?;
        let mut data = reply.data;
        if data.len() != usize::from(w) * usize::from(h) * 4 {
            return None;
        }
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Some((data, u32::from(w), u32::from(h)))
    }

    /// The page closed: the container leaves the window for the root, unmapped, until
    /// Chromium's browser in it is gone ([`released`]).
    pub(crate) fn teardown(&self) {
        self.park();
        if let Some((browser, ..)) = self.st.borrow().browser {
            KEYS_TO.with(|k| k.borrow_mut().remove(&browser));
            PAGES.with(|p| p.borrow_mut().remove(&browser));
        }
        let _ = self.x.conn.reparent_window(self.container, self.x.root, 0, 0);
        self.x.flush();
        RELEASED.with(|r| r.borrow_mut().insert(self.page, self.container));
    }
}

/// Chromium maps page `page`'s DevTools window with no class or title. It takes the class of
/// the app window the page is in, so it groups with the app, and "<App> DevTools" as its title.
pub(crate) fn name_devtools(page: u64, window: Window) {
    let Some(chrome) = crate::page::get(page).and_then(|p| p.view.chrome()) else { return };
    let parent = chrome.st.borrow().parent;
    let x = &chrome.x;
    if parent == x.root {
        return;
    }
    let Some(class) = x
        .conn
        .get_property(false, parent, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.value)
        .filter(|v| !v.is_empty())
    else {
        return;
    };
    let name = class.split(|b| *b == 0).nth(1).unwrap_or_default();
    let app = String::from_utf8_lossy(name.rsplit(|b| *b == b'.').next().unwrap_or(name)).into_owned();
    let title = tr!("{app} DevTools", app = app);
    let utf8 = x.conn.intern_atom(false, b"UTF8_STRING").ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
    let net_name = x.conn.intern_atom(false, b"_NET_WM_NAME").ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
    let _ = x.conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, &class);
    let _ = x.conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes());
    if let (Some(utf8), Some(net_name)) = (utf8, net_name) {
        let _ = x.conn.change_property8(PropMode::REPLACE, window, net_name, utf8, title.as_bytes());
    }
    x.flush();
}

/// Page `id`'s browser is gone: its container goes too.
pub(crate) fn released(id: u64) {
    let Some(container) = RELEASED.with(|r| r.borrow_mut().remove(&id)) else { return };
    LIVE.with(|l| l.set(l.get().saturating_sub(1)));
    if let Ok(x) = x() {
        let _ = x.conn.destroy_window(container);
        x.flush();
    }
}
