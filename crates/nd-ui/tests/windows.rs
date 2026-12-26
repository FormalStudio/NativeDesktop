//! Window tabs and moving views between windows (ARCHITECTURE.md 5.5): close requests the app
//! can hold, new tab requests, and a view that moves to another window keeping its native nodes.

use std::cell::Cell;
use std::rc::Rc;

use nd_gpui::gpui::{px, size};
use nd_ui::backend::NodeKind;
use nd_ui::test_app::TestApp;
use nd_ui::test_backend::{Recorded, TestBackend};
use nd_ui::transaction::Op;
use nd_ui::*;

const WINDOW: Size = Size { width: 400., height: 300. };

/// A tab's content: a counter with a nested view, so a move carries a subtree of views.
struct Page {
    count: u32,
    detail: Entity<Detail>,
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(text(format!("page {}", self.count))).child(self.detail.clone())
    }
}

struct Detail;

impl Render for Detail {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().child(text("detail"))
    }
}

/// A window's root: shows the page when it holds it.
struct Shelf {
    page: Option<Entity<Page>>,
}

impl Render for Shelf {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(text("shelf")).children(self.page.clone())
    }
}

fn find_text(cx: &TestApp, s: &str) -> Option<NodeId> {
    cx.backend().find(|_, p| p.downcast_ref::<TextProps>().is_some_and(|t| t.text.as_ref() == s)).first().copied()
}

fn ancestor_root(cx: &TestApp, mut node: NodeId) -> NodeId {
    while let Some(parent) = cx.backend().parent(node) {
        node = parent;
    }
    node
}

fn root_of(cx: &TestApp, window: WindowId) -> NodeId {
    let shelf = cx.view_node(cx.window_root(window).expect("open")).expect("window mounted");
    ancestor_root(cx, shelf)
}

/// Two windows; the page starts in `first`.
fn two_shelves(cx: &mut TestApp) -> (WindowHandle<Shelf>, WindowHandle<Shelf>, Entity<Page>) {
    let a = cx.open_window(WINDOW, |_, cx| {
        let detail = cx.new(|_| Detail);
        let page = cx.new(|_| Page { count: 0, detail });
        cx.new(|_| Shelf { page: Some(page) })
    });
    let page = a.root().read(cx).page.clone().expect("page");
    let b = cx.open_window(WINDOW, |_, cx| cx.new(|_| Shelf { page: None }));
    (a, b, page)
}

fn give(cx: &mut TestApp, from: &WindowHandle<Shelf>, to: &WindowHandle<Shelf>) {
    let page = from.root().update(cx, |s, cx| {
        cx.notify();
        s.page.take()
    });
    to.root().update(cx, |s, cx| {
        s.page = page;
        cx.notify();
    });
    cx.run_until_idle();
}

/// The ops one window's transactions carried, in order.
fn window_ops(log: &[Recorded], window: WindowId) -> Vec<Op> {
    let mut out = Vec::new();
    let mut inside = false;
    for r in log {
        match r {
            Recorded::Begin(w) => inside = *w == window,
            Recorded::Commit(_) => inside = false,
            Recorded::Op(op) if inside => out.push(op.clone()),
            _ => {}
        }
    }
    out
}

#[test]
fn a_view_moving_to_another_window_keeps_its_native_nodes() {
    // The source window draws first (its old slot is parked until the frame ends) and, moving
    // back, the target draws first (the view is lifted while still attached in its source).
    let mut cx = TestApp::new();
    let (a, b, page) = two_shelves(&mut cx);
    let node = cx.view_node(page.entity_id()).expect("mounted");
    let detail = find_text(&cx, "detail").expect("detail");
    let live = cx.backend().live_count();
    assert_eq!(ancestor_root(&cx, node), root_of(&cx, a.id()));

    for (from, to) in [(&a, &b), (&b, &a)] {
        cx.backend_mut().take_log();
        give(&mut cx, from, to);
        assert_eq!(cx.view_node(page.entity_id()), Some(node), "the page keeps its native node");
        assert_eq!(find_text(&cx, "detail"), Some(detail), "and the nodes under it");
        assert_eq!(ancestor_root(&cx, node), root_of(&cx, to.id()), "it hangs off the other window");
        assert_eq!(cx.backend().live_count(), live, "nothing created or released");
        let log = cx.backend_mut().take_log();
        let created_or_released = log.iter().any(|r| {
            matches!(r, Recorded::Op(Op::Create { node: n, .. } | Op::Release { node: n }) if *n == node || *n == detail)
        });
        assert!(!created_or_released, "no create or release for the moved nodes");
        let ops = window_ops(&log, to.id());
        let insert = ops.iter().position(|op| matches!(op, Op::Insert { node: n, .. } if *n == node));
        assert!(insert.is_some(), "the target window's transaction attaches it: {ops:?}");
        if let Some(remove) = ops.iter().position(|op| matches!(op, Op::Remove { node: n } if *n == node)) {
            assert!(remove < insert.unwrap(), "a detach the target carries comes before its attach");
        }
        let source_detaches =
            window_ops(&log, from.id()).iter().filter(|op| matches!(op, Op::Remove { node: n } if *n == node)).count();
        let target_detaches = ops.iter().filter(|op| matches!(op, Op::Remove { node: n } if *n == node)).count();
        assert_eq!(source_detaches + target_detaches, 1, "detached exactly once");
        assert_eq!(cx.render_count(page.entity_id()), 1, "moving does not re-render it");
    }

    // It still renders where it is now, inside window a's tree.
    page.update(&mut cx, |p, cx| {
        p.count = 7;
        cx.notify();
    });
    cx.run_until_idle();
    let label = find_text(&cx, "page 7").expect("re-rendered");
    assert_eq!(ancestor_root(&cx, label), root_of(&cx, a.id()));
}

#[test]
fn a_view_no_window_takes_is_released_when_the_frame_ends() {
    let mut cx = TestApp::new();
    let (a, _b, page) = two_shelves(&mut cx);
    let live = cx.backend().live_count();
    a.root().update(&mut cx, |s, cx| {
        s.page = None;
        cx.notify();
    });
    cx.run_until_idle();
    assert_eq!(cx.view_node(page.entity_id()), None);
    assert!(find_text(&cx, "detail").is_none(), "the nodes under it go too");
    // The page's column, its label, the detail's div and label.
    assert_eq!(cx.backend().live_count(), live - 4);
}

#[test]
fn a_view_that_moves_twice_in_one_frame_is_a_render_bug() {
    let mut cx = TestApp::new();
    let (a, b, page) = two_shelves(&mut cx);
    // Both windows place the page in the same frame.
    b.root().update(&mut cx, |s, cx| {
        s.page = Some(page.clone());
        cx.notify();
    });
    a.root().update(&mut cx, |_, cx| cx.notify());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cx.run_until_idle()));
    assert!(result.is_err(), "a view placed in two windows panics");
}

#[test]
fn closing_without_a_handler_closes_and_a_handler_can_hold_the_close() {
    let mut cx = TestApp::new();
    let plain = cx.open_window(WINDOW, |_, cx| cx.new(|_| Shelf { page: None }));
    assert!(cx.request_close(plain.id()));
    assert!(cx.window(plain.id()).is_none());

    let asked = Rc::new(Cell::new(0));
    let held = cx.open_window(WINDOW, {
        let asked = asked.clone();
        move |window, cx| {
            window.on_should_close(move |_, _| {
                asked.set(asked.get() + 1);
                false
            });
            cx.new(|_| Shelf { page: None })
        }
    });
    assert!(!cx.request_close(held.id()), "the handler held the close");
    assert!(cx.window(held.id()).is_some());
    assert_eq!(asked.get(), 1);
    // The app drops the tab's view, then closes the window itself.
    cx.close_window(held.id());
    assert!(cx.window(held.id()).is_none());
}

#[test]
fn a_new_tab_request_reaches_the_window_handler() {
    let mut cx = TestApp::new();
    let opened = Rc::new(Cell::new(0));
    let group = |cx: &mut TestApp, opened: Option<Rc<Cell<u32>>>| {
        let options = WindowOptions::main("tab").tab_group("browser").size(size(px(400.), px(300.)));
        let handle = cx.open_window_with(options, move |window, cx| {
            if let Some(opened) = opened {
                window.on_new_tab(move |_, _| opened.set(opened.get() + 1));
            }
            cx.new(|_| Shelf { page: None })
        });
        handle.id()
    };
    let with = group(&mut cx, Some(opened.clone()));
    let without = group(&mut cx, None);
    assert!(cx.request_new_tab(with));
    assert_eq!(opened.get(), 1);
    assert!(!cx.request_new_tab(without), "no handler, nothing to do");
    assert!(cx.window(with).unwrap().handles_new_tab());
    let tree = cx.semantic_tree();
    assert!(tree.windows.iter().all(|w| w.tab_group.as_deref() == Some("browser")));
}

#[test]
fn a_hidden_container_keeps_its_box_and_hides_its_subtree() {
    struct Stack;
    impl Render for Stack {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            // Two pages in one grid cell: the cell is as big as the bigger page.
            div()
                .grid()
                .grid_cols(1)
                .grid_rows(1)
                .child(div().id("small").row_start(1).col_start(1).h(px(40.)).w(px(100.)))
                .child(
                    div()
                        .id("big")
                        .role(Role::TabPanel, "Big")
                        .row_start(1)
                        .col_start(1)
                        .h(px(90.))
                        .w(px(60.))
                        .invisible()
                        .child(text("inside")),
                )
        }
    }
    let mut cx = TestApp::with_backend(TestBackend::new());
    let window = cx.open_window(WINDOW, |_, cx| cx.new(|_| Stack));
    let stack = cx.view_node(window.root().entity_id()).unwrap();
    let frame = cx.backend().frame(stack).expect("laid out");
    assert_eq!((frame.size.width, frame.size.height), (WINDOW.width, 90.), "the cell takes the bigger page");
    let tree = cx.semantic_window(window.id()).unwrap().root;
    let big = tree.iter().find(|n| n.test_id.as_deref() == Some("big")).expect("big page");
    assert_eq!(big.role, Role::TabPanel);
    assert_eq!(big.name, "Big");
    assert!(!big.visible, "a hidden page is not visible");
    assert!(big.children.iter().all(|c| !c.visible), "nor is anything in it");
    let small = tree.iter().find(|n| n.test_id.as_deref() == Some("small")).unwrap();
    assert!(small.visible);
    let _ = NodeKind::View;
}

mod quick_look {
    use nd_gpui::gpui::{self, actions};
    use nd_ui::semantics::SemanticAction;

    use super::*;

    actions!(windows_test, [Open]);

    /// A window's view that owns a second window, as a preview's opener does.
    struct Opener {
        preview: Option<WindowId>,
        opened: u32,
        columns: u32,
    }

    impl Render for Opener {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .on_action(cx.listener(|this, _: &Open, _, cx| {
                    this.opened += 1;
                    cx.notify();
                }))
                .children((0..self.columns).map(|c| div().id(format!("column-{c}"))))
        }
    }

    fn floating(cx: &mut App, parent: WindowId) -> WindowId {
        let options = WindowOptions::main("preview").kind(WindowKind::Floating { parent });
        cx.open_window(options, |_, cx| cx.new(|_| Detail)).id()
    }

    fn open(cx: &mut TestApp) -> (WindowHandle<Opener>, WindowId) {
        let main = cx.open_window(WINDOW, |_, cx| cx.new(|_| Opener { preview: None, opened: 0, columns: 1 }));
        let preview = floating(cx, main.id());
        cx.run_until_idle();
        main.root().update(cx, |this, _| this.preview = Some(preview));
        (main, preview)
    }

    /// The observer updates the view that closes the window, which panicked when the close ran
    /// its effects at once.
    #[test]
    fn closing_a_window_during_an_update_waits_for_its_end() {
        let mut cx = TestApp::new();
        let (main, preview) = open(&mut cx);
        let model = cx.new(|_| 0u32);
        let watch = main.root().update(&mut cx, |_, cx| cx.observe(&model, |this, _, _| this.columns += 1));
        main.root().update(&mut cx, |this, cx| {
            model.update(cx, |n, cx| {
                *n += 1;
                cx.notify();
            });
            cx.close_window(this.preview.take().expect("open"));
            assert_eq!(this.columns, 1, "the observer waits for the update");
        });
        cx.run_until_idle();
        assert!(!cx.window_ids().any(|w| w == preview), "the window closed");
        assert_eq!(main.root().read(&cx).columns, 2, "and the observer ran once the update was over");
        drop(watch);
    }

    #[test]
    fn an_action_dispatched_during_an_update_runs_after_it() {
        let mut cx = TestApp::new();
        let (main, _) = open(&mut cx);
        let taken = main.root().update(&mut cx, |this, cx| {
            let taken = cx.dispatch_action(main.id(), &Open);
            assert_eq!(this.opened, 0);
            taken
        });
        assert!(taken);
        cx.run_until_idle();
        assert_eq!(main.root().read(&cx).opened, 1);
    }

    #[test]
    fn an_observer_can_close_a_window_and_dispatch_an_action() {
        let mut cx = TestApp::new();
        let (main, preview) = open(&mut cx);
        let model = cx.new(|_| 0u32);
        let window = main.id();
        let watch = main.root().update(&mut cx, |_, cx| {
            cx.observe(&model, move |_, _, cx| {
                cx.close_window(preview);
                cx.dispatch_action(window, &Open);
            })
        });
        model.update(&mut cx, |_, cx| cx.notify());
        cx.run_until_idle();
        assert!(!cx.window_ids().any(|w| w == preview));
        assert_eq!(main.root().read(&cx).opened, 1);
        drop(watch);
    }

    /// A view that closes its own window from its render.
    struct Closes;

    impl Render for Closes {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            cx.close_window(window.id());
            div()
        }
    }

    #[test]
    fn a_render_can_close_its_window() {
        let mut cx = TestApp::new();
        let window = cx.open_window(WINDOW, |_, cx| cx.new(|_| Closes)).id();
        cx.run_until_idle();
        assert!(!cx.window_ids().any(|w| w == window));
    }

    #[test]
    fn a_floating_window_closes_with_its_parent() {
        let mut cx = TestApp::new();
        let (main, preview) = open(&mut cx);
        let over = floating(&mut cx, preview);
        let other = cx.open_window(WINDOW, |_, cx| cx.new(|_| Detail)).id();
        cx.run_until_idle();
        cx.close_window(main.id());
        assert_eq!(cx.window_ids().collect::<Vec<_>>(), [other], "{over:?} was over {preview:?}");
    }

    #[test]
    fn a_floating_window_over_a_closed_parent_closes_at_once() {
        let mut cx = TestApp::new();
        let (main, _) = open(&mut cx);
        let other = cx.open_window(WINDOW, |_, cx| cx.new(|_| Detail));
        cx.close_window(main.id());
        let late = floating(&mut cx, main.id());
        assert_eq!(cx.window_ids().collect::<Vec<_>>(), [other.id()], "{late:?} did not open");
        cx.set_window_title(late, "late");
        // In one update, the close still waiting.
        let third = cx.open_window(WINDOW, |_, cx| cx.new(|_| Detail)).id();
        other.root().update(&mut cx, |_, cx| {
            cx.close_window(third);
            floating(cx, third);
        });
        cx.run_until_idle();
        assert_eq!(cx.window_ids().collect::<Vec<_>>(), [other.id()]);
    }

    /// A render holds the window, so the title waits for the frame to give it back.
    #[test]
    fn a_title_set_by_a_render_shows_once_the_frame_ends() {
        struct Named;
        impl Render for Named {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                cx.set_window_title(window.id(), "one.png");
                div()
            }
        }
        let mut cx = TestApp::new();
        let window = cx.open_window(WINDOW, |_, cx| cx.new(|_| Named)).id();
        cx.frame();
        assert_eq!(cx.window(window).expect("open").title().as_ref(), "one.png");
    }

    #[test]
    fn a_window_takes_a_new_size_and_title_while_it_is_open() {
        let mut cx = TestApp::new();
        let options = WindowOptions::main("preview").size(size(px(400.), px(300.))).min_size(size(px(200.), px(150.)));
        let window = cx.open_window_with(options, |_, cx| cx.new(|_| Detail)).id();
        cx.set_window_title(window, "one.png");
        cx.set_window_size(window, size(px(640.), px(100.)));
        assert_eq!(cx.window(window).expect("open").title().as_ref(), "one.png");
        let asked = backend::WindowCommand::Resize(Size { width: 640., height: 150. });
        assert_eq!(cx.backend().window_commands(), [(window, asked)], "no smaller than the minimum");
    }

    /// The backend has no native window to resize yet, so it opens one at the new size.
    #[test]
    fn a_window_resized_before_it_opens_opens_at_that_size() {
        let mut cx = TestApp::with_backend(TestBackend::new().opening_later());
        let options = WindowOptions::main("preview").size(size(px(400.), px(300.))).min_size(size(px(200.), px(150.)));
        let window = App::open_window(&mut cx, options, |_, cx| cx.new(|_| Detail)).id();
        cx.set_window_size(window, size(px(640.), px(100.)));
        let viewport = cx.window(window).expect("open").viewport_size();
        assert_eq!((viewport.width, viewport.height), (640., 150.));
        assert!(cx.backend().window_commands().is_empty());
        cx.backend_mut().host(window);
        cx.run_until_idle();
        cx.set_window_size(window, size(px(500.), px(400.)));
        let asked = backend::WindowCommand::Resize(Size { width: 500., height: 400. });
        assert_eq!(cx.backend().window_commands(), [(window, asked)], "once open, the platform resizes it");
    }

    #[test]
    fn a_private_window_is_out_of_captures_until_the_app_lets_it_back_in() {
        let mut cx = TestApp::new();
        let options = WindowOptions::main("vault").private();
        let vault = cx.open_window_with(options, |_, cx| cx.new(|_| Detail)).id();
        assert!(cx.backend().is_private(vault));
        assert_eq!(cx.set_window_private(vault, false), CapturePrivacy::Shown);
        assert!(!cx.backend().is_private(vault));
        assert_eq!(cx.set_window_private(vault, true), CapturePrivacy::Hidden);

        let decided = App::open_window(&mut cx, WindowOptions::main("late").private(), |window, cx| {
            assert_eq!(cx.set_window_private(window.id(), false), CapturePrivacy::Shown);
            cx.new(|_| Detail)
        });
        assert!(!cx.backend().is_private(decided.id()), "what the content's build decided holds");
        cx.close_window(vault);
        assert_eq!(cx.set_window_private(vault, true), CapturePrivacy::Unsupported);
    }

    /// The window is not among the open ones until its content is built.
    #[test]
    fn a_size_and_title_set_while_the_content_is_built_reach_the_window() {
        for later in [false, true] {
            let backend = TestBackend::new();
            let mut cx = TestApp::with_backend(if later { backend.opening_later() } else { backend });
            let options =
                WindowOptions::main("preview").size(size(px(400.), px(300.))).min_size(size(px(200.), px(150.)));
            let window = App::open_window(&mut cx, options, |window, cx| {
                cx.set_window_title(window.id(), "one.png");
                cx.set_window_size(window.id(), size(px(640.), px(100.)));
                cx.new(|_| Detail)
            });
            let id = window.id();
            let open = cx.window(id).expect("open");
            assert_eq!(open.title().as_ref(), "one.png");
            let asked = Size { width: 640., height: 150. };
            if later {
                assert_eq!(open.viewport_size(), asked, "it opens at the size");
            } else {
                assert_eq!(cx.backend().window_commands(), [(id, backend::WindowCommand::Resize(asked))]);
            }
        }
    }

    /// The element is not mounted when the scroll is asked for: the same update adds it.
    #[test]
    fn scrolling_to_an_element_the_same_update_adds_waits_for_its_frame() {
        let mut cx = TestApp::new();
        let (main, _) = open(&mut cx);
        main.root().update(&mut cx, |this, cx| {
            this.columns = 2;
            cx.notify();
            cx.scroll_into_view(main.id(), "column-1");
        });
        assert!(cx.backend().performed().is_empty());
        cx.run_until_idle();
        let (node, _) = cx.node_with_id(main.id(), "column-1").expect("mounted");
        assert_eq!(cx.backend().performed(), [(node, SemanticAction::ScrollIntoView)]);
    }

    #[test]
    fn a_window_opens_centred_over_its_parent_and_on_its_display() {
        let displays = [Rect::new(0., 0., 1920., 1080.), Rect::new(1920., 0., 1280., 800.)];
        let at = |parent, w, h| {
            let p = centred_over(parent, Size { width: w, height: h }, &displays);
            (p.x, p.y)
        };
        assert_eq!(at(Rect::new(100., 100., 800., 600.), 400., 300.), (300., 250.));
        assert_eq!(at(Rect::new(2000., 100., 800., 600.), 400., 300.), (2200., 250.), "on the second display");
        assert_eq!(at(Rect::new(1500., 700., 400., 380.), 900., 700.), (1020., 380.), "kept on the display");
        assert_eq!(at(Rect::new(1920., 0., 1280., 800.), 1400., 900.), (1920., 0.), "larger than it: its corner shows");
    }
}

#[test]
fn a_deferred_call_runs_once_no_entity_is_being_updated() {
    let mut cx = TestApp::new();
    let (_a, _b, page) = two_shelves(&mut cx);
    let log = Rc::new(std::cell::RefCell::new(Vec::new()));
    let (inner, target) = (log.clone(), page.clone());
    page.update(&mut cx, |p, cx| {
        let after = inner.clone();
        cx.defer(move |cx| target.update(cx, |p, _| after.borrow_mut().push(p.count)));
        p.count = 7;
        inner.borrow_mut().push(0);
    });
    cx.flush_effects();
    assert_eq!(*log.borrow(), [0, 7], "after the update that asked, seeing what it left");
}

struct Named;

impl Render for Named {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().child(div().child(text("inner")).id("inner"))
    }
}

#[test]
fn bounds_of_counts_from_the_window_and_only_for_what_is_mounted() {
    let mut cx = TestApp::new();
    let window = cx.open_window(WINDOW, |_, cx| cx.new(|_| Named)).id();
    let node = cx.node_with_id(window, "inner").expect("mounted").0;
    let drawn = Rect::new(30., 40., 50., 20.);
    cx.backend_mut().set_probe(node, nd_ui::semantics::Probe { bounds: Some(drawn), ..Default::default() });
    assert_eq!(cx.bounds_of(window, "inner"), Some(drawn));
    assert_eq!(cx.bounds_of(window, "gone"), None);
}

#[test]
fn window_options_do_not_print_their_token() {
    let printed = format!("{:?}", WindowOptions::main("a").activated_by("secret"));
    assert!(printed.contains("activation_token: Some(\"..\")") && !printed.contains("secret"), "{printed}");
}

#[test]
fn a_closed_window_calls_those_who_still_listen() {
    let mut cx = TestApp::new();
    let window = cx.open_window(WINDOW, |_, cx| cx.new(|_| Named)).id();
    let heard = Rc::new(std::cell::RefCell::new(Vec::new()));
    let listen = |cx: &mut TestApp, name: &'static str| {
        let heard = heard.clone();
        cx.on_window_closed(window, move |_| heard.borrow_mut().push(name))
    };
    let kept = listen(&mut cx, "kept");
    drop(listen(&mut cx, "dropped"));
    listen(&mut cx, "detached").detach();
    cx.close_window(window);
    assert_eq!(*heard.borrow(), ["kept", "detached"]);
    drop(kept);
}
