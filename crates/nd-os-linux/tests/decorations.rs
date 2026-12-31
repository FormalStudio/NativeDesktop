//! Who draws a window's frame: what nd asks for, and what it draws for each answer, on
//! nd-gpui's test compositor and on an Xwayland. Needs a Vulkan driver that draws into `wl_shm`,
//! as Mesa's lavapipe does (`VK_DRIVER_FILES`).
#![cfg(target_os = "linux")]

#[path = "../../nd-gpui/tests/wayland/compositor.rs"]
#[allow(dead_code)]
mod compositor;
#[path = "../../nd-gpui/tests/x11/server.rs"]
mod server;

use std::cell::RefCell;
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use compositor::{Compositor, Decorates, Mode, Shell};
use nd_backend_gpui::{AppSender, GpuiBackend, OsHooks};
use nd_components::{scaffold, sheet_layout, sidebar, titlebar, toolbar};
use nd_gpui::gpui;
use nd_os_linux::LinuxHooks;
use nd_theme::{Preset, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SyntheticInput};
use nd_ui::{Titlebar, WindowId, WindowKind};
use wayland_protocols::xdg::shell::server::xdg_toplevel::State;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const SIZE: (u32, u32) = (640, 480);
/// No room for window controls.
const NONE: (f32, f32) = (0., 0.);
const CHILD: &str = "ND_DECORATIONS_TEST";

/// What a window's `header` is.
#[derive(Clone, Copy, Default)]
enum Shape {
    #[default]
    Toolbar,
    /// The toolbar of a page that is always there and shows only with the header.
    HiddenPage,
    /// A panel over the content with a title row of its own.
    Panel,
    /// The title row of a sidebar that folds away in a narrow window.
    Sidebar,
    /// A named sheet, without a title row of its own.
    SheetLayout,
}

struct Page {
    header: bool,
    shape: Shape,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let page = div().size_full().flex().flex_col();
        match self.shape {
            Shape::Toolbar => page.children(self.header.then(|| toolbar().title("Header"))).child("Content"),
            Shape::HiddenPage => {
                let tab = div().w_full().child(toolbar().title("Hidden"));
                page.child(if self.header { tab } else { tab.invisible() }).child("Content")
            }
            Shape::Panel => {
                page.children(self.header.then(|| panel("details").child(titlebar().title("Details")))).child("Content")
            }
            Shape::Sidebar => {
                let places = sidebar().width(px(220.)).child(titlebar().title("Places"));
                page.child(scaffold().sidebar(places).content(div().size_full()))
            }
            Shape::SheetLayout => page.child(sheet_layout("Sign In").child("Content")),
        }
    }
}

thread_local! {
    static PAGES: RefCell<Vec<(WindowId, Entity<Page>)>> = const { RefCell::new(Vec::new()) };
}

fn open(app: &mut App, options: WindowOptions, header: bool, shape: Shape) -> WindowId {
    let options = options.size(size(px(SIZE.0 as f32), px(SIZE.1 as f32)));
    let mut page = None;
    let window = app.open_window(options, |_, cx| page.insert(cx.new(|_| Page { header, shape })).clone());
    PAGES.with_borrow_mut(|pages| pages.push((window.id(), page.expect("built"))));
    window.id()
}

fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Runs `test` on a thread beside the app, in a process of its own.
fn run(open_first: impl FnOnce(&mut App) + 'static, test: impl FnOnce(&Driver) + Send + 'static) -> ! {
    run_with(LinuxHooks::new("nd-decorations"), open_first, test)
}

fn run_with(
    hooks: impl OsHooks + 'static,
    open_first: impl FnOnce(&mut App) + 'static,
    test: impl FnOnce(&Driver) + Send + 'static,
) -> ! {
    let started = move |sender: AppSender| {
        std::thread::spawn(move || {
            let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&Driver(sender)))).is_ok();
            // `exit` runs the graphics driver's exit handlers under the app's thread, which can crash.
            // SAFETY: it ends the process and nothing else.
            unsafe { libc::_exit(if passed { 0 } else { 101 }) };
        });
    };
    nd_backend_gpui::run_with(hooks, open_first, started);
    panic!("the application quit before the test was done");
}

/// Whether this is the test's own process; otherwise it has run there.
fn alone(name: &str, env: &[(&str, &str)]) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let output = Command::new(std::env::current_exe().expect("this test"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .envs(env.iter().copied())
        .output()
        .expect("the test's process");
    let text = [output.stdout, output.stderr].concat();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&text));
    false
}

/// The app, from the test's thread.
struct Driver(AppSender);

impl Driver {
    fn app<R: Send + 'static>(&self, f: impl FnOnce(&mut App) -> R + Send + 'static) -> R {
        let (sender, receiver) = mpsc::channel();
        self.0.send(Box::new(move |app| {
            let _ = sender.send(f(app));
        }));
        receiver.recv_timeout(Duration::from_secs(30)).expect("the app answers")
    }

    fn open(&self, options: WindowOptions, header: bool) {
        self.app(move |app| {
            open(app, options, header, Shape::default());
        });
    }

    /// Gives a window, counted in the order they opened, a header or takes it away.
    fn header(&self, window: usize, header: bool) {
        self.app(move |app| {
            let page = PAGES.with_borrow(|pages| pages[window].1.clone());
            page.update(app, |page, cx| {
                page.header = header;
                cx.notify();
            });
        });
    }

    /// The size a window's tree is laid out in.
    fn content(&self, window: usize) -> (u32, u32) {
        self.app(move |app| {
            let id = PAGES.with_borrow(|pages| pages[window].0);
            let size = app.window(id).expect("the window is open").viewport_size();
            (size.width as u32, size.height as u32)
        })
    }

    /// Presses and lets go of the left button in the first window.
    fn press(&self, x: f32, y: f32) {
        self.app(move |app| {
            let id = PAGES.with_borrow(|pages| pages[0].0);
            for phase in [PointerPhase::Down, PointerPhase::Up] {
                let at = nd_ui::Point { x, y };
                let press = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
                app.synthesize(id, &press).expect("posted");
            }
        });
    }

    /// The room a window's header leaves at each end for the window controls nd draws.
    fn insets(&self, window: usize) -> (f32, f32) {
        self.app(move |app| {
            let id = PAGES.with_borrow(|pages| pages[window].0);
            let insets = app.window(id).expect("the window is open").titlebar_insets();
            (insets.leading, insets.trailing)
        })
    }
}

/// Starts a compositor that decorates so, and the app on it with one window.
fn on(
    name: &str,
    decorates: Option<Decorates>,
    header: bool,
    test: impl FnOnce(&Compositor, &Driver, u32) + Send + 'static,
) {
    on_shape(name, decorates, header, Shape::default(), test);
}

fn on_shape(
    name: &str,
    decorates: Option<Decorates>,
    header: bool,
    shape: Shape,
    test: impl FnOnce(&Compositor, &Driver, u32) + Send + 'static,
) {
    on_hooks(name, decorates, header, shape, || LinuxHooks::new("nd-decorations"), test);
}

fn on_hooks<H: OsHooks + 'static>(
    name: &str,
    decorates: Option<Decorates>,
    header: bool,
    shape: Shape,
    hooks: impl FnOnce() -> H,
    test: impl FnOnce(&Compositor, &Driver, u32) + Send + 'static,
) {
    if !alone(name, &[]) {
        return;
    }
    let (compositor, socket) = Compositor::start(Shell { subsurfaces: true, viewports: true, decorates });
    let socket = std::os::fd::IntoRawFd::into_raw_fd(socket);
    // SAFETY: the process runs this one test, and nothing reads the environment beside it.
    unsafe {
        std::env::set_var("WAYLAND_SOCKET", socket.to_string());
        std::env::set_var("WAYLAND_DISPLAY", "the-socket-counts");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
        std::env::remove_var("DISPLAY");
    }
    let first = move |app: &mut App| {
        open(app, WindowOptions::main("main"), header, shape);
    };
    run_with(hooks(), first, move |driver| {
        until("the window opens", || compositor.toplevels().len() == 1);
        let window = compositor.toplevels()[0];
        until("the window draws", || compositor.surface(window).pictures > 0);
        test(&compositor, driver, window);
    });
}

fn asked(compositor: &Compositor, window: u32) -> Mode {
    *compositor.surface(window).asked.last().expect("the window asked")
}

fn dimensions(compositor: &Compositor, window: u32) -> (u32, u32) {
    compositor.surface(window).last.map_or((0, 0), |picture| (picture.width, picture.height))
}

/// Waits past the frames a change takes to draw.
fn settle(compositor: &Compositor, window: u32, driver: &Driver) {
    let mut seen = (compositor.surface(window).pictures, driver.insets(0));
    let mut since = Instant::now();
    until("the window rests", || {
        let now = (compositor.surface(window).pictures, driver.insets(0));
        if now != seen {
            (seen, since) = (now, Instant::now());
        }
        since.elapsed() > Duration::from_millis(300)
    });
}

#[test]
fn a_window_with_a_header_draws_its_own_frame() {
    on("a_window_with_a_header_draws_its_own_frame", Some(Decorates::AsAsked), true, |compositor, app, window| {
        until("the header makes room for the controls", || app.insets(0) != NONE);
        assert_eq!(asked(compositor, window), Mode::ClientSide);
        until("the shadow shows", || compositor.shown_children(window) == 8);
    });
}

#[test]
fn a_window_without_a_header_leaves_the_frame_to_the_compositor() {
    let name = "a_window_without_a_header_leaves_the_frame_to_the_compositor";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, window| {
        settle(compositor, window, app);
        assert_eq!(compositor.surface(window).asked, [Mode::ServerSide]);
        assert_eq!((app.insets(0), compositor.shown_children(window)), (NONE, 0));
    });
}

/// The compositor's title bar is there already, so the header has no controls and the window no frame.
#[test]
fn a_header_under_the_compositors_title_bar_has_no_controls() {
    let name = "a_header_under_the_compositors_title_bar_has_no_controls";
    on(name, Some(Decorates::Itself), true, |compositor, app, window| {
        settle(compositor, window, app);
        assert_eq!(asked(compositor, window), Mode::ClientSide);
        assert_eq!((app.insets(0), compositor.shown_children(window)), (NONE, 0));
        let picture = compositor.surface(window).last.expect("a picture");
        assert_eq!((picture.width, picture.height), SIZE);
        // It asks once, not again for each answer.
        let asks = compositor.surface(window).asked.len();
        app.header(0, true);
        settle(compositor, window, app);
        assert_eq!(compositor.surface(window).asked.len(), asks);
    });
}

#[test]
fn a_header_that_comes_and_goes_takes_the_frame_with_it() {
    let name = "a_header_that_comes_and_goes_takes_the_frame_with_it";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, window| {
        settle(compositor, window, app);
        app.header(0, true);
        until("the header makes room for the controls", || app.insets(0) != NONE);
        until("the shadow shows", || compositor.shown_children(window) == 8);
        app.header(0, false);
        until("the controls go", || app.insets(0) == NONE);
        until("the shadow goes", || compositor.shown_children(window) == 0);
        settle(compositor, window, app);
        assert_eq!(compositor.surface(window).asked, [Mode::ServerSide, Mode::ClientSide, Mode::ServerSide]);
    });
}

/// A frame of nd's own before the answer would stand under the compositor's title bar.
#[test]
fn a_window_keeps_its_frame_until_the_compositor_answers() {
    let name = "a_window_keeps_its_frame_until_the_compositor_answers";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, window| {
        settle(compositor, window, app);
        compositor.hold_answers(true);
        app.header(0, true);
        until("the window asks", || asked(compositor, window) == Mode::ClientSide);
        settle(compositor, window, app);
        app.header(0, true);
        settle(compositor, window, app);
        assert_eq!((app.insets(0), compositor.shown_children(window)), (NONE, 0));
        assert_eq!(compositor.surface(window).asked, [Mode::ServerSide, Mode::ClientSide]);
        compositor.hold_answers(false);
        until("the header makes room for the controls", || app.insets(0) != NONE);
    });
}

#[test]
fn a_maximized_or_fullscreen_window_asks_for_nothing_new() {
    let name = "a_maximized_or_fullscreen_window_asks_for_nothing_new";
    on(name, Some(Decorates::AsAsked), true, |compositor, app, window| {
        until("the shadow shows", || compositor.shown_children(window) == 8);
        let asks = compositor.surface(window).asked;
        let filled =
            |width| move || compositor.surface(window).last.is_some_and(|p| (p.width, p.height) == (width, 700));
        compositor.configure_state(window, 1000, 700, &[State::Maximized, State::Activated]);
        until("the window is maximized", filled(1000));
        until("the shadow goes", || compositor.shown_children(window) == 0);
        assert_ne!(app.insets(0), NONE, "a maximized window has its controls");
        compositor.configure_state(window, 1100, 700, &[State::Fullscreen, State::Activated]);
        until("the window is full screen", filled(1100));
        until("the controls go", || app.insets(0) == NONE);
        compositor.configure_state(window, 900, 700, &[State::Activated]);
        until("the window is back", filled(900));
        until("the shadow shows", || compositor.shown_children(window) == 8);
        assert_ne!(app.insets(0), NONE);
        assert_eq!(compositor.surface(window).asked, asks);
        // One that changes while it is full screen has the right frame after.
        compositor.configure_state(window, 1100, 700, &[State::Fullscreen, State::Activated]);
        until("the window is full screen", filled(1100));
        app.header(0, false);
        until("the window asks", || asked(compositor, window) == Mode::ServerSide);
        compositor.configure_state(window, 900, 700, &[State::Activated]);
        until("the window is back", filled(900));
        settle(compositor, window, app);
        assert_eq!((app.insets(0), compositor.shown_children(window)), (NONE, 0));
    });
}

#[test]
fn child_windows_ask_for_themselves() {
    on("child_windows_ask_for_themselves", Some(Decorates::AsAsked), false, |compositor, app, main| {
        let parent = app.app(|_| PAGES.with_borrow(|pages| pages[0].0));
        let kinds = [WindowKind::Floating { parent }, WindowKind::Settings, WindowKind::Sheet { parent }];
        for (at, (kind, header)) in kinds.into_iter().flat_map(|kind| [(kind, true), (kind, false)]).enumerate() {
            app.open(WindowOptions::main(format!("child-{at}")).kind(kind), header);
            until("the child opens", || compositor.toplevels().len() == at + 2);
            let child = *compositor.toplevels().last().expect("the child");
            until("the child draws", || compositor.surface(child).pictures > 0);
            let wanted = if header { Mode::ClientSide } else { Mode::ServerSide };
            until("the child asks for its frame", || asked(compositor, child) == wanted);
            until("the child has its controls", || (app.insets(at + 1) != NONE) == header);
        }
        assert_eq!(compositor.surface(main).asked, [Mode::ServerSide]);
    });
}

/// The sheet's name is in nd's header, or in the sheet where the compositor keeps its own frame.
#[test]
fn a_named_sheet_shows_its_name_once() {
    let name = "a_named_sheet_shows_its_name_once";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, _| named_sheet(compositor, app, true));
}

#[test]
fn a_named_sheet_in_the_compositors_frame_shows_its_name_once() {
    let name = "a_named_sheet_in_the_compositors_frame_shows_its_name_once";
    on(name, Some(Decorates::Itself), false, |compositor, app, _| named_sheet(compositor, app, false));
}

fn named_sheet(compositor: &Compositor, app: &Driver, in_header: bool) {
    let sheet = app.app(|app| {
        let parent = PAGES.with_borrow(|pages| pages[0].0);
        open(app, WindowOptions::main("sheet").kind(WindowKind::Sheet { parent }), false, Shape::SheetLayout)
    });
    until("the sheet opens", || compositor.toplevels().len() == 2);
    let window = compositor.toplevels()[1];
    until("the sheet draws", || compositor.surface(window).pictures > 0);
    until("the sheet asks for nd's frame", || asked(compositor, window) == Mode::ClientSide);
    settle(compositor, window, app);
    // The root itself carries the window's title.
    let shown = app.app(move |app| format!("{:?}", app.semantic_window(sheet).expect("the sheet").root.children));
    assert_eq!(!shown.contains("Sign In"), in_header, "{shown}");
}

/// The app says at once that it draws the title row, so the window opens that way.
#[test]
fn a_custom_title_bar_asks_from_the_start() {
    let name = "a_custom_title_bar_asks_from_the_start";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, _| {
        app.open(WindowOptions::main("custom").titlebar(Titlebar::Custom), false);
        until("it opens", || compositor.toplevels().len() == 2);
        let custom = compositor.toplevels()[1];
        until("it draws", || compositor.surface(custom).pictures > 0);
        assert_eq!(compositor.surface(custom).asked, [Mode::ClientSide]);
    });
}

#[test]
fn a_popup_asks_for_no_frame() {
    on("a_popup_asks_for_no_frame", Some(Decorates::AsAsked), false, |compositor, app, _| {
        let popup = WindowOptions::main("flyout").kind(WindowKind::Popup);
        for (at, options) in [popup.clone(), popup.titlebar(Titlebar::Custom)].into_iter().enumerate() {
            app.open(options, at == 0);
            until("it opens", || compositor.toplevels().len() == at + 2);
            let popup = compositor.toplevels()[at + 1];
            until("it draws", || compositor.surface(popup).pictures > 0);
            settle(compositor, popup, app);
            assert_eq!(compositor.surface(popup).asked, []);
            assert_eq!((app.insets(at + 1), compositor.shown_children(popup)), (NONE, 0));
        }
    });
}

/// It stays in the tree of a tab that is not the one shown.
#[test]
fn a_header_that_does_not_show_is_none() {
    let name = "a_header_that_does_not_show_is_none";
    on_shape(name, Some(Decorates::AsAsked), true, Shape::HiddenPage, |compositor, app, window| {
        until("the shadow shows", || compositor.shown_children(window) == 8);
        for header in [false, true] {
            app.header(0, header);
            until("the shadow follows", || compositor.shown_children(window) == if header { 8 } else { 0 });
            settle(compositor, window, app);
            assert_eq!(asked(compositor, window), if header { Mode::ClientSide } else { Mode::ServerSide });
        }
    });
}

#[test]
fn a_panels_title_row_is_not_the_windows() {
    let name = "a_panels_title_row_is_not_the_windows";
    on_shape(name, Some(Decorates::AsAsked), false, Shape::Panel, |compositor, app, window| {
        settle(compositor, window, app);
        app.header(0, true);
        settle(compositor, window, app);
        assert_eq!(compositor.surface(window).asked, [Mode::ServerSide]);
    });
}

#[test]
fn a_sidebar_that_folds_away_takes_its_title_row_with_it() {
    let name = "a_sidebar_that_folds_away_takes_its_title_row_with_it";
    on_shape(name, Some(Decorates::AsAsked), true, Shape::Sidebar, |compositor, app, window| {
        for (width, wanted) in [(900, Mode::ClientSide), (390, Mode::ServerSide), (900, Mode::ClientSide)] {
            compositor.configure_state(window, width, 600, &[State::Activated]);
            until("the window has its size", || dimensions(compositor, window) == (width as u32, 600));
            settle(compositor, window, app);
            assert_eq!(asked(compositor, window), wanted, "{width} wide: {:?}", compositor.surface(window).asked);
        }
    });
}

/// A title bar of nd's own before the answer is lost to the size that comes with it.
#[test]
fn a_window_keeps_its_size_through_a_change_of_frame() {
    let name = "a_window_keeps_its_size_through_a_change_of_frame";
    on(name, Some(Decorates::AsAsked), true, |compositor, app, window| {
        until("the shadow shows", || compositor.shown_children(window) == 8);
        compositor.configure_state(window, 790, 560, &[State::Activated]);
        until("the window has its size", || dimensions(compositor, window) == (790, 560));
        settle(compositor, window, app);
        for header in [false, true, false, true, false] {
            app.header(0, header);
            until("the frame follows", || compositor.shown_children(window) == if header { 8 } else { 0 });
            settle(compositor, window, app);
            assert_eq!(dimensions(compositor, window), (790, 560));
        }
        assert_eq!(compositor.surface(window).asked.len(), 7);
    });
}

/// A window at 790x560 that has just lost its header.
fn headless(compositor: &Compositor, app: &Driver, window: u32) {
    until("the shadow shows", || compositor.shown_children(window) == 8);
    compositor.configure_state(window, 790, 560, &[State::Activated]);
    until("the window has its size", || dimensions(compositor, window) == (790, 560));
    settle(compositor, window, app);
    app.header(0, false);
    until("the window asks", || asked(compositor, window) == Mode::ServerSide);
}

/// From every frame, with a header that comes or goes: the answer names the mode the window has, the
/// other one or none, and the configure comes with it or later.
#[test]
fn only_a_configure_changes_the_frame() {
    let name = "only_a_configure_changes_the_frame";
    on(name, Some(Decorates::AsAsked), true, |compositor, app, window| {
        compositor.hold_answers(true);
        let look = || (app.content(0), dimensions(compositor, window), compositor.shown_children(window));
        let configure = |size: (u32, u32)| {
            let acked = compositor.surface(window).acked;
            compositor.configure_state(window, size.0 as i32, size.1 as i32, &[State::Activated]);
            until("the window takes the configure", || compositor.surface(window).acked != acked);
            settle(compositor, window, app);
        };
        let check = |mode: Mode, header: bool, step: &str| {
            let client = mode == Mode::ClientSide;
            let height = if client && !header { 607 } else { 560 };
            assert_eq!(look(), ((790, 560), (790, height), if client { 8 } else { 0 }), "{step}");
            assert_eq!(app.insets(0) != NONE, client && header, "{step}");
        };
        let toggle = |header: bool| {
            let asks = compositor.surface(window).asked.len();
            app.header(0, header);
            until("the window asks", || compositor.surface(window).asked.len() > asks);
            settle(compositor, window, app);
        };
        until("the shadow shows", || compositor.shown_children(window) == 8);
        configure((790, 560));
        let (client, server) = (Mode::ClientSide, Mode::ServerSide);
        for (had, header) in [(client, true), (client, false), (server, true), (server, false)] {
            for (named, late) in [None, Some(client), Some(server)].into_iter().flat_map(|m| [(m, false), (m, true)]) {
                let step = format!("{had:?}, header {header} goes over, named {named:?}, late {late}");
                compositor.name_mode(window, had);
                configure(dimensions(compositor, window));
                check(had, header, &step);
                let before = look();
                toggle(!header);
                assert_eq!(look(), before, "{step}: asked");
                if let Some(mode) = named {
                    compositor.name_mode(window, mode);
                }
                if late {
                    settle(compositor, window, app);
                    assert_eq!(look(), before, "{step}: named");
                }
                configure(before.1);
                check(named.unwrap_or(had), !header, &step);
                toggle(header);
            }
            compositor.name_mode(window, server);
            configure(dimensions(compositor, window));
            toggle(!header);
        }
    });
}

/// One sent before the compositor heard the request looks like its answer.
#[test]
fn a_configure_from_before_the_request_costs_no_size() {
    let name = "a_configure_from_before_the_request_costs_no_size";
    on(name, Some(Decorates::AsAsked), true, |compositor, app, window| {
        compositor.hold_answers(true);
        headless(compositor, app, window);
        compositor.configure_state(window, 790, 560, &[State::Activated]);
        until("nd's title bar comes on top", || dimensions(compositor, window) == (790, 607));
        compositor.hold_answers(false);
        until("the frame goes", || compositor.shown_children(window) == 0);
        settle(compositor, window, app);
        assert_eq!((app.content(0), dimensions(compositor, window)), ((790, 560), (790, 560)));
    });
}

#[test]
fn a_resize_ends_what_a_size_meant_before_the_frame_changed() {
    let name = "a_resize_ends_what_a_size_meant_before_the_frame_changed";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, window| {
        settle(compositor, window, app);
        let configure = |mode: Option<Mode>, size: (i32, i32), states: &[State]| {
            let acked = compositor.surface(window).acked;
            compositor.configure_burst(window, &[(mode, size.0, size.1, states)]);
            until("the window takes the configure", || compositor.surface(window).acked != acked);
            settle(compositor, window, app);
            (app.content(0), dimensions(compositor, window))
        };
        for resizes in [&[State::Activated, State::Resizing][..], &[State::Activated]] {
            let titled = configure(Some(Mode::ClientSide), (790, 560), &[State::Activated]);
            assert_eq!(titled, ((790, 560), (790, 607)));
            let bare = configure(Some(Mode::ServerSide), (790, 607), &[State::Activated]);
            assert_eq!(bare, ((790, 560), (790, 560)));
            assert_eq!(configure(None, (900, 650), resizes), ((900, 650), (900, 650)));
            assert_eq!(configure(None, (900, 650), &[State::Activated]), ((900, 650), (900, 650)));
            assert_eq!(configure(None, (790, 607), &[State::Activated]), ((790, 607), (790, 607)));
        }
    });
}

/// Keeps what the window hears of each configure, and the decorations it last drew with.
#[derive(Clone, Default)]
struct Watch {
    heard: Arc<Mutex<Vec<gpui::Configure>>>,
    drawn: Arc<Mutex<Option<gpui::Decorations>>>,
}

impl OsHooks for Watch {
    fn titlebar_insets(&self, _: WindowId, window: &gpui::Window) -> Option<nd_ui::TitlebarInsets> {
        *self.drawn.lock().expect("drawn") = Some(window.window_decorations());
        Some(nd_ui::TitlebarInsets::default())
    }

    fn window_opened(&self, _: WindowId, window: &mut gpui::Window, _: &mut gpui::App) {
        let heard = self.heard.clone();
        window.on_configure(move |configure| heard.lock().expect("heard").push(configure));
    }
}

#[test]
fn a_configure_is_told_with_the_mode_a_held_one_named() {
    let name = "a_configure_is_told_with_the_mode_a_held_one_named";
    let watch = Watch::default();
    let hooks = watch.clone();
    on_hooks(
        name,
        Some(Decorates::AsAsked),
        false,
        Shape::Toolbar,
        move || hooks,
        move |compositor, app, window| {
            settle(compositor, window, app);
            watch.heard.lock().expect("heard").clear();
            let resizing = [State::Resizing, State::Activated];
            compositor.configure_burst(
                window,
                &[
                    (None, 810, 560, &resizing),
                    (Some(Mode::ClientSide), 820, 560, &resizing),
                    (None, 830, 560, &[State::Activated]),
                ],
            );
            until("the window hears all three", || watch.heard.lock().expect("heard").len() == 3);
            settle(compositor, window, app);
            let heard = watch.heard.lock().expect("heard");
            let client = |d: &gpui::Decorations| matches!(d, gpui::Decorations::Client { .. });
            assert_eq!(heard.iter().map(|c| client(&c.decorations)).collect::<Vec<_>>(), [false, true, true]);
            assert_eq!(compositor.surface(window).acked, Some(heard[2].serial));
            assert_eq!(*watch.drawn.lock().expect("drawn"), Some(heard[2].decorations));
        },
    );
}

#[test]
fn a_tiled_window_keeps_its_size_when_the_frame_changes() {
    let name = "a_tiled_window_keeps_its_size_when_the_frame_changes";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, window| {
        settle(compositor, window, app);
        compositor.name_mode(window, Mode::ClientSide);
        compositor.configure_state(window, 790, 560, &[State::Activated]);
        until("nd's title bar comes on top", || dimensions(compositor, window) == (790, 607));
        let tiled = [State::TiledLeft, State::Activated];
        compositor.configure_state(window, 1000, 700, &tiled);
        until("the window is tiled", || dimensions(compositor, window) == (1000, 700));
        settle(compositor, window, app);
        assert_eq!(app.content(0), (1000, 653));
        compositor.name_mode(window, Mode::ServerSide);
        compositor.configure_state(window, 1000, 700, &tiled);
        until("the title bar goes", || app.content(0) == (1000, 700));
        settle(compositor, window, app);
        assert_eq!(dimensions(compositor, window), (1000, 700));
        compositor.configure_state(window, 790, 607, &[State::Activated]);
        until("the window floats", || dimensions(compositor, window) == (790, 560));
        settle(compositor, window, app);
        assert_eq!((app.content(0), dimensions(compositor, window)), ((790, 560), (790, 560)));
    });
}

#[test]
fn a_mode_costs_a_sized_window_nothing() {
    let name = "a_mode_costs_a_sized_window_nothing";
    on(name, Some(Decorates::AsAsked), true, |compositor, app, window| {
        until("the shadow shows", || compositor.shown_children(window) == 8);
        let asks = compositor.surface(window).asked;
        let configure = |size: (i32, i32), states: &[State]| {
            let acked = compositor.surface(window).acked;
            compositor.configure_state(window, size.0, size.1, states);
            until("the window takes the configure", || compositor.surface(window).acked != acked);
            settle(compositor, window, app);
        };
        configure((790, 560), &[State::Activated]);
        for state in [State::Maximized, State::TiledLeft] {
            configure((1000, 700), &[state, State::Activated]);
            for mode in [Mode::ServerSide, Mode::ClientSide] {
                compositor.name_mode(window, mode);
                configure((1000, 700), &[state, State::Activated]);
                assert_eq!((app.content(0), dimensions(compositor, window)), ((1000, 700), (1000, 700)));
                assert_eq!(app.insets(0) != NONE, mode == Mode::ClientSide);
            }
            configure((790, 560), &[State::Activated]);
            assert_eq!((app.content(0), compositor.shown_children(window)), ((790, 560), 8));
        }
        assert_eq!(compositor.surface(window).asked, asks);
    });
}

#[test]
fn a_look_and_an_open_panel_leave_every_frame() {
    let name = "a_look_and_an_open_panel_leave_every_frame";
    on_shape(name, Some(Decorates::AsAsked), false, Shape::Panel, |compositor, app, window| {
        app.header(0, true);
        let parent = app.app(|_| PAGES.with_borrow(|pages| pages[0].0));
        app.open(WindowOptions::main("sheet").kind(WindowKind::Sheet { parent }), true);
        app.open(WindowOptions::main("other"), true);
        until("the others open", || compositor.toplevels().len() == 3);
        let others = &compositor.toplevels()[1..];
        until("they have their shadows", || others.iter().all(|&other| compositor.shown_children(other) == 8));
        for preset in [Preset::Fluent, Preset::MacOs, Preset::Plain, Preset::Adwaita] {
            app.app(move |app| {
                app.backend_as::<GpuiBackend>().expect("the backend").set_theme(ThemeRegistry::new(preset));
                app.remeasure();
                app.refresh_windows();
            });
            settle(compositor, window, app);
            assert_eq!(compositor.surface(window).asked, [Mode::ServerSide], "{preset:?}");
            for (at, &other) in others.iter().enumerate() {
                settle(compositor, other, app);
                assert_eq!(compositor.surface(other).asked, [Mode::ServerSide, Mode::ClientSide], "{preset:?}");
                assert_eq!((app.content(at + 1), compositor.shown_children(other)), (SIZE, 8), "{preset:?}");
                assert_ne!(app.insets(at + 1), NONE, "{preset:?}");
            }
        }
    });
}

/// Opens every window without a title bar, as this kind.
struct Unframed(fn() -> gpui::WindowKind);

impl OsHooks for Unframed {
    fn window_options(&self, _: WindowId, options: &mut gpui::WindowOptions) {
        options.kind = self.0();
        options.titlebar = None;
    }
}

#[test]
fn a_window_without_a_title_bar_asks_for_no_frame() {
    let name = "a_window_without_a_title_bar_asks_for_no_frame";
    let hooks = || Unframed(|| gpui::WindowKind::Dialog);
    on_hooks(name, Some(Decorates::AsAsked), false, Shape::default(), hooks, |compositor, app, window| {
        settle(compositor, window, app);
        assert_eq!(compositor.surface(window).asked, []);
    });
}

/// On labwc, which has layers and names its own mode for a window that asks.
#[test]
fn real_layer_surface_asks_for_no_frame() {
    if std::env::var_os(CHILD).is_none() {
        let labwc = ndshell::labwc::Labwc::start().expect("a headless labwc");
        let mut command = labwc.command(std::env::current_exe().expect("this test"));
        command.args(["real_layer_surface_asks_for_no_frame", "--exact", "--nocapture"]);
        let output = command.env(CHILD, "1").env("WAYLAND_DEBUG", "client").output().expect("the test's process");
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        assert!(log.contains(".get_layer_surface(") && log.contains(".attach(wl_buffer"), "{log}");
        assert!(!log.contains(".get_toplevel_decoration(") && !log.contains(".set_mode("), "{log}");
        return;
    }
    let first = |app: &mut App| {
        open(app, WindowOptions::main("layer"), true, Shape::default());
    };
    run_with(Unframed(|| gpui::WindowKind::LayerShell(Default::default())), first, |app| {
        std::thread::sleep(Duration::from_secs(1));
        app.header(0, false);
        std::thread::sleep(Duration::from_millis(500));
    });
}

/// The compositor's mode is part of the configure after it.
#[test]
fn a_mode_waits_for_its_configure() {
    let name = "a_mode_waits_for_its_configure";
    on(name, Some(Decorates::AsAsked), false, |compositor, app, window| {
        settle(compositor, window, app);
        compositor.hold_answers(true);
        app.header(0, true);
        until("the window asks", || asked(compositor, window) == Mode::ClientSide);
        settle(compositor, window, app);
        let acked = compositor.surface(window).acked;
        compositor.name_mode(window, Mode::ClientSide);
        std::thread::sleep(Duration::from_millis(200));
        app.header(0, true);
        settle(compositor, window, app);
        assert_eq!(compositor.surface(window).acked, acked);
        assert_eq!((app.insets(0), compositor.shown_children(window)), (NONE, 0));
        compositor.configure_state(window, 640, 480, &[State::Activated]);
        until("the header makes room for the controls", || app.insets(0) != NONE);
        until("the shadow shows", || compositor.shown_children(window) == 8);
    });
}

/// GNOME's: without xdg-decoration every window draws its frame, with nd's title bar where the
/// app has no header.
#[test]
fn a_compositor_without_decorations_leaves_every_frame_to_nd() {
    let name = "a_compositor_without_decorations_leaves_every_frame_to_nd";
    on(name, None, false, |compositor, app, window| {
        until("the shadow shows", || compositor.shown_children(window) == 8);
        app.header(0, true);
        until("the header makes room for the controls", || app.insets(0) != NONE);
        assert_eq!(compositor.shown_children(window), 8);
        settle(compositor, window, app);
        assert_eq!(dimensions(compositor, window), SIZE);
        assert!(compositor.surface(window).asked.is_empty());
    });
}

/// What a window manager says of itself, and what windows ask of it.
struct Manager {
    x: RustConnection,
    root: u32,
}

impl Manager {
    /// `client_frames`: windows may draw their own.
    fn new(client_frames: bool) -> Self {
        let (x, screen) = x11rb::connect(None).expect("an X server");
        let root = x.setup().roots[screen].root;
        let own = x.generate_id().unwrap();
        x.create_window(0, own, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
        // What windows ask of a window manager comes to those who watch the root.
        let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
        x.change_window_attributes(root, &watch).unwrap();
        let manager = Self { x, root };
        let check = manager.atom("_NET_SUPPORTING_WM_CHECK");
        manager.x.change_property32(PropMode::REPLACE, root, check, AtomEnum::WINDOW, &[own]).unwrap();
        let mut supported = vec![check];
        supported.extend(client_frames.then(|| manager.atom("_GTK_FRAME_EXTENTS")));
        let list = manager.atom("_NET_SUPPORTED");
        manager.x.change_property32(PropMode::REPLACE, root, list, AtomEnum::ATOM, &supported).unwrap();
        manager.x.sync().unwrap();
        manager
    }

    fn atom(&self, name: &str) -> u32 {
        self.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
    }

    /// The edges windows asked to be resized by since the last call, as `_NET_WM_MOVERESIZE` numbers
    /// them clockwise from the top left.
    fn resizes(&self) -> Vec<u32> {
        let kind = self.atom("_NET_WM_MOVERESIZE");
        let events = std::iter::from_fn(|| self.x.poll_for_event().unwrap());
        events
            .filter_map(|event| match event {
                Event::ClientMessage(e) if e.type_ == kind => Some(e.data.as_data32()[2]),
                _ => None,
            })
            .collect()
    }

    /// Whether the app's window asks for a title bar in its Motif hints.
    fn title_bar(&self) -> Option<bool> {
        let hints = self.atom("_MOTIF_WM_HINTS");
        self.x.query_tree(self.root).unwrap().reply().unwrap().children.into_iter().find_map(|window| {
            let reply = self.x.get_property(false, window, hints, AtomEnum::ANY, 0, 5).unwrap().reply().ok()?;
            let hints: Vec<u32> = reply.value32()?.collect();
            // The flags say that the third field, the decorations, counts.
            (hints.len() == 5 && hints[0] & 2 != 0).then(|| hints[2] != 0)
        })
    }
}

fn on_x11(name: &str, client_frames: bool, test: impl FnOnce(&Manager, &Driver) + Send + 'static) {
    let server = std::env::var_os(CHILD).is_none().then(server::Server::start);
    let display = server.as_ref().map_or("", |server| server.display.as_str());
    if !alone(name, &[("DISPLAY", display)]) {
        return;
    }
    // SAFETY: the process runs this one test, and nothing reads the environment beside it.
    unsafe {
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    }
    let manager = Manager::new(client_frames);
    let first = |app: &mut App| {
        open(app, WindowOptions::main("main"), false, Shape::default());
    };
    run(first, move |driver| {
        until("the window opens", || manager.title_bar().is_some());
        test(&manager, driver);
    });
}

#[test]
fn an_x11_header_drops_the_title_bar() {
    on_x11("an_x11_header_drops_the_title_bar", true, |manager, app| {
        until("the window has a title bar", || manager.title_bar() == Some(true));
        assert_eq!(app.insets(0), NONE);
        app.header(0, true);
        until("the title bar goes", || manager.title_bar() == Some(false));
        until("the header makes room for the controls", || app.insets(0) != NONE);
        app.header(0, false);
        until("the title bar is back", || manager.title_bar() == Some(true));
        until("the controls go", || app.insets(0) == NONE);
    });
}

/// The window manager's borders go with its title bar, so the window's own edges resize it.
#[test]
fn an_x11_window_without_a_title_bar_resizes_by_its_edges() {
    on_x11("an_x11_window_without_a_title_bar_resizes_by_its_edges", true, |manager, app| {
        let (width, height) = (SIZE.0 as f32, SIZE.1 as f32);
        app.press(0., height / 2.);
        std::thread::sleep(Duration::from_millis(500));
        assert!(manager.resizes().is_empty(), "the window manager has the edges");
        app.header(0, true);
        until("the header makes room for the controls", || app.insets(0) != NONE);
        app.press(width / 2., height / 2.);
        for (x, y, edge) in [(0., height / 2., 7), (width - 1., height / 2., 3), (width - 1., height - 1., 4)] {
            let mut asked = Vec::new();
            // A press before the first frame with the edges finds none.
            until("the window asks to be resized", || {
                app.press(x, y);
                std::thread::sleep(Duration::from_millis(100));
                asked = manager.resizes();
                !asked.is_empty()
            });
            assert!(asked.iter().all(|&asked| asked == edge), "a press at {x}, {y}: {asked:?}");
        }
    });
}

/// A window manager that takes no client frames keeps its title bar, and the header has no controls.
#[test]
fn an_x11_header_under_a_title_bar_has_no_controls() {
    on_x11("an_x11_header_under_a_title_bar_has_no_controls", false, |manager, app| {
        app.header(0, true);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!((manager.title_bar(), app.insets(0)), (Some(true), NONE));
    });
}
