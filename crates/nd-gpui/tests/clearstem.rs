//! Exercise the real atlas and the glyph run painter on both Linux renderers.
#![cfg(all(target_os = "linux", feature = "platform", feature = "test-support"))]

use nd_gpui::gpui::{
    AnyWindowHandle, AppContext as _, Context, FontSmoothing, HeadlessAppContext, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Window, black, div, px,
    size, white,
};
use nd_gpui::gpui_platform;
use std::sync::Arc;

struct Sample(ScrollHandle);

impl Render for Sample {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(white()).child(
            div()
                .id("networks")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.0)
                .font_family("Adwaita Sans")
                .text_size(px(14.))
                .text_color(black())
                .children((0..12).map(|i| {
                    let row = div().h(px(24.)).child("Network settings");
                    if i % 2 == 0 { row } else { row.bg(black()).text_color(white()) }
                })),
        )
    }
}

fn open(mode: FontSmoothing) -> (HeadlessAppContext, AnyWindowHandle, ScrollHandle) {
    let text = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), gpui_platform::current_headless_renderer);
    let scroll = ScrollHandle::new();
    // Opening the window draws immediately. Finish switching before its very first glyph.
    let sample = cx.new(|cx| {
        assert_eq!(cx.font_smoothing(), FontSmoothing::Standard);
        cx.set_font_smoothing(mode);
        Sample(scroll.clone())
    });
    let window = cx
        .open_window(size(px(180.), px(72.)), |_, cx| {
            assert_eq!(cx.font_smoothing(), mode);
            sample
        })
        .unwrap();
    (cx, window.into(), scroll)
}

fn draw(cx: &mut HeadlessAppContext, window: AnyWindowHandle, scale: f32, mode: FontSmoothing) -> Vec<u8> {
    cx.update_window(window, |_, _, cx| cx.set_font_smoothing(mode)).unwrap();
    cx.update_window(window, |_, window, cx| {
        assert_eq!(cx.font_smoothing(), mode);
        window.set_scale_factor(scale);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    cx.capture_screenshot(window).unwrap().into_raw()
}

#[test]
fn smoothing_switches_in_the_window_that_requested_it() {
    use FontSmoothing::*;
    let (mut reference, fresh, _) = open(Natural);
    let (mut cx, window, _) = open(Standard);
    for scale in [1., 1.25, 1.5, 2.] {
        let expected = draw(&mut reference, fresh, scale, Natural);
        let standard = draw(&mut cx, window, scale, Standard);
        let natural = draw(&mut cx, window, scale, Natural);
        assert!(natural == expected, "stale Standard masks at {scale}");
        let oled = draw(&mut cx, window, scale, Oled);
        assert!(standard != natural && natural != oled && oled != standard, "same pixels at {scale}");
        assert!(natural == draw(&mut cx, window, scale, Natural), "stale OLED glyphs at {scale}");
        assert!(standard == draw(&mut cx, window, scale, Standard), "stale Natural glyphs at {scale}");
    }
}

#[cfg(feature = "fast")]
#[test]
fn smoothing_discards_composited_scroll_layers() {
    let (mut cx, window, scroll) = open(FontSmoothing::Standard);
    cx.update_window(window, |_, window, cx| {
        window.set_view_retention(true);
        window.set_scroll_layers(true);
        window.draw(cx).clear(cx);
    })
    .unwrap();

    // Two consecutive scrolls promote a container to a layer. A refresh draws
    // directly once, so inspect the layer after scrolling again in the new mode.
    let layer = |cx: &mut HeadlessAppContext, start: i32| {
        cx.update_window(window, |_, window, cx| {
            for y in start..start + 3 {
                scroll.set_offset(nd_gpui::gpui::point(px(0.), px(-4. * y as f32)));
                window.draw(cx).clear(cx);
            }
            let frames = &window.painted_scene().layers.frames;
            assert_eq!(frames.len(), 1, "scroll container was never promoted");
            frames[0].key
        })
        .unwrap()
    };
    let before = layer(&mut cx, 1);
    cx.update_window(window, |_, _, cx| cx.set_font_smoothing(FontSmoothing::Natural)).unwrap();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    assert_ne!(before, layer(&mut cx, 4), "the old scroll layer survived the switch");
}
