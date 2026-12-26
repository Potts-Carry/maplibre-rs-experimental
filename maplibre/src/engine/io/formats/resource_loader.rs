//! The one loader every request a map makes goes through, whichever thread makes it.
//!
//! A host injects a loader once; the map thread fetches TileJSON with it and native tile
//! workers fetch tiles, glyphs and sprites with clones of the same handle. Any
//! [`HttpClient`] is a loader, so a host can pass its own transport or an in-process fake;
//! `pmtiles://` URLs are read out of their archive with range requests through it, and native
//! builds with `native-io` also serve local SQLite `mbtiles://` archives directly, and with
//! `chartpack` render `chartpack://` tiles from chart packs read the same way.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use futures::channel::oneshot;

#[cfg(all(not(target_arch = "wasm32"), feature = "chartpack"))]
use crate::io::chartpack::{ChartpackReader, ChartpackUrl};
#[cfg(all(not(target_arch = "wasm32"), feature = "native-io"))]
use crate::io::mbtiles::{MbtilesReader, MbtilesUrl};
#[cfg(not(target_arch = "wasm32"))]
mod local_file;
mod server_pause;

use crate::io::{
    pmtiles::{PmtilesReader, PmtilesUrl},
    source_client::{
        is_remote_http_url, request::decode_data_url, ByteRange, CachePolicy, HttpClient,
        HttpRequest, HttpResponse, NetworkStatus, RangeOutOfBounds, ResourceKind, SourceFetchError,
    },
};

/// Fetches whole resources and byte ranges of them.
///
/// Implemented by every [`HttpClient`]; a loader that is not `Clone` implements it directly.
#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
pub trait ResourceLoader: Send + Sync + 'static {
    /// The resource's body.
    async fn load(&self, url: &str) -> Result<Vec<u8>, SourceFetchError>;
    /// `range` of the resource's body.
    async fn load_range(&self, url: &str, range: ByteRange) -> Result<Vec<u8>, SourceFetchError>;

    /// Executes a structured [`HttpRequest`], defaulting to [`Self::load_range`] or [`Self::load`].
    async fn load_request(&self, req: &HttpRequest) -> Result<Vec<u8>, SourceFetchError> {
        match req.range {
            Some(range) => self.load_range(&req.url, range).await,
            None => self.load(&req.url).await,
        }
    }

    /// Executes `req` under `status`, rejecting remote HTTP(S) misses when [`NetworkStatus::Offline`].
    async fn load_request_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Vec<u8>, SourceFetchError> {
        if status.is_offline() && is_remote_http_url(&req.url) {
            return Err(SourceFetchError::offline(&req.url));
        }
        self.load_request(req).await
    }

    /// Executes `req` under `status`, returning response bytes alongside optional caching metadata.
    async fn load_response_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        Ok(HttpResponse::from_bytes(
            self.load_request_with_status(req, status).await?,
        ))
    }

    /// Drops the answer to `req` from whatever this loader keeps; see
    /// [`HttpClient::forget_response`].
    async fn forget(&self, _req: &HttpRequest) {}
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl<T: HttpClient> ResourceLoader for T {
    async fn load(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        self.fetch(url).await
    }

    async fn load_range(&self, url: &str, range: ByteRange) -> Result<Vec<u8>, SourceFetchError> {
        self.fetch_range(url, range).await
    }

    async fn load_request(&self, req: &HttpRequest) -> Result<Vec<u8>, SourceFetchError> {
        self.fetch_request(req).await
    }

    async fn load_request_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Vec<u8>, SourceFetchError> {
        self.fetch_request_with_status(req, status).await
    }

    async fn load_response_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        self.fetch_response_with_status(req, status).await
    }

    async fn forget(&self, req: &HttpRequest) {
        self.forget_response(req).await;
    }
}

/// A loader shared by the map thread and its workers; clones share one loader.
///
/// Requests for the same bytes while one is in flight wait for it instead of fetching again.
/// If the request they wait for is cancelled, the next of them fetches in its place.
#[derive(Clone)]
pub struct SharedLoader(Arc<Inner>);

struct Inner {
    loader: Box<dyn ResourceLoader>,
    in_flight: Mutex<HashMap<Key, Vec<oneshot::Sender<Outcome>>>>,
    pauses: server_pause::ServerPauses,
    pmtiles: PmtilesReader,
    #[cfg(all(not(target_arch = "wasm32"), feature = "chartpack"))]
    chartpack: ChartpackReader,
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-io"))]
    mbtiles: MbtilesReader,
    #[cfg(not(target_arch = "wasm32"))]
    local_files: Mutex<local_file::LocalFileCache>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    url: String,
    range: Option<ByteRange>,
    headers: Vec<(String, String)>,
    cache_policy: CachePolicy,
    status: NetworkStatus,
}

struct SharedResponse {
    body: Arc<[u8]>,
    etag: Option<Arc<str>>,
    no_store: bool,
}

/// What the request in flight delivers to the requests waiting for it.
#[derive(Clone)]
enum Outcome {
    Body(Arc<SharedResponse>),
    Failed(Arc<Failure>),
}

/// A failure another request met, for a request that waited on it.
#[derive(Debug, thiserror::Error)]
#[error("{description}")]
struct Failure {
    description: String,
    not_found: bool,
    offline: bool,
    retryable: bool,
    http_status: Option<u16>,
    retry_after: Option<std::time::Duration>,
    range_out_of_bounds: bool,
}

impl Outcome {
    fn new(result: &Result<HttpResponse, SourceFetchError>) -> Self {
        match result {
            Ok(resp) => Self::Body(Arc::new(SharedResponse {
                body: Arc::from(resp.body.as_slice()),
                etag: resp.etag.as_deref().map(Arc::from),
                no_store: resp.no_store,
            })),
            Err(error) => Self::Failed(Arc::new(Failure {
                description: error.describe(),
                not_found: error.is_not_found(),
                offline: error.is_offline(),
                retryable: error.is_retryable(),
                http_status: error.http_status(),
                retry_after: error.retry_after(),
                range_out_of_bounds: error.is_range_out_of_bounds(),
            })),
        }
    }

    fn into_result(self, url: &str) -> Result<HttpResponse, SourceFetchError> {
        match self {
            Self::Body(resp) => Ok(HttpResponse {
                body: resp.body.to_vec(),
                etag: resp.etag.as_deref().map(str::to_owned),
                no_store: resp.no_store,
            }),
            Self::Failed(failure) if failure.not_found => Err(SourceFetchError::not_found(url)),
            Self::Failed(failure) if failure.offline => Err(SourceFetchError::offline(url)),
            Self::Failed(failure) if failure.http_status.is_some() => {
                let retry_after = failure.retry_after;
                Err(SourceFetchError::http_response(
                    url,
                    failure.http_status.unwrap_or(500),
                    SharedFailure(failure),
                )
                .with_retry_after(retry_after))
            }
            Self::Failed(failure) if failure.range_out_of_bounds => {
                Err(SourceFetchError(Box::new(RangeOutOfBounds {
                    url: url.to_owned(),
                    offset: 0,
                    end: 0,
                    size: 0,
                })))
            }
            Self::Failed(failure) if failure.retryable => {
                let retry_after = failure.retry_after;
                Err(SourceFetchError::temporary(SharedFailure(failure))
                    .with_retry_after(retry_after))
            }
            Self::Failed(failure) => Err(SourceFetchError(Box::new(SharedFailure(failure)))),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct SharedFailure(Arc<Failure>);

/// Removes the request from the in-flight table however its fetch ends; dropped by a
/// cancellation, it drops the waiters' senders, which wakes them to fetch for themselves.
struct Leader<'a> {
    inner: &'a Inner,
    key: Key,
    /// Set once the waiters are answered, after which a new request may own the key.
    finished: bool,
}

impl Leader<'_> {
    fn finish(mut self, outcome: Outcome) {
        self.finished = true;
        for waiter in self.inner.take(&self.key) {
            waiter.send(outcome.clone()).ok();
        }
    }
}

impl Drop for Leader<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.inner.take(&self.key);
        }
    }
}

impl Inner {
    fn table(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Vec<oneshot::Sender<Outcome>>>> {
        crate::util::sync::lock_unpoisoned(&self.in_flight)
    }

    fn take(&self, key: &Key) -> Vec<oneshot::Sender<Outcome>> {
        self.table().remove(key).unwrap_or_default()
    }

    async fn load_response(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        let key = Key {
            url: req.url.clone(),
            range: req.range,
            headers: req.headers.clone(),
            cache_policy: req.cache_policy,
            status,
        };
        loop {
            let waiting = {
                let mut table = self.table();
                match table.get_mut(&key) {
                    Some(waiters) => {
                        let (sender, receiver) = oneshot::channel();
                        waiters.push(sender);
                        Some(receiver)
                    }
                    None => {
                        table.insert(key.clone(), Vec::new());
                        None
                    }
                }
            };
            match waiting {
                Some(receiver) => match receiver.await {
                    Ok(outcome) => return outcome.into_result(&req.url),
                    // The request waited on was cancelled; the next fetches in its place.
                    Err(oneshot::Canceled) => continue,
                },
                None => {
                    let leader = Leader {
                        inner: self,
                        key: key.clone(),
                        finished: false,
                    };
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(raw_path) = req.url.strip_prefix("file://") {
                        let result = local_file::load_local_file(
                            &self.local_files,
                            &req.url,
                            raw_path,
                            req.range,
                        )
                        .map(HttpResponse::from_bytes);
                        leader.finish(Outcome::new(&result));
                        return result;
                    }
                    let result = self.load_from_server(req, status).await;
                    leader.finish(Outcome::new(&result));
                    return result;
                }
            }
        }
    }
}

impl SharedLoader {
    /// Shares `loader` with everything that receives a clone.
    pub fn new(loader: impl ResourceLoader) -> Self {
        Self(Arc::new(Inner {
            loader: Box::new(loader),
            in_flight: Mutex::default(),
            pauses: server_pause::ServerPauses::default(),
            pmtiles: PmtilesReader::default(),
            #[cfg(all(not(target_arch = "wasm32"), feature = "chartpack"))]
            chartpack: ChartpackReader::default(),
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-io"))]
            mbtiles: MbtilesReader::default(),
            #[cfg(not(target_arch = "wasm32"))]
            local_files: Mutex::default(),
        }))
    }

    /// Sets the time that the pauses of overloaded servers are measured in.
    #[cfg(test)]
    pub(crate) fn set_pause_time(&self, now: std::time::Duration) {
        self.0.pauses.set_time(now);
    }

    /// Drops cached PMTiles metadata for `archive` so the next request re-reads its header and root.
    pub fn invalidate_pmtiles(&self, archive: &str) {
        self.0.pmtiles.invalidate(archive);
    }
}

impl fmt::Debug for SharedLoader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedLoader")
    }
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl HttpClient for SharedLoader {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        let req = HttpRequest::new(url, ResourceKind::infer_from_url(url));
        self.fetch_request_with_status(&req, NetworkStatus::Online)
            .await
    }

    async fn fetch_range(&self, url: &str, range: ByteRange) -> Result<Vec<u8>, SourceFetchError> {
        let req = HttpRequest::new(url, ResourceKind::infer_from_url(url)).with_range(range);
        self.fetch_request_with_status(&req, NetworkStatus::Online)
            .await
    }

    async fn fetch_request(&self, req: &HttpRequest) -> Result<Vec<u8>, SourceFetchError> {
        self.fetch_request_with_status(req, NetworkStatus::Online)
            .await
    }

    async fn fetch_request_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Vec<u8>, SourceFetchError> {
        self.fetch_response_with_status(req, status)
            .await
            .map(|resp| resp.body)
    }

    async fn fetch_response_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        if let Some(local) = decode_data_url(&req.url, req.range) {
            return local.map(HttpResponse::from_bytes);
        }
        // An archive's range requests come back through this loader, so concurrent readers of
        // one archive share them.
        if req.range.is_none() {
            if let Some(pmtiles_req) = PmtilesUrl::parse(&req.url) {
                return self
                    .0
                    .pmtiles
                    .fetch_with_context(self, req, status, pmtiles_req)
                    .await
                    .map(HttpResponse::from_bytes);
            }
            #[cfg(all(not(target_arch = "wasm32"), feature = "chartpack"))]
            if let Some(chart_req) = ChartpackUrl::parse(&req.url) {
                return self
                    .0
                    .chartpack
                    .fetch_with_context(self, req, status, chart_req)
                    .await
                    .map(HttpResponse::from_bytes);
            }
        }
        #[cfg(all(not(target_arch = "wasm32"), feature = "native-io"))]
        if let Some(mbtiles_req) = MbtilesUrl::parse(&req.url) {
            return self
                .0
                .mbtiles
                .fetch_with_context(req, mbtiles_req)
                .await
                .map(HttpResponse::from_bytes);
        }
        self.0.load_response(req, status).await
    }

    async fn forget_response(&self, req: &HttpRequest) {
        self.0.loader.forget(req).await;
    }
}

#[cfg(test)]
mod tests;
