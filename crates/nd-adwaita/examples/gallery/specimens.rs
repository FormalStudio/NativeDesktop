//! Every control in every state, for the gallery and for the tests that draw and measure them.

use std::cell::RefCell;
use std::rc::Rc;

use nd_adwaita::button::{self, Face};
use nd_adwaita::check::{Mark, check, radio, switch};
use nd_adwaita::shell::{Shell, Tile};
use nd_adwaita::{
    Button, Glyph, Grid, Look, Pointer, Sign, State, field, group, list, menu, morph, notice, range, ring, scroll,
    surface,
};
use nd_gpui::gpui::{
    AnyElement, Axis, Bounds, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels,
    SharedString, Stateful, Styled, canvas, div, prelude::FluentBuilder, px,
};
use nd_icons::Icon;
use nd_theme::{Ground, MatugenTheme, OsTheme, Preset, Scheme, Theme, ThemeRegistry};

/// What has to read in a specimen, and how well.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reads {
    /// Nothing to check: a state GNOME leaves faint on purpose, or a shape with no meaning.
    Free,
    /// Its text on its own fill, at 4.5:1.
    Text,
    /// A mark on its fill, at 3:1.
    Mark,
    /// The part at this share of its width and height against the ground beside it, at 3:1.
    Part(f32, f32),
}

pub struct Specimen {
    pub row: &'static str,
    pub state: &'static str,
    pub reads: Reads,
    pub element: AnyElement,
}

/// Where each specimen was laid out, by row and state.
pub type Places = Rc<RefCell<Vec<(&'static str, &'static str, Reads, Bounds<Pixels>)>>>;

const POINTER: [(&str, State); 3] = [("rest", State::Rest), ("hovered", State::Hovered), ("pressed", State::Pressed)];

fn id(name: &'static str) -> Stateful<Div> {
    thread_local!(static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
    let n = NEXT.with(|next| next.replace(next.get() + 1));
    div().id(ElementId::NamedInteger(name.into(), n))
}

/// A round button with an icon, as a header bar has it.
fn push(look: &Look, kind: Button, face: Face, state: State, focused: bool, theme: &Theme) -> Div {
    let fills = kind.fills(theme);
    let button = button::filled(id("button").rounded(look.radius), fills, &Pointer::At(state));
    let button = button::face(button, face, fills.ink, look.control_height, None);
    div().relative().flex_none().child(button).children(focused.then(|| button::focus_ring(look, kind, look.radius)))
}

/// libadwaita's controls, for a window.
pub fn window(theme: &Theme, grid: Grid) -> Vec<Specimen> {
    // A ring that settles is not there yet on the first frame.
    let still = |theme: &Theme| Look { ring_settles: false, ..Look::of(theme).on_grid(grid) };
    let look = &still(theme);
    let mut all = Vec::new();
    let mut add = |row, state, reads, element: AnyElement| all.push(Specimen { row, state, reads, element });

    for (row, kind) in [
        ("button", Button::Regular),
        ("flat button", Button::Flat),
        ("suggested button", Button::Suggested),
        ("destructive button", Button::Destructive),
        ("toggle button", Button::Checked),
        ("flat toggle button", Button::FlatChecked),
    ] {
        for (state, at) in POINTER {
            let face = Face::Label("Open".into());
            add(row, state, Reads::Text, push(look, kind, face, at, false, theme).into_any_element());
        }
        let face = Face::Label("Open".into());
        add(row, "focused", Reads::Text, push(look, kind, face, State::Rest, true, theme).into_any_element());
        let face = Face::Leading(Glyph::of(Icon::Plus), "Add".into());
        add(row, "with icon", Reads::Text, push(look, kind, face, State::Rest, false, theme).into_any_element());
        let face = Face::Icon(Glyph::Search, look.icon_size);
        add(row, "icon", Reads::Mark, push(look, kind, face, State::Rest, false, theme).into_any_element());
    }

    for (row, mark) in [("check", Mark::Off), ("check, on", Mark::On), ("check, mixed", Mark::Mixed)] {
        let reads = if mark == Mark::Off { Reads::Free } else { Reads::Part(0.5, 0.08) };
        for (state, at) in POINTER {
            add(row, state, reads, check(look, mark, &Pointer::At(at)).into_any_element());
        }
        let focused = ring::with_focus(look, true, look.check_radius, check(look, mark, &Pointer::REST));
        add(row, "focused", Reads::Free, focused.into_any_element());
        let faint = check(&look.faint(theme.surface.base), mark, &Pointer::REST);
        add(row, "disabled", Reads::Free, faint.into_any_element());
    }
    for (row, on) in [("radio", false), ("radio, on", true)] {
        let reads = if on { Reads::Part(0.5, 0.12) } else { Reads::Free };
        for (state, at) in POINTER {
            add(row, state, reads, radio(look, on, &Pointer::At(at)).into_any_element());
        }
        let focused = ring::with_focus(look, true, look.check_size / 2., radio(look, on, &Pointer::REST));
        add(row, "focused", Reads::Free, focused.into_any_element());
        let faint = radio(&look.faint(theme.surface.base), on, &Pointer::REST);
        add(row, "disabled", Reads::Free, faint.into_any_element());
    }
    for (row, on) in [("switch", false), ("switch, on", true)] {
        let at_end = if on { 1. } else { 0. };
        let reads = if on { Reads::Part(0.25, 0.5) } else { Reads::Free };
        for (state, at) in POINTER {
            add(row, state, reads, switch(look, at_end, on, &Pointer::At(at)).into_any_element());
        }
        let round = look.switch_height / 2.;
        let focused = ring::with_focus(look, true, round, switch(look, at_end, on, &Pointer::REST));
        add(row, "focused", Reads::Free, focused.into_any_element());
        add(row, "half way", Reads::Free, switch(look, 0.5, on, &Pointer::REST).into_any_element());
        let faint = switch(&look.faint(theme.surface.base), at_end, on, &Pointer::REST);
        add(row, "disabled", Reads::Free, faint.into_any_element());
    }

    for (state, at, ticks, pointer, focused) in [
        ("rest", 0.3, 0, State::Rest, false),
        ("hovered", 0.3, 0, State::Hovered, false),
        ("focused", 0.6, 0, State::Rest, true),
        ("with marks", 0.5, 5, State::Rest, false),
        ("at the end", 1., 0, State::Rest, false),
        ("disabled", 0.3, 0, State::Rest, false),
    ] {
        let look = &if state == "disabled" { look.faint(theme.surface.base) } else { *look };
        let pointer = Pointer::At(pointer);
        let thumb = range::thumb(look, &pointer, focused);
        let range = range::Range { vertical: false, at, ticks, fill_answers: true };
        let slider = range::slider(look, range, &pointer, thumb);
        let reads = if ticks == 0 && state != "disabled" { Reads::Part(0.1, 0.5) } else { Reads::Free };
        let room = div().relative().w(look.slider_min_length).h(range::slider_cross(look, ticks));
        add("slider", state, reads, room.child(slider).into_any_element());
    }
    for (state, value, phase) in [
        ("empty", Some(0.), 0.),
        ("3%", Some(0.03), 0.),
        ("40%", Some(0.4), 0.),
        ("full", Some(1.), 0.),
        ("busy", None, 0.5),
    ] {
        let reads = if state == "40%" || state == "full" { Reads::Part(0.2, 0.5) } else { Reads::Free };
        let bar = range::progress_bar(look, value, phase).w(look.slider_min_length);
        add("progress", state, reads, bar.into_any_element());
    }
    for (state, value) in [("empty", 0.), ("30%", 0.3), ("full", 1.)] {
        add("circular progress", state, Reads::Free, range::circular(look, Some(value), 0., true).into_any_element());
    }
    add("circular progress", "spinner", Reads::Free, range::spinner(look, 0.1, look.text).into_any_element());

    for (state, focused, text, ink) in [
        ("rest", false, "Text", look.text),
        ("focused", true, "Text", look.text),
        ("placeholder", false, "Search Files", look.secondary_text),
    ] {
        let entry = div().flex().items_center().w(px(150.)).h(look.entry_height()).px(look.field_padding_x);
        let entry = field::entry(look, entry, focused).text_color(ink).child(text);
        add("entry", state, Reads::Text, entry.into_any_element());
    }

    for (state, at) in [("first", 0), ("middle", 1), ("last", 2)] {
        let side = |i: usize, title: &'static str| {
            group::toggle(look, div().relative())
                .when(i == at, |toggle| toggle.child(group::active(look).absolute().inset_0()))
                .child(div().relative().child(title))
        };
        let track = group::track(look, div().relative().p(group::inset(look)).w(px(180.)))
            .child(side(0, "Day"))
            .child(group::divider(look, at == 2))
            .child(side(1, "Week"))
            .child(group::divider(look, at == 0))
            .child(side(2, "Year"));
        add("toggle group", state, Reads::Text, track.into_any_element());
    }
    for at in 0..3 {
        let state = ["first", "middle", "last"][at];
        add("page dots", state, Reads::Free, group::pages(look, 3, at).into_any_element());
    }

    // What lies on a card, a popover or a dialog takes that ground's colours.
    let [card, over, dialog] = [Ground::Raised, Ground::Overlay, Ground::Dialog].map(|ground| theme.on(ground));
    let rows = |checked: bool| {
        let (outer, theme, look) = (theme, &card, &still(&card));
        let line = |title: &'static str, end: AnyElement| list::row(theme).justify_between().child(title).child(end);
        list::boxed(outer)
            .w(px(230.))
            .text_color(look.text)
            .child(line(
                "Dark Style",
                switch(look, if checked { 1. } else { 0. }, checked, &Pointer::REST).into_any_element(),
            ))
            .child(list::hairline(grid, theme.shade, false))
            .child(line(
                "Show Hidden Files",
                check(look, if checked { Mark::On } else { Mark::Off }, &Pointer::REST).into_any_element(),
            ))
    };
    add("boxed list", "off", Reads::Text, rows(false).into_any_element());
    add("boxed list", "on", Reads::Text, rows(true).into_any_element());

    let look = &still(&over);
    let row = |label: &'static str, mark: Option<menu::Mark>, lit: bool| {
        menu::item(
            look.text,
            look.radius,
            id("menu-row").flex().items_center().h(look.menu_row_height).px(menu::PADDING),
            lit,
        )
        .children(mark.map(|mark| menu::mark(look.text, grid, mark)))
        .child(label)
    };
    let popover = surface::popover(look, div().flex().flex_col().w(px(190.)).p(menu::INSET).text_color(look.text))
        .child(row("Grid View", Some(menu::Mark::Radio(true)), false))
        .child(row("List View", Some(menu::Mark::Radio(false)), true))
        .child(menu::separator(look.text))
        .child(row("Show Preview", Some(menu::Mark::Check), false))
        .child(row("Rename…", Some(menu::Mark::Room), false));
    add("menu", "open", Reads::Text, popover.into_any_element());
    let tip = surface::Tip::of(theme).apply(div(), grid).child("Main Menu");
    add("menu", "tooltip", Reads::Text, tip.into_any_element());
    let sheet =
        surface::sheet(div().w(px(200.)).p(px(24.)), &dialog, theme.surface.dialog, surface::DIALOG_RADIUS, grid)
            .text_color(dialog.text.primary);
    add("menu", "dialog", Reads::Text, sheet.child("Discard Changes?").into_any_element());

    let toast = notice::toast(theme, id("toast"), "Message Deleted".into(), px(360.)).child(notice::button(
        theme,
        id("undo"),
        "Undo".into(),
    ));
    add("notice", "toast", Reads::Text, toast.into_any_element());
    let banner = notice::banner(theme, id("banner").w(px(260.)), "Changes Are Not Saved".into(), 0.);
    add("notice", "banner", Reads::Text, banner.into_any_element());

    for (state, wide, over) in [("thin", 0., false), ("wide", 1., false), ("held", 1., true)] {
        let bar = scroll::Bar { axis: Axis::Vertical, view: 110., thumb: 12., length: 44., wide, over, held: over };
        let view = div().relative().w(px(60.)).h(px(110.)).bg(theme.palette.surface);
        let bars = scroll::bar(look.text, theme.scrollbar_outline, grid, bar);
        add("scrollbar", state, Reads::Free, view.children(bars).into_any_element());
    }
    all
}

/// GNOME Shell's controls, for a desktop.
pub fn shell(theme: &Theme, grid: Grid) -> Vec<Specimen> {
    let shell = &Shell::of(theme).on_grid(grid);
    let mut all = Vec::new();
    let mut add = |row, state, reads, element: AnyElement| all.push(Specimen { row, state, reads, element });
    // The bar's ground is the desktop's own: black, as GNOME has it.
    let ink = theme.widget.on_tip;
    let bar = |child: AnyElement| {
        div().flex().items_center().h(nd_adwaita::shell::BAR_HEIGHT).px(px(4.)).bg(shell.shadow).child(child)
    };

    for (state, at) in POINTER {
        let clock = shell.bar_button(id("clock"), ink, false, &Pointer::At(at)).child("24 Dec 12:30");
        add("bar button", state, Reads::Text, bar(clock.into_any_element()).into_any_element());
    }
    let clock = shell.bar_button(id("clock"), ink, true, &Pointer::REST).child("24 Dec 12:30");
    add("bar button", "open", Reads::Text, bar(clock.into_any_element()).into_any_element());
    for (state, at) in [("first", 0.), ("between", 0.5), ("last", 3.)] {
        add("workspace dots", state, Reads::Free, bar(shell.dots(ink, 4, at).into_any_element()).into_any_element());
    }

    for (row, on) in [("tile", false), ("tile, on", true)] {
        let tile = |joined| Tile {
            icon: Glyph::of(Icon::Globe),
            title: "Network".into(),
            subtitle: Some("Office".into()),
            on,
            joined,
        };
        for (state, at) in POINTER {
            let drawn = shell.tile(id("tile"), tile(false), &Pointer::At(at));
            add(row, state, Reads::Text, drawn.into_any_element());
        }
        let joined = div().flex().child(shell.tile(id("tile"), tile(true), &Pointer::REST)).children(shell.tile_menu(
            id("tile-menu"),
            on,
            &Pointer::REST,
        ));
        add(row, "with menu", Reads::Text, joined.into_any_element());
        let focused = div()
            .relative()
            .child(shell.tile(id("tile"), tile(false), &Pointer::REST))
            .child(shell.focus_ring(on, nd_adwaita::shell::TILE_HEIGHT / 2.));
        add(row, "focused", Reads::Text, focused.into_any_element());
    }
    for (row, flat) in [("round button", false), ("small round button", true)] {
        for (state, at) in POINTER {
            let button = shell.round_button(id("round"), Glyph::of(Icon::Lock), flat, &Pointer::At(at));
            add(row, state, Reads::Mark, button.into_any_element());
        }
    }

    let row = |label: &'static str, state: State| shell.menu_row(id("row"), &Pointer::At(state)).child(label);
    let open = shell
        .menu()
        .child(row("Suspend", State::Rest))
        .child(row("Restart…", State::Hovered))
        .child(shell.menu_separator())
        .child(row("Log Out…", State::Pressed));
    add("menu", "open", Reads::Text, open.into_any_element());
    let notification = shell
        .banner()
        .w(px(320.))
        .child("Backup Finished")
        .child(div().text_color(shell.text_second).child("All files are up to date"));
    add("menu", "notification", Reads::Text, notification.into_any_element());
    for (state, level) in [("volume", 0.4), ("muted", 0.)] {
        let icon = Glyph::of(if level > 0. { Icon::Volume2 } else { Icon::VolumeX });
        add("volume", state, Reads::Text, shell.osd(icon, Some("Speakers".into()), Some(level)).into_any_element());
    }
    for (state, at, running) in
        [("rest", State::Rest, false), ("running", State::Rest, true), ("hovered", State::Hovered, true)]
    {
        let icon = div().size(px(48.)).rounded(px(11.)).bg(shell.accent[0]);
        let item = shell.dash_item(id("app"), icon, px(48.), shell.text, running, &Pointer::At(at));
        add("dash item", state, Reads::Free, item.into_any_element());
    }
    all
}

/// Every two icons that change into each other, by what they stand for.
pub fn pairs() -> Vec<(&'static str, Sign, Sign)> {
    let of = |icon: Icon, name: &'static str| Sign::from(Glyph::symbolic(icon, name));
    let next = of(Icon::ChevronRight, "go-next-symbolic");
    let high = of(Icon::Volume2, "audio-volume-high-symbolic");
    let online = of(Icon::Globe, "network-wireless-signal-excellent-symbolic");
    let download = of(Icon::Download, "folder-download-symbolic");
    let done = of(Icon::Check, "object-select-symbolic");
    let close = of(Icon::X, "window-close-symbolic");
    let down = of(Icon::ChevronDown, "pan-down-symbolic");
    vec![
        ("play", of(Icon::Play, "media-playback-start-symbolic"), of(Icon::Pause, "media-playback-pause-symbolic")),
        ("menu", of(Icon::Menu, "open-menu-symbolic"), close),
        ("add", of(Icon::Plus, "list-add-symbolic"), close),
        ("disclose", of(Icon::ChevronRight, "pan-end-symbolic"), down),
        ("unfold", down, of(Icon::ChevronUp, "pan-up-symbolic")),
        ("disclose, large", next, down),
        ("direction", next, of(Icon::ChevronLeft, "go-previous-symbolic")),
        ("volume", of(Icon::Volume, "audio-volume-low-symbolic"), high),
        ("mute", high, of(Icon::VolumeX, "audio-volume-muted-symbolic")),
        ("signal", of(Icon::Globe, "network-wireless-signal-weak-symbolic"), online),
        ("wi-fi off", online, of(Icon::Globe, "network-wireless-disabled-symbolic")),
        (
            "microphone",
            of(Icon::MicVocal, "audio-input-microphone-symbolic"),
            of(Icon::MicVocal, "microphone-disabled-symbolic"),
        ),
        (
            "notifications",
            of(Icon::Info, "preferences-system-notifications-symbolic"),
            of(Icon::BellOff, "notifications-disabled-symbolic"),
        ),
        ("password", of(Icon::Eye, "view-reveal-symbolic"), of(Icon::EyeOff, "view-conceal-symbolic")),
        ("favourite", of(Icon::Star, "non-starred-symbolic"), of(Icon::Star, "starred-symbolic")),
        ("dark style", of(Icon::Lightbulb, "weather-clear-symbolic"), of(Icon::Moon, "weather-clear-night-symbolic")),
        ("copy", of(Icon::Copy, "edit-copy-symbolic"), done),
        ("download", download, done),
        ("progress", download, Sign::Progress(0.7)),
        ("finished", Sign::Progress(1.), done),
        ("lock", of(Icon::Lock, "changes-prevent-symbolic"), of(Icon::Lock, "changes-allow-symbolic")),
        ("full screen", of(Icon::Square, "view-fullscreen-symbolic"), of(Icon::Square, "view-restore-symbolic")),
        ("sidebar", Sign::Sidebar { right: false, shown: true }, Sign::Sidebar { right: false, shown: false }),
        ("right sidebar", Sign::Sidebar { right: true, shown: true }, Sign::Sidebar { right: true, shown: false }),
    ]
}

/// The sizes [`changing`] draws a pair at, and the height of its rows.
pub const LARGE: f32 = 64.;
pub const SMALL: f32 = 16.;
pub const ROW: f32 = 72.;

/// All [`pairs`] under each other, large and at the size of a button's icon, on their first or
/// second icon at `time`, each with its name.
pub fn changing(second: bool, ink: Hsla, time: Option<f64>) -> Div {
    div().flex().flex_col().children(pairs().into_iter().map(|(name, first, then)| {
        let icon = |id: &'static str, size: f32| {
            morph(id, if second { then } else { first }, px(size), ink, px(size / 12.), time)
        };
        div()
            .id(ElementId::Name(name.into()))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(ROW))
            .child(icon("large", LARGE))
            .child(icon("small", SMALL))
            .child(name)
    }))
}

/// The specimens as rows on a page: each row's name, then its states with their names under them.
pub fn sheet(all: Vec<Specimen>, ground: Hsla, theme: &Theme, places: &Places) -> Div {
    places.borrow_mut().clear();
    let caption = |text: &'static str| {
        div().text_size(px(10.)).line_height(px(12.)).text_color(theme.text.secondary).child(SharedString::from(text))
    };
    let mut rows: Vec<(&'static str, Vec<AnyElement>)> = Vec::new();
    for Specimen { row, state, reads, element } in all {
        let places = places.clone();
        // Inside the specimen's own box, so it has that box's bounds.
        let measure =
            canvas(move |bounds, _, _| places.borrow_mut().push((row, state, reads, bounds)), |_, _, _, _| ())
                .absolute()
                .inset_0();
        let cell = div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .child(div().relative().flex_none().child(element).child(measure))
            .child(caption(state));
        match rows.last_mut() {
            Some((name, cells)) if *name == row => cells.push(cell.into_any_element()),
            _ => rows.push((row, vec![cell.into_any_element()])),
        }
    }
    div()
        .flex()
        .flex_col()
        .flex_wrap()
        .size_full()
        .p(px(18.))
        .gap_x(px(30.))
        .gap_y(px(12.))
        .content_start()
        .items_start()
        .bg(ground)
        .text_color(theme.text.primary)
        .font(theme.body_font().clone())
        .text_size(theme.text_styles[nd_theme::TextStyle::Body].size)
        .line_height(theme.text_styles[nd_theme::TextStyle::Body].line_height)
        .children(rows.into_iter().map(|(name, cells)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(16.))
                .child(div().w(px(104.)).flex_none().child(caption(name)))
                .children(cells)
        }))
}

/// GNOME's theme, in the colours of a matugen palette if one is given.
pub fn theme(scheme: Scheme, palette: Option<&str>) -> Theme {
    let mut registry = ThemeRegistry::new(Preset::Adwaita);
    registry.set_os(OsTheme { scheme: Some(scheme), ..OsTheme::default() });
    if let Some(palette) = palette {
        registry.set_matugen(Some(MatugenTheme::parse(palette).expect("palette")));
    }
    registry.app_theme().clone()
}

/// Palettes a wallpaper can give that GNOME's own colours never test: an accent close to white, one
/// close to black, and one whose tone lies between so neither white nor black is far from it.
pub const HARD: [(&str, &str); 3] = [
    (
        "pale yellow",
        r##"{"colors": {
        "light": {"surface": "#fffbd6", "surface_container": "#fff7b0", "surface_container_high": "#fffde6",
            "on_surface": "#4a4600", "on_surface_variant": "#857d1c", "outline": "#a39b3a", "outline_variant": "#e9e08a",
            "primary": "#fff04a", "on_primary": "#ffffff", "error": "#ff9a6b", "secondary_container": "#fff48c"},
        "dark": {"surface": "#1b1a00", "surface_container": "#2a2800", "surface_container_high": "#3a3700",
            "on_surface": "#d8d06a", "on_surface_variant": "#7f7a33", "outline": "#6c6729", "outline_variant": "#3f3c0c",
            "primary": "#fff04a", "on_primary": "#ffffff", "error": "#ffb59a", "secondary_container": "#4b4700"}}}"##,
    ),
    (
        "near black blue",
        r##"{"colors": {
        "light": {"surface": "#c9cbe8", "surface_container": "#b9bbdf", "surface_container_high": "#d6d8f2",
            "on_surface": "#23243d", "on_surface_variant": "#5d5f86", "outline": "#7476a0", "outline_variant": "#a3a5cc",
            "primary": "#0a0b3a", "on_primary": "#23243d", "error": "#4a0010", "secondary_container": "#9fa1d0"},
        "dark": {"surface": "#05050f", "surface_container": "#0a0a1a", "surface_container_high": "#11122a",
            "on_surface": "#9092c4", "on_surface_variant": "#4e5080", "outline": "#3a3c66", "outline_variant": "#1c1d3a",
            "primary": "#0a0b3a", "on_primary": "#05050f", "error": "#4a0010", "secondary_container": "#16173a"}}}"##,
    ),
    (
        "mid grey red",
        r##"{"colors": {
        "light": {"surface": "#d9c8c8", "surface_container": "#cdbaba", "surface_container_high": "#e4d6d6",
            "on_surface": "#5a4040", "on_surface_variant": "#8c7070", "outline": "#9c8282", "outline_variant": "#bfa8a8",
            "primary": "#b27a7a", "on_primary": "#d9c8c8", "error": "#c96a6a", "secondary_container": "#c4a4a4"},
        "dark": {"surface": "#4a3a3a", "surface_container": "#564444", "surface_container_high": "#624e4e",
            "on_surface": "#c4adad", "on_surface_variant": "#9a8080", "outline": "#8a7070", "outline_variant": "#6a5454",
            "primary": "#8a6060", "on_primary": "#4a3a3a", "error": "#a86060", "secondary_container": "#6e5656"}}}"##,
    ),
];
