/// Whether GPUI has no renderer to draw a frame with off screen, as on Windows. Says so, for a
/// test that then leaves its pixel checks out. A renderer that fails to start is an error.
pub fn no_captures() -> bool {
    let none = nd_gpui::gpui_platform::current_headless_renderer().expect("initializing headless renderer").is_none();
    if none {
        println!("skipped: GPUI has no headless renderer on this OS");
    }
    none
}
