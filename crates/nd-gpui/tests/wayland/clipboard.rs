//! A paste from an application that is slow to answer, on gpui-pre and on gpui-fast.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
#[allow(dead_code)]
mod harness;

use std::time::{Duration, Instant};

use compositor::Compositor;
use harness::{app, sleep, until};
use nd_gpui::gpui::{AppContext as _, AsyncApp, ClipboardItem, Context, Empty, IntoElement, Render, Window};

/// What a paste gives, how long that took, and the longest the application stood still meanwhile.
async fn paste(cx: &mut AsyncApp) -> (Option<String>, Duration, Duration) {
    let start = Instant::now();
    let read = cx.update(|cx| cx.read_from_clipboard_async());
    let mut still = start.elapsed();
    let read = cx.spawn(async move |_| (read.await.expect("a clipboard"), start.elapsed()));
    while !read.is_ready() {
        let tick = Instant::now();
        sleep(cx, Duration::from_millis(10)).await;
        still = still.max(tick.elapsed());
    }
    let (item, took) = read.await;
    (item.and_then(|item| item.text()), took, still)
}

async fn copied(compositor: &Compositor, cx: &AsyncApp, text: &'static str, after: Duration) {
    compositor.copy(text, after);
    sleep(cx, Duration::from_millis(200)).await;
}

#[test]
fn a_paste_from_a_slow_application_lets_this_one_run() {
    app("a_paste_from_a_slow_application_lets_this_one_run", async |compositor, cx| {
        copied(&compositor, cx, "from elsewhere", Duration::from_secs(3)).await;
        let (text, took, still) = paste(cx).await;
        assert_eq!(text.as_deref(), Some("from elsewhere"));
        assert!(took >= Duration::from_secs(3), "{took:?}");
        assert!(still < Duration::from_millis(1500), "stood still for {still:?}");
    });
}

#[test]
fn a_paste_that_gets_no_answer_ends_without_text() {
    app("a_paste_that_gets_no_answer_ends_without_text", async |compositor, cx| {
        copied(&compositor, cx, "too late", Duration::from_secs(20)).await;
        let (text, took, still) = paste(cx).await;
        assert_eq!(text, None);
        assert!(took >= Duration::from_secs(4) && took < Duration::from_secs(15), "{took:?}");
        assert!(still < Duration::from_millis(1500), "stood still for {still:?}");
        copied(&compositor, cx, "the next", Duration::ZERO).await;
        assert_eq!(paste(cx).await.0.as_deref(), Some("the next"));
    });
}

#[test]
fn a_paste_whose_answer_has_no_end_gives_up() {
    app("a_paste_whose_answer_has_no_end_gives_up", async |compositor, cx| {
        compositor.drip("drip", Duration::from_millis(200), Duration::from_secs(20));
        sleep(cx, Duration::from_millis(200)).await;
        let (text, took, _) = paste(cx).await;
        assert_eq!(text, None);
        assert!(took < Duration::from_secs(16), "{took:?}");
    });
}

/// A large picture from a slow machine, say.
#[test]
fn a_paste_that_takes_long_at_a_fair_rate_comes_whole() {
    app("a_paste_that_takes_long_at_a_fair_rate_comes_whole", async |compositor, cx| {
        let part = "x".repeat(200_000).leak();
        compositor.drip(part, Duration::from_millis(500), Duration::from_secs(12));
        sleep(cx, Duration::from_millis(200)).await;
        let (text, took, _) = paste(cx).await;
        assert!(took >= Duration::from_secs(12), "{took:?}");
        let len = text.expect("the text").len();
        assert!(len > 20 * part.len() && len.is_multiple_of(part.len()), "{len}");
    });
}

/// An application answers one paste at a time, and each has its own time for that.
#[test]
fn quick_pastes_each_get_their_answer() {
    app("quick_pastes_each_get_their_answer", async |compositor, cx| {
        copied(&compositor, cx, "from elsewhere", Duration::from_millis(2500)).await;
        let reads = cx.update(|cx| [(); 3].map(|()| cx.read_from_clipboard_async()));
        for read in reads {
            let item = read.await.expect("a clipboard");
            assert_eq!(item.and_then(|item| item.text()).as_deref(), Some("from elsewhere"));
        }
        // One that says nothing is not waited for three times over.
        copied(&compositor, cx, "too late", Duration::from_secs(20)).await;
        let start = Instant::now();
        let reads = cx.update(|cx| [(); 3].map(|()| cx.read_from_clipboard_async()));
        for read in reads {
            assert_eq!(read.await.expect("a clipboard"), None);
        }
        assert!(start.elapsed() < Duration::from_secs(7), "{:?}", start.elapsed());
    });
}

struct Nothing;

impl Render for Nothing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The compositor has not said yet that the selection changed hands.
#[test]
fn a_paste_right_behind_a_copy_gives_the_copy() {
    app("a_paste_right_behind_a_copy_gives_the_copy", async |compositor, cx| {
        let window = cx.update(|cx| cx.open_window(Default::default(), |_, cx| cx.new(|_| Nothing))).expect("a window");
        until(cx, "the first picture", || (1..200).any(|id| compositor.surface(id).pictures > 0)).await;
        copied(&compositor, cx, "old", Duration::ZERO).await;
        let taken =
            |cx: &mut AsyncApp| cx.update(|cx| cx.try_write_to_clipboard(ClipboardItem::new_string("own".into())));
        assert!(!taken(cx), "a window without the focus cannot copy");
        assert_eq!(paste(cx).await.0.as_deref(), Some("old"));
        compositor.press(490);
        sleep(cx, Duration::from_millis(200)).await;
        let read = cx.update(|cx| {
            assert!(cx.try_write_to_clipboard(ClipboardItem::new_string("own".into())));
            cx.read_from_clipboard_async()
        });
        assert_eq!(read.await.expect("a clipboard").and_then(|item| item.text()).as_deref(), Some("own"));
        copied(&compositor, cx, "newer", Duration::ZERO).await;
        assert_eq!(paste(cx).await.0.as_deref(), Some("newer"));
        window.update(cx, |_, window, _| window.remove_window()).expect("the window");
    });
}
