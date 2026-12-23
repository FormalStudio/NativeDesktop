//! Rows that carry their files out of the window, for `scripts/wayland-drag`.

#[cfg(target_os = "linux")]
fn main() {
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
}

#[cfg(not(target_os = "linux"))]
fn main() {}
