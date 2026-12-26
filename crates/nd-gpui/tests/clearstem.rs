//! Exercise the real atlas and the glyph run painter on both Linux renderers.
#![cfg(all(target_os = "linux", feature = "platform", feature = "test-support"))]

use nd_gpui::gpui::{
    AnyWindowHandle, AppContext as _, Context, FontSmoothing, HeadlessAppContext, IntoElement, ParentElement as _,
    Render, Styled as _, Window, black, div, px, size, white,
};
use nd_gpui::gpui_platform;
use std::sync::Arc;

struct Sample;

impl Render for Sample {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family("Adwaita Sans")
            .text_size(px(14.))
            .bg(white())
            .text_color(black())
            .child("Network settings")
            .child(div().bg(black()).text_color(white()).child("Network settings"))
    }
}

#[test]
fn smoothing_switches_in_the_window_that_requested_it() {
    use FontSmoothing::*;
    let text = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), gpui_platform::current_headless_renderer);
    let window: AnyWindowHandle = cx.open_window(size(px(180.), px(60.)), |_, cx| cx.new(|_| Sample)).unwrap().into();

    for scale in [1., 1.25, 1.5, 2.] {
        cx.update_window(window, |_, window, _| window.set_scale_factor(scale)).unwrap();
        let mut draw = |mode| {
            cx.update_window(window, |_, _, cx| cx.set_font_smoothing(mode)).unwrap();
            cx.update_window(window, |_, window, cx| {
                assert_eq!(cx.font_smoothing(), mode);
                window.draw(cx).clear(cx);
            })
            .unwrap();
            cx.capture_screenshot(window).unwrap().into_raw()
        };
        let standard = draw(Standard);
        let natural = draw(Natural);
        let oled = draw(Oled);
        assert!(standard != natural && natural != oled && oled != standard, "same pixels at {scale}");
        assert!(natural == draw(Natural), "stale OLED glyphs at {scale}");
        assert!(standard == draw(Standard), "stale Natural glyphs at {scale}");
    }
}
