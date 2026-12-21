//! Injected as tests/peerbench.rs in a network-isolated grading container.
#[path = "support/server.rs"]
mod server;

use http::{HeaderValue, Response};
use reqwest::{cookie::CookieStore, Client, StatusCode, Url};
use std::io::Write;
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc, Mutex,
};
use std::time::Duration;

fn policy(host: &'static str) -> reqwest::retry::Builder {
    reqwest::retry::for_host(host)
        .no_budget()
        .max_retries_per_request(1)
        .classify_fn(|event| {
            if event.status() == Some(StatusCode::SERVICE_UNAVAILABLE) {
                event.retryable()
            } else {
                event.success()
            }
        })
}

#[test]
fn retry_is_local_to_one_hop_and_one_request() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let hits = attempts.clone();
    let server = server::http(move |_| {
        hits.fetch_add(1, SeqCst);
        async {
            Response::builder()
                .status(503)
                .body(Default::default())
                .unwrap()
        }
    });
    let url = format!("http://{}/", server.addr());
    for (retry, expected) in [
        (policy("127.0.0.1"), 4),
        (policy("example.invalid"), 2),
        (reqwest::retry::never(), 2),
    ] {
        attempts.store(0, SeqCst);
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(3))
            .retry(retry)
            .build()
            .unwrap();
        for _ in 0..2 {
            assert_eq!(client.get(&url).send().unwrap().status(), 503);
        }
        assert_eq!(attempts.load(SeqCst), expected);
    }
}

#[derive(Default)]
struct Store(Mutex<Vec<String>>);
impl CookieStore for Store {
    fn set_cookies(&self, values: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        self.0
            .lock()
            .unwrap()
            .extend(values.map(|v| format!("{}:{}", url.path(), v.to_str().unwrap())));
    }
    fn cookies(&self, _: &Url) -> Option<HeaderValue> {
        Some(HeaderValue::from_static("source=store"))
    }
}

#[tokio::test]
async fn cookies_are_committed_once() {
    let server = server::http(|req| async move {
        let incoming = req.headers()["cookie"].to_str().unwrap().to_owned();
        Response::builder()
            .header("set-cookie", "a=b")
            .body(incoming.into())
            .unwrap()
    });
    let store = Arc::new(Store::default());
    let client = Client::builder()
        .cookie_provider(store.clone())
        .build()
        .unwrap();
    let url = format!("http://{}/one", server.addr());
    let res = client
        .get(&url)
        .header("Cookie", "mine=1")
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), "mine=1");
    assert_eq!(*store.0.lock().unwrap(), ["/one:a=b"]);
}

fn gzip() -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(b"first+last").unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn decode_final_response_once() {
    let server = server::http(|req| async move {
        let encoding = req
            .headers()
            .get("accept-encoding")
            .cloned()
            .unwrap_or(HeaderValue::from_static("missing"));
        Response::builder()
            .header("content-encoding", "gzip")
            .header("x-echo", encoding)
            .body(gzip().into())
            .unwrap()
    });
    for enabled in [true, false] {
        let client = Client::builder().gzip(enabled).build().unwrap();
        let res = client
            .get(format!("http://{}/", server.addr()))
            .header("accept-encoding", "custom")
            .send()
            .await
            .unwrap();
        assert_eq!(res.headers()["x-echo"], "custom");
        assert_eq!(res.headers().contains_key("content-encoding"), !enabled);
        if enabled {
            assert!(!res.headers().contains_key("content-length"));
            assert_eq!(res.text().await.unwrap(), "first+last");
        } else {
            assert_eq!(res.bytes().await.unwrap().as_ref(), gzip());
        }
    }
}

#[tokio::test]
async fn integration_redirect_then_retry_then_gzip() {
    let routes = Arc::new(Mutex::new(Vec::new()));
    let seen = routes.clone();
    let server = server::http(move |req| {
        let routes = seen.clone();
        async move {
            let mut routes = routes.lock().unwrap();
            routes.push(req.uri().path().to_owned());
            let response = Response::builder();
            match routes.len() {
                1 => response
                    .status(302)
                    .header("location", "/finish")
                    .header("set-cookie", "step=1")
                    .body(Default::default()),
                2 => response
                    .status(503)
                    .header("set-cookie", "ignored=1")
                    .body(Default::default()),
                _ => response
                    .header("content-encoding", "gzip")
                    .header("set-cookie", "step=2")
                    .body(gzip().into()),
            }
            .unwrap()
        }
    });
    let store = Arc::new(Store::default());
    let client = Client::builder()
        .timeout(Duration::from_secs(3))
        .retry(policy("127.0.0.1"))
        .cookie_provider(store.clone())
        .build()
        .unwrap();
    let res = client
        .get(format!("http://{}/start", server.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(*routes.lock().unwrap(), ["/start", "/finish", "/finish"]);
    assert_eq!(
        *store.0.lock().unwrap(),
        ["/start:step=1", "/finish:step=2"]
    );
    assert_eq!(res.url().path(), "/finish");
    assert_eq!(res.text().await.unwrap(), "first+last");
}
