#![cfg(target_os = "linux")]
//! Hebrew and Arabic marks sit on their letters. The fonts are Noto Sans, cut down to the words here
//! (SIL Open Font License 1.1, `nd-os-web/assets/fonts/OFL.txt`).

#[path = "common/golden.rs"]
mod golden;

use std::borrow::Cow;
use std::sync::Arc;

use nd_gpui::gpui::{
    self, AppContext as _, HeadlessAppContext, IntoElement, ParentElement as _, Styled as _, div, px, size,
};
use nd_gpui::gpui_platform::{current_headless_renderer, current_platform};

const HEBREW: &str = "שָׁלוֹם בְּרֵאשִׁית";
const ARABIC: &str = "مُحَمَّدٌ بِسْمِ";

struct Words;

impl gpui::Render for Words {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let line = |family: &'static str, words: &'static str| div().font_family(family).child(words);
        div()
            .size_full()
            .p(px(8.))
            .bg(gpui::white())
            .text_color(gpui::black())
            .text_size(px(48.))
            .line_height(px(80.))
            .child(line("Noto Sans Hebrew", HEBREW))
            .child(line("Noto Sans Arabic", ARABIC))
    }
}

#[test]
fn marks_sit_on_their_letters() {
    let text = current_platform(true).text_system();
    let fonts: [&[u8]; 2] =
        [include_bytes!("fixtures/NotoSansHebrew-subset.ttf"), include_bytes!("fixtures/NotoSansArabic-subset.ttf")];
    text.add_fonts(fonts.map(Cow::Borrowed).to_vec()).unwrap();
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), current_headless_renderer);
    let window = cx.open_window(size(px(400.), px(176.)), |_, cx| cx.new(|_| Words)).unwrap();
    cx.run_until_parked();
    let image = cx.capture_screenshot(window.into()).unwrap();
    golden::golden(&image, "text-marks").unwrap();
}
