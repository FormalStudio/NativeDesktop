//! Every control in every state, in a window. `d` changes between light and dark, `s` between
//! libadwaita's controls and GNOME Shell's, `p` between GNOME's colours and three hard palettes.
//!
//! `cargo run -p nd-adwaita --example gallery`

mod specimens;

use nd_adwaita::Grid;
use nd_gpui::gpui::{
    AppContext, Bounds, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    Styled, Window, WindowBounds, WindowOptions, div, px, size,
};
use nd_theme::Scheme;

struct Gallery {
    focus: FocusHandle,
    dark: bool,
    shell: bool,
    palette: usize,
    places: specimens::Places,
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scheme = if self.dark { Scheme::Dark } else { Scheme::Light };
        let theme = specimens::theme(scheme, self.palette.checked_sub(1).map(|i| specimens::HARD[i].1));
        let grid = Grid::of(window);
        let (all, ground) = if self.shell {
            (specimens::shell(&theme, grid), theme.surface.osd)
        } else {
            (specimens::window(&theme, grid), theme.surface.base)
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "d" => this.dark = !this.dark,
                    "s" => this.shell = !this.shell,
                    "p" => this.palette = (this.palette + 1) % (specimens::HARD.len() + 1),
                    _ => return,
                }
                cx.notify();
            }))
            .child(specimens::sheet(all, ground, &theme, &self.places))
    }
}

fn main() {
    nd_gpui::gpui_platform::application().run(|cx| {
        let bounds = Bounds::centered(None, size(px(1720.), px(1040.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                Gallery { focus, dark: false, shell: false, palette: 0, places: Default::default() }
            })
        })
        .expect("window");
    });
}
