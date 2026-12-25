//! A paste from an application that is slow to answer, on gpui-pre and on gpui-fast.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod compositor;
#[allow(dead_code)]
mod harness;

use std::time::{Duration, Instant};

use compositor::Compositor;
use harness::{app, sleep};
use nd_gpui::gpui::AsyncApp;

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
