//! Bounded LRU archive/leaf caching and in-flight coalescing state for PMTiles readers.

use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use rustc_hash::FxHashMap;

use super::format::{Entry, Header};
use crate::io::source_client::{NetworkStatus, RangeOutOfBounds, SourceFetchError};

pub(super) const MAX_CACHED_ARCHIVES: usize = 64;
pub(super) const MAX_CACHED_LEAVES: usize = 256;

/// Request-scoped archive cache identity preserving URL and request credentials/headers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ArchiveKey {
    pub(super) archive: String,
    pub(super) headers: Vec<(String, String)>,
}

impl ArchiveKey {
    pub(super) fn new(archive: &str, headers: &[(String, String)]) -> Self {
        let mut normalized: Vec<(String, String)> = headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
            .collect();
        normalized.sort();
        Self {
            archive: archive.to_owned(),
            headers: normalized,
        }
    }
}

/// Key for in-flight archive opens, isolating online vs offline attempts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PendingOpenKey {
    pub(super) archive: ArchiveKey,
    pub(super) status: NetworkStatus,
}

#[derive(Debug, thiserror::Error)]
#[error("{description}")]
pub(super) struct SharedFailure {
    description: String,
    not_found: bool,
    offline: bool,
    retryable: bool,
    http_status: Option<u16>,
    retry_after: Option<std::time::Duration>,
    range_out_of_bounds: bool,
}

impl SharedFailure {
    pub(super) fn from_error(error: &SourceFetchError) -> Arc<Self> {
        Arc::new(Self {
            description: error.describe(),
            not_found: error.is_not_found(),
            offline: error.is_offline(),
            retryable: error.is_retryable(),
            http_status: error.http_status(),
            retry_after: error.retry_after(),
            range_out_of_bounds: error.is_range_out_of_bounds(),
        })
    }

    pub(super) fn into_error(self: Arc<Self>, url: &str) -> SourceFetchError {
        if self.not_found {
            return SourceFetchError::not_found(url);
        }
        if self.offline {
            return SourceFetchError::offline(url);
        }
        if let Some(status) = self.http_status {
            let retry_after = self.retry_after;
            return SourceFetchError::http_response(url, status, SharedFailureWrapper(self))
                .with_retry_after(retry_after);
        }
        if self.range_out_of_bounds {
            return SourceFetchError(Box::new(RangeOutOfBounds {
                url: url.to_owned(),
                offset: 0,
                end: 0,
                size: 0,
            }));
        }
        if self.retryable {
            let retry_after = self.retry_after;
            return SourceFetchError::temporary(SharedFailureWrapper(self))
                .with_retry_after(retry_after);
        }
        SourceFetchError(Box::new(SharedFailureWrapper(self)))
    }
}

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct SharedFailureWrapper(Arc<SharedFailure>);

#[derive(Clone)]
pub(super) enum OpenOutcome {
    Opened(Arc<Archive>),
    Failed(Arc<SharedFailure>),
}

impl OpenOutcome {
    pub(super) fn into_result(self, archive: &str) -> Result<Arc<Archive>, SourceFetchError> {
        match self {
            Self::Opened(opened) => Ok(opened),
            Self::Failed(failure) => Err(failure.into_error(archive)),
        }
    }
}

#[derive(Clone)]
pub(super) enum LeafOutcome {
    Entries(Arc<Vec<Entry>>),
    RevisionChanged,
    Failed(Arc<SharedFailure>),
}

pub(super) enum OpenSlot<'a> {
    Cached(Arc<Archive>),
    Wait(oneshot::Receiver<OpenOutcome>),
    Lead(OpenLeaderGuard<'a>),
}

pub(super) enum LeafSlot<'a> {
    Cached(Arc<Vec<Entry>>),
    Wait(oneshot::Receiver<LeafOutcome>),
    Lead(LeafLeaderGuard<'a>),
}

pub(super) struct Archive {
    pub(super) header: Header,
    pub(super) root: Arc<Vec<Entry>>,
    pub(super) etag: Option<String>,
    pub(super) cacheable: bool,
    leaves: Mutex<LeafState>,
}

#[derive(Default)]
struct LeafState {
    entries: FxHashMap<u64, (Arc<Vec<Entry>>, u64)>,
    clock: u64,
    pending: FxHashMap<u64, Vec<oneshot::Sender<LeafOutcome>>>,
}

impl Archive {
    pub(super) fn new(
        header: Header,
        root: Vec<Entry>,
        etag: Option<String>,
        cacheable: bool,
    ) -> Self {
        Self {
            header,
            root: Arc::new(root),
            etag,
            cacheable,
            leaves: Mutex::default(),
        }
    }

    pub(super) fn acquire_leaf(&self, offset: u64, max_entries: usize) -> LeafSlot<'_> {
        let mut guard = crate::util::sync::lock_unpoisoned(&self.leaves);
        let inner = &mut *guard;
        if let Some((entries, stamp)) = inner.entries.get_mut(&offset) {
            let entries = Arc::clone(entries);
            inner.clock = inner.clock.wrapping_add(1);
            *stamp = inner.clock;
            return LeafSlot::Cached(entries);
        }
        if let Some(waiters) = inner.pending.get_mut(&offset) {
            let (tx, rx) = oneshot::channel();
            waiters.push(tx);
            return LeafSlot::Wait(rx);
        }
        inner.pending.insert(offset, Vec::new());
        LeafSlot::Lead(LeafLeaderGuard {
            state: &self.leaves,
            offset,
            max_entries,
            finished: false,
        })
    }
}

pub(super) struct LeafLeaderGuard<'a> {
    state: &'a Mutex<LeafState>,
    offset: u64,
    max_entries: usize,
    finished: bool,
}

impl LeafLeaderGuard<'_> {
    pub(super) fn finish(mut self, outcome: LeafOutcome, store: Option<Arc<Vec<Entry>>>) {
        self.finished = true;
        let waiters = {
            let mut guard = crate::util::sync::lock_unpoisoned(self.state);
            if let Some(entries) = store {
                insert_bounded_leaf(&mut guard, self.offset, entries, self.max_entries);
            }
            guard.pending.remove(&self.offset).unwrap_or_default()
        };
        for waiter in waiters {
            drop(waiter.send(outcome.clone()));
        }
    }
}

impl Drop for LeafLeaderGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut guard = crate::util::sync::lock_unpoisoned(self.state);
            guard.pending.remove(&self.offset);
        }
    }
}

fn insert_bounded_leaf(
    state: &mut LeafState,
    offset: u64,
    entries: Arc<Vec<Entry>>,
    max_entries: usize,
) {
    if max_entries == 0 {
        return;
    }
    if !state.entries.contains_key(&offset) && state.entries.len() >= max_entries {
        if let Some(evict_key) = state
            .entries
            .iter()
            .min_by_key(|(_, (_, stamp))| *stamp)
            .map(|(key, _)| *key)
        {
            state.entries.remove(&evict_key);
        }
    }
    state.clock = state.clock.wrapping_add(1);
    let stamp = state.clock;
    state.entries.insert(offset, (entries, stamp));
}

pub(super) struct ReaderState {
    archives: FxHashMap<ArchiveKey, (Arc<Archive>, u64)>,
    clock: u64,
    pending_opens: FxHashMap<PendingOpenKey, Vec<oneshot::Sender<OpenOutcome>>>,
    max_archives: usize,
    max_leaves: usize,
}

impl Default for ReaderState {
    fn default() -> Self {
        Self::with_limits(MAX_CACHED_ARCHIVES, MAX_CACHED_LEAVES)
    }
}

impl ReaderState {
    pub(super) fn with_limits(max_archives: usize, max_leaves: usize) -> Self {
        Self {
            archives: FxHashMap::default(),
            clock: 0,
            pending_opens: FxHashMap::default(),
            max_archives,
            max_leaves,
        }
    }

    pub(super) fn max_leaves(&self) -> usize {
        self.max_leaves
    }

    fn insert_archive(&mut self, key: ArchiveKey, archive: Arc<Archive>) {
        if self.max_archives == 0 {
            return;
        }
        if !self.archives.contains_key(&key) && self.archives.len() >= self.max_archives {
            if let Some(evict_key) = self
                .archives
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(k, _)| k.clone())
            {
                self.archives.remove(&evict_key);
            }
        }
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        self.archives.insert(key, (archive, stamp));
    }

    pub(super) fn invalidate_archive(&mut self, archive: &str) {
        self.archives.retain(|key, _| key.archive != archive);
    }

    pub(super) fn invalidate_if_same(&mut self, key: &ArchiveKey, target: &Arc<Archive>) {
        let should_remove = self
            .archives
            .get(key)
            .is_some_and(|(existing, _)| Arc::ptr_eq(existing, target));
        if should_remove {
            self.archives.remove(key);
        }
    }

    pub(super) fn clear(&mut self) {
        self.archives.clear();
    }
}

pub(super) fn acquire_open(
    state: &Mutex<ReaderState>,
    key: ArchiveKey,
    status: NetworkStatus,
) -> OpenSlot<'_> {
    let mut guard = crate::util::sync::lock_unpoisoned(state);
    let inner = &mut *guard;
    if let Some((archive, stamp)) = inner.archives.get_mut(&key) {
        let archive = Arc::clone(archive);
        inner.clock = inner.clock.wrapping_add(1);
        *stamp = inner.clock;
        return OpenSlot::Cached(archive);
    }
    let pending_key = PendingOpenKey {
        archive: key,
        status,
    };
    if let Some(waiters) = inner.pending_opens.get_mut(&pending_key) {
        let (tx, rx) = oneshot::channel();
        waiters.push(tx);
        return OpenSlot::Wait(rx);
    }
    inner.pending_opens.insert(pending_key.clone(), Vec::new());
    OpenSlot::Lead(OpenLeaderGuard {
        state,
        pending_key,
        finished: false,
    })
}

pub(super) struct OpenLeaderGuard<'a> {
    state: &'a Mutex<ReaderState>,
    pending_key: PendingOpenKey,
    finished: bool,
}

impl OpenLeaderGuard<'_> {
    pub(super) fn finish(
        mut self,
        outcome: OpenOutcome,
        store: Option<(ArchiveKey, Arc<Archive>)>,
    ) {
        self.finished = true;
        let waiters = {
            let mut guard = crate::util::sync::lock_unpoisoned(self.state);
            if let Some((key, archive)) = store {
                guard.insert_archive(key, archive);
            }
            guard
                .pending_opens
                .remove(&self.pending_key)
                .unwrap_or_default()
        };
        for waiter in waiters {
            drop(waiter.send(outcome.clone()));
        }
    }
}

impl Drop for OpenLeaderGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut guard = crate::util::sync::lock_unpoisoned(self.state);
            guard.pending_opens.remove(&self.pending_key);
        }
    }
}
