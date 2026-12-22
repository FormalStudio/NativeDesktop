use super::{Display, dispatch, frames, headless, key};
use nd_backend_gpui::{GpuiBackend, GpuiChrome, GpuiHost};
use nd_components::forms::{CivilDateTime, DatePickerStyle, date_picker, text_area};
use nd_components::{Chrome, Icon, command_palette, palette_item, toolbar};
use nd_ui::prelude::*;
use nd_virtual::{ListState, TreeNode, column, grid, table, tree};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Calendar,
    Palette,
    Toolbar,
    Table,
    Tree,
    Grid,
    Emoji,
    Pinned,
    InsertPin,
}

struct Demo {
    kind: Kind,
    list: ListState<u32>,
    second: bool,
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let active = u32::from(self.second);
        let row = || div().h(px(42.)).w_full();
        let control = match self.kind {
            Kind::Calendar => date_picker("date", CivilDateTime::date(2026, 10, 13 + active as u8))
                .presentation(DatePickerStyle::Graphical)
                .into_any_element(),
            Kind::Palette => command_palette("palette")
                .open(true)
                .items(vec![
                    palette_item("a", "Alpha").icon(Icon::Settings),
                    palette_item("b", "Beta").icon(Icon::User),
                ])
                .into_any_element(),
            Kind::Toolbar => toolbar()
                .tab("a", "General", Icon::Settings)
                .tab("b", "Account", Icon::User)
                .selected_tab(if self.second { "b" } else { "a" })
                .into_any_element(),
            Kind::Table => {
                table("files", &self.list, vec![column("name", "Name").width(300.)], move |_, _, _, _| row())
                    .selected(active)
                    .into_any_element()
            }
            Kind::Tree => tree("tree", &self.list, move |_, _, _| row()).selected(active).into_any_element(),
            Kind::Grid => {
                grid("grid", &self.list, (px(80.), px(42.)), move |_, _, _| row()).selected(active).into_any_element()
            }
            Kind::InsertPin => {
                let insert = self.second;
                nd_virtual::list("pins", &self.list, move |_, _, _| {
                    h_flex().h(px(64.)).w_full().children(insert.then(|| div().id("new").size(px(64.)))).child(
                        div()
                            .id("selected")
                            .relative()
                            .size(px(64.))
                            .child(nd_virtual::list_selection_target().bg(rgb(0xff0000)).rounded(px(16.))),
                    )
                })
                .selected(0)
                .into_any_element()
            }
            Kind::Pinned => {
                let pins = nd_virtual::list("pins", &self.list, |_, _, _| {
                    h_flex().h(px(64.)).w_full().child(div().flex_1()).child(
                        div().relative().flex_1().h_full().child(nd_virtual::list_selection_target().bg(rgb(0xff0000))),
                    )
                })
                .selected(0)
                .inset();
                nd_components::scaffold()
                    .sidebar(nd_components::sidebar().resizable().width(px(220.)).child(pins))
                    .content(text("Body"))
                    .into_any_element()
            }
            Kind::Emoji => text_area("editor").emoji_picker(u64::from(self.second)).w(px(300.)).into_any_element(),
        };
        v_flex().size_full().child(control)
    }
}

fn check(kind: Kind) {
    if crate::common::no_captures() {
        return;
    }
    let time = Rc::new(Cell::new(1000.));
    let mut cx = headless();
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().hooks(Display(time.clone())).quit_when_empty(false).start(cx, |app| {
            let backend = app.backend_as::<GpuiBackend>().unwrap().clone();
            app.set_global(Chrome(GpuiChrome::new(backend)));
            let handle = app.open_window(WindowOptions::main("selection").size(size(px(680.), px(520.))), |_, cx| {
                cx.new(|cx| {
                    let mut list = ListState::new(cx);
                    if kind == Kind::Tree {
                        list.set_tree((0..3).map(|key| TreeNode { key, parent: None, version: 0 }), cx);
                    } else if matches!(kind, Kind::Pinned | Kind::InsertPin) {
                        list.set_items([0], cx);
                    } else {
                        list.set_items(0..3, cx);
                    }
                    Demo { kind, list, second: false }
                })
            });
            opened = Some((handle.id(), handle.root().clone()));
        })
    });
    let (window, view) = opened.unwrap();
    let preset = if kind == Kind::Palette { nd_theme::Preset::MacOs } else { nd_theme::Preset::Adwaita };
    host.backend().set_theme(nd_theme::ThemeRegistry::new(preset));
    frames(&mut cx, &host, 6);
    if kind == Kind::Pinned {
        use nd_ui::Point;
        use nd_ui::semantics::SyntheticInput;
        for width in [240, 260, 280, 300] {
            time.set(time.get() + 0.016);
            let at = |x| Point { x, y: 200. };
            let drag = SyntheticInput::Drag { from: at(width as f32 - 20.), to: at(width as f32), steps: 4 };
            cx.update(|cx| host.update(cx, |app| app.synthesize(window, &drag))).unwrap();
            frames(&mut cx, &host, 3);
            let image = cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap();
            let scale = image.width() / 680;
            let (view, _) = host.backend().painted_rows(host.backend().lists()[0]).unwrap();
            assert_eq!(view.size.width, width as f32);
            let red = |x| image.get_pixel(x * scale, (view.origin.y as u32 + 32) * scale).0 == [255, 0, 0, 255];
            assert!(red(width - 8) && !red(width / 2 - 4), "tile at width {width}");
        }
        return;
    }
    if kind == Kind::Emoji {
        assert!(cx.update(|cx| host.update(cx, |app| app.focus_id(window, "editor"))));
        frames(&mut cx, &host, 3);
    }
    if kind == Kind::Palette {
        let before = cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap();
        dispatch(&mut cx, &host, window, key("down"));
        let start = cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap();
        assert!(start == before, "the palette icons must wait for the highlight");
    } else {
        cx.update(|cx| {
            host.update(cx, |app| {
                view.update(app, |view, cx| {
                    view.second = true;
                    if kind == Kind::InsertPin {
                        view.list.set_items([0], cx);
                    }
                    cx.notify();
                })
            })
        });
        frames(&mut cx, &host, 3);
        if kind == Kind::Emoji {
            dispatch(
                &mut cx,
                &host,
                window,
                super::press(super::MouseButton::Left, 94., 354., super::Modifiers::default()),
            );
        }
    }
    let mut frame = |t| {
        time.set(1000. + t);
        frames(&mut cx, &host, 2);
        cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap()
    };
    let (start, mid, end) = (frame(0.), frame(0.034), frame(1.));
    if kind == Kind::InsertPin {
        let scale = start.width() / 680;
        let left = |frame: &image::RgbaImage| {
            (0..160).find(|x| frame.get_pixel(x * scale, 32 * scale).0 == [255, 0, 0, 255]).unwrap()
        };
        assert_ne!(end.get_pixel(65 * scale, scale).0, [255, 0, 0, 255], "the tile corner is rounded");
        assert_eq!(left(&start), 0);
        assert!((1..64).contains(&left(&mid)));
        assert_eq!(left(&end), 64);
    }
    if kind == Kind::Calendar {
        let scale = start.width() / 680;
        let dark_digits = |frame: &image::RgbaImage, center: u32| {
            (center - 10..center + 10).any(|x| {
                (143..155).any(|y| {
                    let [r, g, b, _] = frame.get_pixel(x * scale, y * scale).0;
                    r.max(g).max(b) < 110
                })
            })
        };
        assert!(!dark_digits(&start, 55) && dark_digits(&start, 85));
        assert!(dark_digits(&end, 55) && !dark_digits(&end, 85));
    }
    let mut early = 0;
    let mut late = 0;
    for ((a, b), c) in start.pixels().zip(mid.pixels()).zip(end.pixels()) {
        if a != c {
            early += usize::from(b == c);
            late += usize::from(b == a);
        }
    }
    assert!(early > 50 && late > 50, "{kind:?}: {early} pixels changed before mid-slide, {late} after");
}

pub fn calendar() {
    check(Kind::Calendar);
}
pub fn palette() {
    check(Kind::Palette);
}
pub fn toolbar_tabs() {
    check(Kind::Toolbar);
}
pub fn table_rows() {
    check(Kind::Table);
}
pub fn tree_rows() {
    check(Kind::Tree);
}
pub fn grid_cells() {
    check(Kind::Grid);
}
pub fn emoji() {
    if cfg!(target_os = "linux") {
        check(Kind::Emoji);
    }
}

pub fn pinned_tile_follows_divider() {
    check(Kind::Pinned);
}

pub fn inserting_a_pin_moves_the_selected_tile() {
    check(Kind::InsertPin);
}
