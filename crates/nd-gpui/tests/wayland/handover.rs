//! A window given to another process to open one over, and the window that process opens. Needs what
//! the tests in main.rs do.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
mod harness;

use compositor::Compositor;
use harness::{app, until};
use nd_gpui::gpui::{
    AppContext as _, AsyncApp, Bounds, Context, ForeignParent, IntoElement, Render, Styled as _, Window, WindowBounds,
    WindowHandle, WindowHandover, WindowKind, WindowOptions, div, px, rgb, size,
};

struct Red;

impl Render for Red {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0xff0000))
    }
}

async fn open(compositor: &Compositor, cx: &mut AsyncApp, given: WindowHandover) -> WindowHandle<Red> {
    let before = drawn(compositor);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Default::default(),
            size: size(px(300.), px(200.)),
        })),
        titlebar: None,
        kind: if given.parent.is_some() { WindowKind::Floating } else { WindowKind::Normal },
        foreign_parent: given.parent,
        activation_token: given.activation_token,
        ..Default::default()
    };
    let window = cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| Red))).expect("a window");
    until(cx, "its first picture", || drawn(compositor) > before).await;
    window
}

fn drawn(compositor: &Compositor) -> usize {
    (1..400).filter(|id| compositor.surface(*id).pictures > 0).count()
}

#[test]
fn a_window_goes_to_another_process_and_its_window_opens_over_it() {
    app("a_window_goes_to_another_process_and_its_window_opens_over_it", async |compositor, cx| {
        let window = open(&compositor, cx, WindowHandover::default()).await;
        let given = window.update(cx, |_, window, _| window.hand_over()).expect("the window is open").await;
        assert_eq!(given.activation_token, None, "nobody has pressed anything");
        let surface = compositor.handover().exported[0];
        let parent = Some(ForeignParent::Wayland(format!("window-{surface}")));
        assert_eq!(given.parent, parent);

        compositor.press(500);
        cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
        let given = window.update(cx, |_, window, _| window.hand_over()).expect("the window is open").await;
        assert_eq!(given, WindowHandover { parent, activation_token: Some("token-500".into()) });
        let seen = compositor.handover();
        assert_eq!((seen.tokens, seen.exported.len()), (vec![(500, surface)], 1), "one handle for both");

        // The other process: here the same one, which the compositor cannot tell.
        let child = open(&compositor, cx, given).await;
        let seen = compositor.handover();
        let [(token, activated)] = &seen.activated[..] else { panic!("{seen:?}") };
        assert_eq!(token, "token-500");
        assert_ne!(*activated, surface);
        assert_eq!(seen.children, [(format!("window-{surface}"), *activated)]);

        child.update(cx, |_, window, _| window.remove_window()).expect("the window is open");
        assert_eq!(compositor.handover().exports, 1, "the handle holds while its window is open");
        window.update(cx, |_, window, _| window.remove_window()).expect("the window is open");
        until(cx, "the handle goes with its window", || compositor.handover().exports == 0).await;
    });
}
