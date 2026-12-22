#![cfg(target_os = "linux")]

use std::process::Command;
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
        h_flex()
            .size_full()
            .items_start()
            .bg(rgb(0x000000))
            .children(
                NAMES.map(|name| icon(Icon::symbolic(name, Icon::Square), 16.).id(name).text_color(rgb(0xff0000))),
            )
            .child(icon_button("grid", grid))
            .child(icon_button("toggle", grid).tooltip("Grid View"))
    }
}

#[test]
fn desktop_symbols_match_librsvg_across_theme_changes() {
    if Command::new("rsvg-convert").arg("--version").output().is_err()
        || current_headless_renderer().ok().flatten().is_none()
    {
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
