//! How long a server asks to be left alone, as part of the failure that its answer is.

use std::time::Duration;

use super::{HttpResponseError, SourceFetchError, TemporarySourceError};

impl SourceFetchError {
    /// Notes how long the server asked to be left alone.
    pub fn with_retry_after(mut self, pause: Option<Duration>) -> Self {
        if let Some(error) = self.0.downcast_mut::<HttpResponseError>() {
            error.retry_after = pause;
        } else if let Some(error) = self.0.downcast_mut::<TemporarySourceError>() {
            error.retry_after = pause;
        }
        self
    }

    /// How long the server asked to be left alone, if the failure is a temporary one.
    pub fn retry_after(&self) -> Option<Duration> {
        if !self.is_retryable() {
            return None;
        }
        self.0
            .downcast_ref::<HttpResponseError>()
            .map(|error| error.retry_after)
            .or_else(|| {
                self.0
                    .downcast_ref::<TemporarySourceError>()
                    .map(|error| error.retry_after)
            })
            .flatten()
    }
}

#[cfg(test)]
mod tests;
