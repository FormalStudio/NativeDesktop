//! A form's help and error text on the real controls, as VoiceOver's help.

use nd_backend_appkit::objc2::rc::Retained;
use nd_backend_appkit::objc2_app_kit::{NSAccessibility, NSStackView, NSView};
use nd_components::{
    FormRow, checkbox, form, form_field, form_row, form_section, secure_field, select, slider, stepper, switch,
    text_area, text_field,
};
use nd_ui::prelude::*;

use super::{Checks, Rig};

struct Notes {
    error: bool,
    help: bool,
}

const FIELDS: [&str; 7] = ["name", "password", "notes", "kind", "agree", "level", "go"];

impl Render for Notes {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let controls: [AnyElement; FIELDS.len()] = [
            text_field("name").into_any_element(),
            secure_field("password").into_any_element(),
            text_area("notes").into_any_element(),
            select("kind", ["A", "B"]).into_any_element(),
            checkbox("agree", "Agree").into_any_element(),
            slider("level", 0.5).into_any_element(),
            button("go", "Go").into_any_element(),
        ];
        let field = |name: &str, control: AnyElement| {
            let field = form_field(name.to_owned()).error(self.error.then(|| format!("Wrong {name}"))).control(control);
            if self.help { field.help(format!("About {name}")) } else { field }
        };
        // A stack of pages with one shown, as tabs keep them.
        let page = |name: &'static str, shown: bool| {
            let page = div().child(text_field(name));
            if shown { page } else { page.invisible() }
        };
        let pages = v_flex().child(page("first", self.error)).child(page("second", !self.error));
        let shown = |row: FormRow| if self.error { row } else { row.hidden() };
        let absent = v_flex()
            .child(div().hidden().child(text_field("absent")))
            .child(text_field("blank").invisible())
            .child(text_field("gone").hidden())
            .child(form_section().hidden().child(form_row("Row").child(text_field("closed"))))
            .child(text_field("there"));
        v_flex()
            .size_full()
            .children(FIELDS.into_iter().zip(controls).map(|(name, control)| field(name, control)))
            .child(field("pages", pages.into_any_element()))
            .child(field("absent", absent.into_any_element()))
            .child(field("count", stepper("count", 1.).with_field(0).into_any_element()))
            .child(
                form().h(px(200.)).child(
                    form_section()
                        .child(form_row("Wi-Fi").help("About Wi-Fi").child(switch("wifi")))
                        .child(shown(form_row("Gone")).child(switch("row-gone")))
                        .child(form_row("Clear").when(!self.error, |r| r.invisible()).child(switch("row-clear"))),
                ),
            )
    }
}

fn help(view: &NSView) -> Option<String> {
    view.accessibilityHelp().map(|s| s.to_string()).filter(|s| !s.is_empty())
}

pub fn run(rig: &Rig, c: &mut Checks) {
    let opened = rig.open("Notes", |_| Notes { error: false, help: true });
    let id = opened.id();
    let said = |name: &str| {
        let view = rig.view(id, name);
        match view.downcast_ref::<nd_backend_appkit::objc2_app_kit::NSScrollView>() {
            Some(area) => help(&area.documentView().expect("a text view")),
            None => help(&view),
        }
    };
    let all = |prefix: &str| FIELDS.iter().all(|name| said(name) == Some(format!("{prefix} {name}")));
    let parts = || -> Vec<Option<String>> {
        let root = rig.view(id, "count").downcast::<NSStackView>().expect("a field beside a stepper");
        root.arrangedSubviews().iter().map(|v: Retained<NSView>| help(&v)).collect()
    };
    c.check(all("About"), "a control's help is its field's");
    c.check(parts() == [Some("About count".into()), Some("About count".into())], "both parts of a stepper have it");
    c.check(said("wifi").as_deref() == Some("About Wi-Fi"), "a form row's switch has the row's help");
    let pages = || (said("first"), said("second"));
    c.check(pages() == (None, Some("About pages".into())), "a note is about the control that shows");
    c.check(
        ["absent", "blank", "gone", "closed"].iter().all(|name| said(name).is_none()),
        "not about one that is hidden",
    );
    c.check(said("there").as_deref() == Some("About absent"), "but about the one after them");
    let hides = |name: &str| rig.view(id, name).isHidden();
    let on_page = |name: &str| unsafe { rig.view(id, name).superview() }.is_some();
    c.check(hides("row-gone"), "a row that is gone hides its control");
    c.check(hides("row-clear"), "and so does an invisible one");
    c.check(!on_page("row-gone") && on_page("row-clear"), "only the one that is gone leaves the form");

    rig.update(&opened, |v, cx| {
        v.error = true;
        cx.notify();
    });
    c.check(!hides("row-gone") && !hides("row-clear"), "a row that shows again shows its control");
    c.check(on_page("row-gone"), "and is back in the form");
    c.check(pages() == (Some("Wrong pages".into()), None), "and moves with the page shown");
    c.check(all("Wrong"), "an error replaces the help");
    c.check(said("wifi").as_deref() == Some("About Wi-Fi"), "and leaves the row's");

    rig.update(&opened, |v, cx| {
        (v.error, v.help) = (false, false);
        cx.notify();
    });
    c.check(FIELDS.iter().all(|name| said(name).is_none()), "nothing is left without either");
    rig.close(opened);
}
