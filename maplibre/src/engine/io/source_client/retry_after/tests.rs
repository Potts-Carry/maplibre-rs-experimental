use std::time::Duration;

use crate::io::source_client::SourceFetchError;

#[test]
fn only_a_temporary_failure_carries_the_pause() {
    let pause = Some(Duration::from_secs(90));
    let answer = |status| {
        SourceFetchError::http_response("https://tiles.test/a", status, std::fmt::Error)
            .with_retry_after(pause)
            .retry_after()
    };
    for status in [408, 425, 429, 503] {
        assert_eq!(answer(status), pause, "{status}");
    }
    assert_eq!(answer(403), None, "a refusal has growing pauses of its own");
    assert_eq!(
        SourceFetchError::temporary(std::fmt::Error)
            .with_retry_after(pause)
            .retry_after(),
        pause
    );
    assert_eq!(
        SourceFetchError::not_found("https://tiles.test/a")
            .with_retry_after(pause)
            .retry_after(),
        None
    );
}
