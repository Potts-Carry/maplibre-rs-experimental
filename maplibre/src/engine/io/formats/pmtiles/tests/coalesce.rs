use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use rustc_hash::FxHashMap;
use tokio::sync::Notify;

use super::{archive, tiles, ArchivedTile, ARCHIVE};
use crate::io::{
    pmtiles::{format::HEADER_BYTES, PmtilesClient, PmtilesReader, PmtilesUrl},
    resource_loader::SharedLoader,
    source_client::{
        ByteRange, CachePolicy, HttpClient, HttpRequest, HttpResponse, NetworkStatus, ResourceKind,
        SourceFetchError,
    },
};

#[derive(Clone)]
struct RevisionArchive {
    bytes: Arc<Vec<u8>>,
    etag: Option<String>,
    no_store: bool,
}

#[derive(Clone, Default)]
struct CountingRangeServer {
    state: Arc<Mutex<ServerState>>,
    gate_header: Arc<AtomicBool>,
    header_entered: Arc<Notify>,
    header_release: Arc<Notify>,
    fail_next_header: Arc<AtomicBool>,
    full_fetches: Arc<AtomicUsize>,
}

#[derive(Default)]
struct ServerState {
    /// Keyed by `(url, auth_header)`.
    archives: FxHashMap<(String, Option<String>), RevisionArchive>,
    requests: Vec<(String, ByteRange, Option<String>)>,
}

impl CountingRangeServer {
    fn insert(
        &self,
        url: &str,
        auth: Option<&str>,
        bytes: Vec<u8>,
        etag: Option<&str>,
        no_store: bool,
    ) {
        self.state.lock().expect("state").archives.insert(
            (url.to_owned(), auth.map(str::to_owned)),
            RevisionArchive {
                bytes: Arc::new(bytes),
                etag: etag.map(str::to_owned),
                no_store,
            },
        );
    }

    fn count_range(&self, url: &str, offset: u64, length: u64) -> usize {
        self.state
            .lock()
            .expect("state")
            .requests
            .iter()
            .filter(|(u, r, _)| u == url && r.offset == offset && r.length == length)
            .count()
    }

    fn total_requests(&self) -> usize {
        self.state.lock().expect("state").requests.len()
    }

    fn clear_requests(&self) {
        self.state.lock().expect("state").requests.clear();
    }
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl HttpClient for CountingRangeServer {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        self.full_fetches.fetch_add(1, Ordering::SeqCst);
        Err(SourceFetchError(Box::new(std::io::Error::other(format!(
            "unexpected full-archive fetch for {url}"
        )))))
    }

    async fn fetch_response_with_status(
        &self,
        req: &HttpRequest,
        _status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        let Some(range) = req.range else {
            self.full_fetches.fetch_add(1, Ordering::SeqCst);
            return Err(SourceFetchError(Box::new(std::io::Error::other(format!(
                "missing Range header for {}",
                req.url
            )))));
        };
        let auth = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.clone());
        let is_header = range.offset == 0 && range.length == HEADER_BYTES;
        if is_header && self.gate_header.load(Ordering::SeqCst) {
            self.header_entered.notify_waiters();
            self.header_release.notified().await;
        }
        {
            let mut guard = self.state.lock().expect("state");
            guard.requests.push((req.url.clone(), range, auth.clone()));
        }
        if is_header && self.fail_next_header.swap(false, Ordering::SeqCst) {
            return Err(SourceFetchError::http_response(
                &req.url,
                503,
                std::io::Error::other("injected transient 503"),
            )
            .with_retry_after(Some(std::time::Duration::from_secs(9))));
        }
        let entry = self
            .state
            .lock()
            .expect("state")
            .archives
            .get(&(req.url.clone(), auth))
            .cloned()
            .ok_or_else(|| SourceFetchError::not_found(&req.url))?;
        let body = range.slice(&req.url, &entry.bytes)?.to_vec();
        Ok(HttpResponse {
            body,
            etag: entry.etag,
            no_store: entry.no_store,
        })
    }
}

#[tokio::test]
async fn concurrent_distinct_tiles_and_second_view_coalesce_header_root_and_leaf() {
    for leaf in [false, true] {
        let server = CountingRangeServer::default();
        let data = archive(&tiles(), leaf);
        server.insert(ARCHIVE, None, data, Some("\"rev-1\""), false);
        server.gate_header.store(true, Ordering::SeqCst);

        let loader = SharedLoader::new(server.clone());
        let second_view = loader.clone();

        tokio::task::LocalSet::new()
            .run_until(async {
                let t0 = {
                    let l = loader.clone();
                    tokio::task::spawn_local(async move {
                        l.fetch(&format!("pmtiles://{ARCHIVE}/0/0/0")).await
                    })
                };
                server.header_entered.notified().await;
                let t1 = {
                    let l = loader.clone();
                    tokio::task::spawn_local(async move {
                        l.fetch(&format!("pmtiles://{ARCHIVE}/1/1/0")).await
                    })
                };
                let t2 = {
                    let l = second_view.clone();
                    tokio::task::spawn_local(async move {
                        l.fetch(&format!("pmtiles://{ARCHIVE}/2/3/3")).await
                    })
                };
                tokio::task::yield_now().await;
                server.gate_header.store(false, Ordering::SeqCst);
                server.header_release.notify_waiters();

                assert_eq!(t0.await.expect("join").expect("t0"), b"zero");
                assert_eq!(t1.await.expect("join").expect("t1"), b"one-east");
                assert_eq!(t2.await.expect("join").expect("t2"), b"two-corner");
            })
            .await;

        assert_eq!(server.full_fetches.load(Ordering::SeqCst), 0);
        assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 1);
        let expected_cold = if leaf { 3 + 3 } else { 2 + 3 };
        assert_eq!(server.total_requests(), expected_cold, "leaf={leaf}");

        // Warm read on the overlapping second view issues only the tile range.
        server.clear_requests();
        assert_eq!(
            second_view
                .fetch(&format!("pmtiles://{ARCHIVE}/1/1/0"))
                .await
                .expect("warm tile"),
            b"one-east"
        );
        assert_eq!(server.total_requests(), 1);
        assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 0);
    }
}

#[tokio::test]
async fn failed_open_clears_pending_state_and_allows_retry() {
    let server = CountingRangeServer::default();
    server.insert(
        ARCHIVE,
        None,
        archive(&tiles(), false),
        Some("\"v1\""),
        false,
    );
    server.gate_header.store(true, Ordering::SeqCst);
    server.fail_next_header.store(true, Ordering::SeqCst);
    let client = PmtilesClient::new(server.clone());

    tokio::task::LocalSet::new()
        .run_until(async {
            let c1 = client.clone();
            let c2 = client.clone();
            let f1 = tokio::task::spawn_local(async move {
                c1.fetch(&format!("pmtiles://{ARCHIVE}/0/0/0")).await
            });
            server.header_entered.notified().await;
            let f2 = tokio::task::spawn_local(async move {
                c2.fetch(&format!("pmtiles://{ARCHIVE}/1/1/0")).await
            });
            tokio::task::yield_now().await;
            server.gate_header.store(false, Ordering::SeqCst);
            server.header_release.notify_waiters();

            let e1 = f1.await.expect("join").expect_err("first fails");
            let e2 = f2.await.expect("join").expect_err("waiter fails");
            for error in [e1, e2] {
                assert_eq!(error.retry_after(), Some(std::time::Duration::from_secs(9)));
            }
        })
        .await;

    assert_eq!(
        client
            .fetch(&format!("pmtiles://{ARCHIVE}/0/0/0"))
            .await
            .expect("retry succeeds"),
        b"zero"
    );
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 2);
}

#[tokio::test]
async fn cancelled_open_leader_promotes_waiter() {
    let server = CountingRangeServer::default();
    server.insert(
        ARCHIVE,
        None,
        archive(&tiles(), false),
        Some("\"v1\""),
        false,
    );
    server.gate_header.store(true, Ordering::SeqCst);
    let client = PmtilesClient::new(server.clone());

    tokio::task::LocalSet::new()
        .run_until(async {
            let c1 = client.clone();
            let c2 = client.clone();
            let leader = tokio::task::spawn_local(async move {
                c1.fetch(&format!("pmtiles://{ARCHIVE}/0/0/0")).await
            });
            server.header_entered.notified().await;
            let waiter = tokio::task::spawn_local(async move {
                c2.fetch(&format!("pmtiles://{ARCHIVE}/1/1/0")).await
            });
            tokio::task::yield_now().await;
            server.gate_header.store(false, Ordering::SeqCst);
            leader.abort();
            assert!(leader.await.is_err());

            assert_eq!(
                waiter.await.expect("join").expect("waiter succeeds"),
                b"one-east"
            );
        })
        .await;
}

#[tokio::test]
async fn credentials_and_distinct_urls_do_not_cross_contaminate() {
    let server = CountingRangeServer::default();
    let tiles_a: Vec<ArchivedTile> = vec![((0, 0, 0), b"tenant-alpha".to_vec())];
    let tiles_b: Vec<ArchivedTile> = vec![((0, 0, 0), b"tenant-beta".to_vec())];
    let tiles_v2: Vec<ArchivedTile> = vec![((0, 0, 0), b"version-two".to_vec())];
    server.insert(
        ARCHIVE,
        Some("Bearer alpha"),
        archive(&tiles_a, false),
        Some("\"a\""),
        false,
    );
    server.insert(
        ARCHIVE,
        Some("Bearer beta"),
        archive(&tiles_b, false),
        Some("\"b\""),
        false,
    );
    let archive_v2 = "https://tiles.invalid/world.pmtiles?v=2";
    server.insert(
        archive_v2,
        None,
        archive(&tiles_v2, false),
        Some("\"v2\""),
        false,
    );

    let loader = SharedLoader::new(server.clone());
    let req_a = HttpRequest::new(format!("pmtiles://{ARCHIVE}/0/0/0"), ResourceKind::Tile)
        .with_header("Authorization", "Bearer alpha");
    let req_b = HttpRequest::new(format!("pmtiles://{ARCHIVE}/0/0/0"), ResourceKind::Tile)
        .with_header("Authorization", "Bearer beta");
    let req_v2 = HttpRequest::new(format!("pmtiles://{archive_v2}/0/0/0"), ResourceKind::Tile);

    assert_eq!(
        loader.fetch_request(&req_a).await.expect("a"),
        b"tenant-alpha"
    );
    assert_eq!(
        loader.fetch_request(&req_b).await.expect("b"),
        b"tenant-beta"
    );
    assert_eq!(
        loader.fetch_request(&req_v2).await.expect("v2"),
        b"version-two"
    );
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 2);
    assert_eq!(server.count_range(archive_v2, 0, HEADER_BYTES), 1);
}

#[tokio::test]
async fn etag_change_and_explicit_invalidation_refresh_cached_archive() {
    let server = CountingRangeServer::default();
    let v1_tiles: Vec<ArchivedTile> = vec![((0, 0, 0), b"v1-short".to_vec())];
    let v2_tiles: Vec<ArchivedTile> = vec![
        ((0, 0, 0), b"v2-longer-replacement-payload".to_vec()),
        ((1, 0, 0), b"extra".to_vec()),
    ];
    server.insert(
        ARCHIVE,
        None,
        archive(&v1_tiles, false),
        Some("\"v1\""),
        false,
    );

    let loader = SharedLoader::new(server.clone());
    assert_eq!(
        loader
            .fetch(&format!("pmtiles://{ARCHIVE}/0/0/0"))
            .await
            .expect("v1"),
        b"v1-short"
    );
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 1);

    // Swap archive in place at the same URL with a new ETag.
    server.insert(
        ARCHIVE,
        None,
        archive(&v2_tiles, false),
        Some("\"v2\""),
        false,
    );
    assert_eq!(
        loader
            .fetch(&format!("pmtiles://{ARCHIVE}/0/0/0"))
            .await
            .expect("v2"),
        b"v2-longer-replacement-payload"
    );
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 2);

    // Explicit invalidation forces a fresh open on next read.
    loader.invalidate_pmtiles(ARCHIVE);
    assert_eq!(
        loader
            .fetch(&format!("pmtiles://{ARCHIVE}/0/0/0"))
            .await
            .expect("v2 again"),
        b"v2-longer-replacement-payload"
    );
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 3);
}

#[tokio::test]
async fn volatile_and_no_store_responses_are_never_retained() {
    let server = CountingRangeServer::default();
    server.insert(
        ARCHIVE,
        None,
        archive(&tiles(), false),
        Some("\"ns\""),
        true,
    );
    server.gate_header.store(true, Ordering::SeqCst);
    let client = PmtilesClient::new(server.clone());

    // Concurrent normal requests against a no-store origin coalesce in-flight...
    tokio::task::LocalSet::new()
        .run_until(async {
            let c1 = client.clone();
            let c2 = client.clone();
            let f1 = tokio::task::spawn_local(async move {
                c1.fetch(&format!("pmtiles://{ARCHIVE}/0/0/0")).await
            });
            server.header_entered.notified().await;
            let f2 = tokio::task::spawn_local(async move {
                c2.fetch(&format!("pmtiles://{ARCHIVE}/1/1/0")).await
            });
            tokio::task::yield_now().await;
            server.gate_header.store(false, Ordering::SeqCst);
            server.header_release.notify_waiters();
            assert_eq!(f1.await.expect("j1").expect("t0"), b"zero");
            assert_eq!(f2.await.expect("j2").expect("t1"), b"one-east");
        })
        .await;
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 1);

    // ...but are NOT retained for subsequent requests.
    assert_eq!(
        client
            .fetch(&format!("pmtiles://{ARCHIVE}/0/0/0"))
            .await
            .expect("second"),
        b"zero"
    );
    assert_eq!(server.count_range(ARCHIVE, 0, HEADER_BYTES), 2);

    // Volatile policy bypasses cache even for cacheable archives.
    let cacheable_url = "https://tiles.invalid/cacheable.pmtiles";
    server.insert(
        cacheable_url,
        None,
        archive(&tiles(), false),
        Some("\"c1\""),
        false,
    );
    let volatile_req = HttpRequest::new(
        format!("pmtiles://{cacheable_url}/0/0/0"),
        ResourceKind::Tile,
    )
    .with_cache_policy(CachePolicy::Volatile);
    assert_eq!(
        client.fetch_request(&volatile_req).await.expect("vol1"),
        b"zero"
    );
    assert_eq!(
        client.fetch_request(&volatile_req).await.expect("vol2"),
        b"zero"
    );
    assert_eq!(server.count_range(cacheable_url, 0, HEADER_BYTES), 2);
}

#[tokio::test]
async fn bounded_archive_cache_evicts_least_recently_used() {
    let server = CountingRangeServer::default();
    let urls = [
        "https://tiles.invalid/a.pmtiles",
        "https://tiles.invalid/b.pmtiles",
        "https://tiles.invalid/c.pmtiles",
    ];
    for url in urls {
        server.insert(url, None, archive(&tiles(), false), Some("\"v1\""), false);
    }
    let reader = PmtilesReader::with_cache_limits(2, 4);
    let read_tile = |url: &'static str, z: u8, x: u32, y: u32| {
        let reader = reader.clone();
        let server = server.clone();
        async move {
            let full = format!("pmtiles://{url}/{z}/{x}/{y}");
            let req = PmtilesUrl::Tile {
                archive: url.to_owned(),
                z,
                x,
                y,
            };
            reader.fetch(&server, &full, req).await
        }
    };
    for url in [urls[0], urls[1], urls[0], urls[2]] {
        assert_eq!(read_tile(url, 0, 0, 0).await.expect("tile"), b"zero");
    }
    // `a` was touched more recently than `b`, so `c` evicted `b`.
    read_tile(urls[0], 1, 1, 0).await.expect("a");
    read_tile(urls[1], 1, 1, 0).await.expect("b");
    assert_eq!(server.count_range(urls[0], 0, HEADER_BYTES), 1);
    assert_eq!(server.count_range(urls[1], 0, HEADER_BYTES), 2);
    assert_eq!(server.count_range(urls[2], 0, HEADER_BYTES), 1);
}
