//! How each platform's own viewer lays out its controls: GNOME's floating bar, Windows' command
//! bar and media transport, Quick Look on macOS.

use crate::prelude::*;
use crate::theme::Preset;

/// Windows: a video's controls are docked under it in two rows, commands have their names
/// beside them.
pub(super) fn is_docked() -> bool {
    Preset::current() == Preset::Fluent
}

/// macOS: a picture has no controls over it, and is turned from the header.
pub(super) fn is_quick_look() -> bool {
    Preset::current() == Preset::MacOs
}

/// A floating bar over the content.
pub(super) fn bar(theme: &Theme) -> Div {
    let row = h_flex().items_center().bg(theme.surface.osd).text_color(theme.text.on_osd);
    match Preset::current() {
        Preset::Adwaita => row
            .gap(theme.spacing.xs)
            .px(theme.spacing.sm)
            .py(theme.spacing.xs)
            .rounded(theme.radius.lg)
            .theme(|t| t.appearance(Appearance::Dark)),
        Preset::Fluent => row
            .gap(theme.spacing.xs)
            .p(theme.spacing.xs)
            .rounded(theme.radius.md)
            .border_1()
            .border_color(theme.border.subtle)
            .shadow_md(),
        Preset::MacOs => row
            .gap(theme.spacing.sm)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .rounded(theme.radius.lg)
            .border_1()
            .border_color(theme.border.subtle)
            .shadow_md(),
        Preset::Plain => row.gap(theme.spacing.xs).px(theme.spacing.sm).py(theme.spacing.xs).rounded(theme.radius.lg),
    }
}

/// What the controls sit on: `wide` for the ones of a video.
pub(super) fn controls(theme: &Theme, wide: bool) -> Div {
    match Preset::current() {
        Preset::Fluent if wide => div()
            .w_full()
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .bg(theme.surface.osd)
            .text_color(theme.text.on_osd)
            .border_t_1()
            .border_color(theme.border.subtle),
        Preset::MacOs if wide => bar(theme).w_full().max_w(px(560.)),
        _ if wide => bar(theme).w_full().max_w(px(720.)),
        _ => bar(theme),
    }
}

/// Between groups of commands, where the platform draws one.
pub(super) fn divider(theme: &Theme) -> Option<AnyElement> {
    is_docked()
        .then(|| div().w(px(1.)).h(theme.control.small).mx(theme.spacing.xs).bg(theme.border.subtle).into_any_element())
}
