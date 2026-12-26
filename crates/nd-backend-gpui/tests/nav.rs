//! Tier 2: the drawn command palette, toasts and source tree on the GPUI backend inside GPUI's
//! headless app, with input through the window's own key path; and the goldens of the drawn
//! look, light and dark, rendered by GPUI's headless renderer from the same view builders.
//!
//! `ND_UPDATE_GOLDENS=1` rewrites the goldens. Goldens are per OS (text is shaped by the
//! platform's text system): `tests/goldens/<os>/nav-<view>-<scheme>.png`.

mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nd_backend_gpui::GpuiHost;
use nd_backend_gpui::nav::{
    FieldScroll, Marks, Paint, banner_view, field_measure, palette_overlay, source_tree_view, theme_for, toast_view,
};
use nd_components::*;
use nd_core::semantic::Role;
use nd_gpui::gpui::{self, HeadlessAppContext};
use nd_theme::Scheme;
use nd_ui::prelude::*;
use nd_ui::semantics::SyntheticInput;
use nd_ui::{Keystroke, NodeId, SemanticNode, WindowId};

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn find<'a>(node: &'a SemanticNode, f: &impl Fn(&SemanticNode) -> bool) -> Option<&'a SemanticNode> {
    if f(node) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, f))
}

fn by_test_id(host: &GpuiHost, window: WindowId, id: &str) -> SemanticNode {
    host.read(|app| {
        let tree = app.semantic_window(window).expect("window");
        find(&tree.root, &|n| n.test_id.as_deref() == Some(id)).cloned().expect(id)
    })
}

fn settle(cx: &mut HeadlessAppContext, host: &GpuiHost) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
    }
    cx.run_until_parked();
}

#[derive(Default)]
struct Log {
    queries: Vec<String>,
    activated: Vec<String>,
    /// Rows the app took out.
    gone: Vec<&'static str>,
    /// Puts row b in row a: shown when true, collapsed when false.
    b_in_a: Option<bool>,
    cancels: u32,
    dismissed: Vec<(String, DismissReason)>,
}

const NOTES: [&str; 3] = ["Trip to Lisbon", "Groceries", "Trivia night"];

fn items(query: &str) -> Vec<PaletteItem> {
    let q = query.to_lowercase();
    NOTES
        .iter()
        .filter(|t| t.to_lowercase().contains(&q))
        .map(|t| {
            let item = palette_item(*t, *t).icon(Icon::FileText).subtitle("Notes").hint("Open");
            if !q.is_empty() && t.to_lowercase().starts_with(&q) { item.completion(*t) } else { item }
        })
        .collect()
}

struct Nav {
    log: Rc<RefCell<Log>>,
    open: bool,
    query: SharedString,
    toasts: Vec<Toast>,
}

impl Render for Nav {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(
                command_palette("palette")
                    .open(self.open)
                    .placeholder("Search notes")
                    .query(self.query.clone())
                    .items(items(&self.query))
                    .on_query_change(cx.listener(|this, e: &PaletteQueryChanged, _, cx| {
                        this.log.borrow_mut().queries.push(e.text.to_string());
                        this.query = e.text.clone();
                        cx.notify();
                    }))
                    .on_activate(cx.listener(|this, e: &PaletteActivated, _, cx| {
                        this.log.borrow_mut().activated.push(e.id.to_string());
                        this.open = false;
                        cx.notify();
                    }))
                    .on_cancel(cx.listener(|this, _: &PaletteCancelled, _, cx| {
                        this.log.borrow_mut().cancels += 1;
                        this.open = false;
                        cx.notify();
                    })),
            )
            .child(toast_overlay("toasts").toasts(self.toasts.clone()).on_dismiss(cx.listener(
                |this, e: &ToastDismissed, _, cx| {
                    this.log.borrow_mut().dismissed.push((e.id.to_string(), e.reason));
                    this.toasts.retain(|t| t.id != e.id);
                    cx.notify();
                },
            )))
    }
}

struct Opened {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    log: Rc<RefCell<Log>>,
    view: Option<Entity<Nav>>,
}

fn open(nav: impl FnOnce(Rc<RefCell<Log>>) -> Nav + 'static) -> Opened {
    let mut cx = headless();
    let log: Rc<RefCell<Log>> = Rc::default();
    let l = log.clone();
    type Slot = Rc<RefCell<Option<(WindowId, Entity<Nav>)>>>;
    let opened: Slot = Rc::default();
    let o = opened.clone();
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
            let handle =
                app.open_window(WindowOptions::main("nav").size(size(px(800.), px(560.))), |_, cx| cx.new(|_| nav(l)));
            *o.borrow_mut() = Some((handle.id(), handle.root().clone()));
        })
    });
    settle(&mut cx, &host);
    let (window, view) = opened.borrow_mut().take().expect("window");
    Opened { cx, host, window, log, view: Some(view) }
}

fn press(o: &mut Opened, key: &'static str) {
    let keystroke = Keystroke::parse(key).expect("keystroke");
    let window = o.window;
    o.cx.update(|cx| o.host.update(cx, |app| app.synthesize(window, &SyntheticInput::Key(keystroke)))).expect("posted");
    settle(&mut o.cx, &o.host);
}

fn palette_node(o: &Opened) -> SemanticNode {
    by_test_id(&o.host, o.window, "palette")
}

mod gate_m6 {
    use super::*;

    pub fn gpui_palette_types_completes_and_activates() {
        let mut o = open(|log| Nav { log, open: true, query: "".into(), toasts: Vec::new() });
        let palette = palette_node(&o);
        assert_eq!((palette.role, palette.name.as_str()), (Role::Dialog, "Search notes"));
        assert_eq!(palette.expanded, Some(true), "open from its first render");
        let search = by_test_id(&o.host, o.window, "palette.search");
        assert!(search.visible);
        let b = search.bounds.expect("the visible search input");
        assert!(b.origin.y > 0. && b.size.height > 0. && b.size.width > 0.);
        assert!(b.origin.x + b.size.width < 800. && b.size.width < nd_components::PALETTE.width);
        for key in ["t", "r", "i"] {
            press(&mut o, key);
        }
        assert_eq!(o.log.borrow().queries, ["t", "tr", "tri"], "each keystroke reaches the app through the window");
        assert_eq!(palette_node(&o).value.as_deref(), Some("trip to Lisbon"), "the first row's completion shows");
        press(&mut o, "tab");
        assert_eq!(o.log.borrow().queries.last().map(String::as_str), Some("trip to Lisbon"), "Tab accepts it");
        let held = gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
            keystroke: Keystroke::parse("enter").expect("keystroke"),
            is_held: true,
            prefer_character_input: false,
        });
        let handle = o.host.window_handle(o.window).expect("handle");
        o.cx.update(|cx| handle.update(cx, |_, window, cx| window.dispatch_event(held, cx).propagate)).expect("window");
        settle(&mut o.cx, &o.host);
        assert!(o.log.borrow().activated.is_empty(), "a Return that was already down runs nothing");
        press(&mut o, "enter");
        assert_eq!(o.log.borrow().activated, ["Trip to Lisbon"]);
        assert_eq!(palette_node(&o).expanded, Some(false), "the app closed it");
        assert!(!by_test_id(&o.host, o.window, "palette.search").visible);
        assert_eq!(o.log.borrow().cancels, 0, "an app-driven close is no cancel");

        let view = o.view.clone().expect("view");
        o.cx.update(|cx| {
            o.host.update(cx, |app| {
                view.update(app, |this, cx| {
                    this.open = true;
                    this.query = "".into();
                    cx.notify();
                })
            })
        });
        settle(&mut o.cx, &o.host);
        press(&mut o, "down");
        press(&mut o, "escape");
        assert_eq!(o.log.borrow().cancels, 1, "Esc cancels once");
        assert_eq!(palette_node(&o).expanded, Some(false));
    }

    /// Left, Home and End move the caret through the text; typing lands at the caret.
    pub fn gpui_palette_caret_edits_mid_text() {
        let mut o = open(|log| Nav { log, open: true, query: "".into(), toasts: Vec::new() });
        for key in ["a", "b", "c", "left", "left", "x", "home", "y", "end", "z", "shift-left", "shift-left", "q"] {
            press(&mut o, key);
        }
        assert_eq!(o.log.borrow().queries.last().map(String::as_str), Some("yaxbq"));
        let word = if cfg!(target_os = "macos") { "alt-left" } else { "ctrl-left" };
        press(&mut o, word);
        press(&mut o, "delete");
        assert_eq!(o.log.borrow().queries.last().map(String::as_str), Some("axbq"), "a word move, then delete forward");
    }

    /// Keys behind a paste wait for its text, and Return for the rows the app has for it.
    pub fn gpui_palette_keys_behind_a_paste_wait_for_its_text() {
        let mut o = open(|log| Nav { log, open: true, query: "".into(), toasts: Vec::new() });
        let paste = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };
        o.cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("gro\n".into())));
        let window = o.window;
        let mut together = |keys: &[&'static str]| {
            o.cx.update(|cx| {
                o.host.update(cx, |app| {
                    for key in keys {
                        let key = SyntheticInput::Key(Keystroke::parse(key).expect("keystroke"));
                        app.synthesize(window, &key).expect("posted");
                    }
                })
            });
            settle(&mut o.cx, &o.host);
        };
        together(&[paste, "c", "left", "backspace"]);
        // Left takes the completion of the pasted text and goes to where it began.
        assert_eq!(o.log.borrow().queries, ["gro", "groc", "groceries", "groeries"]);
        let all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        together(&[all, "backspace", paste, "enter"]);
        assert_eq!(o.log.borrow().activated, ["Groceries"], "the row the pasted text finds");
        assert_eq!(o.log.borrow().cancels, 0);
    }

    /// A long address stays inside the field: the strips beside the card, at the field's
    /// height, look as they do with a short query.
    pub fn gpui_palette_long_address_stays_in_its_field() {
        if crate::common::no_captures() {
            return;
        }
        for scheme in [Scheme::Light, Scheme::Dark] {
            let short = capture(GoldenView::Palette, scheme).expect("short");
            for view in [GoldenView::LongAddress, GoldenView::LongAddressEnd] {
                let long = capture(view, scheme).expect("long");
                let scale = long.width() as f32 / 800.;
                // The card spans 80 to 720 pt; the field's line sits in its top 60 pt.
                let rows = (94. * scale) as u32..(154. * scale) as u32;
                let columns = (0..(78. * scale) as u32).chain((722. * scale) as u32..long.width());
                for x in columns {
                    for y in rows.clone() {
                        let (a, b) = (long.get_pixel(x, y).0, short.get_pixel(x, y).0);
                        let off = a.iter().zip(b).any(|(a, b)| (*a as i16 - b as i16).abs() > CHANNEL_TOLERANCE);
                        assert!(!off, "{view:?} {scheme:?}: text at ({x}, {y}), {a:?} where {b:?}");
                    }
                }
            }
        }
    }

    pub fn gpui_toasts_time_out_in_order() {
        let mut o = open(|log| Nav {
            log,
            open: false,
            query: "".into(),
            toasts: vec![
                toast("saved", "Saved").timeout(Duration::from_millis(500)),
                toast("synced", "Synced").timeout(Duration::from_millis(500)),
            ],
        });
        assert_eq!(by_test_id(&o.host, o.window, "toasts").name, "Saved");
        o.cx.advance_clock(Duration::from_millis(600));
        settle(&mut o.cx, &o.host);
        assert_eq!(o.log.borrow().dismissed, [("saved".to_string(), DismissReason::Timeout)]);
        assert_eq!(by_test_id(&o.host, o.window, "toasts").name, "Synced", "the queue moved on");
        o.cx.advance_clock(Duration::from_millis(600));
        settle(&mut o.cx, &o.host);
        assert_eq!(o.log.borrow().dismissed.len(), 2);
        assert_eq!(by_test_id(&o.host, o.window, "toasts").name, "");
    }

    /// WinUI's icon rail: a row with artwork keeps its cover there, as it does expanded.
    pub fn gpui_rail_rows_keep_their_artwork() {
        use gpui::AppContext as _;
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let handle =
            cx.open_window(gpui::size(gpui::px(48.), gpui::px(120.)), |_, cx| cx.new(|_| Rail)).expect("window");
        cx.run_until_parked();
        let shot = cx.capture_screenshot(handle.into()).expect("screenshot");
        let cover = shot.pixels().filter(|p| p[0] > 200 && p[1] < 60 && p[2] > 200).count();
        assert!(cover >= 200, "the rail draws the row's cover ({cover} cover pixels)");
    }

    /// A row's capacity meter fills its track in proportion, in the accent.
    pub fn gpui_source_row_meter_fills_in_proportion() {
        use gpui::AppContext as _;
        if crate::common::no_captures() {
            return;
        }
        let accent = |fraction: f32| {
            let mut cx = headless();
            let handle = cx
                .open_window(gpui::size(gpui::px(220.), gpui::px(60.)), move |_, cx| cx.new(|_| Meter(fraction)))
                .expect("window");
            cx.run_until_parked();
            let shot = cx.capture_screenshot(handle.into()).expect("screenshot");
            let a = meter_theme().accent.to_rgb();
            let near = |c: u8, f: f32| (f32::from(c) - f * 255.).abs() < 24.;
            shot.pixels().filter(|p| near(p[0], a.r) && near(p[1], a.g) && near(p[2], a.b)).count()
        };
        let (low, high) = (accent(0.2), accent(0.8));
        assert!(low > 0, "a fifth full still shows");
        assert!(high > low * 3, "four fifths fill about four times the track: {high} against {low}");
    }

    /// Every meter in a source list is as long as the others and starts under its title,
    /// whatever the title's and the badge's widths.
    pub fn gpui_source_row_meters_share_one_width() {
        use gpui::AppContext as _;
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let handle =
            cx.open_window(gpui::size(gpui::px(260.), gpui::px(120.)), |_, cx| cx.new(|_| Meters)).expect("window");
        cx.run_until_parked();
        let shot = cx.capture_screenshot(handle.into()).expect("screenshot");
        let a = meter_theme().accent.to_rgb();
        let near = |c: u8, f: f32| (f32::from(c) - f * 255.).abs() < 24.;
        // Each row's accent span: the leftmost and rightmost accent pixel in its half.
        let half = shot.height() / 2;
        let span = |rows: std::ops::Range<u32>| {
            let xs: Vec<u32> = rows
                .flat_map(|y| (0..shot.width()).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let p = shot.get_pixel(x, y);
                    near(p[0], a.r) && near(p[1], a.g) && near(p[2], a.b)
                })
                .map(|(x, _)| x)
                .collect();
            (*xs.iter().min().expect("a meter"), *xs.iter().max().expect("a meter"))
        };
        let (long, short) = (span(0..half), span(half..shot.height()));
        assert!(long.0.abs_diff(short.0) <= 1, "both meters start under the title: {long:?} and {short:?}");
        assert!(long.1.abs_diff(short.1) <= 1, "both meters are one length: {long:?} and {short:?}");
    }

    /// A caption over a meter grows its row past the one-line pitch, with the meter clear of
    /// the row's bottom edge, so it never runs into the next row.
    /// A right click on a row opens the menu built for its id and a middle click reports the
    /// row; neither moves the selection, which in a sidebar would navigate.
    pub fn gpui_source_rows_take_menus_and_middle_clicks() {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
        use nd_ui::backend::Backend as _;
        let mut cx = headless();
        let log: Rc<RefCell<Log>> = Rc::default();
        let l = log.clone();
        let opened: Rc<RefCell<Option<WindowId>>> = Rc::default();
        let o = opened.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
                backend.set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
                app.set_global(Chrome(nd_backend_gpui::GpuiChrome::new(backend)));
                let handle = app.open_window(WindowOptions::main("sources").size(size(px(300.), px(300.))), |_, cx| {
                    cx.new(|_| Sources { log: l, selected: "a".into(), visibility: ActionVisibility::Always })
                });
                *o.borrow_mut() = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        let window = opened.borrow_mut().take().expect("window");
        let tree = by_test_id(&host, window, "sources").bounds.expect("tree bounds");
        // libadwaita's 36 pt rows, 2 pt apart, under the list's 8 pt padding.
        let row = |k: f32| gpui::point(px(tree.origin.x + 60.), px(tree.origin.y + 8. + 38. * k + 18.));
        let click = |cx: &mut HeadlessAppContext, button: MouseButton, position: gpui::Point<Pixels>| {
            let modifiers = Modifiers::default();
            let handle = host.window_handle(window).expect("gpui window");
            for input in [
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }),
                PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }),
            ] {
                cx.update(|cx| handle.update(cx, |_, window, cx| window.dispatch_event(input, cx))).expect("window");
            }
            settle(cx, &host);
        };
        let paints = host.backend().paints(window).expect("paints");
        assert!(!paints.iter().any(|p| p.label == "Add Here"), "an icon action draws its icon, not its tooltip");
        click(&mut cx, MouseButton::Right, row(1.));
        assert_eq!(log.borrow().activated, ["menu b"], "the menu asks without selecting the row");
        assert!(host.backend().menu_open(window), "the right click opens the row's menu");
        let paints = host.backend().paints(window).expect("paints");
        assert!(paints.iter().any(|p| p.label == "Open b"), "the menu is the one built for b");
        let escape = Keystroke::parse("escape").expect("escape");
        cx.update(|cx| host.update(cx, |app| app.synthesize(window, &SyntheticInput::Key(escape)))).expect("posted");
        settle(&mut cx, &host);

        for (gone, stays) in [("c", true), ("b", false)] {
            click(&mut cx, MouseButton::Right, row(1.));
            assert!(host.backend().menu_open(window));
            log.borrow_mut().gone.push(gone);
            cx.update(|cx| host.update(cx, |app| app.refresh_window(window)));
            settle(&mut cx, &host);
            assert_eq!(host.backend().menu_open(window), stays, "b's menu once {gone} is gone");
            log.borrow_mut().gone.clear();
            let escape = Keystroke::parse("escape").expect("escape");
            cx.update(|cx| host.update(cx, |app| app.synthesize(window, &SyntheticInput::Key(escape))))
                .expect("posted");
            cx.update(|cx| host.update(cx, |app| app.refresh_window(window)));
            settle(&mut cx, &host);
        }

        for (expanded, stays) in [(true, true), (false, false)] {
            log.borrow_mut().b_in_a = Some(expanded);
            cx.update(|cx| host.update(cx, |app| app.refresh_window(window)));
            settle(&mut cx, &host);
            if expanded {
                click(&mut cx, MouseButton::Right, row(1.));
            }
            assert_eq!(host.backend().menu_open(window), stays, "b's menu with a expanded: {expanded}");
        }
        assert_eq!(log.borrow().activated.last().map(String::as_str), Some("menu b"));
        log.borrow_mut().b_in_a = None;
        cx.update(|cx| host.update(cx, |app| app.refresh_window(window)));
        settle(&mut cx, &host);

        log.borrow_mut().activated.clear();
        click(&mut cx, MouseButton::Middle, row(2.));
        assert_eq!(log.borrow().activated, ["middle c"], "a middle click reports its row and selects nothing");
        assert!(!host.backend().menu_open(window));
    }

    /// Each row is a tree item part with its own bounds, a row scrolled out of view is still in
    /// the tree (marked not visible) so a long list stays findable, and a row's action is a
    /// button that a click by name presses.
    pub fn gpui_source_rows_are_semantic_parts() {
        use nd_ui::semantics::SemanticAction;
        let mut cx = headless();
        let log: Rc<RefCell<Log>> = Rc::default();
        let l = log.clone();
        let opened: Rc<RefCell<Option<WindowId>>> = Rc::default();
        let o = opened.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
                backend.set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
                app.set_global(Chrome(nd_backend_gpui::GpuiChrome::new(backend)));
                let handle = app.open_window(WindowOptions::main("sources").size(size(px(300.), px(70.))), |_, cx| {
                    cx.new(|_| Sources { log: l, selected: "a".into(), visibility: ActionVisibility::Always })
                });
                *o.borrow_mut() = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        let window = opened.borrow_mut().take().expect("window");
        let tree = by_test_id(&host, window, "sources");
        assert_eq!(tree.role, Role::Tree);
        let alpha = by_test_id(&host, window, "sources.a");
        let beta = by_test_id(&host, window, "sources.b");
        assert_eq!((alpha.role, alpha.name.as_str()), (Role::TreeItem, "Alpha"));
        assert_eq!((alpha.selected, beta.selected), (Some(true), Some(false)), "the selected row says so");
        let (a, b) = (alpha.bounds.expect("row bounds"), beta.bounds.expect("row bounds"));
        assert!(a.size.height > 20. && b.origin.y >= a.origin.y + a.size.height, "rows stack: {a:?} {b:?}");
        let gamma = by_test_id(&host, window, "sources.c");
        assert!(alpha.visible && !gamma.visible, "the row past the pane is present but not visible: {gamma:?}");

        let add = by_test_id(&host, window, "sources.b.add");
        assert_eq!((add.role, add.name.as_str()), (Role::Button, "Add Here"), "the action is named by its tooltip");
        let pressed = cx.update(|cx| host.update(cx, |app| app.perform(add.id, &SemanticAction::Click)));
        settle(&mut cx, &host);
        assert!(matches!(pressed, Ok(())), "pressing by name succeeds: {pressed:?}");
        assert_eq!(log.borrow().activated, ["action b add"], "pressing the button reports the row's action");
    }

    pub fn gpui_an_unselectable_source_row_draws_dimmed() {
        let theme = theme_for(Scheme::Light);
        let mut props = golden_tree();
        props.nodes = vec![source_node("a", "Alpha"), source_node("b", "Beta").selectable(false)];
        props.selected = None;
        let marks = Marks::default();
        let _ = source_tree_view(
            NodeId(1),
            &props,
            None,
            None,
            false,
            None,
            &Default::default(),
            None,
            Paint { theme: &theme, marks: &marks },
        );
        let marks = marks.take();
        let ink = |title: &str| marks.iter().find(|m| m.label == title).map(|m| m.color);
        assert_eq!(ink("Alpha"), Some(theme.text.primary));
        assert_eq!(
            ink("Beta"),
            Some(theme.text.primary.opacity(nd_components::SOURCE_DIMMED)),
            "the row that cannot be picked recedes as a dimmed row does"
        );
    }

    /// A row's action shows on the selected row without the pointer, and hides when another row
    /// is selected (still in the semantic tree, not visible).
    pub fn gpui_source_action_shows_on_the_selected_row() {
        use nd_ui::semantics::SemanticAction;
        let mut cx = headless();
        let log: Rc<RefCell<Log>> = Rc::default();
        let l = log.clone();
        let opened: Rc<RefCell<Option<WindowId>>> = Rc::default();
        let o = opened.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
                backend.set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
                app.set_global(Chrome(nd_backend_gpui::GpuiChrome::new(backend)));
                let handle = app.open_window(WindowOptions::main("sources").size(size(px(300.), px(300.))), |_, cx| {
                    cx.new(|_| Sources { log: l, selected: "b".into(), visibility: ActionVisibility::HoverOrSelected })
                });
                *o.borrow_mut() = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        let window = opened.borrow_mut().take().expect("window");
        let add = |host: &GpuiHost| {
            host.read(|app| {
                let tree = app.semantic_window(window).expect("window");
                find(&tree.root, &|n| n.test_id.as_deref() == Some("sources.b.add")).expect("the action").visible
            })
        };
        assert!(add(&host), "the selected row shows its action with the pointer away");
        let alpha = by_test_id(&host, window, "sources.a");
        cx.update(|cx| host.update(cx, |app| app.perform(alpha.id, &SemanticAction::Click))).expect("selects");
        settle(&mut cx, &host);
        assert_eq!(log.borrow().activated, ["select a"]);
        assert!(!add(&host), "the action hides with the selection gone");
    }

    /// The app's rename field stands in row b's title, inside the row; typing replaces the
    /// selected name and Return ends the edit with it.
    pub fn gpui_source_row_takes_an_inline_editor() {
        let mut cx = headless();
        let log: Rc<RefCell<Log>> = Rc::default();
        let l = log.clone();
        let opened: Rc<RefCell<Option<WindowId>>> = Rc::default();
        let o = opened.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
                backend.set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
                app.set_global(Chrome(nd_backend_gpui::GpuiChrome::new(backend)));
                let handle = app.open_window(WindowOptions::main("sources").size(size(px(300.), px(300.))), |_, cx| {
                    cx.new(|_| Renaming { log: l })
                });
                *o.borrow_mut() = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        let window = opened.borrow_mut().take().expect("window");
        let (row, field) = (by_test_id(&host, window, "sources.b"), by_test_id(&host, window, "rename"));
        let (row, field) = (row.bounds.expect("row bounds"), field.bounds.expect("field bounds"));
        assert!(
            field.origin.y >= row.origin.y - 0.5
                && field.origin.y + field.size.height <= row.origin.y + row.size.height + 0.5
                && field.size.width > row.size.width / 2.,
            "the field sits in the row and takes its title's width: {field:?} in {row:?}"
        );
        assert!(cx.update(|cx| host.update(cx, |app| app.focus_id(window, "rename"))), "the field takes focus");
        settle(&mut cx, &host);
        for key in ["x", "enter"] {
            let key = SyntheticInput::Key(Keystroke::parse(key).expect("keystroke"));
            cx.update(|cx| host.update(cx, |app| app.synthesize(window, &key))).expect("posted");
            settle(&mut cx, &host);
        }
        assert_eq!(log.borrow().activated, ["end x"], "typing replaced the name and Return ended the edit");
    }

    pub fn gpui_source_row_fits_a_caption_over_a_meter() {
        use gpui::AppContext as _;
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let handle =
            cx.open_window(gpui::size(gpui::px(260.), gpui::px(140.)), |_, cx| cx.new(|_| Volumes)).expect("window");
        cx.run_until_parked();
        let shot = cx.capture_screenshot(handle.into()).expect("screenshot");
        let scale = shot.width() as f32 / 260.;
        let theme = meter_theme();
        let bg = theme.surface.sidebar.to_rgb();
        let a = theme.accent.to_rgb();
        let near = |c: u8, f: f32, by: f32| (f32::from(c) - f * 255.).abs() < by;
        // The selected row's fill down a column past the text, and the meter's accent rows.
        let x = shot.width() - (12. * scale) as u32;
        let band: Vec<u32> = (0..shot.height())
            .filter(|&y| {
                let p = shot.get_pixel(x, y);
                !(near(p[0], bg.r, 3.) && near(p[1], bg.g, 3.) && near(p[2], bg.b, 3.))
            })
            .collect();
        let (top, bottom) = (*band.first().expect("a selected row"), *band.last().expect("a selected row"));
        let meter: Vec<u32> = (0..shot.height())
            .filter(|&y| {
                (0..shot.width()).any(|x| {
                    let p = shot.get_pixel(x, y);
                    near(p[0], a.r, 24.) && near(p[1], a.g, 24.) && near(p[2], a.b, 24.)
                })
            })
            .collect();
        let meter_bottom = *meter.last().expect("a meter");
        assert!((bottom - top) as f32 / scale > 40., "the row is taller than one line: {top}..{bottom}");
        assert!(
            (bottom as f32 - meter_bottom as f32) / scale >= 4.,
            "the meter sits clear of the row's bottom: meter ends {meter_bottom}, row {bottom}"
        );
    }

    /// A source list taller than its pane scrolls: every row keeps its height, so a caption
    /// over a meter never lands on the meter of the row above.
    pub fn gpui_source_list_overflow_scrolls_instead_of_squashing() {
        use gpui::AppContext as _;
        if crate::common::no_captures() {
            return;
        }
        let mut cx = headless();
        let handle =
            cx.open_window(gpui::size(gpui::px(260.), gpui::px(200.)), |_, cx| cx.new(|_| Crowded)).expect("window");
        cx.run_until_parked();
        let shot = cx.capture_screenshot(handle.into()).expect("screenshot");
        let scale = shot.width() as f32 / 260.;
        let a = meter_theme().accent.to_rgb();
        let near = |c: u8, f: f32| (f32::from(c) - f * 255.).abs() < 24.;
        let accent_row = |y: u32| {
            (0..shot.width()).any(|x| {
                let p = shot.get_pixel(x, y);
                near(p[0], a.r) && near(p[1], a.g) && near(p[2], a.b)
            })
        };
        let tops: Vec<u32> = (0..shot.height()).filter(|&y| accent_row(y) && (y == 0 || !accent_row(y - 1))).collect();
        assert!(tops.len() >= 2, "at least two meters in view: {tops:?}");
        assert!(tops.len() < 8, "the rows past the pane are scrolled out of view, not squeezed in: {tops:?}");
        for pair in tops.windows(2) {
            let pitch = (pair[1] - pair[0]) as f32 / scale;
            assert!(pitch > 44., "a row with a caption over its meter keeps its height: {pitch} between {pair:?}");
        }
    }

    /// A folder opening slides the rows below it down as its drawer opens and lands them where
    /// a tree drawn open puts them; closing slides them back and removes the folder's rows.
    pub fn gpui_tree_expand_settles_on_the_open_layout() {
        if crate::common::no_captures() {
            return;
        }
        // Long enough to catch the drawer between frames on a loaded machine. Each test runs in a
        // process of its own, so nothing else reads the environment meanwhile.
        unsafe { std::env::set_var("ND_ANIMATION_SLOWDOWN", "4") };
        let mut cx = headless();
        type Slot = Rc<RefCell<Option<(WindowId, Entity<Folders>)>>>;
        let opened: Slot = Rc::default();
        let o = opened.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let backend = app.backend_as::<nd_backend_gpui::GpuiBackend>().expect("GPUI backend").clone();
                backend.set_theme(nd_theme::ThemeRegistry::new(nd_theme::Preset::Adwaita));
                let handle = app.open_window(WindowOptions::main("folders").size(size(px(300.), px(300.))), |_, cx| {
                    cx.new(|_| Folders { open: false })
                });
                *o.borrow_mut() = Some((handle.id(), handle.root().clone()));
            })
        });
        settle(&mut cx, &host);
        let (window, view) = opened.borrow_mut().take().expect("window");
        let tree = by_test_id(&host, window, "folders").bounds.expect("tree bounds");
        // The top of the selected row's fill, down a column clear of the titles.
        let band = |host: &GpuiHost| {
            let capture = host.job(|app| app.capture(window)).expect("capture");
            let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
            let scale = capture.width as f32 / 300.;
            let x = ((tree.origin.x + tree.size.width - 16.) * scale) as u32;
            let rest = image.get_pixel(x, (tree.origin.y * scale) as u32 + 2).0;
            let top = (0..image.height())
                .find(|&y| image.get_pixel(x, y).0.iter().zip(rest).any(|(a, b)| a.abs_diff(b) > 6))
                .expect("a selected row");
            top as f32 / scale
        };
        let frames = |cx: &mut HeadlessAppContext, ms: u64| {
            for _ in 0..ms / 16 {
                std::thread::sleep(Duration::from_millis(16));
                cx.update(|cx| {
                    host.pump(cx);
                    host.draw(cx);
                });
                cx.run_until_parked();
            }
        };
        let shut = band(&host);
        // libadwaita's rows: 36 pt, 2 apart. Two rows come in above the selected one.
        let open = shut + 2. * 38.;
        let toggle = |cx: &mut HeadlessAppContext, to: bool| {
            cx.update(|cx| {
                host.update(cx, |app| {
                    view.update(app, |v, cx| {
                        v.open = to;
                        cx.notify();
                    })
                })
            });
            settle(cx, &host);
        };
        // Every band drawn on the way from one layout to the other, until it rests.
        let travel = |cx: &mut HeadlessAppContext, to: f32| {
            let mut seen = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while std::time::Instant::now() < deadline {
                frames(cx, 16);
                seen.push(band(&host));
                if seen.len() > 2 && seen.iter().rev().take(3).all(|b| (b - to).abs() <= 1.) {
                    break;
                }
            }
            seen
        };
        toggle(&mut cx, true);
        let seen = travel(&mut cx, open);
        assert!(seen.iter().any(|&b| b > shut + 1. && b < open - 1.), "the rows below slide down: {seen:?}");
        assert!((seen.last().expect("frames") - open).abs() <= 1., "lands on the open layout: {seen:?}");

        toggle(&mut cx, false);
        let seen = travel(&mut cx, shut);
        assert!(seen.iter().any(|&b| b > shut + 1. && b < open - 1.), "closing slides them back: {seen:?}");
        assert!((seen.last().expect("frames") - shut).abs() <= 1., "lands on the shut layout: {seen:?}");
    }

    /// A card opening into its detail and closing back, frame by frame as GPUI paints it: every
    /// frame shows the card's content or the detail, and the card's ring is gone once open.
    pub fn gpui_container_transform_never_shows_an_empty_container() {
        if crate::common::no_captures() {
            return;
        }
        unsafe { std::env::set_var("ND_ANIMATION_SLOWDOWN", "4") };
        let mut cx = headless();
        type Slot = Rc<RefCell<Option<(WindowId, Entity<Zoom>)>>>;
        let opened: Slot = Rc::default();
        let o = opened.clone();
        let detail = Presentation::new();
        let d = detail.clone();
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, move |app| {
                let handle = app.open_window(WindowOptions::main("zoom").size(size(px(400.), px(400.))), |_, cx| {
                    cx.new(|_| Zoom { detail: d.clone() })
                });
                *o.borrow_mut() = Some((handle.id(), handle.root().clone()));
            })
        });
        settle(&mut cx, &host);
        let (window, view) = opened.borrow_mut().take().expect("window");
        // Pixels of the card's content (red), the detail (blue) and the card's ring (green).
        let inks = |host: &GpuiHost| {
            let capture = host.job(|app| app.capture(window)).expect("capture");
            let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
            let mut count = [0usize; 3];
            for p in image.pixels() {
                let [r, g, b, _] = p.0.map(i32::from);
                for (i, (c, o1, o2)) in [(r, g, b), (b, r, g), (g, r, b)].into_iter().enumerate() {
                    if c > o1 + 30 && c > o2 + 30 {
                        count[i] += 1;
                    }
                }
            }
            count
        };
        let frames = |cx: &mut HeadlessAppContext, until: &dyn Fn(&HeadlessAppContext) -> bool| {
            let mut seen = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(16));
                cx.update(|cx| {
                    host.pump(cx);
                    host.draw(cx);
                });
                cx.run_until_parked();
                seen.push(inks(&host));
                if until(cx) && seen.len() > 3 && seen.iter().rev().take(3).all(|s| *s == seen[seen.len() - 1]) {
                    break;
                }
            }
            seen
        };
        let rest = inks(&host);
        assert!(rest[2] > 100, "the card's ring shows: {rest:?}");
        let toggle = |cx: &mut HeadlessAppContext, to: bool| {
            cx.update(|cx| {
                host.update(cx, |app| {
                    view.update(app, |v, cx| {
                        v.detail.set_open(to);
                        cx.notify();
                    })
                })
            });
        };
        toggle(&mut cx, true);
        let opening = frames(&mut cx, &|_| true);
        for (i, [face, detail, _]) in opening.iter().enumerate() {
            assert!(face + detail > 20, "frame {i} of the open shows nothing in the container: {opening:?}");
        }
        let open = *opening.last().expect("frames");
        assert_eq!(open[0], 0, "the card's content is gone: {open:?}");
        assert!(open[1] > 1000, "the detail shows: {open:?}");
        assert_eq!(open[2], 0, "no ring lingers over the open page: {open:?}");
        assert!(opening.iter().any(|s| s[0] > 20 && s[1] == 0), "the card's content rides out first: {opening:?}");

        toggle(&mut cx, false);
        // The detail stays at full ink while its content fades, which can outlast three frames
        // when captures are slow: wait for the presentation to close before calling it settled.
        let closing = frames(&mut cx, &|_| !detail.is_shown());
        for (i, [face, detail, _]) in closing.iter().enumerate() {
            assert!(face + detail > 20, "frame {i} of the close shows nothing in the container: {closing:?}");
        }
        let shut = *closing.last().expect("frames");
        assert!(shut[0] > 20 && shut[2] > 100 && shut[1] == 0, "back on the card: {shut:?}");
    }

    pub fn gpui_nav_goldens() {
        // GPUI renders headless only on macOS (Metal) and Linux (wgpu); Windows captures arrive
        // with the Fluent goldens (M3).
        if crate::common::no_captures() {
            return;
        }
        let mut failed = Vec::new();
        for scheme in [Scheme::Light, Scheme::Dark] {
            for view in [
                GoldenView::Sidebar,
                GoldenView::Tabs,
                GoldenView::Palette,
                GoldenView::LongAddress,
                GoldenView::LongAddressEnd,
            ] {
                if let Err(e) = golden(view, scheme) {
                    failed.push(e);
                }
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
}

#[derive(Clone, Copy, Debug)]
enum GoldenView {
    /// The source tree, a banner and a toast.
    Sidebar,
    /// A browser's tab list: a loading tab's spinner, a named and a bare separator, the selected
    /// tab's close button, a tab asleep at half ink.
    Tabs,
    /// The palette with a completion, over the same window.
    Palette,
    /// The palette on a 300 character address, all of it selected.
    LongAddress,
    /// The same address with the caret moved to its end.
    LongAddressEnd,
}

/// A 300 character address.
fn long_address() -> String {
    let mut url = "https://example.com/".to_owned();
    while url.len() < 300 {
        url.push_str("segment/");
    }
    url.truncate(300);
    url
}

struct Golden {
    view: GoldenView,
    scheme: Scheme,
}

fn tab_tree() -> SourceTreeProps {
    SourceTreeProps {
        nodes: vec![
            source_node("t1", "Inbox").icon(Icon::Inbox).actions(["close"]).busy(true),
            source_separator("s1", "Work"),
            source_node("t2", "Release notes").icon(Icon::FileText).actions(["close"]),
            source_separator("s2", ""),
            source_node("t3", "Q3 planning").icon(Icon::Folder).actions(["close"]).dimmed(true),
        ],
        actions: vec![source_action("close", Icon::X).tooltip("Close Tab")],
        selected: Some("t2".into()),
        action_visibility: ActionVisibility::HoverOrSelected,
        ..golden_tree()
    }
}

fn golden_tree() -> SourceTreeProps {
    SourceTreeProps {
        nodes: vec![
            source_section("lib", "Library"),
            source_node("inbox", "Inbox").parent("lib").icon(Icon::Inbox).badge("12"),
            source_node("work", "Work").parent("lib").icon(Icon::Folder).expanded(true).actions(["close"]),
            source_node("q3", "Q3 planning").parent("work").caption("Edited today"),
            source_node("trips", "Trips").parent("work"),
            source_section("tags", "Tags"),
            source_node("starred", "Starred").parent("tags").icon(Icon::Star),
        ],
        actions: vec![source_action("close", Icon::Trash).label("Close")],
        selected: Some("q3".into()),
        action_visibility: ActionVisibility::Always,
        empty: None,
        drag_kind: None,
        accepts: Vec::new(),
        drop_onto: false,
        row_menus: false,
        fit_rows: false,
        fade_edges: false,
        editing: None,
        style: Default::default(),
    }
}

impl gpui::Render for Golden {
    fn render(&mut self, window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        let theme = theme_for(self.scheme);
        let viewport = window.viewport_size();
        let banner = BannerProps {
            title: "An update is ready to install".into(),
            action: Some("Restart".into()),
            revealed: true,
            style: Default::default(),
        };
        let toast = toast("deleted", "Note deleted").action("Undo");
        let mut root = gpui::div()
            .size_full()
            .flex()
            .flex_row()
            .bg(theme.surface.base)
            .text_color(theme.text.primary)
            .child(gpui::div().w(gpui::px(240.)).h_full().bg(theme.surface.sidebar).child(source_tree_view(
                NodeId(1),
                &golden_tree(),
                None,
                None,
                false,
                None,
                &Default::default(),
                None,
                Paint { theme: &theme, marks: &Marks::default() },
            )))
            .child(
                gpui::div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(banner_view(NodeId(2), &banner, &theme, 0., None, &Marks::default()))
                    .child(gpui::div().p(gpui::px(24.)).child("Q3 planning")),
            )
            .child(toast_view(Some(&toast), &theme, viewport, false, None, Vec::new(), &Marks::default()));
        let mut model = PaletteModel::default();
        match self.view {
            GoldenView::Sidebar => return root.into_any_element(),
            GoldenView::Tabs => {
                let tabs = source_tree_view(
                    NodeId(1),
                    &tab_tree(),
                    None,
                    None,
                    false,
                    None,
                    &Default::default(),
                    None,
                    Paint { theme: &theme, marks: &Marks::default() },
                );
                return gpui::div()
                    .size_full()
                    .bg(theme.surface.base)
                    .text_color(theme.text.primary)
                    .child(gpui::div().w(gpui::px(240.)).h_full().bg(theme.surface.sidebar).child(tabs))
                    .into_any_element();
            }
            GoldenView::Palette => {
                model.set_items(&items("tri"));
                model.present();
                model.edited("tri");
                model.set_items(&items("tri"));
            }
            GoldenView::LongAddress | GoldenView::LongAddressEnd => {
                model.set_query(&long_address().into());
                model.present();
                if let GoldenView::LongAddressEnd = self.view {
                    model.move_caret(CaretMove::End, false);
                }
            }
        }
        let measure = field_measure(window);
        let offset = std::cell::Cell::new(0.);
        root = root.child(palette_overlay(
            &model,
            Some("Search notes"),
            Paint { theme: &theme, marks: &Marks::default() },
            viewport,
            None,
            None,
            Some(FieldScroll { measure: &measure, offset: &offset }),
        ));
        root.into_any_element()
    }
}

/// A collapsed Fluent sidebar holding one playlist row with a magenta cover.
fn meter_theme() -> nd_theme::Theme {
    use nd_theme::{Metrics, Palette, Preset, Theme};
    let preset = Preset::Adwaita;
    Theme::derive(preset, Scheme::Light, Palette::baked_for(preset, Scheme::Light), Metrics::preset(preset), 1.)
}

/// Two volumes at the same fill: a long title with a badge, and a short one without.
struct Meters;

impl gpui::Render for Meters {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        let theme = meter_theme();
        let props = SourceTreeProps {
            nodes: vec![
                source_node("disk", "Macintosh HD").badge("12 GB free").meter(0.5),
                source_node("usb", "USB").meter(0.5),
            ],
            selected: None,
            ..golden_tree()
        };
        gpui::div()
            .size_full()
            .bg(theme.surface.sidebar)
            .child(source_tree_view(
                NodeId(1),
                &props,
                None,
                None,
                false,
                None,
                &Default::default(),
                None,
                Paint { theme: &theme, marks: &Marks::default() },
            ))
            .into_any_element()
    }
}

gpui::actions!(test, [OpenRow]);

struct Sources {
    log: Rc<RefCell<Log>>,
    selected: SharedString,
    visibility: ActionVisibility,
}

impl Render for Sources {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (menu_log, middle_log, action_log) = (self.log.clone(), self.log.clone(), self.log.clone());
        let mut rows =
            [source_node("a", "Alpha"), source_node("b", "Beta").actions(["add"]), source_node("c", "Gamma")];
        if let Some(expanded) = self.log.borrow().b_in_a {
            rows[0] = source_node("a", "Alpha").expanded(expanded);
            rows[1] = source_node("b", "Beta").parent("a");
        }
        source_tree("sources")
            .nodes(rows.into_iter().filter(|n| !self.log.borrow().gone.iter().any(|gone| n.id == *gone)))
            .actions([source_action("add", Icon::Plus).tooltip("Add Here")])
            .action_visibility(self.visibility)
            .selected(self.selected.clone())
            .on_select(cx.listener(|this, e: &SourceSelected, _, cx| {
                this.log.borrow_mut().activated.push(format!("select {}", e.id));
                this.selected = e.id.clone();
                cx.notify();
            }))
            .context_menu(move |id, menu, _, _| {
                menu_log.borrow_mut().activated.push(format!("menu {id}"));
                menu.item(format!("Open {id}"), OpenRow)
            })
            .on_middle_click(move |e: &SourceMiddleClicked, _, _| {
                middle_log.borrow_mut().activated.push(format!("middle {}", e.id));
            })
            .on_action(move |e: &SourceActionClicked, _, _| {
                action_log.borrow_mut().activated.push(format!("action {} {}", e.id, e.action));
            })
    }
}

/// A source tree renaming row b: the app's field in its title's place.
struct Renaming {
    log: Rc<RefCell<Log>>,
}

impl Render for Renaming {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (ended, cancelled) = (self.log.clone(), self.log.clone());
        let field = nd_components::forms::text_field("rename")
            .text("Beta")
            .select_on_focus(0..4)
            .on_end_editing(move |e: &nd_components::forms::TextEditingEnded, _, _| {
                ended.borrow_mut().activated.push(format!("end {}", e.text));
            })
            .on_cancel(move |_: &nd_components::forms::TextCancelled, _, _| {
                cancelled.borrow_mut().activated.push("cancel".into());
            })
            .flex_1();
        source_tree("sources")
            .nodes([source_node("a", "Alpha"), source_node("b", "Beta"), source_node("c", "Gamma")])
            .selected("a")
            .editor("b", field)
    }
}

/// A card with a red block for content that opens into a detail with a blue block.
struct Zoom {
    detail: Presentation,
}

impl Render for Zoom {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let white = hsla(0., 0., 1., 1.);
        let block = |w: f32, h: f32, hue: f32| div().w(px(w)).h(px(h)).bg(hsla(hue, 1., 0.45, 1.));
        let grid = div().size_full().bg(white).child(
            div()
                .id("card")
                .absolute()
                .left(px(40.))
                .top(px(240.))
                .w(px(120.))
                .h(px(100.))
                .rounded(px(20.))
                .border(px(5.))
                .border_color(hsla(1. / 3., 1., 0.35, 1.))
                .bg(white)
                .child(div().p(px(16.)).child(block(40., 20., 0.))),
        );
        let container = div()
            .absolute()
            .top_0()
            .left_0()
            .w(px(400.))
            .h(px(400.))
            .bg(white)
            .overflow_hidden()
            .hero_with(&self.detail, "card")
            .child(div().p(px(16.)).child(block(40., 20., 0.)).hero_content())
            .child(div().absolute().top_0().left_0().size_full().p(px(40.)).reveal_with(&self.detail).child(block(
                200.,
                60.,
                2. / 3.,
            )));
        presentation("zoom", &self.detail).base(grid).content(container)
    }
}

/// A folder that opens and closes as the app says, over a selected row.
struct Folders {
    open: bool,
}

impl Render for Folders {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        source_tree("folders")
            .nodes([
                source_node("work", "Work").expanded(self.open),
                source_node("q3", "Q3 planning").parent("work"),
                source_node("trips", "Trips").parent("work"),
                source_node("later", "Later"),
            ])
            .selected("later")
    }
}

/// A selected volume with its free space as a caption over its meter, and one more row.
struct Volumes;

impl gpui::Render for Volumes {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        let theme = meter_theme();
        let props = SourceTreeProps {
            nodes: vec![
                source_node("disk", "Data").caption("120 GB free of 500 GB").meter(0.5),
                source_node("usb", "USB"),
            ],
            selected: Some("disk".into()),
            ..golden_tree()
        };
        gpui::div()
            .size_full()
            .bg(theme.surface.sidebar)
            .child(source_tree_view(
                NodeId(1),
                &props,
                None,
                None,
                false,
                None,
                &Default::default(),
                None,
                Paint { theme: &theme, marks: &Marks::default() },
            ))
            .into_any_element()
    }
}

/// Eight volumes with a caption over a meter, more than a short pane holds.
struct Crowded;

impl gpui::Render for Crowded {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        let theme = meter_theme();
        let props = SourceTreeProps {
            nodes: (0..8)
                .map(|i| source_node(format!("disk{i}"), format!("Disk {i}")).caption("120 GB free").meter(0.5))
                .collect(),
            selected: None,
            ..golden_tree()
        };
        gpui::div()
            .size_full()
            .bg(theme.surface.sidebar)
            .child(source_tree_view(
                NodeId(1),
                &props,
                None,
                None,
                false,
                None,
                &Default::default(),
                None,
                Paint { theme: &theme, marks: &Marks::default() },
            ))
            .into_any_element()
    }
}

/// One source row with a meter `.0` full.
struct Meter(f32);

impl gpui::Render for Meter {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        let theme = meter_theme();
        let props = SourceTreeProps {
            nodes: vec![source_node("disk", "Macintosh HD").meter(self.0)],
            selected: None,
            ..golden_tree()
        };
        gpui::div()
            .size_full()
            .bg(theme.surface.sidebar)
            .child(source_tree_view(
                NodeId(1),
                &props,
                None,
                None,
                false,
                None,
                &Default::default(),
                None,
                Paint { theme: &theme, marks: &Marks::default() },
            ))
            .into_any_element()
    }
}

struct Rail;

impl gpui::Render for Rail {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{IntoElement, ParentElement, Styled};
        use nd_theme::{Metrics, Palette, Preset, Theme};
        let preset = Preset::Fluent;
        let theme = Theme::derive(
            preset,
            Scheme::Light,
            Palette::baked_for(preset, Scheme::Light),
            Metrics::preset(preset),
            1.,
        );
        let props = SourceTreeProps {
            nodes: vec![
                source_node("gym", "GYM")
                    .icon(Icon::ListMusic)
                    .artwork(ImageSource::Bytes { key: "gym".into(), bytes: Arc::from(&b""[..]) }),
            ],
            ..golden_tree()
        };
        let magenta = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 255, 255]));
        let art = std::collections::HashMap::from([(
            gpui::SharedString::from("gym"),
            Arc::new(gpui::RenderImage::new(vec![image::Frame::new(magenta)])),
        )]);
        gpui::div()
            .size_full()
            .bg(theme.surface.sidebar)
            .child(source_tree_view(
                NodeId(1),
                &props,
                None,
                None,
                true,
                None,
                &art,
                None,
                Paint { theme: &theme, marks: &Marks::default() },
            ))
            .into_any_element()
    }
}

fn golden_path(view: GoldenView, scheme: Scheme) -> PathBuf {
    let view = match view {
        GoldenView::Sidebar => "sidebar",
        GoldenView::Tabs => "tabs",
        GoldenView::Palette => "palette",
        GoldenView::LongAddress => "palette-long",
        GoldenView::LongAddressEnd => "palette-long-end",
    };
    let scheme = if scheme.is_dark() { "dark" } else { "light" };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/goldens/{}/nav-{view}-{scheme}.png", std::env::consts::OS))
}

/// Per channel, out of 255, and the share of pixels allowed past it: antialiasing drifts.
const CHANNEL_TOLERANCE: i16 = 24;
const PIXEL_TOLERANCE: f64 = 0.004;

fn capture(view: GoldenView, scheme: Scheme) -> Result<image::RgbaImage, String> {
    use gpui::AppContext as _;
    let mut cx = headless();
    let handle = cx
        .open_window(gpui::size(gpui::px(800.), gpui::px(520.)), |_, cx| cx.new(|_| Golden { view, scheme }))
        .map_err(|e| e.to_string())?;
    cx.run_until_parked();
    cx.capture_screenshot(handle.into()).map_err(|e| e.to_string())
}

fn golden(view: GoldenView, scheme: Scheme) -> Result<(), String> {
    let image = capture(view, scheme)?;
    let path = golden_path(view, scheme);
    if std::env::var_os("ND_UPDATE_GOLDENS").is_some_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().expect("dir")).map_err(|e| e.to_string())?;
        image.save(&path).map_err(|e| e.to_string())?;
        println!("recorded {}", path.display());
        return Ok(());
    }
    if !path.exists() {
        return Err(format!("{} is missing (record it with ND_UPDATE_GOLDENS=1)", path.display()));
    }
    let expected = image::open(&path).map_err(|e| e.to_string())?.to_rgba8();
    let actual_path = path.with_extension("actual.png");
    if expected.dimensions() != image.dimensions() {
        let _ = image.save(&actual_path);
        return Err(format!("{}: size {:?}, golden {:?}", path.display(), image.dimensions(), expected.dimensions()));
    }
    let off = expected
        .pixels()
        .zip(image.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| (*x as i16 - *y as i16).abs() > CHANNEL_TOLERANCE))
        .count();
    let share = off as f64 / (image.width() * image.height()).max(1) as f64;
    if share > PIXEL_TOLERANCE {
        let _ = image.save(&actual_path);
        return Err(format!(
            "{}: {:.2}% of pixels differ (see {})",
            path.display(),
            share * 100.,
            actual_path.display()
        ));
    }
    let _ = std::fs::remove_file(&actual_path);
    println!("ok   {} ({:.3}% off)", path.display(), share * 100.);
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        ("gate_m6::gpui_palette_types_completes_and_activates", gate_m6::gpui_palette_types_completes_and_activates),
        ("gate_m6::gpui_palette_caret_edits_mid_text", gate_m6::gpui_palette_caret_edits_mid_text),
        (
            "gate_m6::gpui_palette_keys_behind_a_paste_wait_for_its_text",
            gate_m6::gpui_palette_keys_behind_a_paste_wait_for_its_text,
        ),
        (
            "gate_m6::gpui_palette_long_address_stays_in_its_field",
            gate_m6::gpui_palette_long_address_stays_in_its_field,
        ),
        ("gate_m6::gpui_toasts_time_out_in_order", gate_m6::gpui_toasts_time_out_in_order),
        ("gate_m6::gpui_rail_rows_keep_their_artwork", gate_m6::gpui_rail_rows_keep_their_artwork),
        ("gate_m6::gpui_source_row_meter_fills_in_proportion", gate_m6::gpui_source_row_meter_fills_in_proportion),
        ("gate_m6::gpui_source_row_meters_share_one_width", gate_m6::gpui_source_row_meters_share_one_width),
        ("gate_m6::gpui_source_row_fits_a_caption_over_a_meter", gate_m6::gpui_source_row_fits_a_caption_over_a_meter),
        (
            "gate_m6::gpui_source_rows_take_menus_and_middle_clicks",
            gate_m6::gpui_source_rows_take_menus_and_middle_clicks,
        ),
        ("gate_m6::gpui_source_rows_are_semantic_parts", gate_m6::gpui_source_rows_are_semantic_parts),
        ("gate_m6::gpui_source_row_takes_an_inline_editor", gate_m6::gpui_source_row_takes_an_inline_editor),
        (
            "gate_m6::gpui_source_action_shows_on_the_selected_row",
            gate_m6::gpui_source_action_shows_on_the_selected_row,
        ),
        (
            "gate_m6::gpui_an_unselectable_source_row_draws_dimmed",
            gate_m6::gpui_an_unselectable_source_row_draws_dimmed,
        ),
        (
            "gate_m6::gpui_source_list_overflow_scrolls_instead_of_squashing",
            gate_m6::gpui_source_list_overflow_scrolls_instead_of_squashing,
        ),
        ("gate_m6::gpui_tree_expand_settles_on_the_open_layout", gate_m6::gpui_tree_expand_settles_on_the_open_layout),
        (
            "gate_m6::gpui_container_transform_never_shows_an_empty_container",
            gate_m6::gpui_container_transform_never_shows_an_empty_container,
        ),
        ("gate_m6::gpui_nav_goldens", gate_m6::gpui_nav_goldens),
    ];
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in &tests {
                println!("{name}: test");
            }
        }
        return;
    }
    if has("--ignored") {
        return;
    }
    let exact = has("--exact");
    let mut skip = false;
    let filters: Vec<&String> = args
        .iter()
        .filter(|a| {
            if std::mem::take(&mut skip) {
                return false;
            }
            if matches!(a.as_str(), "--format" | "--test-threads" | "--color" | "--skip" | "-Z") {
                skip = true;
            }
            !a.starts_with('-')
        })
        .collect();
    let mut failed = 0;
    for (name, test) in &tests {
        let selected =
            filters.is_empty() || filters.iter().any(|f| if exact { *f == name } else { name.contains(f.as_str()) });
        if !selected {
            continue;
        }
        match std::panic::catch_unwind(test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        std::process::exit(101);
    }
}
