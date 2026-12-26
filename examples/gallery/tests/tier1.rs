//! Tier 1: the gallery on the test backend, natively and in a browser (`#[nd::test]`).

use nd::test::{TestApp, by_test_id, click, text};

#[nd::test]
fn opens_on_the_palette_page(cx: &mut TestApp) {
    let window = gallery::init(cx).id();
    assert!(by_test_id(cx, window, "open-palette").is_some(), "{}", text(cx, window));
}

#[nd::test]
fn the_banner_toggles(cx: &mut TestApp) {
    let start = gallery::Start { page: gallery::Page::Banner, ..gallery::Start::default() };
    let window = gallery::open(cx, start).id();
    assert!(text(cx, window).contains("Hide banner"), "{}", text(cx, window));
    click(cx, window, "toggle-banner");
    assert!(text(cx, window).contains("Show banner"), "{}", text(cx, window));
}

/// The pipeline's fetches in a browser that has six of a host under way and says nothing of the others.
#[cfg(target_arch = "wasm32")]
mod fetches {
    use std::sync::{Arc, Mutex};

    use nd::__private::wasm_bindgen_test::{self, wasm_bindgen_test};
    use nd::components::media::pipeline::PipelineConfig;
    use nd::components::media::{DecodeRequest, ImageFit, ImagePipeline, ImageSource};
    use wasm_bindgen_futures::JsFuture;

    /// Its clock runs a hundred times as fast. A host whose name starts with `slow` answers after three
    /// seconds, another one never.
    const BROWSER: &str = r#"(() => {
        const { fetch, setTimeout } = window;
        const later = (f, seconds) => setTimeout.call(window, f, seconds * 10);
        const hosts = {};
        window.setTimeout = (f, after) => later(f, after / 1000);
        window.fetch = (url, { signal }) => new Promise((answer, fail) => {
            const name = new URL(url).host;
            const host = hosts[name] ??= { busy: 0, waiting: [] };
            const next = () => {
                while (host.busy < 6 && host.waiting.length) host.waiting.shift()();
            };
            let isUnderWay = false;
            const end = () => {
                host.busy -= isUnderWay;
                isUnderWay = false;
                host.waiting = host.waiting.filter(other => other !== start);
                next();
            };
            const start = () => {
                host.busy += 1;
                isUnderWay = true;
                if (name.startsWith("slow")) later(() => {
                    if (!isUnderWay) return;
                    end();
                    answer(new Response("P6\n2 2\n255\nabcabcabcabc"));
                }, 3);
            };
            signal.addEventListener("abort", () => {
                end();
                fail(signal.reason);
            });
            host.waiting.push(start);
            next();
        });
        return () => Object.assign(window, { fetch, setTimeout });
    })()"#;

    /// Loads `count` pictures of each host, and says of each in the order they ended whether it is there.
    async fn load(hosts: &[&str], count: usize) -> Vec<(String, bool)> {
        let restore: js_sys::Function = js_sys::eval(BROWSER).unwrap().into();
        let pipeline = ImagePipeline::new(PipelineConfig::default());
        let ended = Arc::new(Mutex::new(Vec::new()));
        for i in 0..count {
            for host in hosts {
                let source = ImageSource::url(format!("http://{host}.example/{i}"));
                let (host, ended) = (host.to_string(), ended.clone());
                let request = DecodeRequest::at(source, 8., 8., 1., ImageFit::Cover);
                pipeline.load(request, move |result| ended.lock().unwrap().push((host, result.is_ok())));
            }
        }
        // Ten minutes of that clock.
        for _ in 0..600 {
            if ended.lock().unwrap().len() == count * hosts.len() {
                break;
            }
            let second: js_sys::Promise = js_sys::eval("new Promise(done => setTimeout(done, 1000))").unwrap().into();
            JsFuture::from(second).await.unwrap();
        }
        restore.call0(&wasm_bindgen::JsValue::NULL).unwrap();
        let ended = ended.lock().unwrap();
        ended.clone()
    }

    #[wasm_bindgen_test(crate = wasm_bindgen_test)]
    async fn a_fetch_that_waits_in_the_browser_is_not_silent() {
        let ended = load(&["slow"], 60).await;
        assert_eq!(ended.iter().filter(|(_, is_ok)| *is_ok).count(), 60, "of {}", ended.len());
    }

    /// Two rounds of six, twenty seconds each, and the other host is not held up.
    #[wasm_bindgen_test(crate = wasm_bindgen_test)]
    async fn a_silent_host_is_given_up_and_holds_up_no_other() {
        let ended = load(&["dead", "slow"], 12).await;
        let is_right = |(host, is_ok): &(String, bool)| *is_ok == (host == "slow");
        assert!(ended.len() == 24 && ended.iter().all(is_right), "{ended:?}");
        assert!(ended[..12].iter().all(|(host, _)| host == "slow"), "{ended:?}");
    }
}
