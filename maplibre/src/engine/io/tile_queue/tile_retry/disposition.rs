//! How the request for a tile ended, and whether it is worth making again.

use serde::{Deserialize, Serialize};

use crate::io::{
    source_client::{tile_cache::CachedTileFailure, AssetFailure, SourceFetchError},
    source_type::InvalidTileCoords,
};

/// Disposition after all sources in one tile request have completed. The greater of two is
/// the one for a tile whose sources ended differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RequestDisposition {
    /// Every source answered, if only that it has no such tile.
    Complete,
    /// At least one source failed in a way that asking again soon does not mend: it refused
    /// the request, or sent a body that is no tile. Asked again after 30 seconds, and after
    /// a longer pause each time that it fails once more, up to 5 minutes.
    Failed,
    /// At least one source failed temporarily and can be requested again.
    Retry,
}

impl RequestDisposition {
    /// What a source's failure to deliver a tile leaves to do.
    pub(crate) fn after(error: &SourceFetchError) -> Self {
        if error.is_retryable() {
            Self::Retry
        } else if error.is_not_found() || error.0.is::<InvalidTileCoords>() {
            Self::Complete
        } else {
            Self::Failed
        }
    }
}

impl From<&CachedTileFailure> for RequestDisposition {
    fn from(failure: &CachedTileFailure) -> Self {
        match failure {
            CachedTileFailure::NotFound => Self::Complete,
            CachedTileFailure::Decode(_)
            | CachedTileFailure::Transport {
                retryable: false, ..
            } => Self::Failed,
            CachedTileFailure::Transport {
                retryable: true, ..
            } => Self::Retry,
        }
    }
}

impl From<&AssetFailure> for RequestDisposition {
    fn from(failure: &AssetFailure) -> Self {
        match failure {
            AssetFailure::NotFound => Self::Complete,
            AssetFailure::Terminal(_) => Self::Failed,
            AssetFailure::Retryable { .. } => Self::Retry,
        }
    }
}
