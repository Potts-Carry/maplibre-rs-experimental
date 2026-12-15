//! Tiles read out of a PMTiles archive with HTTP range requests.
//!
//! As with GL JS's `pmtiles` protocol, a source names an archive as `pmtiles://<archive URL>`.
//! That URL answers with a TileJSON document built from the archive's header and metadata,
//! whose tile template `pmtiles://<archive URL>/{z}/{x}/{y}` then answers with each tile. The
//! header and directories are read once per cacheable archive revision and request context,
//! coalesced across concurrent callers; a tile costs one range request.

use std::sync::{Arc, Mutex};

use self::{
    cache::{
        acquire_open, Archive, ArchiveKey, LeafOutcome, LeafSlot, OpenOutcome, OpenSlot,
        ReaderState, SharedFailure,
    },
    client::{build_tile_json_document, failed},
    format::{
        decompress_async, find, parse_directory, tile_id, Entry, Found, Header, HEADER_BYTES,
    },
};
pub use self::{
    client::{PmtilesClient, PmtilesError, PmtilesUrl},
    format::PmtilesFormatError,
};
use crate::io::source_client::{
    ByteRange, HttpClient, HttpRequest, HttpResponse, NetworkStatus, ResourceKind, SourceFetchError,
};

mod cache;
mod client;
mod format;

/// Root, leaf and leaf-of-leaf: the deepest the format nests directories.
const MAX_DEPTH: usize = 3;

/// Reads tiles out of PMTiles archives, coalescing concurrent opens and keeping bounded caches
/// of headers and directories per archive revision and request header context.
#[derive(Clone, Default)]
pub struct PmtilesReader {
    state: Arc<Mutex<ReaderState>>,
}

#[inline(never)]
fn build_range_request(
    base: &HttpRequest,
    url: &str,
    offset: u64,
    length: u64,
    kind: ResourceKind,
) -> HttpRequest {
    let mut sub = base.clone();
    sub.url = url.to_owned();
    sub.range = Some(ByteRange { offset, length });
    sub.resource_kind = kind;
    sub
}

#[inline(never)]
fn parse_header(archive: &str, bytes: &[u8]) -> Result<Header, SourceFetchError> {
    Header::parse(bytes).map_err(|error| failed(archive, error))
}

#[inline(never)]
fn parse_dir(archive: &str, bytes: &[u8]) -> Result<Vec<Entry>, SourceFetchError> {
    parse_directory(bytes).map_err(|error| failed(archive, error))
}

fn etag_mismatch(expected: &Option<String>, actual: &Option<String>) -> bool {
    matches!((expected, actual), (Some(lhs), Some(rhs)) if lhs != rhs)
}

fn is_stale_revision_error(error: &SourceFetchError) -> bool {
    error.is_range_out_of_bounds() || matches!(error.http_status(), Some(412 | 416))
}

#[cfg(target_arch = "wasm32")]
fn notify_host_invalidation(archive: &str) {
    use wasm_bindgen::{JsCast, JsValue};
    let global = js_sys::global();
    if let Ok(val) =
        js_sys::Reflect::get(&global, &JsValue::from_str("__maplibrePmtilesInvalidate"))
    {
        if let Some(func) = val.dyn_ref::<js_sys::Function>() {
            drop(func.call1(&global, &JsValue::from_str(archive)));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn notify_host_invalidation(_archive: &str) {}

struct ArchiveRequest<'a, C> {
    client: &'a C,
    base: &'a HttpRequest,
    status: NetworkStatus,
    archive: &'a str,
}

async fn range_response<C: HttpClient>(
    ctx: &ArchiveRequest<'_, C>,
    offset: u64,
    length: u64,
    kind: ResourceKind,
) -> Result<HttpResponse, SourceFetchError> {
    let sub = build_range_request(ctx.base, ctx.archive, offset, length, kind);
    ctx.client
        .fetch_response_with_status(&sub, ctx.status)
        .await
}

enum LocateOutcome {
    Found(Entry),
    Missing,
    RevisionChanged,
}

enum LeafFetch {
    Entries(Arc<Vec<Entry>>),
    RevisionChanged,
}

impl PmtilesReader {
    /// Creates a reader with explicit LRU ceilings for cached archives and per-archive leaves.
    pub fn with_cache_limits(max_archives: usize, max_leaves: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(ReaderState::with_limits(
                max_archives,
                max_leaves,
            ))),
        }
    }

    /// Drops any cached metadata for `archive` across all request header contexts.
    pub fn invalidate(&self, archive: &str) {
        crate::util::sync::lock_unpoisoned(&self.state).invalidate_archive(archive);
        notify_host_invalidation(archive);
    }

    /// Drops all cached archive metadata.
    pub fn clear(&self) {
        crate::util::sync::lock_unpoisoned(&self.state).clear();
    }

    fn invalidate_stale<C>(&self, ctx: &ArchiveRequest<'_, C>, opened: &Arc<Archive>) {
        let key = ArchiveKey::new(ctx.archive, &ctx.base.headers);
        crate::util::sync::lock_unpoisoned(&self.state).invalidate_if_same(&key, opened);
        notify_host_invalidation(ctx.archive);
    }

    fn max_leaves(&self) -> usize {
        crate::util::sync::lock_unpoisoned(&self.state).max_leaves()
    }

    /// Answers a `pmtiles://` request through `client`'s range requests.
    pub async fn fetch<C: HttpClient>(
        &self,
        client: &C,
        url: &str,
        request: PmtilesUrl,
    ) -> Result<Vec<u8>, SourceFetchError> {
        let base = HttpRequest::new(url, ResourceKind::Unknown);
        self.fetch_with_context(client, &base, NetworkStatus::Online, request)
            .await
    }

    /// Answers a `pmtiles://` request forwarding `base`'s headers, [`CachePolicy`](crate::io::source_client::CachePolicy), and `status`.
    pub async fn fetch_with_context<C: HttpClient>(
        &self,
        client: &C,
        base: &HttpRequest,
        status: NetworkStatus,
        request: PmtilesUrl,
    ) -> Result<Vec<u8>, SourceFetchError> {
        match request {
            PmtilesUrl::Archive(archive) => {
                let ctx = ArchiveRequest {
                    client,
                    base,
                    status,
                    archive: &archive,
                };
                self.tile_json(&ctx).await
            }
            PmtilesUrl::Tile { archive, z, x, y } => {
                let id = tile_id(z, x, y).map_err(|error| failed(&archive, error))?;
                let ctx = ArchiveRequest {
                    client,
                    base,
                    status,
                    archive: &archive,
                };
                self.fetch_tile(&ctx, id).await
            }
        }
    }

    async fn fetch_tile<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
        id: u64,
    ) -> Result<Vec<u8>, SourceFetchError> {
        for attempt in 0..2 {
            let opened = self.open(ctx).await?;
            let entry = match self.locate(ctx, &opened, id).await? {
                LocateOutcome::Found(entry) => entry,
                LocateOutcome::Missing => return Err(SourceFetchError::not_found(&ctx.base.url)),
                LocateOutcome::RevisionChanged if attempt == 0 => {
                    self.invalidate_stale(ctx, &opened);
                    continue;
                }
                LocateOutcome::RevisionChanged => {
                    return Err(failed(
                        ctx.archive,
                        PmtilesFormatError::Truncated("directory"),
                    ));
                }
            };
            let resp = match range_response(
                ctx,
                opened.header.tiles_offset + entry.offset,
                entry.length,
                ResourceKind::Tile,
            )
            .await
            {
                Ok(resp) => resp,
                Err(error) if attempt == 0 && is_stale_revision_error(&error) => {
                    self.invalidate_stale(ctx, &opened);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if attempt == 0 && etag_mismatch(&opened.etag, &resp.etag) {
                self.invalidate_stale(ctx, &opened);
                continue;
            }
            return decompress_async(opened.header.tile_compression, resp.body, "tile")
                .await
                .map_err(|error| failed(ctx.archive, error));
        }
        Err(failed(ctx.archive, PmtilesFormatError::Truncated("tile")))
    }

    async fn open<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
    ) -> Result<Arc<Archive>, SourceFetchError> {
        if ctx.base.cache_policy.is_volatile() {
            return self.open_uncached(ctx).await;
        }
        let key = ArchiveKey::new(ctx.archive, &ctx.base.headers);
        loop {
            match acquire_open(&self.state, key.clone(), ctx.status) {
                OpenSlot::Cached(opened) => return Ok(opened),
                OpenSlot::Wait(rx) => match rx.await {
                    Ok(outcome) => return outcome.into_result(ctx.archive),
                    Err(_) => continue,
                },
                OpenSlot::Lead(guard) => match self.open_uncached(ctx).await {
                    Ok(opened) => {
                        let store = opened.cacheable.then(|| (key, Arc::clone(&opened)));
                        guard.finish(OpenOutcome::Opened(Arc::clone(&opened)), store);
                        return Ok(opened);
                    }
                    Err(error) => {
                        guard.finish(OpenOutcome::Failed(SharedFailure::from_error(&error)), None);
                        return Err(error);
                    }
                },
            }
        }
    }

    async fn open_uncached<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
    ) -> Result<Arc<Archive>, SourceFetchError> {
        for attempt in 0..2 {
            let header_resp = range_response(ctx, 0, HEADER_BYTES, ResourceKind::Source).await?;
            let header = parse_header(ctx.archive, &header_resp.body)?;
            let root_resp =
                range_response(ctx, header.root.0, header.root.1, ResourceKind::Source).await?;
            if attempt == 0 && etag_mismatch(&header_resp.etag, &root_resp.etag) {
                notify_host_invalidation(ctx.archive);
                continue;
            }
            let root_bytes =
                decompress_async(header.internal_compression, root_resp.body, "directory")
                    .await
                    .map_err(|error| failed(ctx.archive, error))?;
            let root = parse_dir(ctx.archive, &root_bytes)?;
            let cacheable = !ctx.base.cache_policy.is_volatile()
                && !header_resp.no_store
                && !root_resp.no_store;
            let etag = root_resp.etag.or(header_resp.etag);
            return Ok(Arc::new(Archive::new(header, root, etag, cacheable)));
        }
        Err(failed(
            ctx.archive,
            PmtilesFormatError::Truncated("directory"),
        ))
    }

    #[inline(never)]
    fn find_entry(entries: &[Entry], id: u64) -> Option<Found> {
        find(entries, id)
    }

    async fn fetch_leaf_uncached<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
        opened: &Archive,
        offset: u64,
        length: u64,
    ) -> Result<(LeafFetch, bool), SourceFetchError> {
        let resp = match range_response(ctx, offset, length, ResourceKind::Source).await {
            Ok(resp) => resp,
            Err(error) if is_stale_revision_error(&error) => {
                return Ok((LeafFetch::RevisionChanged, false));
            }
            Err(error) => return Err(error),
        };
        if etag_mismatch(&opened.etag, &resp.etag) {
            return Ok((LeafFetch::RevisionChanged, false));
        }
        let bytes = decompress_async(opened.header.internal_compression, resp.body, "directory")
            .await
            .map_err(|error| failed(ctx.archive, error))?;
        let entries = Arc::new(parse_dir(ctx.archive, &bytes)?);
        let cacheable = opened.cacheable && !ctx.base.cache_policy.is_volatile() && !resp.no_store;
        Ok((LeafFetch::Entries(entries), cacheable))
    }

    async fn load_leaf<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
        opened: &Archive,
        offset: u64,
        length: u64,
    ) -> Result<LeafFetch, SourceFetchError> {
        if ctx.base.cache_policy.is_volatile() {
            return Ok(self
                .fetch_leaf_uncached(ctx, opened, offset, length)
                .await?
                .0);
        }
        let max_leaves = self.max_leaves();
        loop {
            match opened.acquire_leaf(offset, max_leaves) {
                LeafSlot::Cached(entries) => return Ok(LeafFetch::Entries(entries)),
                LeafSlot::Wait(rx) => match rx.await {
                    Ok(LeafOutcome::Entries(entries)) => return Ok(LeafFetch::Entries(entries)),
                    Ok(LeafOutcome::RevisionChanged) => return Ok(LeafFetch::RevisionChanged),
                    Ok(LeafOutcome::Failed(failure)) => {
                        return Err(failure.into_error(ctx.archive));
                    }
                    Err(_) => continue,
                },
                LeafSlot::Lead(guard) => {
                    match self.fetch_leaf_uncached(ctx, opened, offset, length).await {
                        Ok((LeafFetch::Entries(entries), cacheable)) => {
                            let store = cacheable.then(|| Arc::clone(&entries));
                            guard.finish(LeafOutcome::Entries(Arc::clone(&entries)), store);
                            return Ok(LeafFetch::Entries(entries));
                        }
                        Ok((LeafFetch::RevisionChanged, _)) => {
                            guard.finish(LeafOutcome::RevisionChanged, None);
                            return Ok(LeafFetch::RevisionChanged);
                        }
                        Err(error) => {
                            guard.finish(
                                LeafOutcome::Failed(SharedFailure::from_error(&error)),
                                None,
                            );
                            return Err(error);
                        }
                    }
                }
            }
        }
    }

    async fn locate<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
        opened: &Archive,
        id: u64,
    ) -> Result<LocateOutcome, SourceFetchError> {
        let mut directory = Arc::clone(&opened.root);
        for _ in 0..MAX_DEPTH {
            match Self::find_entry(&directory, id) {
                None => return Ok(LocateOutcome::Missing),
                Some(Found::Tile(entry)) => return Ok(LocateOutcome::Found(entry)),
                Some(Found::Leaf(leaf)) => {
                    let offset = opened.header.leaves_offset + leaf.offset;
                    match self.load_leaf(ctx, opened, offset, leaf.length).await? {
                        LeafFetch::Entries(entries) => directory = entries,
                        LeafFetch::RevisionChanged => return Ok(LocateOutcome::RevisionChanged),
                    }
                }
            }
        }
        Err(failed(ctx.archive, PmtilesFormatError::TooDeep))
    }

    /// The TileJSON GL JS's protocol builds: zooms, bounds and centre from the header, the
    /// rest from the archive's metadata.
    async fn tile_json<C: HttpClient>(
        &self,
        ctx: &ArchiveRequest<'_, C>,
    ) -> Result<Vec<u8>, SourceFetchError> {
        for attempt in 0..2 {
            let opened = self.open(ctx).await?;
            let header = &opened.header;
            let resp = match range_response(
                ctx,
                header.metadata.0,
                header.metadata.1,
                ResourceKind::Source,
            )
            .await
            {
                Ok(resp) => resp,
                Err(error) if attempt == 0 && is_stale_revision_error(&error) => {
                    self.invalidate_stale(ctx, &opened);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if attempt == 0 && etag_mismatch(&opened.etag, &resp.etag) {
                self.invalidate_stale(ctx, &opened);
                continue;
            }
            let metadata = decompress_async(header.internal_compression, resp.body, "metadata")
                .await
                .map_err(|error| failed(ctx.archive, error))?;
            return build_tile_json_document(header, ctx.archive, &metadata);
        }
        Err(failed(
            ctx.archive,
            PmtilesFormatError::Truncated("metadata"),
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests;
