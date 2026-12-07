//! Tier 2: containers and navigation on the real UIKit backend, inside the iOS simulator. A
//! scaffold is a `UISplitViewController` whose columns hold the panes and carry the toolbar's
//! items in their own bars, one stack on a phone and columns on a tablet; renders go to
//! `target/mobile-shots/uikit/scaffold-{phone,tablet}-{light,dark}.png`. A window-filling tab
//! view is a `UITabBarController`, and a toast is a glass capsule above the home indicator. How
//! to run: `tests/forms.rs`.

mod harness;

fn main() {
    harness::main("tier2::uikit_navigation", run);
}

#[cfg(not(target_os = "ios"))]
fn run() -> u32 {
    0
}

#[cfg(target_os = "ios")]
fn run() -> u32 {
    navigation::run()
}

#[cfg(target_os = "ios")]
mod navigation {
    use nd_backend_uikit::objc2::rc::Retained;
    use nd_backend_uikit::objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use nd_backend_uikit::objc2_foundation::{NSIndexPath, NSString};
    use nd_backend_uikit::objc2_ui_kit::{
        NSDirectionalRectEdge, UICollectionView, UINavigationItemLargeTitleDisplayMode,
    };
    use nd_backend_uikit::objc2_ui_kit::{
        NSIndexPathUIKitAdditions, UIButton, UIControl, UIControlEvents, UIDocumentPickerViewController, UILabel,
        UITableView, UITableViewDelegate, UITextField, UIView, UIVisualEffectView,
    };
    use nd_backend_uikit::objc2_ui_kit::{
        UINavigationController, UISplitViewController, UISplitViewControllerColumn, UITraitCollection,
        UIUserInterfaceSizeClass, UIViewController,
    };
    use nd_backend_uikit::objc2_ui_kit::{UITabBarController, UITabBarControllerDelegate};
    use nd_components::{
        DismissReason, Icon, PaneCollapsed, TabChanged, ToastActionClicked, ToastDismissed, form, form_row,
        form_section, inspector, label, scaffold, sidebar, tab_page, tab_view, toast, toast_overlay, toolbar,
    };
    use nd_components::{
        PaletteActivated, PaletteCancelled, PaletteQueryChanged, TextChanged, combo_box, command_palette, palette_item,
    };
    use nd_ui::prelude::*;

    use crate::harness::rig::{Checks, Rig};

    struct Mail {
        sidebar_collapsed: bool,
        inspector_collapsed: bool,
        reported: Vec<bool>,
    }

    impl Render for Mail {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let rows = ["Inbox", "Drafts", "Sent", "Archive"];
            scaffold()
                .toolbar(
                    toolbar()
                        .title("Inbox")
                        .leading(button("compose", "Compose").icon_name("square-pen"))
                        .item(button("flag", "Flag").icon_name("flag"))
                        .item(button("trash", "Delete").icon_name("trash"))
                        .inspector_toggle(),
                )
                .sidebar(
                    sidebar()
                        .collapsed(self.sidebar_collapsed)
                        .on_collapse_change(cx.listener(|this, e: &PaneCollapsed, _, _| {
                            this.reported.push(e.collapsed);
                        }))
                        .child(v_flex().p(px(16.)).gap_3().children(rows.map(|r| button(r, r)))),
                )
                .content(
                    v_flex()
                        .size_full()
                        .p(px(20.))
                        .gap_2()
                        .child(text("Lunch on Friday?").text_size(px(22.)))
                        .child(text("Three unread messages"))
                        .child(button("content", "Reply")),
                )
                .inspector(
                    inspector()
                        .collapsed(self.inspector_collapsed)
                        .child(v_flex().p(px(16.)).child(button("details", "Details"))),
                )
        }
    }

    struct Tabs {
        selected: SharedString,
        picked: Vec<String>,
    }

    impl Render for Tabs {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            tab_view("tabs")
                .size_full()
                .selected(self.selected.clone())
                .on_select(cx.listener(|this, e: &TabChanged, _, cx| {
                    this.picked.push(e.id.to_string());
                    this.selected = e.id.clone();
                    cx.notify();
                }))
                .tab(
                    tab_page("home", "Home").icon(Icon::House).child(
                        v_flex()
                            .size_full()
                            .p(px(20.))
                            .gap_2()
                            .child(toolbar().title("Home").item(button("add", "Add").icon_name("plus")))
                            .child(text("Good morning"))
                            .child(button("home-body", "Continue reading")),
                    ),
                )
                .tab(
                    tab_page("search", "Search")
                        .icon(Icon::Search)
                        .child(v_flex().size_full().p(px(20.)).child(button("search-body", "Recent searches"))),
                )
                .tab(
                    tab_page("settings", "Settings")
                        .icon(Icon::Settings)
                        .child(v_flex().size_full().p(px(20.)).child(button("settings-body", "Account"))),
                )
        }
    }

    struct Toasts {
        list: Vec<nd_components::Toast>,
        dismissed: Vec<(String, DismissReason)>,
        actions: Vec<String>,
    }

    impl Render for Toasts {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex().size_full().p(px(20.)).child(button("below", "Below the toast")).child(
                toast_overlay("toasts")
                    .toasts(self.list.clone())
                    .on_dismiss(cx.listener(|this, e: &ToastDismissed, _, cx| {
                        this.dismissed.push((e.id.to_string(), e.reason));
                        this.list.retain(|t| t.id != e.id);
                        cx.notify();
                    }))
                    .on_action(cx.listener(|this, e: &ToastActionClicked, _, _| {
                        this.actions.push(e.id.to_string());
                    })),
            )
        }
    }

    /// The capsule on screen: the control in the window that holds a material view.
    fn capsule(rig: &Rig) -> Option<Retained<UIControl>> {
        rig.window.subviews().to_vec().into_iter().rev().find_map(|v| {
            let control = v.downcast::<UIControl>().ok()?;
            let has_material = control.subviews().iter().any(|s| s.downcast::<UIVisualEffectView>().is_ok());
            (has_material && control.alpha() > 0.).then_some(control)
        })
    }

    fn capsule_text(control: &UIControl) -> (Option<String>, Option<String>) {
        let subviews = control.subviews();
        let label = subviews.iter().find_map(|v| v.downcast::<UILabel>().ok()).and_then(|l| l.text());
        let button = subviews
            .iter()
            .find_map(|v| v.downcast::<UIButton>().ok())
            .and_then(|b| b.configuration())
            .and_then(|c| c.title());
        (label.map(|t| t.to_string()), button.map(|t| t.to_string()))
    }

    fn toasts(rig: &Rig, c: &mut Checks) {
        let list =
            vec![toast("saved", "Draft saved").action("Undo").persistent(), toast("sent", "Message sent").persistent()];
        let opened = rig.open("Toasts", |_| Toasts { list, dismissed: vec![], actions: vec![] });
        rig.pump();
        rig.pump();
        let shown = capsule(rig);
        c.check(shown.is_some(), "the first toast shows as a capsule over the window");
        let Some(shown) = shown else { return };
        let text = capsule_text(&shown);
        c.check(
            text == (Some("Draft saved".into()), Some("Undo".into())),
            &format!("one toast at a time, its title and button ({text:?})"),
        );
        let f = shown.frame();
        let bottom = rig.window.bounds().size.height - rig.window.safeAreaInsets().bottom;
        c.check(
            f.origin.y + f.size.height < bottom && (f.origin.x + f.size.width / 2. - 201.).abs() < 1.,
            &format!("it sits bottom-centre above the home indicator ({f:?})"),
        );
        rig.shot("toast-phone");

        // The button reports, dismisses, and the queue moves on.
        if let Some(b) = shown.subviews().iter().find_map(|v| v.downcast::<UIButton>().ok()) {
            b.sendActionsForControlEvents(UIControlEvents::TouchUpInside);
        }
        rig.pump();
        rig.pump();
        rig.pump();
        let (dismissed, actions) = rig.read(&opened, |t| (t.dismissed.clone(), t.actions.clone()));
        c.check(
            actions == vec!["saved".to_owned()] && dismissed == vec![("saved".to_owned(), DismissReason::Action)],
            &format!("the button reports the action, then the dismissal ({actions:?}, {dismissed:?})"),
        );
        let next = capsule(rig).map(|v| capsule_text(&v));
        c.check(next == Some((Some("Message sent".into()), None)), &format!("the next toast follows ({next:?})"));

        // A tap on the body dismisses it.
        if let Some(v) = capsule(rig) {
            v.sendActionsForControlEvents(UIControlEvents::TouchUpInside);
        }
        rig.pump();
        rig.pump();
        rig.pump();
        let dismissed = rig.read(&opened, |t| t.dismissed.clone());
        c.check(
            dismissed.last() == Some(&("sent".to_owned(), DismissReason::User)),
            &format!("a tap dismisses the toast ({dismissed:?})"),
        );
        c.check(capsule(rig).is_none(), "nothing shows once the queue is empty");

        // A timeout dismisses on its own.
        rig.update(&opened, |t, cx| {
            t.list.push(toast("brief", "Copied").timeout(std::time::Duration::from_millis(200)));
            cx.notify();
        });
        for _ in 0..8 {
            rig.pump();
        }
        let dismissed = rig.read(&opened, |t| t.dismissed.clone());
        c.check(
            dismissed.last() == Some(&("brief".to_owned(), DismissReason::Timeout)),
            &format!("a timeout dismisses the toast ({dismissed:?})"),
        );
        rig.close(opened);
    }

    /// The top controller once the picker's remote view has loaded, which takes a few turns.
    fn picker(rig: &Rig, id: nd_core::WindowId) -> Option<Retained<UIDocumentPickerViewController>> {
        for _ in 0..60 {
            rig.pump();
            let top = rig.backend.top_controller(id).and_then(|t| t.downcast::<UIDocumentPickerViewController>().ok());
            if top.is_some() {
                return top;
            }
        }
        None
    }

    /// Open and save dialogs show the document picker, for opening and for exporting.
    fn documents(rig: &Rig, c: &mut Checks) {
        use nd_components::ChromeServices;

        let opened = rig.open("Files", |_| Toasts { list: vec![], dismissed: vec![], actions: vec![] });
        let id = opened.id();
        let chrome = nd_backend_uikit::UiKitChrome::new(rig.backend.clone());
        chrome.open_dialog(
            &mut rig.app.borrow_mut(),
            id,
            nd_components::OpenDialog::file().multiple(),
            Box::new(|_, _| {}),
        );
        let open = picker(rig, id);
        c.check(
            open.as_ref().is_some_and(|p| p.allowsMultipleSelection()),
            "an open dialog is a document picker for opening, with multiple selection",
        );
        if let Some(open) = open {
            open.dismissViewControllerAnimated_completion(false, None);
        }
        rig.pump();
        chrome.save_dialog(
            &mut rig.app.borrow_mut(),
            id,
            nd_components::SaveDialog::new().file_name("Notes.txt"),
            Box::new(|_, _| {}),
        );
        let save = picker(rig, id);
        c.check(save.is_some(), "a save dialog is a document picker exporting the file");
        if let Some(save) = save {
            save.dismissViewControllerAnimated_completion(false, None);
        }
        rig.pump();
        rig.close(opened);
    }

    struct Commands {
        open: bool,
        query: SharedString,
        activated: Vec<String>,
        cancelled: u32,
        city: SharedString,
    }

    const COMMANDS: [(&str, &str); 3] = [("inbox", "Go to Inbox"), ("compose", "New Message"), ("archive", "Archive")];

    impl Render for Commands {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let query = self.query.to_lowercase();
            let items = COMMANDS
                .iter()
                .filter(|(_, title)| title.to_lowercase().contains(&query))
                .map(|(id, title)| palette_item(*id, *title).icon(Icon::Search).hint("Return"));
            v_flex()
                .size_full()
                .p(px(20.))
                .child(
                    combo_box("city", ["Amsterdam", "Berlin", "Lisbon"])
                        .completes(true)
                        .text(self.city.clone())
                        .on_change(cx.listener(|this, e: &TextChanged, _, _| this.city = e.text.clone())),
                )
                .child(
                    command_palette("palette")
                        .open(self.open)
                        .placeholder("Search commands")
                        .query(self.query.clone())
                        .items(items)
                        .on_query_change(cx.listener(|this, e: &PaletteQueryChanged, _, cx| {
                            this.query = e.text.clone();
                            cx.notify();
                        }))
                        .on_activate(cx.listener(|this, e: &PaletteActivated, _, cx| {
                            this.activated.push(e.id.to_string());
                            this.open = false;
                            cx.notify();
                        }))
                        .on_cancel(cx.listener(|this, _: &PaletteCancelled, _, cx| {
                            this.cancelled += 1;
                            this.open = false;
                            cx.notify();
                        })),
                )
        }
    }

    /// The palette's sheet once it has presented.
    fn palette_sheet(rig: &Rig, id: nd_core::WindowId) -> Option<Retained<UITableView>> {
        for _ in 0..30 {
            rig.pump();
            let top = rig.backend.top_controller(id).and_then(|t| t.downcast::<UINavigationController>().ok());
            let table = top
                .filter(|n| n.presentingViewController().is_some())
                .and_then(|n| n.topViewController())
                .and_then(|c| c.view())
                .and_then(|v| v.downcast::<UITableView>().ok());
            if table.is_some() {
                return table;
            }
        }
        None
    }

    /// A combo box completes typed text and lists its suggestions in a menu; the palette is a
    /// sheet whose search field reports the query and whose rows activate.
    fn commands(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("Commands", |_| Commands {
            open: false,
            query: "".into(),
            activated: vec![],
            cancelled: 0,
            city: "".into(),
        });
        let id = opened.id();
        rig.pump();

        let field = rig.view(id, "city").downcast::<UITextField>().ok();
        c.check(field.is_some(), "a combo box is a UITextField");
        if let Some(field) = &field {
            let suggestions = field
                .rightView()
                .and_then(|v| v.downcast::<UIButton>().ok())
                .and_then(|b| b.menu())
                .map_or(0, |m| m.children().len());
            c.check(suggestions == 3, &format!("its chevron opens a menu of the suggestions ({suggestions})"));
            field.setText(Some(&NSString::from_str("Ber")));
            field.sendActionsForControlEvents(UIControlEvents::EditingChanged);
            rig.pump();
            let city = rig.read(&opened, |t| t.city.to_string());
            c.check(city == "Berlin", &format!("typing a suggestion's start completes it ({city:?})"));
        }

        rig.update(&opened, |t, cx| {
            t.open = true;
            cx.notify();
        });
        let table = palette_sheet(rig, id);
        c.check(table.is_some(), "an open palette is a sheet with a table");
        let Some(table) = table else { return };
        let rows = |t: &UITableView| t.numberOfRowsInSection(0);
        c.check(rows(&table) == 3, &format!("the sheet lists the app's rows ({})", rows(&table)));
        rig.shot("palette-phone");
        let search = rig
            .backend
            .top_controller(id)
            .and_then(|t| t.downcast::<UINavigationController>().ok())
            .and_then(|n| n.topViewController())
            .and_then(|c| c.navigationItem().searchController());
        c.check(search.is_some(), "its field is the bar's search controller");
        if let Some(search) = search {
            let field = search.searchBar().searchTextField();
            field.setText(Some(&NSString::from_str("arch")));
            field.sendActionsForControlEvents(UIControlEvents::EditingChanged);
        }
        rig.pump();
        rig.pump();
        let query = rig.read(&opened, |t| t.query.to_string());
        c.check(
            query == "arch" && rows(&table) == 1,
            &format!("typing reports the query, the rows follow ({query:?})"),
        );
        if let Some(delegate) = table.delegate() {
            delegate.tableView_didSelectRowAtIndexPath(&table, &NSIndexPath::indexPathForRow_inSection(0, 0));
        }
        for _ in 0..10 {
            rig.pump();
        }
        let activated = rig.read(&opened, |t| t.activated.clone());
        c.check(activated == vec!["archive".to_owned()], &format!("a tap activates the row ({activated:?})"));
        let still = rig.backend.top_controller(id).is_some_and(|t| t.presentingViewController().is_some());
        c.check(!still, "the app closing it dismisses the sheet");
        let cancelled = rig.read(&opened, |t| t.cancelled);
        c.check(cancelled == 0, &format!("an app-driven close reports no cancel ({cancelled})"));
        rig.close(opened);
    }

    /// A scaffold with only content: hello's shape.
    struct Single;

    impl Render for Single {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            scaffold()
                .toolbar(toolbar().item(button("add", "Add one")))
                .content(v_flex().size_full().items_center().justify_center().child(button("count", "0")))
        }
    }

    fn single(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("Hello", |_| Single);
        rig.pump();
        rig.pump();
        let Some(split) = split_of(rig) else {
            c.check(false, "a scaffold is a split view controller");
            return;
        };
        let content = column(&split, UISplitViewControllerColumn::Secondary);
        let item = content.as_ref().map(|c| c.navigationItem());
        let bar = content.as_ref().and_then(|c| c.navigationController()).map(|n| n.navigationBar());
        c.check(
            item.as_ref()
                .is_some_and(|i| i.largeTitleDisplayMode() == UINavigationItemLargeTitleDisplayMode::Automatic)
                && bar.is_some_and(|b| b.prefersLargeTitles()),
            "a scaffold without a sidebar shows its content's title large",
        );
        c.check(
            item.is_some_and(|i| i.hidesBackButton() && i.title().is_some_and(|t| t.to_string() == "Hello")),
            "the content has the window's title and no back button to the empty primary column",
        );
        rig.close(opened);
    }

    /// A tab whose page is a titled form, beside one whose page is padded content.
    struct Phone {
        selected: SharedString,
    }

    impl Render for Phone {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            tab_view("tabs")
                .size_full()
                .selected(self.selected.clone())
                .on_select(cx.listener(|this, e: &TabChanged, _, cx| {
                    this.selected = e.id.clone();
                    cx.notify();
                }))
                .tab(
                    tab_page("prefs", "Settings").icon(Icon::Settings).child(
                        form()
                            .title("Preferences")
                            .child(form_section().title("Network").child(form_row("Version").child(label("1.0")))),
                    ),
                )
                .tab(
                    tab_page("home", "Home")
                        .icon(Icon::House)
                        .child(v_flex().size_full().p(px(16.)).child(button("home-body", "Continue"))),
                )
        }
    }

    fn scrolling_tab(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("Phone", |_| Phone { selected: "prefs".into() });
        rig.pump();
        rig.pump();
        let Some(bar) = tab_bar_of(rig) else {
            c.check(false, "a tab view that is the window is a UITabBarController");
            return;
        };
        let page = unsafe { bar.selectedViewController() }
            .and_then(|h| h.downcast::<UINavigationController>().ok())
            .and_then(|n| n.viewControllers().firstObject());
        let Some(page) = page else {
            c.check(false, "the selected tab has a page");
            return;
        };
        let view = page.view().expect("a page view");
        let list = find::<UICollectionView>(&view);
        let frame = list.as_ref().map(|l| l.convertRect_toView(l.bounds(), Some(&view)));
        c.check(
            frame.is_some_and(|f| f.origin.y == 0. && f.size == view.bounds().size),
            &format!("a form filling its tab spans the tab's whole view ({frame:?} in {:?})", view.bounds()),
        );
        let inset = list.as_ref().map(|l| l.adjustedContentInset());
        c.check(
            inset.is_some_and(|i| i.top > 0. && i.bottom > 0.),
            &format!("the bars inset the form's content ({inset:?})"),
        );
        let tracked = page.contentScrollViewForEdge(NSDirectionalRectEdge::Top);
        c.check(
            tracked.as_ref().zip(list.as_ref()).is_some_and(|(t, l)| {
                let (t, l): (&UIView, &UIView) = (t, l);
                std::ptr::eq(t, l)
            }),
            "the form is the tab's tracked scroll view",
        );
        let item = page.navigationItem();
        let title = item.title().map(|t| t.to_string());
        c.check(title.as_deref() == Some("Preferences"), &format!("the form's title is the bar's ({title:?})"));
        c.check(
            item.largeTitleDisplayMode() == UINavigationItemLargeTitleDisplayMode::Automatic
                && page.navigationController().is_some_and(|n| n.navigationBar().prefersLargeTitles()),
            "a tab's root shows its title large",
        );
        let sections = list.as_ref().map(|l| l.numberOfSections());
        c.check(sections == Some(1), &format!("the form shows no title header under the bar ({sections:?})"));
        rig.shot("tabs-form");

        if let (Some(delegate), Some(home)) = (bar.delegate(), bar.tabs().iter().nth(1)) {
            delegate.tabBarController_shouldSelectTab(&bar, &home);
        }
        rig.pump();
        rig.pump();
        let body = rig.frame_in_window(&rig.view(opened.id(), "home-body"));
        c.check(body.origin.y > 62., &format!("padded content stays inside the safe area ({body:?})"));
        rig.close(opened);
    }

    fn find<T: nd_backend_uikit::objc2::DowncastTarget + nd_backend_uikit::objc2::Message>(
        view: &UIView,
    ) -> Option<Retained<T>> {
        if let Some(found) = view.downcast_ref::<T>() {
            return Some(found.retain());
        }
        view.subviews().iter().find_map(|sub| find::<T>(&sub))
    }

    fn tab_bar_of(rig: &Rig) -> Option<Retained<UITabBarController>> {
        let nav = rig.window.rootViewController()?.downcast::<UINavigationController>().ok()?;
        let top = nav.topViewController()?;
        top.childViewControllers().iter().find_map(|c| c.downcast::<UITabBarController>().ok())
    }

    fn tabs(rig: &Rig, c: &mut Checks) {
        let opened = rig.open("Tabs", |_| Tabs { selected: "home".into(), picked: vec![] });
        let id = opened.id();
        rig.pump();
        let bar = tab_bar_of(rig);
        c.check(bar.is_some(), "a tab view that is the window is a UITabBarController");
        let Some(bar) = bar else { return };
        let tabs: Vec<(String, bool)> =
            bar.tabs().iter().map(|t| (t.title().to_string(), t.image().is_some())).collect();
        c.check(
            tabs == vec![("Home".into(), true), ("Search".into(), true), ("Settings".into(), true)],
            &format!("its tabs carry the pages' titles and SF Symbols ({tabs:?})"),
        );
        let home = unsafe { bar.selectedViewController() };
        let body = rig.view(id, "home-body");
        c.check(
            home.as_ref().and_then(|h| h.view()).is_some_and(|v| body.isDescendantOfView(&v)),
            "the selected page lives in the selected tab",
        );
        let f = rig.frame_in_window(&body);
        c.check(f.origin.y > 62. && f.size.width > 300., &format!("the page lays out under the tab's bar ({f:?})"));
        let item = home
            .and_then(|h| h.downcast::<UINavigationController>().ok())
            .and_then(|n| n.viewControllers().firstObject())
            .map(|c| c.navigationItem());
        let right = item.as_ref().and_then(|i| i.rightBarButtonItems()).map_or(0, |a| a.len());
        let title = item.as_ref().and_then(|i| i.title()).map(|t| t.to_string());
        c.check(
            right == 1 && title.as_deref() == Some("Home"),
            &format!("the page's toolbar is its tab's bar ({title:?}, {right} items)"),
        );
        rig.shot("tabs-phone");

        // A tap on a tab asks the app, which selects it.
        if let (Some(delegate), Some(search)) = (bar.delegate(), bar.tabs().iter().nth(1)) {
            delegate.tabBarController_shouldSelectTab(&bar, &search);
        }
        rig.pump();
        rig.pump();
        let picked = rig.read(&opened, |t| t.picked.clone());
        c.check(picked == vec!["search".to_owned()], &format!("the tap reports the tab ({picked:?})"));
        let selected = bar.selectedTab().map(|t| t.identifier().to_string());
        c.check(selected.as_deref() == Some("search"), &format!("the app's selection shows ({selected:?})"));

        rig.window.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(1180., 820.)));
        rig.pump();
        rig.pump();
        rig.shot("tabs-tablet");
        rig.close(opened);
    }

    fn split_of(rig: &Rig) -> Option<Retained<UISplitViewController>> {
        let nav = rig.window.rootViewController()?.downcast::<UINavigationController>().ok()?;
        let top = nav.topViewController()?;
        top.childViewControllers().iter().find_map(|c| c.downcast::<UISplitViewController>().ok())
    }

    /// The column's own controller (the one holding the pane), under the navigation controller
    /// the split wraps it in.
    fn column(
        split: &UISplitViewController,
        column: UISplitViewControllerColumn,
    ) -> Option<Retained<UIViewController>> {
        let c = split.viewControllerForColumn(column)?;
        match c.downcast::<UINavigationController>() {
            Ok(nav) => nav.viewControllers().firstObject(),
            Err(c) => Some(c),
        }
    }

    fn titles(c: &UIViewController) -> (Option<String>, usize, usize) {
        let item = c.navigationItem();
        let left = item.leftBarButtonItems().map_or(0, |a| a.len());
        let right = item.rightBarButtonItems().map_or(0, |a| a.len());
        (item.title().map(|t| t.to_string()), left, right)
    }

    pub fn run() -> u32 {
        let rig = Rig::new();
        let mut c = Checks(0);
        let opened =
            rig.open("Mail", |_| Mail { sidebar_collapsed: false, inspector_collapsed: true, reported: vec![] });
        let id = opened.id();
        rig.pump();
        rig.pump();

        let split = split_of(&rig);
        c.check(split.is_some(), "the scaffold is a UISplitViewController under the window's controller");
        let Some(split) = split else { return c.0 };
        let primary = column(&split, UISplitViewControllerColumn::Primary);
        let secondary = column(&split, UISplitViewControllerColumn::Secondary);
        let inspector = column(&split, UISplitViewControllerColumn::Inspector);
        c.check(primary.is_some() && secondary.is_some(), "the sidebar and content are its primary and secondary");
        c.check(inspector.is_some(), "the inspector is its inspector column");
        c.check(split.isCollapsed(), "on a phone the split is collapsed into one stack");

        let sidebar_view = rig.view(id, "Inbox");
        let content_view = rig.view(id, "content");
        let in_column = |v: &nd_backend_uikit::objc2_ui_kit::UIView, col: &Option<Retained<UIViewController>>| {
            col.as_ref().and_then(|c| c.view()).is_some_and(|cv| v.isDescendantOfView(&cv))
        };
        c.check(in_column(&sidebar_view, &primary), "the sidebar's rows live in the primary column");
        c.check(in_column(&content_view, &secondary), "the content lives in the secondary column");

        if let Some(secondary) = &secondary {
            let (title, left, right) = titles(secondary);
            c.check(
                title.as_deref() == Some("Inbox"),
                &format!("the content's bar has the toolbar's title ({title:?})"),
            );
            c.check(right == 3, &format!("flag, delete and the inspector toggle trail the content's bar ({right})"));
            c.check(left == 0, &format!("nothing leads the content's bar but the system's buttons ({left})"));
        }
        if let Some(primary) = &primary {
            let (title, _, right) = titles(primary);
            c.check(title.as_deref() == Some("Mail"), &format!("the sidebar's bar has the window's title ({title:?})"));
            c.check(right == 1, &format!("the leading item sits in the sidebar's bar ({right})"));
        }
        // On the phone the open sidebar is the top of the stack; the content's frame comes from
        // its column once it shows.
        let frame = rig.frame_in_window(&sidebar_view);
        c.check(
            frame.size.width > 0. && frame.origin.y > 62.,
            &format!("the sidebar rows sit under its bar ({frame:?})"),
        );
        rig.shot("scaffold-phone-sidebar");

        // Collapsing the sidebar pushes the content onto the stack.
        rig.update(&opened, |m, cx| {
            m.sidebar_collapsed = true;
            cx.notify();
        });
        rig.pump();
        let content_frame = rig.frame_in_window(&content_view);
        c.check(
            content_frame.size.width > 300. && content_frame.origin.x >= 0. && content_frame.origin.y > 62.,
            &format!("a collapsed sidebar shows the content, under its bar ({content_frame:?})"),
        );
        rig.shot("scaffold-phone");

        // Tablet: a regular-width window shows the columns side by side.
        rig.window.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(1180., 820.)));
        if let Some(parent) = split.parentViewController() {
            let regular = UITraitCollection::traitCollectionWithHorizontalSizeClass(UIUserInterfaceSizeClass::Regular);
            #[allow(deprecated)]
            parent.setOverrideTraitCollection_forChildViewController(Some(&regular), &split);
        }
        rig.pump();
        rig.update(&opened, |m, cx| {
            m.sidebar_collapsed = false;
            m.inspector_collapsed = false;
            cx.notify();
        });
        rig.pump();
        rig.pump();
        c.check(!split.isCollapsed(), "at regular width the split shows its columns");
        let sidebar_frame = rig.frame_in_window(&sidebar_view);
        let content_frame = rig.frame_in_window(&content_view);
        c.check(
            sidebar_frame.size.width > 0. && content_frame.origin.x > sidebar_frame.origin.x,
            &format!("the content sits beside the sidebar ({sidebar_frame:?}, {content_frame:?})"),
        );
        let details = rig.frame_in_window(&rig.view(id, "details"));
        c.check(details.origin.x > content_frame.origin.x, &format!("the inspector trails the content ({details:?})"));
        rig.shot("scaffold-tablet");
        let reported = rig.read(&opened, |m| m.reported.clone());
        c.check(
            reported.iter().all(|r| !*r) || reported.is_empty(),
            &format!("no echo of the app's own collapses ({reported:?})"),
        );

        rig.close(opened);

        rig.window.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(402., 874.)));
        single(&rig, &mut c);
        scrolling_tab(&rig, &mut c);
        rig.window.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(402., 874.)));
        tabs(&rig, &mut c);
        rig.window.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(402., 874.)));
        toasts(&rig, &mut c);
        documents(&rig, &mut c);
        commands(&rig, &mut c);
        c.0
    }
}
