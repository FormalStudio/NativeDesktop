//! Tier 3 on Linux: `examples/hello` on the GPUI backend with `LinuxHooks`, in a private headless
//! Hyprland per test (`ndshell::hyprland`), driven by the virtual pointer and keyboard and read
//! back through output capture and hello's `ND_DIAG_WINDOW` lines. Each test owns its compositor,
//! seat and cursor, so they run in parallel and never touch the user's session. Needs a built
//! hello next to this test binary (`cargo build -p hello`) or `ND_HELLO_BIN`. `ND_GATE_OUT=<dir>`
//! keeps BMPs of the resize gate's idle and mid-drag frames and of any frame that fails.
//!
//! The resize gate (ARCHITECTURE.md 5.2, Linux leg): `ND_DEBUG_EXPOSE=1` paints magenta behind
//! hello's tree; the virtual pointer drags the right and then the bottom border, so
//! Hyprland runs its own interactive resize and sends a configure per motion; every frame the
//! output presents is captured. Inside the green border no frame may show magenta (content laid
//! out late) or the blue compositor background (a buffer that lags the window). A control run
//! that lays the content out 300 ms late must show magenta, which proves the detector works.

#![cfg(target_os = "linux")]

mod common;

mod gate_m2 {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use ndshell::hyprland::{Client, Hyprland, Options};
    use ndshell::wayland::{Modifier, VirtualInput, keys, screenshot};

    use crate::common::probe::Probe;
    use crate::common::resize::{Recording, analyze, edge_drags, gate_out, phase, record, set_phase};

    /// What hello reports under Hyprland: server-side, no minimize, nothing drawn, no insets.
    pub const HYPRLAND_CHROME: &str =
        "decorations=server controls=none caps=maximize,fullscreen fullscreen=false insets=0,0";

    /// `examples/hello`, built into the same target dir as this test (`target/debug/deps/..`).
    pub fn hello_bin() -> PathBuf {
        if let Some(bin) = std::env::var_os("ND_HELLO_BIN") {
            return bin.into();
        }
        let exe = std::env::current_exe().unwrap();
        let bin = exe.parent().and_then(|deps| deps.parent()).unwrap().join("hello");
        assert!(bin.exists(), "build hello first (cargo build -p hello) or set ND_HELLO_BIN; looked at {bin:?}");
        bin
    }

    /// hello launched, drawn and mapped.
    fn ready(hyprland: &Hyprland, env: &[(&str, &str)]) -> (Probe, Client) {
        Probe::ready(hyprland, hello_bin(), env, HYPRLAND_CHROME)
    }

    fn start() -> Hyprland {
        Hyprland::start(Options::default()).unwrap_or_else(|e| panic!("headless Hyprland: {e}"))
    }

    #[test]
    fn real_resize_drag() {
        let hyprland = start();
        let (probe, client) = ready(&hyprland, &[("ND_DEBUG_EXPOSE", "1")]);
        let mut input = VirtualInput::connect(&hyprland).unwrap();
        let recording = Arc::new(Mutex::new(Recording::default()));
        if let Some(out) = gate_out() {
            let mut r = recording.lock().unwrap();
            r.keep = vec![("idle", 0, out.join("idle.bmp")), ("drag", 20, out.join("mid-drag.bmp"))];
            r.offending = Some(out.clone());
        }
        let capture = record(&hyprland, recording.clone());
        set_phase(&recording, Some("idle"));
        input.move_to(5., 5.);
        input.sync().unwrap();
        std::thread::sleep(Duration::from_millis(150));

        set_phase(&recording, Some("drag"));
        edge_drags(&mut input, &client, 240.);
        set_phase(&recording, None);
        let after = hyprland.wait_for_client(probe.child.id(), Duration::from_secs(1)).unwrap();
        let count = capture.stop().unwrap();

        let layouts = probe.lines.lock().unwrap().iter().filter(|l| l.starts_with("nd: viewport")).count();
        println!("hello laid out {layouts} sizes");
        let idle = phase(&recording, "idle");
        let frames = phase(&recording, "drag");
        let mut sizes: Vec<(u32, u32)> = frames.iter().map(|f| f.size).collect();
        sizes.sort_unstable();
        sizes.dedup();
        let magenta = frames.iter().filter(|f| f.magenta > 0).count();
        let background = frames.iter().filter(|f| f.background > 0).count();
        println!(
            "{count} frames captured; drag: {} frames, {} sizes, {magenta} with magenta, {background} with background; \
             window {:?} -> {:?}",
            frames.len(),
            sizes.len(),
            client.size,
            after.size
        );
        assert!(!idle.is_empty() && idle.iter().all(|f| f.magenta == 0), "idle frames: {idle:?}");
        assert!(
            after.size.0 >= client.size.0 + 200 && after.size.1 >= client.size.1 + 120,
            "the border drags resized the window: {:?} -> {:?}",
            client.size,
            after.size
        );
        assert!(frames.len() >= 30 && sizes.len() >= 10, "{} frames at {} sizes", frames.len(), sizes.len());
        assert_eq!(magenta, 0, "content reaches the window edge in every presented frame");
        assert_eq!(background, 0, "the buffer covers the window in every presented frame");
        assert!(
            probe.last("nd: viewport").is_some_and(|l| l.ends_with(&format!("{}x{}", after.size.0, after.size.1))),
            "hello laid out at the final size: {:?} vs {:?}",
            probe.last("nd: viewport"),
            after.size
        );
        drop(probe);

        // Control: content laid out 300 ms late must be caught.
        let (control, client) = ready(&hyprland, &[("ND_DEBUG_EXPOSE", "1"), ("ND_DEBUG_DEFER_LIVE_LAYOUT", "1")]);
        let recording = Arc::new(Mutex::new(Recording::default()));
        if let Some(out) = gate_out() {
            recording.lock().unwrap().keep = vec![("control", 20, out.join("control.bmp"))];
        }
        let capture = record(&hyprland, recording.clone());
        set_phase(&recording, Some("control"));
        edge_drags(&mut input, &client, 160.);
        capture.stop().unwrap();
        let frames = phase(&recording, "control");
        let magenta = frames.iter().filter(|f| f.magenta > 0).count();
        println!("control: {magenta} of {} frames show the window background", frames.len());
        assert!(magenta > 0, "the detector sees late layout ({} frames)", frames.len());
        drop(control);
        println!("ND_M2_LINUX_RESIZE_GATE_OK");
    }

    /// How many sizes hello lays out while the borders are dragged, with `ND_DEBUG_SWAPCHAIN`
    /// making every swapchain reconfigure cost like a weak GPU's. The compositor repaints per
    /// pointer step whatever the client does, so the output's frames cannot show the lag; the
    /// client's own layouts can.
    fn weak_gpu_drag(hyprland: &Hyprland, swapchain: &str) -> usize {
        let (probe, client) = ready(hyprland, &[("ND_DEBUG_EXPOSE", "1"), ("ND_DEBUG_SWAPCHAIN", swapchain)]);
        let mut input = VirtualInput::connect(hyprland).unwrap();
        let before = probe.count("nd: viewport");
        edge_drags(&mut input, &client, 240.);
        let laid_out = probe.count("nd: viewport") - before;
        println!("{swapchain}: hello laid out {laid_out} sizes");
        laid_out
    }

    /// A weak GPU spends milliseconds on each swapchain reconfigure (the e1504g lag the live
    /// resize surface fixes). The drag steps every 16 ms; a surface that follows each step drops
    /// frames, one that keeps its headroom does not. The control run reconfigures per step and
    /// must lose frames, which proves the gate sees the lag.
    #[test]
    fn real_resize_drag_weak_gpu() {
        let hyprland = start();
        let laid_out = weak_gpu_drag(&hyprland, "cost=25");
        let eager = weak_gpu_drag(&hyprland, "cost=25,eager");
        println!("ND_M2_LINUX_WEAK_GPU {laid_out} sizes, control {eager}");
        // The drag is 120 steps; a 25 ms reconfigure per step halves what the client keeps up with.
        assert!(laid_out >= 90, "hello kept up with the drag on a weak GPU: {laid_out} of 120 steps");
        assert!(eager * 4 <= laid_out * 3, "the control lags, so the gate sees it: {eager} vs {laid_out}");
    }

    #[test]
    fn real_no_controls_under_hyprland() {
        let hyprland = start();
        // `ready` waited for HYPRLAND_CHROME; nothing may follow it.
        let (probe, _) = ready(&hyprland, &[]);
        std::thread::sleep(Duration::from_millis(300));
        let line = probe.last("nd: chrome").unwrap_or_default();
        assert!(line.ends_with(HYPRLAND_CHROME), "Hyprland answers server-side, nothing drawn, no insets: {line}");
        assert!(analyze(&screenshot(&hyprland).unwrap()).is_some(), "hello's window is on the output");
    }

    #[test]
    fn real_no_controls_under_labwc() {
        let labwc = ndshell::labwc::Labwc::start().expect("headless labwc");
        let probe = Probe::launch(labwc.command(hello_bin()), &[("WAYLAND_DEBUG", "client")]);
        assert!(probe.wait_for("decorations=server", Duration::from_secs(10)), "{}", probe.log());
        assert!(probe.wait_for(".attach(wl_buffer", Duration::from_secs(10)), "{}", probe.log());
        let chrome = probe.last("nd: chrome").expect("chrome");
        assert!(chrome.contains("controls=none") && chrome.ends_with("insets=0,0"), "{chrome}");
        assert!(!probe.has(".get_subsurface("), "a server-decorated window created a client frame");
    }

    /// A row dragged past the window's edge under a compositor that draws the window's frame.
    /// `scripts/wayland-drag` crosses a frame nd draws.
    #[test]
    fn real_rows_drag_out_under_labwc() {
        use nd_ui::prelude::*;
        use nd_virtual::{ListState, Selection, list};

        struct Files {
            list: ListState<u32>,
        }
        impl Render for Files {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                list("files", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("file-{row}")))
                    .selection(Selection::Multiple)
                    .drag_rows("file", |k| Some(format!("file-{k}").into()))
                    .drag_out_files(|k| Some(format!("/tmp/file-{k}").into()))
                    .size_full()
            }
        }

        if std::env::var_os("ND_DRAG_OUT_PROBE").is_some() {
            nd_backend_gpui::run(nd_os_linux::LinuxHooks::new("nd.drag-out"), |app| {
                let options = WindowOptions::main("drag-out").size(size(px(480.), px(320.)));
                app.open_window(options, |_, cx| {
                    cx.new(|cx| {
                        let mut list = ListState::new(cx);
                        list.set_items(0..8, cx);
                        Files { list }
                    })
                });
            });
            return;
        }
        let labwc = ndshell::labwc::Labwc::start().expect("headless labwc");
        let mut command = labwc.command(std::env::current_exe().unwrap());
        command.args(["--exact", "gate_m2::real_rows_drag_out_under_labwc", "--nocapture"]);
        let app = Probe::launch(command, &[("ND_DRAG_OUT_PROBE", "1"), ("WAYLAND_DEBUG", "client")]);
        assert!(app.wait_for(".attach(wl_buffer", Duration::from_secs(20)), "{}", app.log());
        std::thread::sleep(Duration::from_millis(500));
        let socket = labwc.wayland_socket();
        let screen = ndshell::wayland::screenshot_socket(&socket).unwrap();
        let background = screen.rgb(3, 3);
        let window = |x: &u32, y: u32| screen.rgb(*x, y) != background;
        let middle = screen.width / 2;
        let top = (0..screen.height).find(|y| window(&middle, *y)).expect("a window on the output");
        let row = top + 100;
        let left = (0..screen.width).find(|x| window(x, row)).unwrap();
        let mut input = VirtualInput::connect_socket(&socket, (screen.width, screen.height)).unwrap();
        let out = f64::from(screen.width - left);
        input.drag((f64::from(left + 60), f64::from(row)), out - 65., 0., 90, Duration::from_millis(12)).unwrap();
        assert!(app.wait_for(".start_drag(", Duration::from_secs(5)), "{}", app.log());
        assert!(!app.has(".get_subsurface("), "labwc draws the frame");
    }

    #[test]
    fn real_wayland_app_id_is_the_manifest_id() {
        let hyprland = start();
        let (_probe, client) = ready(&hyprland, &[]);
        assert_eq!(client.class, "dev.formalsnake.hello", "hello's `[app] id` is the window's class: {client:?}");
    }

    /// Weston has no xdg-decoration, so hello draws its own controls: close always, and what
    /// Weston's `wm_capabilities` offers, at GNOME's default layout's side with room reserved.
    #[test]
    fn real_controls_under_client_decorations() {
        let weston = ndshell::weston::Weston::start(1280, 800).unwrap_or_else(|e| panic!("headless weston: {e}"));
        let app = Probe::launch(weston.command(hello_bin()), &[]);
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !app.has("decorations=client") {
            std::thread::sleep(Duration::from_millis(20));
        }
        let line = app.last("nd: chrome").unwrap_or_default();
        assert!(line.contains("decorations=client"), "no xdg-decoration means client-side:\n{}", app.log());
        assert!(line.contains("close"), "close is always drawn: {line}");
        assert!(!line.contains("insets=0,0"), "the drawn controls reserve titlebar room: {line}");
    }

    #[test]
    fn real_fixed_header_preserves_the_content_size() {
        use nd_ui::prelude::*;

        struct Settings;
        impl Render for Settings {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                assert_eq!(window.viewport_size().height, 420.);
                div().size_full()
            }
        }

        if std::env::var_os("ND_FIXED_HEADER_PROBE").is_some() {
            nd_backend_gpui::run(nd_os_linux::LinuxHooks::new("nd.settings"), |app| {
                let options =
                    WindowOptions::main("settings").kind(nd_ui::WindowKind::Settings).size(size(px(560.), px(420.)));
                app.open_window(options, |window, cx| {
                    window.on_frame_changed(|_, _| eprintln!("unexpected frame change"));
                    cx.new(|_| Settings)
                });
            });
            return;
        }
        let weston = ndshell::weston::Weston::start(1280, 800).expect("headless weston");
        let mut command = weston.command(std::env::current_exe().unwrap());
        command.args(["--exact", "gate_m2::real_fixed_header_preserves_the_content_size", "--nocapture"]);
        let app = Probe::launch(command, &[("ND_FIXED_HEADER_PROBE", "1"), ("WAYLAND_DEBUG", "client")]);
        // The shadow's buffers come before the window's own geometry.
        assert!(app.wait_for(".set_window_geometry(", Duration::from_secs(20)), "{}", app.log());
        for request in [".set_min_size(560, 467)", ".set_max_size(560, 467)", ".set_window_geometry(0, 0, 560, 467)"] {
            assert!(app.has(request), "missing {request}: {}", app.log());
        }
        assert!(!app.has(".set_window_geometry(0, 0, 560, 420)"), "{}", app.log());
        assert!(!app.has("unexpected frame change"), "{}", app.log());
    }

    /// A preview over the window that opened it, as the compositor sees it: the toplevel's
    /// parent, then a new title and a new size while it is open, then a close from inside the
    /// opener's update. The window opens and takes each step once the file named after it is in
    /// the directory `ND_FLOATING_PROBE` names, so whoever drives it sees one step land before
    /// the next.
    #[test]
    fn real_floating_window_follows_its_parent() {
        floating_window("gate_m2::real_floating_window_follows_its_parent", false);
    }

    const OPENS_WITH_ITS_PARENT: &str = "gate_m2::real_floating_window_opens_with_its_parent";

    /// Both windows open in one update, so the parent is not mapped when the preview names it.
    #[test]
    fn real_floating_window_opens_with_its_parent() {
        floating_window(OPENS_WITH_ITS_PARENT, true);
        // wlroots gives a window no parent while that one is unmapped.
        let labwc = ndshell::labwc::Labwc::start().expect("headless labwc");
        let mut command = labwc.command(std::env::current_exe().unwrap());
        command.args(["--exact", OPENS_WITH_ITS_PARENT, "--nocapture"]);
        let steps = std::env::temp_dir().join("nd-floating-no-steps");
        let app = Probe::launch(command, &[("ND_FLOATING_PROBE", steps.to_str().unwrap())]);
        let child = ("one.png".to_owned(), Some("Files".to_owned()));
        let end = Instant::now() + Duration::from_secs(20);
        let mut windows = Vec::new();
        while Instant::now() < end && !windows.contains(&child) {
            std::thread::sleep(Duration::from_millis(50));
            windows = ndshell::wayland::window_parents(&labwc.wayland_socket()).expect("window list");
        }
        assert!(windows.contains(&child), "{windows:?}: {}", app.log());
    }

    fn floating_window(test: &str, together: bool) {
        use std::path::PathBuf;

        use nd_ui::prelude::*;

        struct Preview;
        impl Render for Preview {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let size = window.viewport_size();
                eprintln!("preview {}x{}", size.width, size.height);
                div().size_full().bg(rgb(0x3366ff))
            }
        }

        fn open_preview(app: &mut nd_ui::App, parent: nd_ui::WindowId) -> nd_ui::WindowId {
            let options = WindowOptions::main("preview")
                .title("one.png")
                .kind(nd_ui::WindowKind::Floating { parent })
                .size(size(px(400.), px(300.)));
            app.open_window(options, |_, cx| cx.new(|_| Preview)).id()
        }

        struct Opener {
            steps: PathBuf,
            next: usize,
            preview: Option<nd_ui::WindowId>,
        }
        const STEPS: [&str; 4] = ["open", "title", "size", "close"];
        impl Render for Opener {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                cx.notify();
                if let Some(step) = STEPS.get(self.next).filter(|s| self.steps.join(s).exists()) {
                    self.next += 1;
                    match (*step, self.preview) {
                        ("open", None) => self.preview = Some(open_preview(cx, window.id())),
                        ("title", Some(preview)) => cx.set_window_title(preview, "two.png"),
                        ("size", Some(preview)) => cx.set_window_size(preview, size(px(520.), px(360.))),
                        ("close", Some(preview)) => cx.close_window(preview),
                        _ => {}
                    }
                }
                div().size_full().bg(rgb(0xffffff))
            }
        }

        if let Some(steps) = std::env::var_os("ND_FLOATING_PROBE") {
            let steps = PathBuf::from(steps);
            nd_backend_gpui::run(nd_os_linux::LinuxHooks::new("nd.preview"), move |app| {
                let options = WindowOptions::main("main").title("Files").size(size(px(800.), px(600.)));
                let main = app.open_window(options, |_, cx| cx.new(|_| Opener { steps, next: 0, preview: None }));
                if together {
                    let preview = open_preview(app, main.id());
                    main.root().update(app, |this, _| this.preview = Some(preview));
                }
            });
            return;
        }
        let steps = std::env::temp_dir().join(format!("nd-floating-{together}-{}", std::process::id()));
        std::fs::create_dir_all(&steps).unwrap();
        let weston = ndshell::weston::Weston::start(1280, 800).expect("headless weston");
        let mut command = weston.command(std::env::current_exe().unwrap());
        command.args(["--exact", test, "--nocapture"]);
        let app =
            Probe::launch(command, &[("ND_FLOATING_PROBE", steps.to_str().unwrap()), ("WAYLAND_DEBUG", "client")]);
        let seen = |needle: &str| {
            assert!(app.wait_for(needle, Duration::from_secs(20)), "missing {needle}: {}", app.log());
        };
        let take = |step: &str| std::fs::write(steps.join(step), "").unwrap();
        take("open");
        seen(".set_parent(xdg_toplevel");
        seen(".set_title(\"one.png\")");
        seen("preview 400x300");
        take("title");
        seen(".set_title(\"two.png\")");
        assert!(!app.has("preview 520x360"));
        take("size");
        seen("preview 520x360");
        seen(".set_window_geometry(0, 0, 520, 407)");
        take("close");
        let end = Instant::now() + Duration::from_secs(20);
        let closed =
            || app.lines.lock().unwrap().iter().any(|l| l.contains("xdg_toplevel") && l.contains(".destroy()"));
        while Instant::now() < end && !closed() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_dir_all(&steps).unwrap();
        assert!(closed(), "the preview closed: {}", app.log());
        assert!(!app.has("panicked"), "{}", app.log());
    }

    #[test]
    fn real_drag_region_moves_window() {
        let hyprland = start();
        let (probe, before) = ready(&hyprland, &[]);
        let mut input = VirtualInput::connect(&hyprland).unwrap();
        let (x, y) = (f64::from(before.at.0), f64::from(before.at.1));
        // hello's toolbar row is the title row; press in its middle, clear of the "Add one" button.
        // The compositor follows motion only once hello's `xdg_toplevel.move` reached it, so the
        // pointer waits for hello to report the request (it lags the press under load).
        // A hand arrives over the row before it presses: hello sees the pointer enter and hover first.
        let target = (x + f64::from(before.size.0) / 2., y + 12.);
        for i in (0..=5).rev() {
            input.move_to(target.0 - f64::from(i) * 8., target.1 + f64::from(i) * 4.);
            std::thread::sleep(Duration::from_millis(20));
        }
        input.sync().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        input.button(true);
        // GTK's header bar moves the window once the press is a drag.
        input.move_to(target.0 + 10., target.1);
        input.sync().unwrap();
        assert!(
            probe.wait_for("nd: window move", Duration::from_secs(3)),
            "no move from the press at {target:?} (window {before:?}):\n{}\nHyprland:\n{}",
            probe.log(),
            hyprland.log_tail()
        );
        std::thread::sleep(Duration::from_millis(30));
        let (px, py) = input.position();
        for i in 1..=30 {
            let t = f64::from(i) / 30.;
            input.move_to(px + 150. * t, py + 90. * t);
            std::thread::sleep(Duration::from_millis(16));
        }
        input.sync().unwrap();
        input.button(false);
        input.sync().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let after = hyprland.wait_for_client(probe.child.id(), Duration::from_secs(1)).unwrap();
        let moved = (after.at.0 - before.at.0, after.at.1 - before.at.1);
        assert!(
            (moved.0 - 150).abs() <= 4 && (moved.1 - 90).abs() <= 4,
            "xdg_toplevel.move from the drag region follows the pointer: moved {moved:?}"
        );
        assert_eq!(after.size, before.size, "a move, not a resize");

        // Content below the title row is not a drag region.
        let content = (f64::from(after.at.0) + 200., f64::from(after.at.1) + 300.);
        input.drag(content, 100., 0., 20, Duration::from_millis(16)).unwrap();
        let still = hyprland.wait_for_client(probe.child.id(), Duration::from_secs(1)).unwrap();
        assert_eq!(still.at, after.at, "dragging content does not move the window");
    }

    #[test]
    fn real_virtual_keyboard_reaches_app() {
        let hyprland = start();
        let (probe, client) = ready(&hyprland, &[]);
        let mut input = VirtualInput::connect(&hyprland).unwrap();
        input.click(f64::from(client.at.0) + 100., f64::from(client.at.1) + 200.).unwrap();
        input.key(keys::A, &[]).unwrap();
        input.key(keys::S, &[Modifier::Control]).unwrap();
        assert!(probe.wait_for("nd: key a", Duration::from_secs(2)), "plain key:\n{}", probe.log());
        assert!(probe.wait_for("nd: key ctrl-s", Duration::from_secs(2)), "chord:\n{}", probe.log());
    }

    #[test]
    fn real_middle_button_and_held_modifiers_reach_app() {
        let hyprland = start();
        let (probe, client) = ready(&hyprland, &[]);
        let mut input = VirtualInput::connect(&hyprland).unwrap();
        let at = (f64::from(client.at.0) + 100., f64::from(client.at.1) + 200.);
        let presses = || -> Vec<String> {
            probe.lines.lock().unwrap().iter().filter(|l| l.starts_with("nd: press ")).cloned().collect()
        };
        let pressed = |line: &str| {
            let want = format!("nd: press {line}");
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                if presses().last() == Some(&want) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        input.click(at.0, at.1).unwrap();
        assert!(pressed("left"), "plain press:\n{}", probe.log());
        input.middle_click(at.0, at.1).unwrap();
        assert!(pressed("middle"), "middle button:\n{}", probe.log());
        input.hold(&[Modifier::Shift]).unwrap();
        input.click(at.0, at.1).unwrap();
        assert!(pressed("left shift"), "Shift held across the click:\n{}", probe.log());
        input.hold(&[Modifier::Control]).unwrap();
        input.drag(at, 30., 0., 4, Duration::from_millis(16)).unwrap();
        assert!(pressed("left shift-ctrl"), "both held into the drag:\n{}", probe.log());
        input.release().unwrap();
        input.middle_click(at.0, at.1).unwrap();
        assert!(pressed("middle"), "released, the next press holds none:\n{}", probe.log());
    }
}
