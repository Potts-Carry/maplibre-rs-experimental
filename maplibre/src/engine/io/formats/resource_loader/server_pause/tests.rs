use std::{
    collections::VecDeque,
    io::Error,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use tokio::sync::Notify;

use super::server_of;
use crate::io::{
    resource_loader::SharedLoader,
    source_client::{HttpClient, HttpRequest, NetworkStatus, SourceFetchError},
};

/// What a server answers next.
enum Reply {
    Status(u16, Option<u64>),
    Unreachable,
    /// Tells that it was asked, and answers when it is told to.
    Late(Arc<Notify>, Arc<Notify>),
}

/// Servers that deliver a body unless `next` says something else. A URL with `stored` in it is
/// also kept on the device.
#[derive(Clone, Default)]
struct Servers {
    next: Arc<Mutex<VecDeque<Reply>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl HttpClient for Servers {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        self.asked.lock().expect("asked").push(url.to_owned());
        let next = self.next.lock().expect("next").pop_front();
        match next {
            None => Ok(vec![1]),
            Some(Reply::Status(status, pause)) => {
                Err(
                    SourceFetchError::http_response(url, status, Error::other("refused"))
                        .with_retry_after(pause.map(Duration::from_secs)),
                )
            }
            Some(Reply::Unreachable) => Err(SourceFetchError::temporary(Error::other("no route"))),
            Some(Reply::Late(entered, release)) => {
                entered.notify_one();
                release.notified().await;
                Ok(vec![1])
            }
        }
    }

    async fn fetch_request_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Vec<u8>, SourceFetchError> {
        if req.url.contains("stored") {
            return Ok(vec![2]);
        }
        if status.is_offline() {
            return Err(SourceFetchError::offline(&req.url));
        }
        self.fetch(&req.url).await
    }
}

struct Bench {
    servers: Servers,
    loader: SharedLoader,
}

impl Bench {
    fn new() -> Self {
        let servers = Servers::default();
        let loader = SharedLoader::new(servers.clone());
        loader.set_pause_time(Duration::ZERO);
        Self { servers, loader }
    }

    fn at(&self, seconds: u64) {
        self.loader.set_pause_time(Duration::from_secs(seconds));
    }

    fn reply(&self, reply: Reply) {
        self.servers.next.lock().expect("next").push_back(reply);
    }

    fn asked(&self) -> usize {
        self.servers.asked.lock().expect("asked").len()
    }

    /// The seconds after which the request may be made again, or none if it was answered.
    async fn wait(&self, url: &str) -> Option<u64> {
        let error = self.loader.fetch(url).await.err()?;
        assert!(error.is_retryable() && !error.is_offline(), "{error:?}");
        Some(error.retry_after().expect("a pause").as_secs())
    }
}

#[tokio::test]
async fn an_overloaded_server_is_left_alone_and_others_are_not() {
    for status in [429, 503] {
        let bench = Bench::new();
        bench.reply(Reply::Status(status, Some(120)));
        assert_eq!(bench.wait("https://a.invalid/1").await, Some(120));
        bench.at(50);
        assert_eq!(bench.wait("https://A.invalid/2").await, Some(70));
        assert_eq!(bench.asked(), 1, "the second request is not sent");
        assert_eq!(bench.wait("https://b.invalid/2").await, None);
        let stored = bench.loader.fetch("https://a.invalid/stored").await;
        assert_eq!(stored.expect("kept on the device"), vec![2]);
        assert_eq!(bench.asked(), 2);
    }
}

#[tokio::test]
async fn the_pause_doubles_up_to_ten_minutes_and_ends_with_an_answer() {
    let bench = Bench::new();
    let mut now = 0;
    for pause in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 600, 600] {
        bench.at(now);
        bench.reply(Reply::Status(503, None));
        assert_eq!(bench.wait("https://a.invalid/1").await, Some(pause));
        now += pause;
    }
    bench.at(now);
    // One that does not answer at all is not back yet, and the next request may ask.
    bench.reply(Reply::Unreachable);
    assert!(bench.loader.fetch("https://a.invalid/1").await.is_err());
    assert_eq!(bench.wait("https://a.invalid/1").await, None);
    bench.reply(Reply::Status(503, None));
    assert_eq!(
        bench.wait("https://a.invalid/1").await,
        Some(1),
        "forgotten"
    );
}

#[tokio::test]
async fn after_the_pause_one_request_goes_first() {
    let bench = Bench::new();
    bench.reply(Reply::Status(503, None));
    assert_eq!(bench.wait("https://a.invalid/1").await, Some(1));
    bench.at(1);
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    bench.reply(Reply::Late(entered.clone(), release.clone()));
    let first = bench.loader.fetch("https://a.invalid/1");
    let others = async {
        entered.notified().await;
        assert_eq!(bench.wait("https://a.invalid/2").await, Some(1));
        assert_eq!(bench.asked(), 2);
        release.notify_one();
    };
    let (first, ()) = tokio::join!(first, others);
    assert!(first.is_ok());
    assert_eq!(bench.wait("https://a.invalid/2").await, None);
}

#[tokio::test]
async fn a_first_request_that_is_dropped_leaves_its_turn_to_the_next() {
    let bench = Bench::new();
    bench.reply(Reply::Status(503, None));
    assert_eq!(bench.wait("https://a.invalid/1").await, Some(1));
    bench.at(1);
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    bench.reply(Reply::Late(entered.clone(), release));
    tokio::select! {
        _ = bench.loader.fetch("https://a.invalid/1") => panic!("nothing answers it"),
        () = entered.notified() => {}
    }
    assert_eq!(bench.wait("https://a.invalid/2").await, None);
}

#[tokio::test]
async fn requests_refused_together_count_as_one_refusal() {
    let bench = Bench::new();
    for _ in 0..3 {
        bench.reply(Reply::Status(503, None));
    }
    let urls = [
        "https://a.invalid/1",
        "https://a.invalid/2",
        "https://a.invalid/3",
    ];
    let requests = urls.map(|url| bench.loader.0.loader.load(url));
    let refused = futures::future::join_all(requests).await;
    for answer in refused {
        let answer = answer.map(crate::io::source_client::HttpResponse::from_bytes);
        let pause = bench
            .loader
            .0
            .pauses
            .answer("https://a.invalid", false, &answer);
        assert_eq!(pause, Some(Duration::from_secs(1)));
    }
}

#[test]
fn a_server_is_its_scheme_host_and_port() {
    let server = |url| server_of(url);
    let known = Some("https://a.invalid:81".to_owned());
    assert_eq!(server("https://a.invalid:81/x/y?z"), known);
    assert_eq!(server("HTTPS://me:secret@A.invalid:81?z"), known);
    assert_ne!(server("https://a.invalid/x"), known);
    assert_eq!(server("file:///x"), None);
    assert_eq!(server("pmtiles://https://a.invalid/x"), None);
}
