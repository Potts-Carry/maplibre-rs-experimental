//! Per-tile per-kind retry state machine and attempt component.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{
    scope::{Ask, Scope},
    source_pause::{Pause, SourceFailure, SourcePauses},
    RequestKind,
};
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

/// The first and the longest wait before what failed temporarily is requested again.
pub(super) const RETRY_PAUSES: (Duration, Duration) =
    (Duration::from_secs(1), Duration::from_secs(30));

/// The first wait before what failed for good is requested again.
pub(crate) const FAILED_PAUSE: Duration = Duration::from_secs(30);

/// The longest one. A source can refuse a tile for ever, as a store does that answers 403 for
/// what it does not have, or one whose key has run out.
pub(super) const LONGEST_FAILED_PAUSE: Duration = Duration::from_secs(300);

/// How one tile's requests of one family stand.
#[derive(Default)]
pub(super) struct RetryState {
    attempt: Option<u64>,
    pending: bool,
    /// When to request the tile for data that changed.
    refresh_at: Option<Duration>,
    /// What the next request is for.
    scope: Scope,
    /// When to request the whole tile once more, because part of what its worker sent later was
    /// temporarily unavailable. Requests for other reasons do not wait for it.
    later: Option<Duration>,
    /// The pause of a whole request that no worker took, or that failed without naming a source.
    whole: Pause,
    /// What that request was for.
    whole_for: Scope,
    /// The pauses of the sources that failed.
    sources: SourcePauses,
    /// The sources the attempt was limited to; `None` for one that processed every source.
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

    /// When the tile is to be requested next. A temporary failure of the whole request holds up
    /// everything else.
    #[inline]
    fn due_at(&self) -> Option<Duration> {
        if self.whole.is_temporary() {
            return self.whole.until();
        }
        [
            self.refresh_at,
            self.later,
            self.whole.until(),
            self.sources.next(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Whether the next frame has a request for this tile to issue.
    pub(super) fn retry_due(&self, now: Duration) -> bool {
        !self.out_of_view && self.due_at().is_some_and(|due| due <= now)
    }

    /// Whether the tile is to be requested now. The pauses that have run out are over from then
    /// on, and what waited for them joins the scope of the request.
    pub(super) fn is_due(&mut self, now: Duration) -> bool {
        if self.pending || self.due_at().is_none_or(|due| due > now) {
            return false;
        }
        if self.whole.end(now) {
            self.scope.unite(std::mem::take(&mut self.whole_for));
        }
        if self.later.take_if(|at| *at <= now).is_some() {
            self.scope.add(None);
        }
        let over = self.sources.end(now);
        if !over.is_empty() {
            self.scope.add(Some(&over));
        }
        self.refresh_at = Some(now);
        true
    }

    /// What the request that is being made is to ask for: what is in scope, or every source of
    /// `all` if `everything` is needed, without the sources that wait out a pause.
    pub(super) fn ask(&self, everything: bool, all: impl FnOnce() -> Option<Vec<String>>) -> Ask {
        let wanted = match &self.scope {
            Scope::Sources(scope) if !everything => scope.iter().cloned().collect(),
            _ if !self.sources.holds_any() => return Ask::Every,
            _ => match all() {
                Some(sources) => sources,
                None => return Ask::Every,
            },
        };
        let asked: Vec<String> = wanted
            .into_iter()
            .filter(|source| !self.sources.holds(source))
            .collect();
        if asked.is_empty() {
            Ask::Nothing
        } else {
            Ask::Only(asked)
        }
    }

    /// Whether the refresh that is due is for the source, which waits out no pause.
    #[cfg(any(test, feature = "raster"))]
    pub(super) fn has_in_scope(&self, source: Option<&str>) -> bool {
        match (&self.scope, source) {
            (Scope::Sources(scope), Some(source)) => scope.contains(source),
            (Scope::Sources(_), None) => false,
            (Scope::Nothing | Scope::Everything, _) => true,
        }
    }

    pub(super) fn sources(&self) -> &SourcePauses {
        &self.sources
    }

    /// Whether a source that the attempt left out has nothing to draw in the tile.
    pub(super) fn misses_shapes_besides_attempt(&self) -> bool {
        self.sources
            .misses_shapes_besides(self.issued_for.as_deref())
    }

    /// Whether the whole tile is requested again before anything else can be.
    #[inline]
    pub(super) fn is_waiting(&self) -> bool {
        self.pending || self.refresh_at.is_some() || self.whole.is_temporary()
    }

    /// Whether a request is scheduled that is likely to bring something new.
    #[inline]
    pub(super) fn awaits_visible_retry(&self) -> bool {
        !self.out_of_view
            && (self.refresh_at.is_some()
                || self.later.is_some()
                || self.whole.is_worth_waiting()
                || self.sources.any_worth_waiting())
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
        !self.pending && self.whole.is_temporary() && self.whole.until().is_some_and(|t| t > now)
    }

    pub(super) fn sync_view_presence(&mut self, in_view: bool) -> bool {
        if !self.pending && self.due_at().is_none() {
            return false;
        }
        self.out_of_view = !in_view;
        true
    }

    /// Drops the refresh that is due, because no source of it is to be asked.
    pub(super) fn drop_refresh(&mut self) -> bool {
        if self.pending || self.refresh_at.is_none() {
            return false;
        }
        self.refresh_at = None;
        self.scope = Scope::Nothing;
        true
    }

    pub(super) fn schedule_after(
        &mut self,
        now: Duration,
        delay: Duration,
        out_of_view: bool,
    ) -> bool {
        if self.is_waiting() || self.later.is_some() {
            return false;
        }
        self.later = Some(now.saturating_add(delay));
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
        self.refresh_at = None;
        self.scope = Scope::Nothing;
        if only_sources.is_none() {
            self.later = None;
        }
        if self.whole_for.is_within(only_sources) {
            self.whole_for = Scope::Nothing;
            self.whole.ask();
        }
        self.sources.ask(only_sources);
        self.out_of_view = out_of_view;
        self.issued_for = only_sources.map(<[String]>::to_vec);
    }

    /// Notes that the data of `sources`, or anything about the tile (`None`), changed, and
    /// schedules a request for it. Returns whether one was not scheduled before.
    pub(super) fn schedule_refresh(
        &mut self,
        now: Duration,
        out_of_view: bool,
        sources: Option<&[String]>,
    ) -> bool {
        self.scope.add(sources);
        if self.attempt.is_none() {
            return false;
        }
        let mut changed = Scope::Nothing;
        changed.add(sources);
        self.mend(&changed);
        if self.pending || self.is_waiting() {
            // The request that ends the wait brings the new data.
            return false;
        }
        if sources.is_some_and(|sources| sources.iter().all(|source| self.sources.holds(source))) {
            // So does the one after the pause of a source that is unavailable.
            return false;
        }
        self.refresh_at = Some(now);
        self.out_of_view = out_of_view;
        true
    }

    pub(super) fn begin_completion(&mut self, attempt: Option<u64>) -> bool {
        let mine = self.pending && self.attempt == attempt;
        if mine {
            self.pending = false;
        }
        mine
    }

    pub(super) fn apply_completion(
        &mut self,
        disposition: RequestDisposition,
        failures: Vec<SourceFailure>,
        now: Duration,
    ) {
        if failures.is_empty() && disposition != RequestDisposition::Complete {
            self.whole.fail(disposition, None, now);
            self.whole_for.add(self.issued_for.as_deref());
        } else {
            if matches!(self.whole_for, Scope::Nothing) {
                self.whole = Pause::default();
            }
            self.sources
                .answer(self.issued_for.as_deref(), failures, now);
        }
        // Data that changed since the request was made is asked for at once.
        if !matches!(self.scope, Scope::Nothing) {
            self.mend(&self.scope.clone());
            self.refresh_at = Some(now);
        }
    }

    /// Ends the pauses of what was refused, as far as `changed` can mend it.
    fn mend(&mut self, changed: &Scope) {
        self.sources.change(changed);
        if matches!(changed, Scope::Everything) && !self.whole.is_temporary() {
            self.whole = Pause::default();
            self.whole_for = Scope::Nothing;
        }
    }

    pub(super) fn mark_rejected(
        &mut self,
        now: Duration,
        out_of_view: bool,
        issued_for: Option<&[String]>,
    ) {
        self.pending = false;
        self.refresh_at = None;
        self.out_of_view = out_of_view;
        self.whole.fail(RequestDisposition::Retry, None, now);
        self.whole_for.add(issued_for);
    }

    pub(super) fn cancel_if_pending(&mut self) -> Option<Option<u64>> {
        if !self.pending {
            return None;
        }
        let attempt = self.attempt;
        // Going out of view mends nothing, so the sources that failed keep their pauses.
        *self = Self {
            sources: std::mem::take(&mut self.sources),
            ..Self::default()
        };
        Some(attempt)
    }

    /// Reschedules a cancelled refresh on a kept resident tile so late replies from the old attempt
    /// are rejected while the tile quietly becomes `due` again upon re-entering view.
    pub(super) fn reschedule_after_cancel(&mut self, sentinel_attempt: u64, now: Duration) {
        *self = Self {
            attempt: Some(sentinel_attempt),
            refresh_at: Some(now),
            scope: Scope::Everything,
            sources: std::mem::take(&mut self.sources),
            out_of_view: true,
            ..Self::default()
        };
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
