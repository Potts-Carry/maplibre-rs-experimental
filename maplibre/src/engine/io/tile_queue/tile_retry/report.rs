//! The final result of a tile request with the sources that failed.

use std::time::Duration;

use super::{RequestDisposition, RequestKind, SourceFailure, TileRequestOutcome};
use crate::{
    coords::WorldTileCoords,
    io::{
        apc::{IntoMessage, Message},
        source_client::{tile_cache::CachedTileFailure, AssetFailure, SourceFetchError},
    },
};

/// What one source's answer leaves to do for the tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceEnding {
    pub disposition: RequestDisposition,
    /// How long the server asked to be left alone, if it did.
    pub retry_after: Option<Duration>,
}

impl From<RequestDisposition> for SourceEnding {
    fn from(disposition: RequestDisposition) -> Self {
        Self {
            disposition,
            retry_after: None,
        }
    }
}

impl From<&SourceFetchError> for SourceEnding {
    fn from(error: &SourceFetchError) -> Self {
        Self {
            disposition: RequestDisposition::after(error),
            retry_after: error.retry_after(),
        }
    }
}

impl From<&CachedTileFailure> for SourceEnding {
    fn from(failure: &CachedTileFailure) -> Self {
        Self {
            disposition: failure.into(),
            retry_after: match failure {
                CachedTileFailure::Transport { retry_after, .. } => *retry_after,
                CachedTileFailure::NotFound | CachedTileFailure::Decode(_) => None,
            },
        }
    }
}

impl From<&AssetFailure> for SourceEnding {
    fn from(failure: &AssetFailure) -> Self {
        Self {
            disposition: failure.into(),
            retry_after: match failure {
                AssetFailure::Retryable { retry_after, .. } => *retry_after,
                AssetFailure::NotFound | AssetFailure::Terminal(_) => None,
            },
        }
    }
}

/// A request's outcome, and which of the tile's sources failed. A request that failed without
/// naming a source waits and is made again as a whole.
#[derive(Clone, Debug)]
pub struct TileRequestReport {
    /// How the request ended as a whole.
    pub outcome: TileRequestOutcome,
    /// The sources that failed, each of which waits out a pause of its own.
    pub failures: Vec<SourceFailure>,
}

impl From<TileRequestOutcome> for TileRequestReport {
    fn from(outcome: TileRequestOutcome) -> Self {
        Self {
            outcome,
            failures: Vec::new(),
        }
    }
}

impl IntoMessage for TileRequestReport {
    fn into(self) -> Message {
        Message::new(self.outcome.kind.message_tag(), Box::new(self))
    }
}

/// The failures of one request, collected as its sources end.
#[derive(Debug, Default)]
pub(crate) struct Failures {
    named: Vec<SourceFailure>,
    /// A source without a name failed, so the whole request is made again.
    unnamed: bool,
    disposition: Option<RequestDisposition>,
}

impl Failures {
    /// The failures of a request for `source` alone.
    pub(crate) fn of(source: &str, ending: SourceEnding) -> Self {
        let mut failures = Self::default();
        failures.note(Some(source), ending);
        failures
    }

    /// Notes how `source` ended, unless it brought its part.
    pub(crate) fn note(&mut self, source: Option<&str>, ending: SourceEnding) {
        if ending.disposition != RequestDisposition::Complete {
            self.add(source, ending, false);
        }
    }

    /// Notes that `source` failed. One that brought nothing for its shapes misses them, whatever
    /// else it brought.
    pub(crate) fn add(&mut self, source: Option<&str>, ending: SourceEnding, labels_only: bool) {
        let SourceEnding {
            disposition,
            retry_after,
        } = ending;
        self.disposition = self.disposition.max(Some(disposition));
        let Some(source) = source else {
            self.unnamed = true;
            return;
        };
        if let Some(known) = self.named.iter_mut().find(|known| known.source == source) {
            known.disposition = known.disposition.max(disposition);
            known.retry_after = known.retry_after.max(retry_after);
            known.labels_only &= labels_only;
        } else {
            self.named.push(SourceFailure {
                source: source.to_owned(),
                disposition,
                retry_after,
                labels_only,
            });
        }
    }

    /// How the request ends as a whole.
    pub(crate) fn disposition(&self) -> RequestDisposition {
        self.disposition.unwrap_or(RequestDisposition::Complete)
    }

    /// The report of the request for the tile. It names no failure if a source without a name
    /// failed, so that the whole request is made again.
    pub(crate) fn into_report(
        self,
        coords: WorldTileCoords,
        kind: RequestKind,
        attempt: Option<u64>,
    ) -> TileRequestReport {
        TileRequestReport {
            outcome: TileRequestOutcome {
                coords,
                kind,
                attempt,
                disposition: self.disposition(),
            },
            failures: if self.unnamed { Vec::new() } else { self.named },
        }
    }
}
