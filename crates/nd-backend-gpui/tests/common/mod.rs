/// Whether GPUI has no renderer to draw a frame with off screen, as on Windows. Says so, for a
/// test that then returns before its pixel checks.
pub fn no_captures() -> bool {
    let none = nd_gpui::gpui_platform::current_headless_renderer().ok().flatten().is_none();
    if none {
        println!("skipped: GPUI has no headless renderer on this OS");
    }
    none
}
