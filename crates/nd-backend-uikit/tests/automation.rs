//! Tier 2: automation on the real UIKit backend, inside the iOS simulator. Semantic actions go
//! through the native controls, synthetic taps and keys reach the control or recognizer under
//! them, probes read live bounds and state, and a capture renders the window. How to run:
//! `tests/forms.rs`.

mod harness;

fn main() {
    harness::main("tier2::uikit_automation", run);
}

#[cfg(not(target_os = "ios"))]
fn run() -> u32 {
    0
}

#[cfg(target_os = "ios")]
fn run() -> u32 {
    automation::run()
}

#[cfg(target_os = "ios")]
mod automation {
    use nd_backend_uikit::objc2_ui_kit::{UISwitch, UITextField};
    use nd_components::{SliderChanged, TextChanged, Toggled, slider, switch, text_field};
    use nd_ui::Keystroke;
    use nd_ui::prelude::*;
    use nd_ui::semantics::{MouseButton, PointerPhase, SemanticAction, SyntheticInput};

    use crate::harness::rig::{Checks, Rig};

    #[derive(Default)]
    struct Panel {
        clicks: u32,
        taps: u32,
        on: bool,
        level: f32,
        text: String,
    }

    impl Render for Panel {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p(px(16.))
                .gap_3()
                .child(button("go", "Go").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.clicks += 1;
                    cx.notify();
                })))
                .child(div().id("card").w(px(160.)).h(px(60.)).bg(hsla(0.6, 0.6, 0.5, 1.)).on_tap(cx.listener(
                    |this, _: &nd_ui::TapEvent, _, cx| {
                        this.taps += 1;
                        cx.notify();
                    },
                )))
                .child(switch("sw").label("Sync").checked(self.on).on_toggle(cx.listener(
                    |this, e: &Toggled, _, cx| {
                        this.on = e.checked;
                        cx.notify();
                    },
                )))
                .child(slider("sl", self.level).on_change(cx.listener(|this, e: &SliderChanged, _, cx| {
                    this.level = e.value;
                    cx.notify();
                })))
                .child(text_field("tf").placeholder("Name").text(self.text.clone()).on_change(cx.listener(
                    |this, e: &TextChanged, _, cx| {
                        this.text = e.text.to_string();
                        cx.notify();
                    },
                )))
        }
    }

    pub fn run() -> u32 {
        let rig = Rig::new();
        let mut c = Checks(0);
        let opened = rig.open("Automation", |_| Panel::default());
        let id = opened.id();
        let perform = |test_id: &str, action: SemanticAction| {
            let node = rig.node_id(id, test_id);
            let r = rig.app.borrow_mut().perform(node, &action).map_err(|e| e.to_string());
            rig.pump();
            r
        };

        let probe = rig.node(id, "go").expect("go");
        c.check(probe.bounds.is_some_and(|b| b.size.width > 0. && b.size.height > 0.), "a probe reads live bounds");

        let r = perform("go", SemanticAction::Click);
        c.check(r.is_ok() && rig.read(&opened, |p| p.clicks) == 1, &format!("Click presses the button ({r:?})"));

        let r = perform("card", SemanticAction::Click);
        c.check(
            r.is_ok() && rig.read(&opened, |p| p.taps) == 1,
            &format!("Click taps a div through its recognizer ({r:?})"),
        );

        let r = perform("sl", SemanticAction::SetValue("0.75".into()));
        c.check(
            r.is_ok() && (rig.read(&opened, |p| p.level) - 0.75).abs() < 1e-3,
            &format!("SetValue moves the slider ({r:?})"),
        );

        // A synthetic tap on the switch, at the trailing end of its labelled row, reaches the
        // UISwitch under it.
        let sw = rig.node(id, "sw").and_then(|n| n.bounds).expect("switch bounds");
        let at = nd_core::Point { x: sw.origin.x + sw.size.width - 20., y: sw.origin.y + sw.size.height / 2. };
        for phase in [PointerPhase::Down, PointerPhase::Up] {
            let input = SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 };
            let r = rig.app.borrow_mut().synthesize(id, &input);
            c.check(r.is_ok(), &format!("synthesize {phase:?} ({r:?})"));
        }
        rig.pump();
        c.check(rig.read(&opened, |p| p.on), "a synthetic tap toggles the switch");
        let native_on = rig.control(id, "sw").downcast_ref::<UISwitch>().is_some_and(|s| s.isOn());
        c.check(native_on, "and the UISwitch shows it");

        let r = perform("tf", SemanticAction::Focus);
        c.check(r.is_ok(), &format!("Focus makes the field first responder ({r:?})"));
        let r = perform("tf", SemanticAction::Type("Ad".into()));
        c.check(r.is_ok(), &format!("Type inserts text ({r:?})"));
        for key in ["a", "backspace", "a"] {
            let input = SyntheticInput::Key(Keystroke::parse(key).expect("keystroke"));
            let r = rig.app.borrow_mut().synthesize(id, &input);
            c.check(r.is_ok(), &format!("synthesize key {key} ({r:?})"));
        }
        rig.pump();
        let field = rig.view(id, "tf");
        let native = field.downcast_ref::<UITextField>().and_then(|f| f.text()).map(|t| t.to_string());
        c.check(native.as_deref() == Some("Ada"), &format!("the UITextField holds the typing ({native:?})"));
        let text = rig.read(&opened, |p| p.text.clone());
        c.check(text == "Ada", &format!("each edit reaches the app as TextChanged ({text:?})"));

        let r = perform("card", SemanticAction::RightClick);
        c.check(r.is_err(), "RightClick is unsupported on touch");

        let shot = rig.app.borrow_mut().capture(id);
        let ok = shot.as_ref().is_ok_and(|s| s.width > 0 && s.png.starts_with(&[0x89, b'P', b'N', b'G']));
        c.check(ok, "capture renders the window to a PNG");

        rig.close(opened);
        c.0
    }
}
