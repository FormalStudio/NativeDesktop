//! Tier 2: the window chrome on the real UIKit backend, inside the iOS simulator. A toolbar is
//! the navigation controller's bar with its items as `UIBarButtonItem`s, an alert is a
//! `UIAlertController` with the app's buttons, and both render to
//! `target/mobile-shots/uikit/{toolbar,alert}-{light,dark}.png`. How to run: `tests/forms.rs`.

mod harness;

fn main() {
    harness::main("tier2::uikit_chrome", run);
}

#[cfg(not(target_os = "ios"))]
fn run() -> u32 {
    0
}

#[cfg(target_os = "ios")]
fn run() -> u32 {
    chrome::run()
}

#[cfg(target_os = "ios")]
mod chrome {
    use std::cell::Cell;
    use std::rc::Rc;

    use nd_backend_uikit::UiKitChrome;
    use nd_backend_uikit::objc2_ui_kit::{UIAlertActionStyle, UIAlertController, UINavigationController};
    use nd_components::{Alert, ChromeServices, toolbar};
    use nd_ui::prelude::*;

    use crate::harness::rig::{Checks, Rig};

    struct Inbox;

    impl Render for Inbox {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .size_full()
                .child(
                    toolbar()
                        .title("Inbox")
                        .navigation(button("back", "Back").icon_name("chevron-left"))
                        .item(button("add", "Add").icon_name("plus"))
                        .item(button("edit", "Edit")),
                )
                .child(v_flex().p(px(16.)).gap_2().child(text("Three unread")).child(text("Updated just now")))
        }
    }

    pub fn run() -> u32 {
        let rig = Rig::new();
        let mut c = Checks(0);
        let opened = rig.open("Inbox", |_| Inbox);
        let id = opened.id();

        let nav = rig.window.rootViewController().and_then(|r| r.downcast::<UINavigationController>().ok());
        c.check(nav.is_some(), "the window's root is a UINavigationController");
        let Some(nav) = nav else { return c.0 };
        c.check(!nav.isNavigationBarHidden(), "a toolbar shows the navigation bar");
        let item = nav.topViewController().map(|t| t.navigationItem());
        let title = item.as_ref().and_then(|i| i.title()).map(|t| t.to_string());
        c.check(title.as_deref() == Some("Inbox"), &format!("the bar's title is the toolbar's ({title:?})"));
        let right = item.as_ref().and_then(|i| i.rightBarButtonItems()).map_or(0, |a| a.len());
        let left = item.as_ref().and_then(|i| i.leftBarButtonItems()).map_or(0, |a| a.len());
        c.check(right == 2, &format!("two trailing bar button items ({right})"));
        c.check(left == 1, &format!("the navigation item leads ({left})"));
        // On iOS 26 bar button items sit on the bar's shared glass background; the render cannot
        // show glass (a spawned process has no display server), so it is checked here.
        let glass = item
            .as_ref()
            .and_then(|i| i.rightBarButtonItems())
            .is_some_and(|items| items.iter().all(|i| !i.hidesSharedBackground() && i.sharesBackground()));
        c.check(glass, "the trailing items share the bar's glass background");

        // The content's safe area starts under the bar.
        let bar = nav.navigationBar().frame();
        let safe = rig.safe_area();
        c.check(
            safe.origin.y >= bar.origin.y + bar.size.height - 0.5,
            &format!("content starts under the bar ({safe:?}, bar {bar:?})"),
        );
        rig.shot("toolbar");

        let answered = Rc::new(Cell::new(None));
        let got = answered.clone();
        let chrome = UiKitChrome::new(rig.backend.clone());
        chrome.alert(
            &mut rig.app.borrow_mut(),
            id,
            Alert::confirm("Delete the draft?", "Delete").message("It cannot be recovered."),
            Box::new(move |r, _| got.set(Some(r.0))),
        );
        rig.pump();
        rig.pump();
        let alert = rig.backend.top_controller(id).and_then(|t| t.downcast::<UIAlertController>().ok());
        c.check(alert.is_some(), "an alert is a presented UIAlertController");
        if let Some(alert) = &alert {
            let styles: Vec<(String, UIAlertActionStyle)> = alert
                .actions()
                .iter()
                .map(|a| (a.title().map(|t| t.to_string()).unwrap_or_default(), a.style()))
                .collect();
            c.check(
                styles
                    == vec![
                        ("Delete".to_owned(), UIAlertActionStyle::Destructive),
                        ("Cancel".to_owned(), UIAlertActionStyle::Cancel),
                    ],
                &format!("its actions are the app's buttons with their roles ({styles:?})"),
            );
            c.check(alert.title().is_some_and(|t| t.to_string() == "Delete the draft?"), "it carries the title");
        }
        rig.shot("alert");
        if let Some(alert) = alert {
            alert.dismissViewControllerAnimated_completion(false, None);
        }
        rig.pump();
        c.check(answered.get().is_none(), "a dismissal from outside answers nothing yet");

        rig.close(opened);
        c.0
    }
}
