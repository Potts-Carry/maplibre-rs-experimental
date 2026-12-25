//! The pauses of the sources that failed to bring their part of a tile. Each source waits for
//! itself, so that new data of one neither asks another again nor waits for it.

use std::{collections::BTreeMap, time::Duration};

use serde::{Deserialize, Serialize};

use super::{scope::Scope, RequestDisposition};

/// The first and the longest wait before what failed temporarily is requested again.
const RETRY_PAUSES: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));

/// The first wait before what failed for good is requested again.
pub(crate) const FAILED_PAUSE: Duration = Duration::from_secs(30);

/// The longest one. A source can refuse a tile for ever, as a store does that answers 403 for
/// what it does not have, or one whose key has run out.
const LONGEST_FAILED_PAUSE: Duration = Duration::from_secs(300);

/// How one source of a tile failed to bring its part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFailure {
    /// The source's name in the style.
    pub source: String,
    /// When the source is worth asking again: `Retry` and `Failed` after a pause, `Complete` not
    /// before its data or the style changes.
    pub disposition: RequestDisposition,
    /// How long the server asked to be left alone, if it did.
    pub retry_after: Option<Duration>,
    /// Whether only the labels are missing, and the source's shapes came.
    pub labels_only: bool,
}

/// Where the pause of a source stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Wait {
    /// The pause is over; the request that is due or in flight asks for the source.
    #[default]
    Over,
    /// The source is left alone until then.
    Until(Duration),
    /// The source is left alone until its data or the style changes.
    ForChange,
}

/// The pause after a failure, which grows as long as the source keeps failing.
#[derive(Debug, Default)]
pub(super) struct Pause {
    /// The pause after the last temporary failure, zero when none is counted.
    delay: Duration,
    /// The pause after the last failure for good, zero when none is counted. A temporary
    /// failure in between leaves it as it is.
    failed_delay: Duration,
    wait: Wait,
    /// The failure was temporary, so that the pause ends in a request that is likely to work.
    temporary: bool,
    /// When the pause would end if the server had not asked for a longer one.
    own_end: Duration,
    /// The pause is no longer than those of temporary failures are when the server asks for
    /// nothing, so it is worth waiting for.
    short: bool,
    labels_only: bool,
}

/// The pause after one more failure: twice the last one, within the first and the longest.
fn next_pause(last: Duration, (first, longest): (Duration, Duration)) -> Duration {
    last.saturating_mul(2).clamp(first, longest)
}

impl Pause {
    /// Starts a longer pause after one more failure, and at least the one the server asked for.
    pub(super) fn fail(
        &mut self,
        disposition: RequestDisposition,
        retry_after: Option<Duration>,
        now: Duration,
    ) {
        self.temporary = disposition == RequestDisposition::Retry;
        let pause = match disposition {
            RequestDisposition::Complete => {
                self.wait = Wait::ForChange;
                return;
            }
            RequestDisposition::Retry => {
                self.delay = next_pause(self.delay, RETRY_PAUSES);
                self.delay
            }
            RequestDisposition::Failed => {
                self.delay = Duration::ZERO;
                self.failed_delay =
                    next_pause(self.failed_delay, (FAILED_PAUSE, LONGEST_FAILED_PAUSE));
                self.failed_delay
            }
        };
        self.own_end = now.saturating_add(pause);
        let pause = pause.max(retry_after.unwrap_or_default());
        self.short = pause <= RETRY_PAUSES.1;
        self.wait = Wait::Until(now.saturating_add(pause));
    }

    /// Ends the pause where it would end if the server had not asked for a longer one, because
    /// what it was asked for changed.
    fn forget_what_the_server_asked(&mut self) {
        if let Wait::Until(until) = self.wait {
            self.wait = Wait::Until(until.min(self.own_end));
            self.short |= self.temporary;
        }
    }

    /// Notes that what failed is asked now, whatever its pause.
    pub(super) fn ask(&mut self) {
        self.wait = Wait::Over;
    }

    pub(super) fn until(&self) -> Option<Duration> {
        match self.wait {
            Wait::Until(until) => Some(until),
            Wait::Over | Wait::ForChange => None,
        }
    }

    /// Whether the pause is for a temporary failure and has not been waited out.
    pub(super) fn is_temporary(&self) -> bool {
        self.temporary && self.until().is_some()
    }

    /// Whether a request after the pause is likely to work, and near.
    pub(super) fn is_worth_waiting(&self) -> bool {
        self.short && self.is_temporary()
    }

    /// Whether a pause has run out; it is over from then on.
    pub(super) fn end(&mut self, now: Duration) -> bool {
        let over = self.until().is_some_and(|until| until <= now);
        if over {
            self.wait = Wait::Over;
        }
        over
    }
}

/// The sources of one tile that failed at their last request.
#[derive(Debug, Default)]
pub(super) struct SourcePauses(BTreeMap<String, Pause>);

impl SourcePauses {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// When the first pause runs out.
    pub(super) fn next(&self) -> Option<Duration> {
        self.0.values().filter_map(Pause::until).min()
    }

    /// Whether a pause runs that is worth waiting for.
    pub(super) fn any_worth_waiting(&self) -> bool {
        self.0.values().any(Pause::is_worth_waiting)
    }

    /// Whether the source waits out a pause.
    pub(super) fn holds(&self, source: &str) -> bool {
        self.0
            .get(source)
            .is_some_and(|pause| pause.wait != Wait::Over)
    }

    pub(super) fn holds_any(&self) -> bool {
        self.0.values().any(|pause| pause.wait != Wait::Over)
    }

    /// Whether a source that `asked` leaves out has nothing to draw in the tile.
    pub(super) fn misses_shapes_besides(&self, asked: Option<&[String]>) -> bool {
        asked.is_some_and(|asked| {
            self.0
                .iter()
                .any(|(source, pause)| !pause.labels_only && !asked.contains(source))
        })
    }

    /// Ends the pauses that have run out and returns whose they were.
    pub(super) fn end(&mut self, now: Duration) -> Vec<String> {
        self.0
            .iter_mut()
            .filter_map(|(source, pause)| pause.end(now).then(|| source.clone()))
            .collect()
    }

    /// Notes that the sources in `asked`, or all, are asked now, whatever their pauses.
    pub(super) fn ask(&mut self, asked: Option<&[String]>) {
        for (source, pause) in &mut self.0 {
            if asked.is_none_or(|asked| asked.contains(source)) {
                pause.ask();
            }
        }
    }

    /// Takes the answer to a request for `asked`, or for all: the sources in `failures` start a
    /// longer pause, and the others came.
    pub(super) fn answer(
        &mut self,
        asked: Option<&[String]>,
        failures: Vec<SourceFailure>,
        now: Duration,
    ) {
        self.0.retain(|source, _| {
            failures.iter().any(|failure| failure.source == *source)
                || asked.is_some_and(|asked| !asked.contains(source))
        });
        for failure in failures {
            let pause = self.0.entry(failure.source).or_default();
            pause.labels_only = failure.labels_only;
            pause.fail(failure.disposition, failure.retry_after, now);
        }
    }

    /// Forgets the sources that were refused and that `changed` can mend. One that is only
    /// unavailable is left alone until its own pause runs out, unless its shapes came and just
    /// the labels are missing: what it has to show is not held up by a glyph server.
    pub(super) fn change(&mut self, changed: &Scope) {
        self.0.retain(|source, pause| {
            let concerned = match changed {
                Scope::Nothing => false,
                Scope::Sources(sources) => sources.contains(source),
                Scope::Everything => true,
            };
            if !concerned || pause.wait == Wait::Over {
                return true;
            }
            pause.forget_what_the_server_asked();
            pause.is_temporary() && !pause.labels_only
        });
    }
}
