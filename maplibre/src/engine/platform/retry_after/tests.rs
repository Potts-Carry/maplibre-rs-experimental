use std::time::Duration;

use super::{asked_pause, http_date};

const SERVED: &str = "Sun, 06 Nov 1994 08:49:37 GMT";

#[test]
fn a_pause_is_read_in_seconds_or_up_to_a_date() {
    let seconds = |value, date| asked_pause(value, date).map(|pause| pause.as_secs());
    assert_eq!(seconds("120", None), Some(120));
    assert_eq!(seconds(" 0 ", None), Some(0));
    assert_eq!(
        seconds("Sun, 06 Nov 1994 08:51:07 GMT", Some(SERVED)),
        Some(90)
    );
    assert_eq!(
        seconds("Sun, 06 Nov 1994 08:49:00 GMT", Some(SERVED)),
        Some(0),
        "a date that has passed"
    );
    for unusable in ["", "soon", "-5", "1.5", "Sun, 06 Nox 1994 08:49:37 GMT"] {
        assert_eq!(seconds(unusable, Some(SERVED)), None, "{unusable:?}");
    }
    assert_eq!(
        seconds("Sun, 06 Nov 1994 08:51:07 GMT", None),
        None,
        "a date without the time at the server"
    );
}

#[test]
fn no_server_is_granted_more_than_an_hour() {
    for long in [
        "3601",
        "86400",
        "99999999999999999999999999",
        "Fri, 31 Dec 9999 23:59:59 GMT",
    ] {
        assert_eq!(
            asked_pause(long, Some(SERVED)),
            Some(Duration::from_secs(3600)),
            "{long}"
        );
    }
}

#[test]
fn dates_are_counted_from_1970() {
    for (date, seconds) in [
        ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
        (SERVED, 784_111_777),
        ("Tue, 29 Feb 2000 12:00:00 GMT", 951_825_600),
        ("Wed, 01 Mar 2000 00:00:00 GMT", 951_868_800),
        ("Thu, 31 Dec 2026 23:59:59 GMT", 1_798_761_599),
    ] {
        assert_eq!(http_date(date), Some(seconds), "{date}");
    }
}
