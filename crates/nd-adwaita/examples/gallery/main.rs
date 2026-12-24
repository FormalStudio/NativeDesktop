//! Every control in every state, in a window. `d` changes between light and dark, `s` between
//! libadwaita's controls and GNOME Shell's, `p` between GNOME's colours and three hard palettes. `m`
//! plays the icons that change into each other, `t` at a tenth of the speed.
//!
//! `cargo run -p nd-adwaita --example gallery`

mod specimens;

use std::time::Instant;

use nd_adwaita::Grid;
use nd_gpui::gpui::{
    AppContext, Bounds, Context, Div, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, Styled, Window, WindowBounds, WindowOptions, div, px, size,
};
use nd_theme::{Scheme, Theme};

struct Gallery {
    focus: FocusHandle,
    dark: bool,
    shell: bool,
    palette: usize,
    morphs: Option<Morphs>,
    places: specimens::Places,
}

/// The page of icons that change into each other, back and forth on its own clock.
struct Morphs {
    drawn: Instant,
    clock: f64,
    flipped: f64,
    second: bool,
    slow: bool,
}

impl Morphs {
    fn new() -> Self {
        Self { drawn: Instant::now(), clock: 0., flipped: 0., second: false, slow: false }
    }

    fn tick(&mut self) {
        let passed = self.drawn.elapsed().as_secs_f64();
        self.drawn = Instant::now();
        self.clock += if self.slow { passed / 10. } else { passed };
        if self.clock - self.flipped > if self.slow { 0.4 } else { 1.2 } {
            self.flipped = self.clock;
            self.second = !self.second;
        }
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scheme = if self.dark { Scheme::Dark } else { Scheme::Light };
        let theme = specimens::theme(scheme, self.palette.checked_sub(1).map(|i| specimens::HARD[i].1));
        let grid = Grid::of(window);
        let page = if let Some(morphs) = &mut self.morphs {
            morphs.tick();
            window.request_animation_frame();
            nd_adwaita::icon::use_symbolic(true);
            let icons = specimens::changing(morphs.second, theme.text.primary, Some(morphs.clock));
            let icons = icons.flex_wrap().content_start().size_full().p(px(18.)).gap_x(px(60.));
            icons.bg(theme.surface.base).text_color(theme.text.primary)
        } else {
            nd_adwaita::icon::use_symbolic(false);
            self.controls(&theme, grid)
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "d" => this.dark = !this.dark,
                    "s" => this.shell = !this.shell,
                    "p" => this.palette = (this.palette + 1) % (specimens::HARD.len() + 1),
                    "m" => this.morphs = if this.morphs.is_some() { None } else { Some(Morphs::new()) },
                    "t" => {
                        if let Some(morphs) = &mut this.morphs {
                            morphs.slow = !morphs.slow;
                        }
                    }
                    _ => return,
                }
                cx.notify();
            }))
            .child(page)
    }
}

impl Gallery {
    fn controls(&self, theme: &Theme, grid: Grid) -> Div {
        let (all, ground) = if self.shell {
            (specimens::shell(theme, grid), theme.surface.osd)
        } else {
            (specimens::window(theme, grid), theme.surface.base)
        };
        specimens::sheet(all, ground, theme, &self.places)
    }
}

fn main() {
    // Reads the desktop's icon theme.
    #[cfg(target_os = "linux")]
    nd_icons::theme_name();
    nd_gpui::gpui_platform::application().run(|cx| {
        let bounds = Bounds::centered(None, size(px(1720.), px(1040.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                Gallery { focus, dark: false, shell: false, palette: 0, morphs: None, places: Default::default() }
            })
        })
        .expect("window");
    });
}
