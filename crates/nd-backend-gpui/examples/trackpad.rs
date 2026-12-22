//! A live gesture trace for the Wayland protocol gate.

use nd_backend_gpui::{NoOsHooks, run};
use nd_ui::prelude::*;
use nd_ui::{RotateEvent, SwipePageEvent};

struct Pad;

impl Render for Pad {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .on_pinch(|e: &PinchEvent, _, _| println!("pinch {:?} {:.3}", e.phase, e.scale))
            .on_rotate(|e: &RotateEvent, _, _| println!("rotate {:?} {:.3}", e.phase, e.degrees))
            .on_swipe_page(|e: &SwipePageEvent, _, _| {
                println!("page {:?} {:?} {:.3}", e.direction, e.phase, e.progress)
            })
            .overflow_y_scroll()
            .children((1..=50).map(|i| div().flex_none().h(px(40.)).child(format!("Row {i}"))))
    }
}

fn main() {
    run(NoOsHooks, |app| {
        let options = WindowOptions::main("trackpad").title("Trackpad").size(size(px(480.), px(320.)));
        app.open_window(options, |_, cx| cx.new(|_| Pad));
    });
}
