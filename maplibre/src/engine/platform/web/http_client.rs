//! The browser `fetch` transport, usable from a page or a dedicated worker, with a two-tier
//! in-memory LRU + persistent Cache Storage tile cache.

pub mod cache;
mod silence;

use std::{borrow::Cow, sync::LazyLock, time::Duration};

use async_trait::async_trait;
use js_sys::{ArrayBuffer, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Request, RequestCache, RequestInit, Response, WorkerGlobalScope};

use self::cache::{
    delete_browser_cache, match_browser_cache, memory_cache_key, put_browser_cache,
    should_store_in_browser_cache,
};
pub use self::cache::{
    BrowserMemoryCache, BROWSER_MEMORY_CACHE_CAP_BYTES, BROWSER_TILE_CACHE_NAME,
};
use crate::{
    io::{
        resource_loader::SharedLoader,
        source_client::{
            cache_control_forbids_store, is_remote_http_url, ByteRange, HttpClient, HttpRequest,
            HttpResponse, NetworkStatus, ResourceKind, SourceFetchError,
        },
    },
    platform::retry_after::asked_pause,
};

/// A browser request failed before a usable body arrived.
#[derive(thiserror::Error, Debug)]
pub enum FetchError {
    /// JavaScript threw or rejected; a network or CORS failure surfaces as a `TypeError` here.
    #[error("JavaScript error: {0}")]
    Js(Cow<'static, str>),
    /// `fetch` rejected without a response. Browsers report a refused connection, an offline
    /// page and a response the server's CORS headers withhold from this origin alike.
    #[error(
        "no response from {url} ({reason}): the network failed or the server does not allow \
         this origin (CORS)"
    )]
    Network {
        /// The requested resource.
        url: String,
        /// What JavaScript reported.
        reason: Cow<'static, str>,
    },
    /// The server sent nothing for as long as a request waits.
    #[error("{url} sent nothing for {silence:?}")]
    Silent {
        /// The requested resource.
        url: String,
        /// How long the request waited.
        silence: Duration,
    },
    /// The value JavaScript returned is not the type `fetch` promises.
    #[error("unexpected fetch value: {0}")]
    InvalidResponse(&'static str),
    /// The server answered with a status other than success or not found.
    #[error("HTTP {status}: {status_text}")]
    Status {
        /// The response's status code.
        status: u16,
        /// The response's status text.
        status_text: String,
    },
}

/// What a thrown or rejected JavaScript value says about itself.
fn js_message(value: &JsValue) -> Cow<'static, str> {
    value
        .dyn_ref::<js_sys::Error>()
        .and_then(|error| error.message().as_string())
        .or_else(|| value.as_string())
        .map_or(Cow::Borrowed("unknown JavaScript value"), Cow::Owned)
}

impl From<JsValue> for FetchError {
    fn from(value: JsValue) -> Self {
        Self::Js(js_message(&value))
    }
}

/// Fetches with the global `fetch` of the window or dedicated worker, backed by a shared
/// in-memory LRU byte cache and persistent browser `CacheStorage` (`"maplibre-rs-tiles-v1"`).
/// A request fails, and can be retried, when the server sends nothing for 30 s. A slow answer
/// that keeps coming is read to its end.
#[derive(Clone)]
pub struct WHATWGFetchHttpClient {
    memory: BrowserMemoryCache,
    patience: Duration,
}

impl Default for WHATWGFetchHttpClient {
    fn default() -> Self {
        Self::with_memory_cache(BrowserMemoryCache::default())
    }
}

/// The browser transport, sharing in-flight range coalescing and PMTiles metadata across callers.
pub type WebHttpClient = SharedLoader;

static SHARED_WEB_HTTP_CLIENT: LazyLock<SharedLoader> =
    LazyLock::new(|| SharedLoader::new(WHATWGFetchHttpClient::new()));

/// Returns a handle to this module's shared browser transport and PMTiles reader.
pub fn web_http_client() -> WebHttpClient {
    SHARED_WEB_HTTP_CLIENT.clone()
}

fn rejected(error: JsValue) -> SourceFetchError {
    SourceFetchError(Box::new(FetchError::from(error)))
}

fn invalid_response(message: &'static str) -> SourceFetchError {
    SourceFetchError(Box::new(FetchError::InvalidResponse(message)))
}

struct AbortOnDrop(Option<web_sys::AbortController>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(ctrl) = self.0.take() {
            ctrl.abort();
        }
    }
}

struct WirePayload {
    bytes: Vec<u8>,
    status: u16,
    cache_control: Option<String>,
    etag: Option<String>,
}

impl WHATWGFetchHttpClient {
    /// Creates a browser HTTP client with the default 32 MiB in-memory LRU cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a browser HTTP client backed by an explicit [`BrowserMemoryCache`].
    pub fn with_memory_cache(memory: BrowserMemoryCache) -> Self {
        Self {
            memory,
            patience: silence::USUAL_PATIENCE,
        }
    }

    /// Replaces the 30 s that a server may stay silent before a request to it fails.
    #[must_use]
    pub fn with_patience(mut self, patience: Duration) -> Self {
        self.patience = patience;
        self
    }

    /// Borrows the shared in-memory LRU byte cache.
    pub fn memory_cache(&self) -> &BrowserMemoryCache {
        &self.memory
    }

    fn build_wire_request(
        req: &HttpRequest,
        worker: Option<&WorkerGlobalScope>,
    ) -> Result<(Request, AbortOnDrop), SourceFetchError> {
        let url = req.url.as_str();
        let opts = RequestInit::new();
        opts.set_method("GET");
        if req.cache_policy.is_volatile() {
            opts.set_cache(RequestCache::NoStore);
        }
        let abort_controller = web_sys::AbortController::new().ok();
        if let Some(ctrl) = &abort_controller {
            opts.set_signal(Some(&ctrl.signal()));
        }
        let abort_guard = AbortOnDrop(abort_controller);
        if let Some(scope) = worker {
            // A worker started from a `blob:` URL sends no `Referer`, and servers such as
            // OpenStreetMap's tile servers refuse requests without one. The page's origin is
            // what a main-thread fetch sends cross-origin, as GL JS's tile requests do.
            if scope.location().protocol() == "blob:" {
                opts.set_referrer(&format!("{}/", scope.origin()));
            }
        }
        let request = Request::new_with_str_and_init(url, &opts).map_err(rejected)?;
        let headers_obj = request.headers();
        for (name, value) in &req.headers {
            headers_obj.set(name, value).map_err(rejected)?;
        }
        if let Some(range) = req.range {
            headers_obj
                .set("Range", &range.header())
                .map_err(rejected)?;
        }
        Ok((request, abort_guard))
    }

    async fn read_wire_response(
        &self,
        url: &str,
        range: Option<ByteRange>,
        response: Response,
        mut abort_guard: AbortOnDrop,
    ) -> Result<WirePayload, SourceFetchError> {
        let status = response.status();
        if status == 404 {
            return Err(SourceFetchError::not_found(url));
        }
        if !response.ok() {
            let header = |name| response.headers().get(name).ok().flatten();
            let retry_after = header("retry-after")
                .and_then(|value| asked_pause(&value, header("date").as_deref()));
            return Err(SourceFetchError::http_response(
                url,
                status,
                FetchError::Status {
                    status,
                    status_text: response.status_text(),
                },
            )
            .with_retry_after(retry_after));
        }
        let cache_control = response.headers().get("cache-control").ok().flatten();
        let etag = response.headers().get("etag").ok().flatten();
        let raw_bytes = silence::read_body(url, &response, self.patience).await?;
        abort_guard.0 = None;
        // A server that ignores `Range` answers with `200 OK` and the whole body; slice it here.
        let bytes = match range {
            Some(range) if status != 206 => range.slice(url, &raw_bytes).map(<[u8]>::to_vec)?,
            _ => raw_bytes,
        };
        Ok(WirePayload {
            bytes,
            status,
            cache_control,
            etag,
        })
    }

    fn decode_broker_payload(
        url: &str,
        range: ByteRange,
        value: JsValue,
    ) -> Result<WirePayload, SourceFetchError> {
        let status = js_sys::Reflect::get(&value, &JsValue::from_str("status"))
            .ok()
            .and_then(|v| v.as_f64())
            .map(|n| n as u16)
            .ok_or_else(|| invalid_response("broker payload missing status"))?;
        if status == 404 {
            return Err(SourceFetchError::not_found(url));
        }
        if !(200..300).contains(&status) {
            let text = |name| {
                js_sys::Reflect::get(&value, &JsValue::from_str(name))
                    .ok()
                    .and_then(|v| v.as_string())
            };
            let retry_after =
                text("retryAfter").and_then(|value| asked_pause(&value, text("date").as_deref()));
            return Err(SourceFetchError::http_response(
                url,
                status,
                FetchError::Status {
                    status,
                    status_text: text("statusText").unwrap_or_default(),
                },
            )
            .with_retry_after(retry_after));
        }
        let etag = js_sys::Reflect::get(&value, &JsValue::from_str("etag"))
            .ok()
            .and_then(|v| v.as_string());
        let no_store = js_sys::Reflect::get(&value, &JsValue::from_str("noStore"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let buffer = js_sys::Reflect::get(&value, &JsValue::from_str("buffer"))
            .map_err(rejected)?
            .dyn_into::<ArrayBuffer>()
            .map_err(|_| invalid_response("broker payload missing ArrayBuffer"))?;
        let raw_bytes = Uint8Array::new(&buffer).to_vec();
        let bytes = if status != 206 {
            range.slice(url, &raw_bytes).map(<[u8]>::to_vec)?
        } else {
            raw_bytes
        };
        Ok(WirePayload {
            bytes,
            status,
            cache_control: no_store.then(|| "no-store".to_owned()),
            etag,
        })
    }

    async fn try_broker_range(req: &HttpRequest) -> Option<Result<WirePayload, SourceFetchError>> {
        if req.cache_policy.is_volatile() || req.resource_kind != ResourceKind::Source {
            return None;
        }
        let range = req.range?;
        let global = js_sys::global();
        let broker = js_sys::Reflect::get(&global, &JsValue::from_str("__maplibrePmtilesRange"))
            .ok()?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        let headers = js_sys::Array::new();
        for (name, value) in &req.headers {
            let pair = js_sys::Array::new();
            pair.push(&JsValue::from_str(name));
            pair.push(&JsValue::from_str(value));
            headers.push(&pair);
        }
        let args = js_sys::Array::of4(
            &JsValue::from_str(&req.url),
            &JsValue::from_f64(range.offset as f64),
            &JsValue::from_f64(range.length as f64),
            &headers,
        );
        let promise = match broker.apply(&global, &args) {
            Ok(val) => match val.dyn_into::<js_sys::Promise>() {
                Ok(promise) => promise,
                Err(_) => return None,
            },
            Err(err) => return Some(Err(rejected(err))),
        };
        let value = match JsFuture::from(promise).await {
            Ok(val) => val,
            Err(err) => {
                return Some(Err(SourceFetchError::temporary(FetchError::Network {
                    url: req.url.clone(),
                    reason: js_message(&err),
                })));
            }
        };
        if value.is_null() || value.is_undefined() {
            return None;
        }
        Some(Self::decode_broker_payload(&req.url, range, value))
    }

    async fn fetch_wire(&self, req: &HttpRequest) -> Result<WirePayload, SourceFetchError> {
        if let Some(result) = Self::try_broker_range(req).await {
            return result;
        }
        let url = req.url.as_str();
        let worker = js_sys::global().dyn_into::<WorkerGlobalScope>().ok();
        let (request, abort_guard) = Self::build_wire_request(req, worker.as_ref())?;
        // Tile workers and the main-thread TileJSON loader use the same transport.
        let promise = match worker {
            Some(scope) => scope.fetch_with_request(&request),
            None => web_sys::window()
                .ok_or_else(|| invalid_response("no worker or window scope to fetch from"))?
                .fetch_with_request(&request),
        };
        let response: Response = silence::unless_silent(url, promise, self.patience)
            .await?
            .map_err(|error| {
                // Retried like any transient failure; a CORS refusal costs a backed-off retry.
                SourceFetchError::temporary(FetchError::Network {
                    url: url.to_owned(),
                    reason: js_message(&error),
                })
            })?
            .dyn_into()
            .map_err(|_| invalid_response("not a Response"))?;
        self.read_wire_response(url, req.range, response, abort_guard)
            .await
    }

    async fn execute(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        let volatile = req.cache_policy.is_volatile();
        let mem_key = memory_cache_key(&req.url, req.range, &req.headers);

        if !volatile {
            if let Some((hit, etag)) = self.memory.get_with_etag(&mem_key) {
                return Ok(HttpResponse {
                    body: hit.to_vec(),
                    etag: etag.as_deref().map(str::to_owned),
                    no_store: false,
                });
            }
        }

        let can_browser_cache = !volatile
            && req.range.is_none()
            && req.headers.is_empty()
            && is_remote_http_url(&req.url);

        if status.is_offline() && is_remote_http_url(&req.url) {
            if can_browser_cache {
                if let Some(persisted) = match_browser_cache(&req.url).await {
                    self.memory.insert(&mem_key, &persisted);
                    return Ok(HttpResponse::from_bytes(persisted));
                }
            }
            return Err(SourceFetchError::offline(&req.url));
        }

        let payload = match self.fetch_wire(req).await {
            Ok(payload) => payload,
            Err(err) => {
                if can_browser_cache && self.memory.persist_offline() {
                    if let Some(persisted) = match_browser_cache(&req.url).await {
                        self.memory.insert(&mem_key, &persisted);
                        return Ok(HttpResponse::from_bytes(persisted));
                    }
                }
                return Err(err);
            }
        };
        let no_store = cache_control_forbids_store(payload.cache_control.as_deref());
        if !volatile && !no_store {
            self.memory
                .insert_with_etag(&mem_key, &payload.bytes, payload.etag.as_deref());
            if self.memory.persist_offline()
                && req.headers.is_empty()
                && should_store_in_browser_cache(
                    payload.status,
                    req.range,
                    req.cache_policy,
                    payload.cache_control.as_deref(),
                )
            {
                let url = req.url.clone();
                let bytes_copy = payload.bytes.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    put_browser_cache(&url, &bytes_copy).await;
                });
            }
        }
        Ok(HttpResponse {
            body: payload.bytes,
            etag: payload.etag,
            no_store,
        })
    }
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl HttpClient for WHATWGFetchHttpClient {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        let req = HttpRequest::new(url, ResourceKind::infer_from_url(url));
        self.execute(&req, NetworkStatus::Online)
            .await
            .map(|resp| resp.body)
    }

    async fn fetch_range(&self, url: &str, range: ByteRange) -> Result<Vec<u8>, SourceFetchError> {
        let req = HttpRequest::new(url, ResourceKind::infer_from_url(url)).with_range(range);
        self.execute(&req, NetworkStatus::Online)
            .await
            .map(|resp| resp.body)
    }

    async fn fetch_request(&self, req: &HttpRequest) -> Result<Vec<u8>, SourceFetchError> {
        self.execute(req, NetworkStatus::Online)
            .await
            .map(|resp| resp.body)
    }

    async fn fetch_request_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<Vec<u8>, SourceFetchError> {
        self.execute(req, status).await.map(|resp| resp.body)
    }

    async fn fetch_response_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        self.execute(req, status).await
    }

    async fn forget_response(&self, req: &HttpRequest) {
        self.memory
            .remove(&memory_cache_key(&req.url, req.range, &req.headers));
        if req.range.is_none() {
            delete_browser_cache(&req.url).await;
        }
    }
}
