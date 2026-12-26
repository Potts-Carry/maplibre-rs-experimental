//! Leaves an overloaded server alone as a whole. Tiles that wait for themselves would each ask
//! it again, so that a server in trouble got as many requests as there are tiles.

use std::{collections::BTreeMap, sync::Mutex, time::Duration};

use instant::Instant;

use crate::io::source_client::{is_remote_http_url, HttpResponse, SourceFetchError};

/// The first and the longest wait before a server that names no pause is asked again.
const PAUSES: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(600));

/// The wait while one request finds out whether the server is back.
const WHILE_ASKED: Duration = Duration::from_secs(1);

/// The request was not sent, because the server had answered that it is overloaded.
#[derive(Debug, thiserror::Error)]
#[error("{server} is overloaded and left alone for {} s", left.as_secs_f32().ceil())]
struct LeftAlone {
    server: String,
    left: Duration,
}

/// The pause of one server, kept until it answers again.
#[derive(Debug, Default)]
struct Pause {
    /// The pause after the last refusal, not counting one that the server named.
    delay: Duration,
    until: Duration,
    /// The pause is over, and the one request that is allowed first is on its way.
    asked: bool,
}

/// What a request for a server may do.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Turn {
    /// The server is well as far as anyone knows.
    Free,
    /// The pause is over, and this request alone finds out whether the server is back.
    First,
    /// The server is left alone for that long.
    Wait(Duration),
}

/// The servers that said they are overloaded.
pub(super) struct ServerPauses {
    servers: Mutex<BTreeMap<String, Pause>>,
    started: Instant,
    /// The time that a test sets in place of the clock.
    #[cfg(test)]
    set: Mutex<Option<Duration>>,
}

impl Default for ServerPauses {
    fn default() -> Self {
        Self {
            servers: Mutex::default(),
            started: Instant::now(),
            #[cfg(test)]
            set: Mutex::default(),
        }
    }
}

/// The part of `url` that names the server, if a request for it goes to one.
pub(super) fn server_of(url: &str) -> Option<String> {
    if !is_remote_http_url(url) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    // A name and password in front of the host don't make it another server.
    let host = authority.rsplit('@').next()?;
    Some(format!("{scheme}://{host}").to_ascii_lowercase())
}

impl ServerPauses {
    fn table(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Pause>> {
        crate::util::sync::lock_unpoisoned(&self.servers)
    }

    fn now(&self) -> Duration {
        #[cfg(test)]
        if let Some(set) = *crate::util::sync::lock_unpoisoned(&self.set) {
            return set;
        }
        self.started.elapsed()
    }

    #[cfg(test)]
    pub(super) fn set_time(&self, now: Duration) {
        *crate::util::sync::lock_unpoisoned(&self.set) = Some(now);
    }

    /// What a request for `server` may do now. After [`Turn::First`] the caller makes a
    /// [`Probe`], so that the next request gets the turn if this one is dropped.
    pub(super) fn turn(&self, server: &str) -> Turn {
        let now = self.now();
        let mut table = self.table();
        let Some(pause) = table.get_mut(server) else {
            return Turn::Free;
        };
        let left = pause.until.saturating_sub(now);
        if !left.is_zero() {
            Turn::Wait(left)
        } else if pause.asked {
            Turn::Wait(WHILE_ASKED)
        } else {
            pause.asked = true;
            Turn::First
        }
    }

    /// Takes the server's answer to a request, and returns how long the server is left alone
    /// if the answer says that it is overloaded.
    fn answer(&self, server: &str, first: bool, result: &Answer) -> Option<Duration> {
        let now = self.now();
        let mut table = self.table();
        let Some(refusal) = refusal(result) else {
            // The answer to an older request does not say that the server is back by now.
            if first && is_well(result) {
                table.remove(server);
            }
            return None;
        };
        let known = table.contains_key(server);
        let pause = table.entry(server.to_owned()).or_default();
        // Requests that were on their way together are refused together, which is one refusal.
        if first || !known {
            pause.delay = pause.delay.saturating_mul(2).clamp(PAUSES.0, PAUSES.1);
            pause.until = now.saturating_add(refusal.unwrap_or(pause.delay));
        } else if let Some(asked) = refusal {
            pause.until = pause.until.max(now.saturating_add(asked));
        }
        Some(pause.until.saturating_sub(now))
    }
}

type Answer = Result<HttpResponse, SourceFetchError>;

/// The pause that the server named, if any, when the answer says that it is overloaded.
fn refusal(result: &Answer) -> Option<Option<Duration>> {
    let error = result.as_ref().err()?;
    matches!(error.http_status(), Some(429 | 503)).then(|| error.retry_after())
}

/// Whether the server answered as one that can take requests. It may still refuse this one.
fn is_well(result: &Answer) -> bool {
    match result {
        Ok(_) => true,
        Err(error) => {
            error.is_not_found()
                || error
                    .http_status()
                    .is_some_and(|status| (400..500).contains(&status) && status != 408)
        }
    }
}

/// The one request that asks a server after its pause, until it is answered or dropped.
pub(super) struct Probe<'a> {
    pauses: &'a ServerPauses,
    server: &'a str,
}

impl<'a> Probe<'a> {
    pub(super) fn new(pauses: &'a ServerPauses, server: &'a str) -> Self {
        Self { pauses, server }
    }
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        if let Some(pause) = self.pauses.table().get_mut(self.server) {
            pause.asked = false;
        }
    }
}

impl super::Inner {
    /// Asks the loader, unless the server is to be left alone. What is stored on this device
    /// is still delivered then.
    pub(super) async fn load_from_server(
        &self,
        req: &super::HttpRequest,
        status: super::NetworkStatus,
    ) -> Answer {
        let server = server_of(&req.url).filter(|_| status.is_online());
        let Some(server) = server else {
            return self.loader.load_response_with_status(req, status).await;
        };
        let turn = self.pauses.turn(&server);
        let first = turn == Turn::First;
        let _probe = first.then(|| Probe::new(&self.pauses, &server));
        if turn != Turn::Free {
            let offline = super::NetworkStatus::Offline;
            let stored = self.loader.load_response_with_status(req, offline).await;
            match (&stored, turn) {
                (Err(error), Turn::Wait(left)) if error.is_offline() => {
                    return Err(SourceFetchError::temporary(LeftAlone {
                        server: server.clone(),
                        left,
                    })
                    .with_retry_after(Some(left)));
                }
                (Err(error), Turn::First) if error.is_offline() => {}
                _ => return stored,
            }
        }
        let result = self.loader.load_response_with_status(req, status).await;
        let pause = self.pauses.answer(&server, first, &result);
        result.map_err(|error| match pause {
            // The tile waits as long as its server, instead of asking in vain.
            Some(pause) => error.with_retry_after(Some(pause)),
            None => error,
        })
    }
}

#[cfg(test)]
mod tests;
