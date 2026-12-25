//! The browser transport and a server that stops, or almost stops, sending.
#![cfg(target_arch = "wasm32")]
#![allow(clippy::expect_used)]

use std::time::Duration;

use js_sys::{Function, Reflect};
use maplibre::{io::source_client::HttpClient, platform::http_client::WHATWGFetchHttpClient};
use wasm_bindgen::JsValue;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

const PATIENCE: Duration = Duration::from_millis(400);

/// Has the page's `fetch` give what the JavaScript `answer` returns for `request`.
fn serve(answer: &str) {
    let fetch = Function::new_with_args("request", answer);
    Reflect::set(&js_sys::global(), &JsValue::from_str("fetch"), &fetch).expect("fetch is set");
}

fn client() -> WHATWGFetchHttpClient {
    WHATWGFetchHttpClient::new().with_patience(PATIENCE)
}

#[wasm_bindgen_test]
async fn a_silent_server_fails_the_request_and_a_slow_one_is_heard_out() {
    let never = "globalThis.stopped = 0; \
        request.signal.addEventListener('abort', () => { globalThis.stopped += 1; }); ";
    let nothing = format!("{never} return new Promise(() => {{}});");
    let half = format!(
        "{never} return Promise.resolve(new Response(new ReadableStream({{ \
            start(body) {{ body.enqueue(new Uint8Array([1, 2])); }} }})));"
    );
    for answer in [nothing, half] {
        serve(&answer);
        let url = "https://silent.test/tile";
        let error = client().fetch(url).await.expect_err("no whole answer");
        assert!(error.describe().contains(url), "{}", error.describe());
        assert!(error.is_retryable());
        let stopped = Reflect::get(&js_sys::global(), &JsValue::from_str("stopped"));
        assert_eq!(
            stopped.expect("a count"),
            1.0,
            "the browser drops the request"
        );
    }

    // Eight pieces, 100 ms apart: longer than the patience in all, but never in one pause.
    serve(
        "let sent = 0; return Promise.resolve(new Response(new ReadableStream({ \
            pull(body) { return new Promise(next => { \
                AbortSignal.timeout(100).onabort = () => { \
                    body.enqueue(new Uint8Array([sent])); sent += 1; \
                    if (sent === 8) body.close(); \
                    next(); }; }); } })));",
    );
    let body = client().fetch("https://slow.test/tile").await;
    assert_eq!(body.expect("the whole answer"), [0, 1, 2, 3, 4, 5, 6, 7]);
}
