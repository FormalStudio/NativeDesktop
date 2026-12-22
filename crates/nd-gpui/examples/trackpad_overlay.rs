//! The composition subsurface exercised by `scripts/wayland-gestures --fast`.

use nd_gpui::gpui::{
    App, AppContext, CompositionSurfaceId, Context, DispatchPhase, HitboxBehavior, IntoElement, ParentElement, Render,
    Styled, TrackpadEvent, Window, WindowOptions, black, canvas, div, fill, white,
};
use nd_gpui::gpui_platform;

struct Pad(CompositionSurfaceId);

impl Render for Pad {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let surface = self.0;
        div().size_full().bg(black()).child(
            canvas(
                move |bounds, window, _| {
                    window
                        .with_composition_surface(surface, |window| {
                            window.insert_hitbox(bounds, HitboxBehavior::Normal);
                        })
                        .unwrap()
                },
                move |bounds, _, window, _| {
                    window
                        .with_composition_surface(surface, |window| window.paint_quad(fill(bounds, white())))
                        .unwrap();
                    window.on_mouse_event(move |event: &TrackpadEvent, phase, _, _| {
                        if phase == DispatchPhase::Capture {
                            println!("{:?} {:?}", event.phase, event.gesture);
                        }
                    });
                },
            )
            .size_full(),
        )
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        cx.open_window(WindowOptions::default(), |window, cx| {
            let surface = window.enable_window_composition().unwrap().create_gpui_surface(None).unwrap();
            cx.new(|_| Pad(surface.id()))
        })
        .unwrap();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
