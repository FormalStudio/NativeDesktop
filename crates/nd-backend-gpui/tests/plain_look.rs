#![cfg(target_os = "linux")]
//! What the drawn look of macOS and the web keeps of its own beside the shared crate's.

mod common;

use std::sync::Arc;

use nd_backend_gpui::GpuiHost;
use nd_components::forms::*;
use nd_gpui::gpui::HeadlessAppContext;
use nd_gpui::gpui_platform::{current_headless_renderer, current_platform};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::prelude::*;

#[derive(Clone, Copy)]
enum Part {
    Knob,
    MixedBar,
    RadioDot,
}

struct Page(Part);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let page = div().size_full().p(px(20.));
        match self.0 {
            Part::Knob => page.child(slider("volume", 0.5).w(px(200.))),
            Part::MixedBar => page.child(checkbox("all", "All").mixed(true)),
            Part::RadioDot => page.child(radio_group("one", ["One"])),
        }
    }
}

/// How high a slider's knob is, or the mark in a checkbox or a radio button, down its middle.
fn height(preset: Preset, part: Part) -> usize {
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(()),
        current_headless_renderer,
    );
    let mut registry = ThemeRegistry::new(preset);
    registry.set_os(OsTheme { scheme: Some(Scheme::Dark), ..Default::default() });
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("page").size(size(px(240.), px(60.)));
            opened = Some(app.open_window(options, |_, cx| cx.new(|_| Page(part))).id());
        })
    });
    host.backend().set_theme(registry);
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
    }
    let picture = cx.capture_screenshot(host.window_handle(opened.unwrap()).unwrap()).unwrap();
    if let Some(dir) = std::env::var_os("ND_SHOTS") {
        picture.save(std::path::Path::new(&dir).join(format!("{preset:?}-{}.png", part as u8))).unwrap();
    }
    let scale = picture.height() as usize / 60;
    // An indicator is 3 px inside its ring's room and 18 or 20 across.
    let middle = if matches!(part, Part::Knob) { 120 } else { 32 } * scale as u32;
    let column: Vec<[u8; 4]> = (0..picture.height()).map(|y| picture.get_pixel(middle, y).0).collect();
    let unlike = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 40);
    // The window's colour, or the accent a mark lies on.
    let first = column.iter().position(|c| unlike(*c, column[0])).expect("a control");
    let last = column.iter().rposition(|c| unlike(*c, column[0])).unwrap();
    let marked = match part {
        Part::Knob => last + 1 - first,
        _ => column[first..=last].iter().filter(|c| unlike(**c, column[first + 2 * scale])).count(),
    };
    marked.div_ceil(scale)
}

#[test]
fn the_macos_look_keeps_its_knob_mixed_bar_and_radio_dot() {
    if common::no_captures() {
        return;
    }
    let of = |preset| [Part::Knob, Part::MixedBar, Part::RadioDot].map(|part| height(preset, part));
    assert_eq!(of(Preset::MacOs), [18, 2, 6]);
    assert_eq!(of(Preset::Plain), [18, 2, 6]);
    assert_eq!(of(Preset::Adwaita), [20, 4, 8]);
}
