#![cfg(target_os = "linux")]

mod common;

use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

use nd_backend_gpui::GpuiHost;
use nd_components::{ButtonExt, Icon, icon, icon_button};
use nd_gpui::gpui::HeadlessAppContext;
use nd_gpui::gpui_platform::{current_headless_renderer, current_platform};
use nd_theme::{Preset, ThemeRegistry};
use nd_ui::backend::Backend;
use nd_ui::prelude::*;

const NAMES: [&str; 6] = [
    "view-grid-symbolic",
    "view-list-symbolic",
    "user-desktop-symbolic",
    "drive-harddisk-symbolic",
    "document-open-recent-symbolic",
    "view-refresh-symbolic",
];

struct Symbols;

impl Render for Symbols {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let grid = Icon::symbolic("view-grid-symbolic", Icon::Image);
        let missing = Icon::symbolic("nd-missing-symbolic", Icon::CircleCheck);
        let circled = Icon::symbolic("view-grid-symbolic", Icon::CircleCheck);
        h_flex()
            .size_full()
            .items_start()
            .bg(rgb(0x000000))
            .children(
                NAMES.map(|name| icon(Icon::symbolic(name, Icon::Square), 16.).id(name).text_color(rgb(0xff0000))),
            )
            .child(icon_button("grid", grid))
            .child(icon_button("toggle", grid).tooltip("Grid View"))
            .child(icon_button("missing", missing).accent())
            .child(icon_button("check", Icon::CircleCheck).accent())
            .child(icon_button("circled", circled).accent())
            .child(icon_button("regular", grid).accent())
    }
}

#[test]
fn desktop_symbols_match_librsvg_across_theme_changes() {
    if Command::new("rsvg-convert").arg("--version").output().is_err() || common::no_captures() {
        return;
    }
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(()),
        current_headless_renderer,
    );
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("symbols").size(size(px(320.), px(240.)));
            window = Some(app.open_window(options, |_, cx| cx.new(|_| Symbols)).id());
        })
    });
    let window = window.unwrap();
    for theme in ["Adwaita", "Colloid-Dark", "Papirus"] {
        nd_icons::set_desktop_theme(theme);
        host.backend().set_theme(ThemeRegistry::new(Preset::Adwaita));
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|cx| {
                host.pump(cx);
                host.draw(cx);
            });
        }
        let paints = host.backend().paints(window).unwrap();
        assert!(paints.iter().any(|p| p.label == "image"));
        assert!(paints.iter().any(|p| p.label == "Grid View"));
        assert!(!paints.iter().any(|p| p.label.contains("nd-symbol/")));
        let capture = host.job(|app| app.capture(window)).unwrap();
        let image = image::load_from_memory(&capture.png).unwrap().to_rgb8();
        let scale = image.width() / 320;
        let button = |name| {
            let id = host.read(|app| app.node_with_id(window, name).unwrap().0);
            let bounds = host.backend().bounds(id).unwrap();
            image::imageops::crop_imm(
                &image,
                bounds.origin.x as u32 * scale,
                bounds.origin.y as u32 * scale,
                bounds.size.width as u32 * scale,
                bounds.size.height as u32 * scale,
            )
            .to_image()
        };
        assert!(button("missing") == button("check"), "{theme}: missing symbol uses the circled fallback");
        if nd_icons::symbolic(Icon::Image, Some("view-grid-symbolic"), 16, scale).is_some() {
            assert!(button("circled") == button("regular"), "{theme}: found symbol keeps its own shape");
        }
        let edge = 16 * scale;
        for (i, name) in NAMES.iter().enumerate() {
            let Some(path) = nd_icons::themed(name, 16, scale) else { continue };
            if !path.components().any(|c| c.as_os_str() == theme) || path.extension().is_none_or(|e| e != "svg") {
                continue;
            }
            let reference = Command::new("rsvg-convert")
                .args(["--keep-aspect-ratio", "-w", &edge.to_string(), "-h", &edge.to_string()])
                .arg(&path)
                .output()
                .unwrap();
            assert!(reference.status.success(), "{}", path.display());
            let reference = image::load_from_memory(&reference.stdout).unwrap().to_rgba8();
            let (w, h) = reference.dimensions();
            let mut error = 0;
            for (x, y, pixel) in reference.enumerate_pixels() {
                let x = i as u32 * edge + (edge - w) / 2 + x;
                let [r, g, b] = image.get_pixel(x, (edge - h) / 2 + y).0;
                assert_eq!((g, b), (0, 0), "{theme}/{name} tint");
                error += u32::from(r.abs_diff(pixel[3]));
            }
            let mean = error as f32 / (w * h) as f32;
            eprintln!("{theme}/{name} at {scale}x: mean alpha error {mean:.2}");
            assert!(mean < 12., "{theme}/{name}: {mean}");
        }
    }
}

struct Player {
    playing: bool,
}

impl Render for Player {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let on = |on: Icon, off: Icon| if self.playing { on } else { off };
        h_flex()
            .size_full()
            .items_start()
            // Clear of the pointer in the corner.
            .p(px(40.))
            .child(icon_button("play", on(Icon::Pause, Icon::Play)))
            .child(icon(on(Icon::Volume2, Icon::VolumeX), 16.).id("volume"))
            .child(icon_button("other", on(Icon::Trash, Icon::Folder)))
    }
}

struct Display(Rc<Cell<f64>>);

impl nd_backend_gpui::OsHooks for Display {
    fn frame_time(&self, _: &nd_backend_gpui::FrameRequest, _: &nd_gpui::gpui::Window) -> Option<nd_ui::FrameTime> {
        Some(nd_ui::FrameTime { target: self.0.get(), ..Default::default() })
    }
}

/// In an app a button's icon and an icon alone go over into their other state; one that means
/// something else is there at once. The app can turn both the desktop's icons and this off.
#[test]
fn icons_go_over_into_their_other_state_unless_the_app_turns_it_off() {
    if common::no_captures() || nd_icons::themed("media-playback-start-symbolic", 16, 1).is_none() {
        return;
    }
    nd_icons::set_desktop_theme("Adwaita");
    let time = Rc::new(Cell::new(1000.));
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(()),
        current_headless_renderer,
    );
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().hooks(Display(time.clone())).quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("player").size(size(px(320.), px(240.)));
            let handle = app.open_window(options, |_, cx| cx.new(|_| Player { playing: false }));
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.unwrap();
    host.backend().set_theme(ThemeRegistry::new(Preset::Adwaita));
    let shot = |cx: &mut HeadlessAppContext, at: f64| {
        time.set(1000. + at);
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|cx| {
                host.pump(cx);
                host.draw(cx);
            });
        }
        let image = cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap();
        let scale = image.width() / 320;
        ["play", "volume", "other"].map(|name| {
            let id = host.read(|app| app.node_with_id(window, name).unwrap().0);
            let b = host.backend().bounds(id).unwrap();
            let [x, y, w, h] = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| v as u32 * scale);
            image::imageops::crop_imm(&image, x, y, w, h).to_image()
        })
    };
    let paused = shot(&mut cx, 0.);
    time.set(1001.);
    cx.update(|cx| host.update(cx, |app| view.update(app, |player, cx| (player.playing = true, cx.notify()).1)));
    let changed = shot(&mut cx, 1.);
    let between = shot(&mut cx, 1.05);
    let playing = shot(&mut cx, 2.);
    for (i, name) in ["play", "volume"].into_iter().enumerate() {
        assert!(changed[i] == paused[i], "{name} sets out from the icon it was");
        assert!(between[i] != paused[i] && between[i] != playing[i], "{name} is on its way");
        assert!(playing[i] != paused[i], "{name} is the other icon");
    }
    assert!(changed[2] != paused[2] && changed[2] == playing[2], "a folder is no state of a trash can");
    assert!(shot(&mut cx, 3.) == playing);

    // An app that wants neither: Lucide's icons, there at once, whatever its windows build next.
    host.backend().set_symbolic_icons(false);
    let lucide = shot(&mut cx, 4.);
    for i in 0..3 {
        assert!(lucide[i] != playing[i]);
    }
    host.backend().set_theme(ThemeRegistry::new(Preset::Adwaita));
    assert!(shot(&mut cx, 5.) == lucide, "a new theme keeps the app's choice");
    time.set(1006.);
    cx.update(|cx| host.update(cx, |app| view.update(app, |player, cx| (player.playing = false, cx.notify()).1)));
    let changed = shot(&mut cx, 6.);
    assert!(changed[0] != lucide[0] && changed == shot(&mut cx, 6.05) && changed == shot(&mut cx, 7.));
    host.backend().set_symbolic_icons(true);
    assert!(shot(&mut cx, 8.) == paused);
}
