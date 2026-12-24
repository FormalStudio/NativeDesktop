#![cfg(target_os = "linux")]
//! A change of palette in an open window on the Adwaita look: nothing in the first frame shows a
//! new colour, or one of neither palette, and nothing comes after the last.

mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::GpuiHost;
use nd_components::{ButtonExt, Icon, icon, icon_button};
use nd_gpui::gpui::{HeadlessAppContext, white};
use nd_gpui::gpui_platform::{current_headless_renderer, current_platform};
use nd_theme::{OsTheme, Preset, Scheme, Theme, ThemeRegistry};
use nd_ui::prelude::*;

struct Page {
    theme: Theme,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        v_flex()
            .size_full()
            .items_start()
            .gap(px(10.))
            // Clear of the pointer in the corner.
            .p(px(40.))
            .child(div().p(px(6.)).bg(t.accent).child(text("White on the accent").text_color(white())))
            .child(div().p(px(6.)).bg(t.accent).text_color(t.text.on_accent).child(text("Handed down")))
            .child(text("In the text's colour").text_color(t.text.primary))
            .child(icon(Icon::Folder, 24.).text_color(t.text.primary))
            .child(icon(Icon::Folder, 24.))
            .child(
                h_flex()
                    .p(px(6.))
                    .gap(px(6.))
                    .bg(t.surface.raised)
                    .child(text("On a card").text_color(t.text.primary))
                    .child(icon(Icon::Folder, 24.).text_color(t.text.primary)),
            )
            .child(button("save", "Save"))
            .child(button("delete", "Delete").bg(t.danger).text_color(white()))
            .child(button("go", "Go").accent())
            .child(icon_button("folder", Icon::Folder))
    }
}

struct Display(Rc<Cell<f64>>);

impl nd_backend_gpui::OsHooks for Display {
    fn frame_time(&self, _: &nd_backend_gpui::FrameRequest, _: &nd_gpui::gpui::Window) -> Option<nd_ui::FrameTime> {
        Some(nd_ui::FrameTime { target: self.0.get(), ..Default::default() })
    }
}

fn registry(scheme: Scheme) -> ThemeRegistry {
    let mut registry = ThemeRegistry::new(Preset::Adwaita);
    registry.set_os(OsTheme { scheme: Some(scheme), ..Default::default() });
    registry
}

/// The furthest any channel of a pixel is apart.
fn apart(a: &image::RgbaImage, b: &image::RgbaImage) -> u8 {
    a.iter().zip(b.iter()).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

#[test]
fn a_new_palette_starts_as_the_old_one_and_is_done_when_it_is_there() {
    if common::no_captures() {
        return;
    }
    let time = Rc::new(Cell::new(1000.));
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(()),
        current_headless_renderer,
    );
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().hooks(Display(time.clone())).quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("page").size(size(px(320.), px(480.)));
            let theme = registry(Scheme::Light).app_theme().clone();
            let handle = app.open_window(options, |_, cx| cx.new(|_| Page { theme }));
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.unwrap();
    let show = |cx: &mut HeadlessAppContext, scheme: Scheme, fades: bool| {
        host.backend().set_theme_fades(fades);
        host.backend().set_theme(registry(scheme));
        let theme = registry(scheme).app_theme().clone();
        cx.update(|cx| host.update(cx, |app| view.update(app, |page, cx| (page.theme = theme, cx.notify()).1)));
    };
    let frame = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
        cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap()
    };
    let [light, dark] = [Scheme::Light, Scheme::Dark].map(|scheme| {
        show(&mut cx, scheme, false);
        time.set(time.get() + 10.);
        for _ in 0..3 {
            cx.run_until_parked();
            frame(&mut cx);
        }
        frame(&mut cx)
    });
    assert!(apart(&light, &dark) > 100);
    for (scheme, old, new) in [(Scheme::Light, &dark, &light), (Scheme::Dark, &light, &dark)] {
        // In a Dwerg session the desktop fades, and the app has no motion of its own under it.
        show(&mut cx, scheme, false);
        let first = frame(&mut cx);
        assert!(apart(&first, new) <= 2, "{scheme:?}: at once, buttons too: {}", apart(&first, new));

        show(&mut cx, if scheme == Scheme::Light { Scheme::Dark } else { Scheme::Light }, false);
        assert!(apart(&frame(&mut cx), old) <= 2);
        // The update draws the first frame of the fade; another draw would be the second.
        show(&mut cx, scheme, true);
        let first = cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap();
        if let Some(dir) = std::env::var_os("ND_SHOTS") {
            first.save(std::path::Path::new(&dir).join(format!("{scheme:?}-first.png"))).unwrap();
            old.save(std::path::Path::new(&dir).join(format!("{scheme:?}-old.png"))).unwrap();
        }
        assert!(apart(&first, old) <= 2, "{scheme:?}: the first frame is the old one: {}", apart(&first, old));
        std::thread::sleep(Duration::from_millis(250));
        let last = frame(&mut cx);
        assert!(apart(&last, new) <= 2, "{scheme:?}: nothing trails the window: {}", apart(&last, new));
    }
}
