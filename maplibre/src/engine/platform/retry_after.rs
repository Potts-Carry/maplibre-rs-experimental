//! Reads from the headers of an answer how long the server asks to be left alone.

use std::time::Duration;

/// The longest pause that a server is granted. A header in the wrong unit, or with a date far
/// ahead, would otherwise leave its tiles empty for good.
const LONGEST: Duration = Duration::from_secs(60 * 60);

/// Reads the pause from the values of the headers `Retry-After` and `Date`. A date to wait for
/// counts from the server's own `Date`, so that the clock of this device does not matter.
pub(crate) fn asked_pause(retry_after: &str, date: Option<&str>) -> Option<Duration> {
    let value = retry_after.trim();
    let pause = if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        Duration::from_secs(value.parse().unwrap_or(u64::MAX))
    } else {
        let wait = http_date(value)?.checked_sub(http_date(date?)?)?;
        Duration::from_secs(u64::try_from(wait).unwrap_or_default())
    };
    Some(pause.min(LONGEST))
}

/// The seconds since 1970 of a date such as `Sun, 06 Nov 1994 08:49:37 GMT`.
fn http_date(value: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = value.split_once(',')?.1.split_ascii_whitespace();
    let day: i64 = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let month = MONTHS.iter().position(|month| *month == name)?;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.splitn(3, ':').map(str::parse::<i64>);
    let (hour, minute, second) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let in_range = (1..=31).contains(&day)
        && (1970..=9999).contains(&year)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..=60).contains(&second);
    if !in_range || parts.next() != Some("GMT") {
        return None;
    }
    // The year is counted from March, so that a leap day is its last day.
    let month = i64::try_from(month).ok()?;
    let (year, month) = if month < 2 {
        (year - 1, month + 10)
    } else {
        (year, month - 2)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day;
    /// The days from the start of the year 0 to the first of January 1970, counted the same way.
    const EPOCH: i64 = 719_469;
    Some(((days - EPOCH) * 24 + hour) * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests;
