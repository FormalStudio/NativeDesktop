//! Two windows of rows that carry their files out, for `scripts/wayland-drag`. Each prints the rows
//! a click selects, and where a drag of what is below them ends.

#[cfg(target_os = "linux")]
fn main() {
    use nd_ui::prelude::*;
    use nd_virtual::{ListState, Selection, list};

    struct Files {
        name: &'static str,
        list: ListState<u32>,
    }

    impl Render for Files {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let name = self.name;
            let rows = list("files", &self.list, |row: u32, _, _| div().h(px(24.)).child(format!("file-{row}")))
                .selection(Selection::Multiple)
                .on_select(move |e, _, _| println!("{name} selects {:?}", e.keys))
                .drag_rows("file", |k| Some(format!("file-{k}").into()))
                .drag_out_files(|k| Some(format!("/tmp/file-{k}").into()))
                .size_full();
            let below = div().id("below").flex_1().w_full().on_drag(move |e: &DragEvent, _, _| {
                if matches!(e.phase, GesturePhase::Ended | GesturePhase::Cancelled) {
                    println!("{name} {:?} at {}", e.phase, e.position.x);
                }
            });
            v_flex().size_full().child(div().h(px(200.)).w_full().child(rows)).child(below)
        }
    }

    nd_backend_gpui::run(nd_os_linux::LinuxHooks::new("nd.drag-out"), |app| {
        for name in ["first", "second"] {
            let options = WindowOptions::main(name).size(size(px(480.), px(320.)));
            app.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let mut list = ListState::new(cx);
                    list.set_items(0..8, cx);
                    Files { name, list }
                })
            });
        }
    });
}

#[cfg(not(target_os = "linux"))]
fn main() {}
