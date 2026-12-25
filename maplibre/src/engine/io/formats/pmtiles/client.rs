//! `pmtiles://` URL parsing, TileJSON synthesis, and the standalone [`PmtilesClient`] adapter.

use async_trait::async_trait;
use thiserror::Error;

use super::{
    format::{Header, PmtilesFormatError},
    PmtilesReader,
};
use crate::io::source_client::{
    ByteRange, HttpClient, HttpRequest, HttpResponse, NetworkStatus, SourceFetchError,
};

pub(super) const SCHEME: &str = "pmtiles://";

/// What a `pmtiles://` URL asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PmtilesUrl {
    /// The archive's TileJSON.
    Archive(String),
    /// One tile of the archive.
    Tile {
        /// The archive's own URL.
        archive: String,
        /// Zoom.
        z: u8,
        /// Column.
        x: u32,
        /// Row.
        y: u32,
    },
}

impl PmtilesUrl {
    /// Reads a `pmtiles://` URL; any other URL is `None`.
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url.strip_prefix(SCHEME)?;
        let mut parts = rest.rsplitn(4, '/');
        let tile = (|| {
            let y = parts.next()?.parse().ok()?;
            let x = parts.next()?.parse().ok()?;
            let z = parts.next()?.parse().ok()?;
            Some((parts.next()?.to_owned(), z, x, y))
        })();
        Some(match tile {
            Some((archive, z, x, y)) => Self::Tile { archive, z, x, y },
            None => Self::Archive(rest.to_owned()),
        })
    }
}

/// An archive could not be read.
#[derive(Error, Debug)]
#[error("cannot read PMTiles archive {archive}")]
pub struct PmtilesError {
    /// The archive's URL.
    pub archive: String,
    /// Why.
    #[source]
    pub source: PmtilesFormatError,
}

pub(super) fn failed(archive: &str, source: PmtilesFormatError) -> SourceFetchError {
    SourceFetchError(Box::new(PmtilesError {
        archive: archive.to_owned(),
        source,
    }))
}

#[inline(never)]
pub(super) fn build_tile_json_document(
    header: &Header,
    archive: &str,
    metadata: &[u8],
) -> Result<Vec<u8>, SourceFetchError> {
    let mut document = match serde_json::from_slice::<serde_json::Value>(metadata) {
        Ok(serde_json::Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    let [west, south, east, north] = header.bounds;
    for (key, value) in [
        ("tilejson", serde_json::json!("3.0.0")),
        (
            "tiles",
            serde_json::json!([format!("{SCHEME}{archive}/{{z}}/{{x}}/{{y}}")]),
        ),
        ("minzoom", serde_json::json!(header.zooms.0)),
        ("maxzoom", serde_json::json!(header.zooms.1)),
        ("bounds", serde_json::json!([west, south, east, north])),
        (
            "center",
            serde_json::json!([header.center.0, header.center.1, header.center.2]),
        ),
    ] {
        document.insert(key.to_owned(), value);
    }
    let mut out = Vec::with_capacity(256);
    crate::util::json::write_json_bytes(&serde_json::Value::Object(document), &mut out);
    Ok(out)
}

/// A transport that also answers `pmtiles://` URLs, for hosts whose loader is not a
/// [`SharedLoader`](crate::io::resource_loader::SharedLoader), which reads archives itself.
#[derive(Clone)]
pub struct PmtilesClient<HC: HttpClient> {
    inner: HC,
    reader: PmtilesReader,
}

impl<HC: HttpClient> PmtilesClient<HC> {
    /// Reads archives through `inner`'s range requests and passes every other URL to it.
    pub fn new(inner: HC) -> Self {
        Self {
            inner,
            reader: PmtilesReader::default(),
        }
    }

    /// Drops cached metadata for `archive` so the next request re-reads its header and root.
    pub fn invalidate(&self, archive: &str) {
        self.reader.invalidate(archive);
    }

    /// Drops all cached archive metadata.
    pub fn clear(&self) {
        self.reader.clear();
    }
}

impl<HC: HttpClient + Default> Default for PmtilesClient<HC> {
    fn default() -> Self {
        Self::new(HC::default())
    }
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait)]
impl<HC: HttpClient> HttpClient for PmtilesClient<HC> {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        match PmtilesUrl::parse(url) {
            Some(request) => self.reader.fetch(&self.inner, url, request).await,
            None => self.inner.fetch(url).await,
        }
    }

    async fn fetch_range(&self, url: &str, range: ByteRange) -> Result<Vec<u8>, SourceFetchError> {
        self.inner.fetch_range(url, range).await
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
        if req.range.is_none() {
            if let Some(pmtiles_req) = PmtilesUrl::parse(&req.url) {
                return self
                    .reader
                    .fetch_with_context(&self.inner, req, status, pmtiles_req)
                    .await;
            }
        }
        self.inner.fetch_request_with_status(req, status).await
    }

    async fn fetch_response_with_status(
        &self,
        req: &HttpRequest,
        status: NetworkStatus,
    ) -> Result<HttpResponse, SourceFetchError> {
        if req.range.is_none() {
            if let Some(pmtiles_req) = PmtilesUrl::parse(&req.url) {
                let body = self
                    .reader
                    .fetch_with_context(&self.inner, req, status, pmtiles_req)
                    .await?;
                return Ok(HttpResponse::from_bytes(body));
            }
        }
        self.inner.fetch_response_with_status(req, status).await
    }

    async fn forget_response(&self, req: &HttpRequest) {
        self.inner.forget_response(req).await;
    }
}
