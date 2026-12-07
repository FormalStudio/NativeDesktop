//! Tier 2: lists, source lists and grouped forms on the real UIKit backend, inside the iOS
//! simulator. A 10,000-row `nd-virtual` list is a `UICollectionView` that reuses a screenful of
//! cells, selection runs both ways, swipe actions come from the row tags; a source list is a
//! sidebar collection view with section headers and badges; a form is an inset grouped list
//! whose rows carry a real `UISwitch`, a value and a disclosure indicator. Renders go to
//! `target/mobile-shots/uikit/{list,source-list,form}-{light,dark}.png`.
//!
//! Run (from the workspace root; boots a simulator when none is booted):
//! CARGO_BUILD_BUILD_DIR="$PWD/target/mobile-build" ND_ALLOW_LOCAL_BUILD=1 fspec dev -- \
//!     cargo test -p nd-backend-uikit --target aarch64-apple-ios-sim --test lists

mod harness;

fn main() {
    harness::main("tier2::uikit_lists", run);
}

#[cfg(not(target_os = "ios"))]
fn run() -> u32 {
    0
}

#[cfg(target_os = "ios")]
fn run() -> u32 {
    lists::run()
}

#[cfg(target_os = "ios")]
mod lists {
    use std::cell::Cell;
    use std::rc::Rc;

    use nd_backend_uikit::objc2::rc::Retained;
    use nd_backend_uikit::objc2::{MainThreadOnly, msg_send};
    use nd_backend_uikit::objc2_core_foundation::CGPoint;
    use nd_backend_uikit::objc2_foundation::NSIndexPath;
    use nd_backend_uikit::objc2_ui_kit::{
        NSIndexPathUIKitAdditions, NSObjectUIAccessibility, UICollectionElementKindSectionHeader, UICollectionView,
        UICollectionViewListCell, UICollectionViewScrollPosition, UILabel, UISwitch, UIView,
    };
    use nd_components::{
        Icon, form, form_row, form_section, label, navigation_row, source_item, source_list, switch_row,
    };
    use nd_ui::prelude::*;
    use nd_virtual::{ListState, RowActions, Selection, list, row_action};

    use crate::harness::rig::{Checks, Rig};

    /// Every label's text under `view`, depth first.
    fn texts(view: &UIView, out: &mut Vec<String>) {
        if let Some(label) = view.downcast_ref::<UILabel>()
            && let Some(text) = label.text()
        {
            out.push(text.to_string());
        } else if view.subviews().is_empty()
            && let Some(text) = view.accessibilityLabel(view.mtm())
        {
            out.push(text.to_string());
        }
        for sub in view.subviews().iter() {
            texts(&sub, out);
        }
    }

    fn all_texts(view: &UIView) -> Vec<String> {
        let mut out = Vec::new();
        texts(view, &mut out);
        out
    }

    fn find<T: nd_backend_uikit::objc2::DowncastTarget + nd_backend_uikit::objc2::Message>(
        view: &UIView,
    ) -> Option<Retained<T>> {
        if let Some(found) = view.downcast_ref::<T>() {
            return Some(found.retain());
        }
        view.subviews().iter().find_map(|sub| find::<T>(&sub))
    }

    fn path(item: isize, section: isize) -> Retained<NSIndexPath> {
        NSIndexPath::indexPathForItem_inSection(item, section)
    }

    /// What a tap on the item at `path` does: UIKit selects it, then tells the delegate.
    fn tap(cv: &UICollectionView, at: &NSIndexPath) {
        cv.selectItemAtIndexPath_animated_scrollPosition(Some(at), false, UICollectionViewScrollPosition::None);
        if let Some(delegate) = cv.delegate() {
            let _: () = unsafe { msg_send![&*delegate, collectionView: cv, didSelectItemAtIndexPath: at] };
        }
    }

    struct Rows {
        list: ListState<u32>,
    }

    impl Render for Rows {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            list("rows", &self.list, |row: u32, _, _| {
                div().w_full().h(px(44.)).px(px(16.)).flex().items_center().child(format!("Row {row}"))
            })
            .selection(Selection::Single)
            .row_actions(|_: u32, _| {
                RowActions::new()
                    .trailing(row_action("Delete").icon("trash").destructive())
                    .leading(row_action("Pin").icon("pin"))
            })
            .size_full()
        }
    }

    fn virtual_list(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("List", |cx| {
            let mut list = ListState::new(cx);
            list.set_items(0..10_000u32, cx);
            Rows { list }
        });
        let node = *rig.backend.lists().first().expect("a list");
        let cv = rig.backend.collection_view(node).expect("the list's collection view");
        c.check(cv.numberOfSections() == 1, "a list is one section");
        c.check(cv.numberOfItemsInSection(0) == 10_000, "the collection view holds 10,000 items");
        let visible = cv.visibleCells().len();
        c.check(visible > 3 && visible < 40, &format!("only a screenful of cells exists ({visible})"));
        let first = cv.visibleCells().iter().any(|cell| all_texts(&cell).iter().any(|t| t == "Row 0"));
        c.check(first, "the first cell hosts row 0's nd content");
        c.check(
            cv.visibleCells().iter().all(|cell| cell.downcast_ref::<UICollectionViewListCell>().is_some()),
            "cells are list cells",
        );

        // Scrolling far reuses the same cells for far rows.
        cv.setContentOffset(CGPoint::new(0., 44. * 5_000.));
        rig.pump();
        rig.pump();
        let paths = cv.indexPathsForVisibleItems();
        let far = paths.iter().map(|p| p.item()).min().unwrap_or(0);
        c.check(far > 4_000, &format!("scrolling shows rows near the middle (first visible {far})"));
        let visible = cv.visibleCells().len();
        c.check(visible < 40, &format!("still only a screenful of cells after scrolling ({visible})"));
        let rendered = rig.read(&opened, |r| r.list.rendered().len());
        c.check(rendered < 120, &format!("nd renders only the rows near the viewport ({rendered})"));
        let shown = cv.visibleCells().iter().any(|cell| all_texts(&cell).iter().any(|t| *t == format!("Row {far}")));
        c.check(shown, "a reused cell shows its new row's content");

        // Swipe actions come from the row tags.
        c.check(rig.backend.list_row_actions(node, far as usize, false) == ["Delete"], "trailing swipe action");
        c.check(rig.backend.list_row_actions(node, far as usize, true) == ["Pin"], "leading swipe action");

        // A tap selects in the app; the app's selection reaches the collection view.
        tap(&cv, &path(far, 0));
        rig.pump();
        let selected = rig.read(&opened, |r| r.list.selected());
        c.check(selected == vec![far as u32], &format!("a tap selects the row in the app ({selected:?})"));
        rig.update(&opened, |r, cx| r.list.select(far as u32 + 1, cx));
        let native: Vec<isize> =
            cv.indexPathsForSelectedItems().map(|p| p.iter().map(|p| p.item()).collect()).unwrap_or_default();
        c.check(native == vec![far + 1], &format!("the app's selection reaches UIKit ({native:?})"));

        cv.setContentOffset(CGPoint::new(0., 0.));
        rig.pump();
        rig.pump();
        rig.shot("list");
        rig.close(opened);
    }

    struct Sidebar {
        selected: Option<SharedString>,
    }

    impl Render for Sidebar {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            source_list("sidebar")
                .section(
                    "Library",
                    [
                        source_item("inbox", "Inbox").icon(Icon::Inbox).badge("12"),
                        source_item("drafts", "Drafts").icon(Icon::File),
                        source_item("sent", "Sent").icon(Icon::Send),
                    ],
                )
                .section(
                    "Folders",
                    [source_item("work", "Work").icon(Icon::Folder), source_item("home", "Home").icon(Icon::Folder)],
                )
                .selected_opt(self.selected.clone())
                .on_select(cx.listener(|this, e: &nd_components::SourceSelected, _, cx| {
                    this.selected = Some(e.id.clone());
                    cx.notify();
                }))
                .size_full()
        }
    }

    fn sidebar(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("Sidebar", |_| Sidebar { selected: Some("inbox".into()) });
        let view = rig.view(opened.id(), "sidebar");
        let cv = view.downcast::<UICollectionView>().unwrap_or_else(|_| panic!("source list is a UICollectionView"));
        c.check(cv.numberOfSections() == 2, "each source section is a collection section");
        c.check(cv.numberOfItemsInSection(0) == 4, "a section's header is its first item, then its rows");
        let texts = all_texts(&cv);
        c.check(texts.iter().any(|t| t == "Library"), "the section header shows its title");
        c.check(texts.iter().any(|t| t == "12"), "the badge is a cell accessory label");
        let native: Vec<(isize, isize)> = cv
            .indexPathsForSelectedItems()
            .map(|p| p.iter().map(|p| (p.section(), p.item())).collect())
            .unwrap_or_default();
        c.check(native == vec![(0, 1)], &format!("the app's selection shows on its row ({native:?})"));
        tap(&cv, &path(1, 1));
        rig.pump();
        let selected = rig.read(&opened, |s| s.selected.clone());
        c.check(selected.as_deref() == Some("work"), &format!("a tap selects in the app ({selected:?})"));
        rig.shot("source-list");
        rig.close(opened);
    }

    struct Settings {
        wifi: bool,
        opened: Rc<Cell<bool>>,
    }

    impl Render for Settings {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let opened = self.opened.clone();
            form()
                .title("Settings")
                .child(
                    form_section()
                        .title("Network")
                        .footer("Joins known networks automatically.")
                        .child(switch_row("wifi", "Wi-Fi").checked(self.wifi).on_toggle(cx.listener(
                            |this, e: &nd_components::Toggled, _, cx| {
                                this.wifi = e.checked;
                                cx.notify();
                            },
                        )))
                        .child(form_row("Version").child(label("26.1"))),
                )
                .child(
                    form_section()
                        .title("General")
                        .child(navigation_row("about", "About", move |_, _, _| opened.set(true))),
                )
        }
    }

    fn grouped_form(rig: &Rig, c: &mut Checks) {
        let tapped = Rc::new(Cell::new(false));
        let t = tapped.clone();
        let opened = rig.open("Form", |_| Settings { wifi: true, opened: t });
        let window = &rig.window;
        let cv = find::<UICollectionView>(window).expect("form is a UICollectionView");
        // The title's section, then the form's two.
        c.check(cv.numberOfSections() == 3, &format!("title and two sections ({})", cv.numberOfSections()));
        c.check(cv.numberOfItemsInSection(1) == 2, "the first section holds its two rows");
        let switch = find::<UISwitch>(&cv);
        c.check(switch.as_ref().is_some_and(|s| s.isOn()), "the switch row carries an on UISwitch");
        let edge = switch.as_ref().map(|s| {
            let f = s.convertRect_toView(s.bounds(), Some(&cv));
            f.origin.x + f.size.width
        });
        let width = cv.bounds().size.width;
        c.check(
            edge.is_some_and(|e| e < width - 16. && e > width - 60.),
            &format!("the switch sits inside the row's trailing margin ({edge:?} of {width})"),
        );
        let texts = all_texts(&cv);
        for text in ["Settings", "Network", "Wi-Fi", "Version", "26.1", "General", "About"] {
            c.check(texts.iter().any(|t| t == text), &format!("the form shows \"{text}\""));
        }
        let header = cv
            .supplementaryViewForElementKind_atIndexPath(unsafe { UICollectionElementKindSectionHeader }, &path(0, 1));
        c.check(
            header.is_some_and(|h| all_texts(&h).iter().any(|t| t == "Network")),
            "the section title is a header supplementary view",
        );
        if let Some(switch) = &switch {
            switch.setOn_animated(false, false);
            switch.sendActionsForControlEvents(nd_backend_uikit::objc2_ui_kit::UIControlEvents::ValueChanged);
        }
        rig.pump();
        c.check(!rig.read(&opened, |s| s.wifi), "turning the switch off reaches the app");
        tap(&cv, &path(0, 2));
        rig.pump();
        c.check(tapped.get(), "tapping the navigation row runs its action");
        rig.update(&opened, |s, cx| {
            s.wifi = true;
            cx.notify();
        });
        rig.shot("form");
        rig.close(opened);
    }

    pub fn run() -> u32 {
        let rig = Rig::new();
        let mut c = Checks(0);
        virtual_list(&rig, &mut c);
        sidebar(&rig, &mut c);
        grouped_form(&rig, &mut c);
        c.0
    }
}
