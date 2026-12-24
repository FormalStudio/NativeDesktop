#![cfg(target_os = "linux")]
//! A change of palette in an open window on the Adwaita look is whole in the first frame that has
//! any of it, whatever an app made of the theme's colours, and that frame is the only one.

mod common;

use std::sync::Arc;

use nd_backend_gpui::GpuiHost;
use nd_components::{ButtonExt, Icon, icon, icon_button};
use nd_gpui::gpui::{HeadlessAppContext, linear_color_stop, linear_gradient, white};
use nd_gpui::gpui_platform::{current_headless_renderer, current_platform};
use nd_theme::{OsTheme, Preset, Scheme, Theme, ThemeRegistry};
use nd_ui::Entity;
use nd_ui::prelude::*;
use nd_virtual::ListState;

struct Page {
    theme: Theme,
    list: ListState<u32>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let gradient = linear_gradient(90., linear_color_stop(t.accent, 0.), linear_color_stop(t.danger, 1.));
        let hovered = t.hover(t.surface.sidebar);
        let ink = t.text.primary;
        v_flex()
            .size_full()
            .items_start()
            .gap(px(8.))
            // Clear of the pointer in the corner.
            .p(px(40.))
            .child(div().p(px(6.)).bg(hovered).child(text("On a hovered row").text_color(ink)))
            .child(div().p(px(6.)).bg(gradient).child(text("White on a gradient").text_color(white())))
            .child(div().p(px(6.)).bg(t.accent).text_color(t.text.on_accent).child(text("Handed down")))
            .child(
                h_flex()
                    .p(px(6.))
                    .gap(px(6.))
                    .bg(t.surface.raised)
                    .border_1()
                    .border_color(t.pressed(t.surface.raised))
                    .child(icon(Icon::Folder, 24.).text_color(ink.opacity(0.6)))
                    .child(icon(Icon::Folder, 24.).text_color(t.accent))
                    .child(icon(Icon::Folder, 24.)),
            )
            .child(div().w(px(220.)).h(px(100.)).child(tiles(&self.list, t)))
            .child(button("save", "Save"))
            .child(button("delete", "Delete").bg(t.danger).text_color(white()))
            .child(button("go", "Go").accent())
            .child(icon_button("folder", Icon::Folder))
    }
}

/// Two rows, the first selected, whose selection covers a tile of the app's own colours.
fn tiles(list: &ListState<u32>, theme: &Theme) -> impl IntoElement + use<> {
    let (accent, on_accent, ink) = (theme.accent, theme.text.on_accent, theme.text.secondary);
    nd_virtual::list("tiles", list, move |_, _, _| {
        let target = nd_virtual::list_selection_target().bg(accent).text_color(on_accent);
        h_flex()
            .w_full()
            .child(div().relative().flex_1().child(target).child(text("Tile").text_color(ink)))
            .child(div().flex_1().child(text("Beside it").text_color(ink)))
    })
    .selected(0)
    .inset()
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

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: nd_ui::WindowId,
    page: Entity<Page>,
}

impl Rig {
    fn open() -> Self {
        let text = current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), current_headless_renderer);
        let mut opened = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("page").size(size(px(320.), px(520.)));
                let handle = app.open_window(options, |_, cx| {
                    cx.new(|cx| {
                        let mut list = ListState::new(cx);
                        list.set_items([0, 1], cx);
                        Page { theme: registry(Scheme::Light).app_theme().clone(), list }
                    })
                });
                opened = Some((handle.id(), handle.root().clone()));
            })
        });
        let (window, page) = opened.unwrap();
        Self { cx, host, window, page }
    }

    /// The new palette, to the backend and to the app, as `nd` hands it over.
    fn show(&mut self, scheme: Scheme) {
        let theme = registry(scheme);
        self.host.backend().set_theme(theme.clone());
        let theme = theme.app_theme().clone();
        let (host, page) = (&self.host, &self.page);
        self.cx.update(|cx| host.update(cx, |app| page.update(app, |page, cx| (page.theme = theme, cx.notify()).1)));
    }

    fn picture(&mut self) -> image::RgbaImage {
        self.cx.capture_screenshot(self.host.window_handle(self.window).unwrap()).unwrap()
    }

    /// Runs what was asked for the next frame, and says how much that was.
    fn asked(&mut self) -> usize {
        let handle = self.host.window_handle(self.window).unwrap();
        self.cx.update(|cx| handle.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap())
    }

    fn settled(&mut self) -> image::RgbaImage {
        for _ in 0..4 {
            self.cx.run_until_parked();
            self.asked();
            self.cx.update(|cx| {
                self.host.pump(cx);
                self.host.draw(cx);
            });
        }
        assert_eq!(self.asked(), 0, "at rest");
        self.picture()
    }
}

#[test]
fn a_new_palette_is_whole_in_its_first_frame_and_asks_for_no_other() {
    if common::no_captures() {
        return;
    }
    // A window that opens in a scheme has never drawn the other.
    let [light, dark] = [Scheme::Light, Scheme::Dark].map(|scheme| {
        let mut rig = Rig::open();
        rig.show(scheme);
        rig.settled()
    });
    assert!(apart(&light, &dark) > 100);

    let mut rig = Rig::open();
    rig.settled();
    let mut check = |changes: &[Scheme], want: &image::RgbaImage| {
        changes.iter().for_each(|scheme| rig.show(*scheme));
        let first = rig.picture();
        if let Some(dir) = std::env::var_os("ND_SHOTS") {
            first.save(std::path::Path::new(&dir).join(format!("{changes:?}.png"))).unwrap();
        }
        assert_eq!(apart(&first, want), 0, "{changes:?}: the first frame");
        assert_eq!(rig.asked(), 0, "{changes:?}: frames asked for");
        assert_eq!(apart(&rig.settled(), want), 0, "{changes:?}: later");
    };
    check(&[Scheme::Dark], &dark);
    check(&[Scheme::Light], &light);
    // Again before the first change was a frame old.
    check(&[Scheme::Dark, Scheme::Light], &light);
    check(&[Scheme::Dark, Scheme::Light, Scheme::Dark], &dark);
}
