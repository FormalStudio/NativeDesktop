#![cfg(target_os = "linux")]
//! What the drawn look of macOS and the web keeps of its own beside the shared crate's.

mod common;

use std::sync::Arc;

use nd_backend_gpui::GpuiHost;
use nd_components::forms::*;
use nd_gpui::gpui::HeadlessAppContext;
use nd_gpui::gpui_platform::{current_headless_renderer, current_platform};
use nd_theme::color::{over, with_alpha};
use nd_theme::{OsTheme, Preset, Scheme, Theme, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{MouseButton, PointerPhase, SyntheticInput};
use nd_ui::{Keystroke, Point};

#[derive(Clone, Copy, Debug)]
enum Part {
    Knob,
    MixedBar,
    RadioDot,
    OffKnob,
    OffSwitch,
    OffCheck,
}

struct Page(Part);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let page = div().size_full().p(px(20.));
        match self.0 {
            Part::Knob => page.child(slider("volume", 0.5).w(px(200.))),
            Part::MixedBar => page.child(checkbox("all", "All").mixed(true)),
            Part::RadioDot => page.child(radio_group("one", ["One"])),
            Part::OffKnob => page.child(slider("volume", 0.5).w(px(200.)).disabled(true)),
            Part::OffSwitch => page.child(switch("on").checked(true).disabled(true)),
            Part::OffCheck => page.child(checkbox("on", "On").checked(true).disabled(true)),
        }
    }
}

struct Picture {
    image: image::RgbaImage,
    scale: f32,
}

impl Picture {
    fn at(&self, x: f32, y: f32) -> [u8; 3] {
        let [r, g, b, _] = self.image.get_pixel((x * self.scale) as u32, (y * self.scale) as u32).0;
        [r, g, b]
    }
}

fn registry(preset: Preset) -> ThemeRegistry {
    let mut registry = ThemeRegistry::new(preset);
    registry.set_os(OsTheme { scheme: Some(Scheme::Dark), ..Default::default() });
    registry
}

/// The page with `part`, after `inputs`.
fn picture(preset: Preset, part: Part, inputs: &[SyntheticInput]) -> Picture {
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(()),
        current_headless_renderer,
    );
    let mut opened = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("page").size(size(px(240.), px(60.)));
            opened = Some(app.open_window(options, |_, cx| cx.new(|_| Page(part))).id());
        })
    });
    let window = opened.unwrap();
    host.backend().set_theme(registry(preset));
    let settle = |cx: &mut HeadlessAppContext| {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|cx| {
                host.pump(cx);
                host.draw(cx);
            });
        }
    };
    settle(&mut cx);
    for input in inputs {
        cx.update(|cx| host.update(cx, |app| app.synthesize(window, input).unwrap()));
        settle(&mut cx);
    }
    let image = cx.capture_screenshot(host.window_handle(window).unwrap()).unwrap();
    if let Some(dir) = std::env::var_os("ND_SHOTS") {
        image.save(std::path::Path::new(&dir).join(format!("{preset:?}-{part:?}-{}.png", inputs.len()))).unwrap();
    }
    let scale = image.width() as f32 / 240.;
    Picture { image, scale }
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3)
}

/// How high a slider's knob is, or the mark in a checkbox or a radio button, down its middle.
fn height(preset: Preset, part: Part) -> usize {
    let picture = picture(preset, part, &[]);
    let scale = picture.scale as usize;
    // An indicator is 3 px inside its ring's room and 18 or 20 across.
    let middle = if matches!(part, Part::Knob) { 120. } else { 32. };
    let column: Vec<_> = (0..60 * scale).map(|y| picture.at(middle, y as f32 / picture.scale)).collect();
    let unlike = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 40);
    // The window's colour, or the accent a mark lies on.
    let first = column.iter().position(|c| unlike(*c, column[0])).expect("a control");
    let last = column.iter().rposition(|c| unlike(*c, column[0])).unwrap();
    let marked = match part {
        Part::Knob => last + 1 - first,
        _ => column[first..=last].iter().filter(|c| unlike(**c, column[first + 2 * scale])).count(),
    };
    marked.div_ceil(scale)
}

#[test]
fn the_macos_look_keeps_its_knob_mixed_bar_and_radio_dot() {
    if common::no_captures() {
        return;
    }
    let of = |preset| [Part::Knob, Part::MixedBar, Part::RadioDot].map(|part| height(preset, part));
    assert_eq!(of(Preset::MacOs), [18, 2, 6]);
    assert_eq!(of(Preset::Plain), [18, 2, 6]);
    assert_eq!(of(Preset::Adwaita), [20, 4, 8]);
}

#[test]
fn the_macos_look_keeps_a_gap_between_a_knob_and_its_focus_ring() {
    if common::no_captures() {
        return;
    }
    let at = Point { x: 120., y: 30. };
    let press = |phase| SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
    let right = SyntheticInput::Key(Keystroke::parse("right").unwrap());
    let inputs = [press(PointerPhase::Down), press(PointerPhase::Up), right];
    for preset in [Preset::MacOs, Preset::Plain] {
        let picture = picture(preset, Part::Knob, &inputs);
        let (ground, edge) = (picture.at(120., 10.5), |y| picture.at(120., y));
        assert!(near(edge(17.5), ground) && !near(edge(18.5), ground), "{preset:?}: the ring is 24 px across");
        assert!(near(edge(18.5), edge(19.5)), "{preset:?}: 2 px of it");
        assert!(near(edge(20.5), ground) && !near(edge(21.5), ground), "{preset:?}: 1 px, then the knob");
    }
}

/// GNOME's disabled controls mix their colours into the window's; the others are drawn at an
/// opacity, part by part, so what is under a part shows through it.
#[test]
fn the_macos_look_draws_a_disabled_control_at_an_opacity() {
    if common::no_captures() {
        return;
    }
    let faded = |theme: &Theme, parts: &[Hsla]| {
        let shown = parts.iter().fold(theme.surface.base, |under, part| over(with_alpha(*part, part.a * 0.5), under));
        let shown = shown.to_rgb();
        [shown.r, shown.g, shown.b].map(|v| (v * 255.).round() as u8)
    };
    for preset in [Preset::MacOs, Preset::Plain] {
        let registry = registry(preset);
        let theme = registry.app_theme();
        let (accent, white) = (theme.accent, theme.text.on_accent);
        let check = |part, x, y, parts: &[Hsla]| {
            let (shown, want) = (picture(preset, part, &[]).at(x, y), faded(theme, parts));
            assert!(near(shown, want), "{preset:?} {part:?}: {shown:?}, not {want:?}");
        };
        // 3 px of room for the ring, then the 46 by 26 track with its knob at the far end.
        check(Part::OffSwitch, 56., 36., &[accent, white]);
        // The trough and the knob on it.
        check(Part::OffKnob, 125., 30., &[theme.border.strong, white]);
        // The box, and its ring once more.
        check(Part::OffCheck, 32.5, 24.5, &[accent, accent]);
    }
}
