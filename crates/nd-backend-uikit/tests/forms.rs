//! Tier 2: the forms family on the real UIKit backend, inside the iOS simulator. Each control
//! mounts as UIKit's own class, its props reach the native object, a native change comes back
//! as the control's event, everything lays out inside the safe area, and the window renders to
//! `target/mobile-shots/uikit/forms-{light,dark}.png`.
//!
//! Run (from the workspace root; boots a simulator when none is booted):
//! CARGO_BUILD_BUILD_DIR="$PWD/target/mobile-build" ND_ALLOW_LOCAL_BUILD=1 fspec dev -- \
//!     cargo test -p nd-backend-uikit --target aarch64-apple-ios-sim --test forms
//! Every UIKit test binary runs the same way (`--test <name>`, or no `--test` for all of them):
//! `scripts/ios-sim-runner` is the target's cargo runner and starts it with `simctl spawn`.

mod harness;

fn main() {
    harness::main("tier2::uikit_forms", run);
}

#[cfg(not(target_os = "ios"))]
fn run() -> u32 {
    0
}

#[cfg(target_os = "ios")]
fn run() -> u32 {
    forms::run()
}

#[cfg(target_os = "ios")]
mod forms {
    use nd_backend_uikit::objc2_ui_kit::{
        NSObjectUIAccessibility, UIButton, UIControlEvents, UILabel, UISegmentedControl, UISlider, UIStepper, UISwitch,
        UITextField,
    };
    use nd_components::{
        SliderChanged, StepperChanged, Toggled, checkbox, progress, segmented, select, slider, spinner, stepper,
        switch, text_field,
    };
    use nd_components::{CivilDateTime, date_picker};
    use nd_ui::prelude::*;

    use crate::harness::rig::{Checks, Rig};

    struct Form {
        on: bool,
        checked: bool,
        level: f32,
        count: f64,
        log: Vec<String>,
    }

    impl Render for Form {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .size_full()
                .gap_3()
                .p(px(16.))
                .child(button("go", "Continue"))
                .child(switch("sw").label("Wi-Fi").checked(self.on).on_toggle(cx.listener(
                    |this, e: &Toggled, _, cx| {
                        this.log.push(format!("sw:{}", e.checked));
                        this.on = e.checked;
                        cx.notify();
                    },
                )))
                .child(checkbox("cb", "Remember me").checked(self.checked).on_toggle(cx.listener(
                    |this, e: &Toggled, _, cx| {
                        this.log.push(format!("cb:{}", e.checked));
                        this.checked = e.checked;
                        cx.notify();
                    },
                )))
                .child(slider("sl", self.level).label("Volume").on_change(cx.listener(
                    |this, e: &SliderChanged, _, cx| {
                        this.log.push(format!("sl:{}", e.value));
                        this.level = e.value;
                        cx.notify();
                    },
                )))
                .child(stepper("st", self.count).range(0. ..=10.).label("Copies").on_change(cx.listener(
                    |this, e: &StepperChanged, _, cx| {
                        this.log.push(format!("st:{}", e.value));
                        this.count = e.value;
                        cx.notify();
                    },
                )))
                .child(segmented("seg", ["Day", "Week", "Month"]).selected(1))
                .child(select("menu", ["Small", "Medium", "Large"]).selected(2).label("Size"))
                .child(text_field("tf").placeholder("Name").text("Ada"))
                .child(progress(Some(0.6)).label("Upload"))
                .child(date_picker("due", CivilDateTime::date(2026, 12, 7)).label("Due"))
                .child(spinner())
        }
    }

    pub fn run() -> u32 {
        let rig = Rig::new();
        let mut c = Checks(0);
        let opened = rig.open("Forms", |_| Form { on: true, checked: false, level: 0.4, count: 3., log: Vec::new() });
        let id = opened.id();

        let sw = rig.control(id, "sw");
        let switch = sw.downcast_ref::<UISwitch>();
        c.check(switch.is_some(), "switch is a UISwitch");
        c.check(switch.is_some_and(|s| s.isOn()), "switch shows checked");
        let row = rig.view(id, "sw");
        let label = row.subviews().iter().find_map(|v| v.downcast::<UILabel>().ok());
        let switch_frame = sw.frame();
        c.check(
            label.as_ref().is_some_and(|l| {
                l.text().is_some_and(|t| t.to_string() == "Wi-Fi")
                    && !l.isAccessibilityElement(nd_backend_uikit::objc2_foundation::MainThreadMarker::from(&**l))
                    && l.frame().origin.x == 0.
                    && switch_frame.origin.x + switch_frame.size.width == row.bounds().size.width
            }),
            &format!("the switch's label leads its row and the switch trails it ({switch_frame:?})"),
        );

        let due = rig.view(id, "due");
        let picker = rig.control(id, "due").frame();
        c.check(
            picker.size.width > 60. && picker.size.width < 200. && picker.origin.x + picker.size.width <= due.bounds().size.width,
            &format!("a labelled date picker shows its date at the trailing edge ({picker:?})"),
        );
        let cb = rig.view(id, "cb");
        let check = cb.downcast_ref::<UIButton>();
        c.check(check.is_some_and(|b| b.configuration().is_some()), "checkbox is a configured UIButton");
        let leading = check.and_then(|b| b.configuration()).map(|c| c.contentInsets().leading);
        c.check(leading == Some(0.), &format!("the checkbox's mark lines up with the leading edge ({leading:?})"));

        let sl = rig.control(id, "sl");
        let slider = sl.downcast_ref::<UISlider>();
        c.check(slider.is_some_and(|s| (s.value() - 0.4).abs() < 1e-4), "slider is a UISlider at 0.4");

        let st = rig.control(id, "st");
        let stepper = st.downcast_ref::<UIStepper>();
        c.check(
            stepper.is_some_and(|s| s.value() == 3. && s.maximumValue() == 10.),
            "stepper is a UIStepper at 3 of 10",
        );

        let seg = rig.view(id, "seg");
        let segments = seg.downcast_ref::<UISegmentedControl>();
        c.check(
            segments.is_some_and(|s| s.numberOfSegments() == 3 && s.selectedSegmentIndex() == 1),
            "segmented is a UISegmentedControl on its second segment",
        );

        let menu = rig.control(id, "menu");
        let menu_button = menu.downcast_ref::<UIButton>();
        c.check(
            menu_button.is_some_and(|b| b.showsMenuAsPrimaryAction() && b.menu().is_some()),
            "select is a UIButton showing a UIMenu",
        );

        let tf = rig.view(id, "tf");
        let field = tf.downcast_ref::<UITextField>();
        c.check(
            field.and_then(|f| f.text()).is_some_and(|t| t.to_string() == "Ada"),
            "text field is a UITextField with its text",
        );

        let go = rig.view(id, "go");
        let go_button = go.downcast_ref::<UIButton>();
        c.check(go_button.is_some_and(|b| b.configuration().is_some()), "button is a UIButton with a configuration");

        let bars = rig.window.subviews().len();
        c.check(bars > 0, "window holds the navigation controller's view");

        // Everything sits inside the safe area.
        let safe = rig.safe_area();
        for test_id in ["go", "sw", "cb", "sl", "st", "seg", "menu", "tf"] {
            let f = rig.frame_in_window(&rig.view(id, test_id));
            let inside = f.origin.x >= safe.origin.x - 0.5
                && f.origin.y >= safe.origin.y - 0.5
                && f.origin.x + f.size.width <= safe.origin.x + safe.size.width + 0.5
                && f.origin.y + f.size.height <= safe.origin.y + safe.size.height + 0.5
                && f.size.width > 0.
                && f.size.height > 0.;
            c.check(inside, &format!("{test_id} lies inside the safe area ({f:?} in {safe:?})"));
        }

        // A native change reaches the app as the control's event.
        if let Some(switch) = switch {
            switch.setOn_animated(false, false);
            switch.sendActionsForControlEvents(UIControlEvents::ValueChanged);
        }
        rig.pump();
        c.check(
            rig.read(&opened, |f| f.log.contains(&"sw:false".to_string()) && !f.on),
            "switching off reaches the app",
        );

        // Props from the app reach the native control.
        rig.update(&opened, |f, cx| {
            f.on = true;
            f.level = 0.9;
            cx.notify();
        });
        c.check(switch.is_some_and(|s| s.isOn()), "the app turning it back on reaches the switch");
        c.check(slider.is_some_and(|s| (s.value() - 0.9).abs() < 1e-4), "the app moving the slider reaches it");

        rig.shot("forms");
        rig.close(opened);
        c.0
    }
}
