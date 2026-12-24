//! Per-tile per-kind retry state machine and attempt component.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::RequestKind;
use crate::{
    io::{
        source_client::{tile_cache::CachedTileFailure, AssetFailure, SourceFetchError},
        source_type::InvalidTileCoords,
    },
    tcs::tiles::TileComponent,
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
            AssetFailure::Retryable(_) => Self::Retry,
        }
    }
}

/// The first and the longest wait before a tile that failed temporarily is requested again.
const RETRY_PAUSES: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));

/// The first wait before a tile that failed for good is requested again.
pub(crate) const FAILED_PAUSE: Duration = Duration::from_secs(30);

/// The longest one. A source can refuse a tile for ever, as a store does that answers 403 for
/// what it does not have, or one whose key has run out.
const LONGEST_FAILED_PAUSE: Duration = Duration::from_secs(300);

/// The pause after one more failure: twice the last one, within the first and the longest.
fn next_pause(last: Duration, (first, longest): (Duration, Duration)) -> Duration {
    last.saturating_mul(2).clamp(first, longest)
}

/// How much of the tile's data changed while a request for it was in flight, which its answer
/// does not show yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stale {
    /// Nothing.
    #[default]
    Nothing,
    /// The data of some of its sources.
    #[cfg(any(test, feature = "geojson", feature = "raster"))]
    SomeSources,
    /// Anything about the tile.
    Everything,
}

/// A request that failed for good, waiting for its pause to run out. The tile counts as answered
/// until then: nothing waits for it, and any other reason to request it stands.
struct Refusal {
    until: Duration,
    /// The sources that the request was limited to, `None` for one that processed every source.
    issued_for: Option<Vec<String>>,
}

impl Refusal {
    /// What still waits once `asked`, or every source, is asked for anew.
    fn without(mut self, asked: Option<&[String]>) -> Option<Self> {
        let asked = asked?;
        if let Some(waiting) = &mut self.issued_for {
            waiting.retain(|source| !asked.contains(source));
            if waiting.is_empty() {
                return None;
            }
        }
        Some(self)
    }
}

#[derive(Default)]
pub(super) struct RetryState {
    attempt: Option<u64>,
    pending: bool,
    /// The pause after the last temporary failure, zero when none is counted.
    delay: Duration,
    /// The pause after the last failure for good, zero when none is counted. A temporary
    /// failure in between leaves it as it is.
    failed_delay: Duration,
    /// When to request the tile for data that changed, or once more after a temporary failure.
    deadline: Option<Duration>,
    /// What failed for good. A request for other sources of the tile leaves it as it is.
    refused: Option<Refusal>,
    /// What changed while this request was in flight, which is refetched.
    stale: Stale,
    /// The sources the attempt was limited to, so that a retry of it is for them again;
    /// `None` for an attempt that processed every source.
    issued_for: Option<Vec<String>>,
    /// The family left the tile out of what it wanted in its last frame, so a passed retry
    /// deadline waits for the tile to come back into view instead of asking for frames.
    out_of_view: bool,
}

impl RetryState {
    #[inline]
    pub(super) fn is_pending(&self) -> bool {
        self.pending
    }

    #[inline]
    pub(super) fn matches_attempt(&self, attempt: Option<u64>) -> bool {
        self.attempt == attempt
    }

    #[cfg(all(test, feature = "headless", not(target_arch = "wasm32")))]
    #[inline]
    pub(super) fn pending_attempt(&self) -> Option<u64> {
        self.pending.then_some(self.attempt).flatten()
    }

    /// When the tile is to be requested next. What failed for good waits for a retry or a
    /// refresh that is under way.
    #[inline]
    fn due_at(&self) -> Option<Duration> {
        self.deadline
            .or_else(|| self.refused.as_ref().map(|refused| refused.until))
    }

    /// Whether the next frame has a retry of this tile to issue.
    pub(super) fn retry_due(&self, now: Duration) -> bool {
        !self.out_of_view && self.due_at().is_some_and(|due| due <= now)
    }

    #[inline]
    pub(super) fn is_due(&self, now: Duration) -> bool {
        !self.pending && self.due_at().is_some_and(|due| due <= now)
    }

    #[inline]
    pub(super) fn is_waiting(&self) -> bool {
        self.pending || self.awaits_retry()
    }

    /// Whether a retry is scheduled that is likely to bring the tile.
    #[inline]
    fn awaits_retry(&self) -> bool {
        self.deadline.is_some()
    }

    #[inline]
    pub(super) fn awaits_visible_retry(&self) -> bool {
        !self.out_of_view && self.awaits_retry()
    }

    #[inline]
    pub(super) fn has_deadline(&self) -> bool {
        self.due_at().is_some()
    }

    #[inline]
    pub(super) fn visible_deadline(&self) -> Option<Duration> {
        (!self.out_of_view).then(|| self.due_at()).flatten()
    }

    #[inline]
    pub(super) fn is_backing_off(&self, now: Duration) -> bool {
        !self.pending && self.deadline.is_some_and(|due| due > now)
    }

    pub(super) fn sync_view_presence(&mut self, in_view: bool) -> bool {
        if !self.pending && self.due_at().is_none() {
            return false;
        }
        self.out_of_view = !in_view;
        true
    }

    /// Schedules the next attempt after a delay that doubles with each failure.
    fn back_off(&mut self, now: Duration) {
        self.delay = next_pause(self.delay, RETRY_PAUSES);
        self.deadline = Some(now.saturating_add(self.delay));
    }

    /// Schedules the next attempt at what failed for good, after a longer pause.
    fn back_off_failed(&mut self, now: Duration) {
        self.delay = Duration::ZERO;
        self.failed_delay = next_pause(self.failed_delay, (FAILED_PAUSE, LONGEST_FAILED_PAUSE));
        let earlier = self.refused.take().map(|refused| refused.issued_for);
        self.refused = Some(Refusal {
            until: now.saturating_add(self.failed_delay),
            issued_for: match (earlier, self.issued_for.clone()) {
                (Some(None), _) | (_, None) => None,
                (None, Some(sources)) => Some(sources),
                (Some(Some(mut earlier)), Some(sources)) => {
                    earlier.extend(sources);
                    Some(earlier)
                }
            },
        });
    }

    /// Counts no failure any more of what was asked for; what else failed for good waits on.
    fn count_answered(&mut self) {
        self.delay = Duration::ZERO;
        if self.refused.is_none() {
            self.failed_delay = Duration::ZERO;
        }
    }

    /// Counts no failure any more, because everything about the tile changed.
    fn reset_pauses(&mut self) {
        self.delay = Duration::ZERO;
        self.failed_delay = Duration::ZERO;
        self.refused = None;
    }

    /// Ends a pause that has run out, so that the tile is due; returns what the request that
    /// failed was for.
    pub(super) fn end_pause(&mut self, now: Duration) -> Option<Option<Vec<String>>> {
        if !self.is_due(now)
            || self
                .refused
                .as_ref()
                .is_none_or(|refused| refused.until > now)
        {
            return None;
        }
        self.deadline = Some(now);
        self.refused.take().map(|refused| refused.issued_for)
    }

    #[cfg(any(feature = "raster", test))]
    pub(super) fn clear_due_deadline(&mut self) -> bool {
        if self.pending || self.deadline.is_none() {
            return false;
        }
        self.deadline = None;
        self.stale = Stale::Nothing;
        self.count_answered();
        true
    }

    pub(super) fn schedule_after(
        &mut self,
        now: Duration,
        delay: Duration,
        out_of_view: bool,
    ) -> bool {
        if self.is_waiting() {
            return false;
        }
        self.deadline = Some(now.saturating_add(delay));
        self.out_of_view = out_of_view;
        true
    }

    pub(super) fn mark_started(
        &mut self,
        attempt: u64,
        out_of_view: bool,
        only_sources: Option<&[String]>,
    ) {
        self.attempt = Some(attempt);
        self.pending = true;
        self.deadline = None;
        self.stale = Stale::Nothing;
        self.out_of_view = out_of_view;
        self.issued_for = only_sources.map(<[String]>::to_vec);
        self.refused = self
            .refused
            .take()
            .and_then(|refused| refused.without(only_sources));
    }

    /// Schedules a request for what `changed`. New data of some sources says nothing about the
    /// others, so what failed for good waits on unless everything changed.
    pub(super) fn schedule_refresh(
        &mut self,
        now: Duration,
        out_of_view: bool,
        changed: Stale,
    ) -> bool {
        if self.attempt.is_none() {
            return false;
        }
        if changed == Stale::Everything {
            self.failed_delay = Duration::ZERO;
            self.refused = None;
        }
        if self.pending {
            self.stale = self.stale.max(changed);
            return false;
        }
        if self.awaits_retry() {
            // A tile already backing off retries at its deadline with the new data.
            return false;
        }
        self.deadline = Some(now);
        self.out_of_view = out_of_view;
        true
    }

    pub(super) fn begin_completion(&mut self, attempt: Option<u64>) -> Option<Stale> {
        if !self.pending || self.attempt != attempt {
            return None;
        }
        self.pending = false;
        Some(std::mem::take(&mut self.stale))
    }

    pub(super) fn apply_completion(
        &mut self,
        disposition: RequestDisposition,
        stale: Stale,
        now: Duration,
    ) -> Option<Option<Vec<String>>> {
        // Data that changed since the request was made is asked for at once.
        self.deadline = (stale != Stale::Nothing).then_some(now);
        match disposition {
            RequestDisposition::Complete => {
                self.count_answered();
                None
            }
            RequestDisposition::Failed if stale == Stale::Everything => {
                self.reset_pauses();
                None
            }
            RequestDisposition::Failed => {
                self.back_off_failed(now);
                None
            }
            RequestDisposition::Retry => {
                self.back_off(now);
                Some(self.issued_for.clone())
            }
        }
    }

    pub(super) fn mark_rejected(&mut self, now: Duration, out_of_view: bool) {
        self.pending = false;
        self.stale = Stale::Nothing;
        self.out_of_view = out_of_view;
        self.back_off(now);
    }

    pub(super) fn cancel_if_pending(&mut self) -> Option<Option<u64>> {
        if !self.pending {
            return None;
        }
        let attempt = self.attempt;
        *self = Self::default();
        Some(attempt)
    }

    /// Reschedules a cancelled refresh on a kept resident tile so late replies from the old attempt
    /// are rejected while the tile quietly becomes `due` again upon re-entering view.
    pub(super) fn reschedule_after_cancel(&mut self, sentinel_attempt: u64, now: Duration) {
        self.attempt = Some(sentinel_attempt);
        self.pending = false;
        self.stale = Stale::Nothing;
        self.reset_pauses();
        self.deadline = Some(now);
        self.out_of_view = true;
        self.issued_for = None;
    }
}

#[derive(Default)]
pub(crate) struct TileRequestRetries([RetryState; 3]);
impl TileComponent for TileRequestRetries {}

impl TileRequestRetries {
    pub(super) fn slot(&self, kind: RequestKind) -> &RetryState {
        let [raster, dem, vector] = &self.0;
        match kind {
            RequestKind::Raster => raster,
            RequestKind::Dem => dem,
            RequestKind::Vector => vector,
        }
    }

    pub(super) fn slot_mut(&mut self, kind: RequestKind) -> &mut RetryState {
        let [raster, dem, vector] = &mut self.0;
        match kind {
            RequestKind::Raster => raster,
            RequestKind::Dem => dem,
            RequestKind::Vector => vector,
        }
    }

    pub(super) fn slots_mut(&mut self) -> &mut [RetryState; 3] {
        &mut self.0
    }
}
