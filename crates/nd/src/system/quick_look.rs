//! The system's file preview: Quick Look on macOS, the desktop's viewer on Linux
//! (`org.dwerg.FilePreview1`), and there [`nd::preview`](crate::preview) in the app where no viewer
//! answers.

use nd_ui::prelude::SharedString;
use nd_ui::{App, Subscription, WindowId};

/// A file [`quick_look`] shows, and the element (by id) it zooms out of.
#[derive(Clone, Debug)]
pub struct PreviewItem {
    pub path: std::path::PathBuf,
    pub source: Option<SharedString>,
}

/// What [`on_quick_look`] hears of the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickLookEvent {
    /// The user went on to the item at `index`: a list behind the preview selects it too.
    Moved { index: usize },
    /// It is gone, by the user or [`close_quick_look`].
    Closed,
}

/// Shows `items` in the system's preview, at `index`: Quick Look on macOS, the panel Finder opens
/// with Space, each item zooming out of its source element; the desktop's viewer on Linux, or a
/// window of [`nd::preview`](crate::preview) in an app with that feature where the desktop has
/// none. The arrow keys step, Space and Esc close it. Returns `false` on a system without one,
/// where the app shows its own preview.
pub fn quick_look(window: WindowId, items: Vec<PreviewItem>, index: usize, cx: &mut App) -> bool {
    #[cfg(target_os = "macos")]
    {
        let ns_window = cx.backend_as::<nd_backend_appkit::AppKitBackend>().and_then(|b| b.ns_window(window));
        let tree = cx.semantic_window(window);
        let frame = |id: &SharedString| {
            let node = tree.as_ref()?.root.iter().find(|n| n.test_id.as_deref() == Some(id.as_ref()))?;
            nd_backend_appkit::quick_look::screen_rect(ns_window.as_deref()?, node.bounds?)
        };
        let items = items
            .into_iter()
            .map(|i| {
                let f = i.source.as_ref().and_then(frame);
                (i.path, f)
            })
            .collect();
        nd_backend_appkit::quick_look::show(items, index);
        true
    }
    #[cfg(target_os = "linux")]
    return viewer::show(window, items, index, cx);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (window, items, index, cx);
        false
    }
}

/// Closes the preview [`quick_look`] opened.
pub fn close_quick_look() {
    #[cfg(target_os = "macos")]
    nd_backend_appkit::quick_look::close();
    #[cfg(target_os = "linux")]
    viewer::close();
}

/// Whether the preview is open, or on its way.
pub fn quick_look_open() -> bool {
    #[cfg(target_os = "macos")]
    return nd_backend_appkit::quick_look::is_open();
    #[cfg(target_os = "linux")]
    return viewer::is_open();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    false
}

/// Calls `f` with what the user does in the preview, until the subscription is dropped. Linux only
/// so far: Quick Look on macOS reports nothing here.
pub fn on_quick_look(cx: &mut App, f: impl FnMut(QuickLookEvent, &mut App) + 'static) -> Subscription {
    let _ = cx;
    let active = std::rc::Rc::new(std::cell::Cell::new(true));
    #[cfg(target_os = "linux")]
    viewer::listen(active.clone(), f);
    #[cfg(not(target_os = "linux"))]
    drop(f);
    Subscription::new(active)
}

#[cfg(target_os = "linux")]
mod viewer {
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;

    use nd_system::file_preview::{self, Event, Request};
    use nd_ui::{App, Subscription, WindowId};

    use super::super::{post, spawn};
    use super::{PreviewItem, QuickLookEvent};

    type Handler = Rc<RefCell<dyn FnMut(QuickLookEvent, &mut App)>>;

    #[derive(Default)]
    struct Now {
        /// Counts the calls: what is told of an earlier one is not about these files.
        turn: u64,
        /// The window it is over, while it is open.
        over: Option<WindowId>,
        /// Hears that window close.
        closes: Option<Subscription>,
        #[cfg(feature = "preview")]
        own: Option<own::Own>,
    }

    thread_local! {
        static NOW: RefCell<Now> = RefCell::default();
        static LISTENERS: RefCell<Vec<(Rc<Cell<bool>>, Handler)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn is_open() -> bool {
        NOW.with_borrow(|now| now.over.is_some())
    }

    /// Whether the call `turn` is the last one, and what it opened still there.
    fn is_turn(turn: u64) -> bool {
        NOW.with_borrow(|now| now.over.is_some() && now.turn == turn)
    }

    pub fn listen(active: Rc<Cell<bool>>, f: impl FnMut(QuickLookEvent, &mut App) + 'static) {
        LISTENERS.with_borrow_mut(|all| all.push((active, Rc::new(RefCell::new(f)))));
    }

    fn tell(event: QuickLookEvent, cx: &mut App) {
        let heard = LISTENERS.with_borrow_mut(|all| {
            all.retain(|(active, _)| active.get());
            all.clone()
        });
        for (active, f) in heard {
            if active.get() {
                (f.borrow_mut())(event.clone(), cx);
            }
        }
    }

    pub fn show(window: WindowId, items: Vec<PreviewItem>, index: usize, cx: &mut App) -> bool {
        let is_there = cx.window_ids().any(|id| id == window);
        if items.is_empty() || !is_there || !(cfg!(feature = "preview") || file_preview::available()) {
            return false;
        }
        // Another program reads a relative path from its own folder.
        let files: Vec<PathBuf> = items.into_iter().map(|i| std::path::absolute(&i.path).unwrap_or(i.path)).collect();
        let index = index.min(files.len() - 1);
        let closes = cx.on_window_closed(window, |_| close());
        let turn = NOW.with_borrow_mut(|now| {
            now.turn += 1;
            now.over = Some(window);
            now.closes = Some(closes);
            now.turn
        });
        #[cfg(feature = "preview")]
        if own::show_again(turn, window, &files, index, cx) {
            return true;
        }
        let handover = cx.backend_as::<nd_os_linux::nd_backend_gpui::GpuiBackend>().map(|b| b.hand_over(window));
        let handover = async move {
            match handover {
                Some(handover) => handover.await,
                None => Default::default(),
            }
        };
        spawn(handover, move |handover, _| {
            if !is_turn(turn) {
                return;
            }
            let request = Request {
                files: files.clone(),
                index,
                parent: handover.parent.map(|p| p.to_portal()),
                activation_token: handover.activation_token,
            };
            let files = Arc::new(files);
            file_preview::show(request, move |event| {
                let files = files.clone();
                post(Box::new(move |cx| {
                    if is_turn(turn) {
                        heard(turn, event, window, &files, index, cx);
                    }
                }));
            });
        });
        true
    }

    fn heard(turn: u64, event: Event, window: WindowId, files: &[PathBuf], index: usize, cx: &mut App) {
        match event {
            Event::Moved(index) => tell(QuickLookEvent::Moved { index }, cx),
            Event::Closed => closed(cx),
            #[cfg(feature = "preview")]
            Event::NoViewer => own::open(turn, window, files, index, cx),
            #[cfg(not(feature = "preview"))]
            Event::NoViewer => {
                let _ = (turn, window, files, index);
                closed(cx);
            }
        }
    }

    fn closed(cx: &mut App) {
        if leave().is_some() {
            tell(QuickLookEvent::Closed, cx);
        }
    }

    /// It is open no more. Returns the call it was open for.
    fn leave() -> Option<u64> {
        NOW.with_borrow_mut(|now| {
            now.closes = None;
            now.over.take().map(|_| now.turn)
        })
    }

    pub fn close() {
        let Some(turn) = leave() else { return };
        file_preview::close();
        post(Box::new(move |cx| {
            // Files shown since then are in the same preview.
            if NOW.with_borrow(|now| now.turn != turn) {
                return;
            }
            #[cfg(feature = "preview")]
            own::close(cx);
            tell(QuickLookEvent::Closed, cx);
        }));
    }

    /// `nd::preview` in the app itself.
    #[cfg(feature = "preview")]
    mod own {
        use nd_ui::Entity;

        use super::*;
        use crate::preview::{self, Content, Data, Form, Item, ItemAction, Preview};

        pub struct Own {
            preview: Entity<Preview>,
            /// The window it is over, and the call that opened it.
            over: WindowId,
            opened: u64,
            turn: u64,
            /// The item the app knows to be shown.
            index: usize,
        }

        pub fn open(turn: u64, window: WindowId, files: &[PathBuf], index: usize, cx: &mut App) {
            let preview = cx.new(|cx| Preview::new(Form::Window, cx));
            preview.update(cx, |p, cx| {
                p.set_actions([ItemAction::open(None).any_state()], cx);
                p.on_event(move |event, cx| heard(turn, event, cx));
            });
            NOW.with_borrow_mut(|now| {
                now.own = Some(Own { preview: preview.clone(), over: window, opened: turn, turn, index })
            });
            fill(&preview, files, index, cx);
            preview::open(&preview, window, cx);
            // Behind what opens the window. The app can close that one as well.
            cx.defer(move |cx| {
                let Some(shown) = preview.read(cx).window_id() else { return };
                cx.on_window_closed(shown, move |cx| heard(turn, &preview::Event::Close, cx)).detach();
            });
        }

        /// Shows the files in the preview that is open, or in one over `window` where it is over
        /// another. False if none is open.
        pub fn show_again(turn: u64, window: WindowId, files: &[PathBuf], index: usize, cx: &mut App) -> bool {
            let Some((preview, over)) = NOW.with_borrow(|now| now.own.as_ref().map(|o| (o.preview.clone(), o.over)))
            else {
                return false;
            };
            if over != window {
                close(cx);
                open(turn, window, files, index, cx);
                return true;
            }
            NOW.with_borrow_mut(|now| {
                let own = now.own.as_mut().expect("just seen");
                (own.turn, own.index) = (turn, index);
            });
            fill(&preview, files, index, cx);
            true
        }

        fn fill(preview: &Entity<Preview>, files: &[PathBuf], index: usize, cx: &mut App) {
            // A file can be there twice, and another one takes its place in the next list.
            let id = |i: usize| format!("{i} {}", files[i].display());
            let items: Vec<Item> =
                (0..files.len()).map(|i| Item { id: id(i).into(), ..Item::file(files[i].clone()) }).collect();
            preview.update(cx, |p, cx| {
                p.set_items(items, cx);
                p.show(&id(index), cx);
            });
        }

        pub fn close(cx: &mut App) {
            if let Some(own) = NOW.with_borrow_mut(|now| now.own.take()) {
                own.preview.update(cx, |p, cx| p.close(cx));
            }
        }

        /// What the preview that the call `opened` made tells.
        fn heard(opened: u64, event: &preview::Event, cx: &mut App) {
            let Some((preview, turn, known)) = NOW.with_borrow(|now| {
                let own = now.own.as_ref().filter(|own| own.opened == opened)?;
                Some((own.preview.clone(), own.turn, own.index))
            }) else {
                return;
            };
            if !is_turn(turn) {
                return;
            }
            match event {
                // The item it is at by now: new files pass others on their way to theirs.
                preview::Event::Current(_) => {
                    let p = preview.read(cx);
                    let at = p.current().and_then(|now| p.items().iter().position(|i| i.id == now.id));
                    if let Some(index) = at.filter(|at| *at != known) {
                        NOW.with_borrow_mut(|now| now.own.as_mut().expect("just seen").index = index);
                        tell(QuickLookEvent::Moved { index }, cx);
                    }
                }
                preview::Event::Action { .. } => {
                    let content = preview.read(cx).current().map(|i| i.content.clone());
                    if let Some(Content::Ready(data)) = content
                        && let Some(path) = data.path()
                        && let Err(e) = super::super::super::open_path(path)
                    {
                        eprintln!("nd: opening the previewed file: {e}");
                        return;
                    }
                    super::close();
                }
                preview::Event::Close => {
                    NOW.with_borrow_mut(|now| now.own = None);
                    closed(cx);
                }
                _ => {}
            }
        }
    }
}
