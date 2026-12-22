//! A time before or after another by a length somebody typed or sent.
//!
//! chrono's `+` and `-` end in a panic when the date they make is one it cannot hold, and so do
//! `TimeDelta::days(n)` and its siblings for an `n` no length can have. A status page's "show
//! history in days", a browser's offset into a recording or a probe's uptime may be any number,
//! so such a length goes through [`earlier`] or [`later`], which stop at the first and the last
//! time OneUptime keeps.

use chrono::{DateTime, TimeDelta, TimeZone, Utc};

/// The earliest time [`earlier`] and [`later`] answer: nothing OneUptime keeps is older.
pub const EARLIEST: DateTime<Utc> = DateTime::UNIX_EPOCH;

/// 9999-12-31T23:59:59Z in Unix seconds.
const LATEST_SECONDS: i64 = 253_402_300_799;

/// The latest time [`earlier`] and [`later`] answer: the end of the last year written with four
/// digits, as JavaScript's `toISOString`, PostgreSQL and the Dashboard write one.
pub fn latest() -> DateTime<Utc> {
    DateTime::from_timestamp(LATEST_SECONDS, 0).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// `at` less `by`, no earlier than [`EARLIEST`]. A `by` of `None` is a length too long to hold,
/// as `TimeDelta::try_days` answers one: "all of it". A negative `by` moves `at` later, and stops
/// at [`latest`].
pub fn earlier<Z: TimeZone>(at: DateTime<Z>, by: Option<TimeDelta>) -> DateTime<Z> {
    let zone = at.timezone();
    match by {
        Some(by) => at
            .to_utc()
            .checked_sub_signed(by)
            .unwrap_or_else(|| past_the_calendar(by < TimeDelta::zero())),
        None => EARLIEST,
    }
    .clamp(EARLIEST, latest())
    .with_timezone(&zone)
}

/// `at` plus `by`, no later than [`latest`]. A `by` of `None` is a length too long to hold, as
/// `TimeDelta::try_days` answers one: "never". A negative `by` moves `at` earlier, and stops at
/// [`EARLIEST`].
pub fn later<Z: TimeZone>(at: DateTime<Z>, by: Option<TimeDelta>) -> DateTime<Z> {
    let zone = at.timezone();
    match by {
        Some(by) => at
            .to_utc()
            .checked_add_signed(by)
            .unwrap_or_else(|| past_the_calendar(by > TimeDelta::zero())),
        None => latest(),
    }
    .clamp(EARLIEST, latest())
    .with_timezone(&zone)
}

/// Where a move past what chrono can hold ends: [`latest`] forwards, [`EARLIEST`] backwards.
fn past_the_calendar(forwards: bool) -> DateTime<Utc> {
    if forwards {
        latest()
    } else {
        EARLIEST
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap_or(EARLIEST)
    }

    #[test]
    fn a_length_is_added_and_taken_away_as_chrono_does_it() {
        let now = at("2026-12-17T10:00:00Z");
        assert_eq!(
            earlier(now, TimeDelta::try_days(14)),
            at("2026-12-03T10:00:00Z")
        );
        assert_eq!(
            later(now, TimeDelta::try_hours(5)),
            at("2026-12-17T15:00:00Z")
        );
        // A length may be negative.
        assert_eq!(
            later(now, TimeDelta::try_days(-1)),
            at("2026-12-16T10:00:00Z")
        );
        // The zone stays.
        let there = now.with_timezone(&crate::UTC);
        assert_eq!(later(there, TimeDelta::try_hours(1)).timezone(), crate::UTC);
    }

    #[test]
    fn a_length_past_the_calendar_stops_at_its_ends() {
        let now = at("2026-12-17T10:00:00Z");
        for days in [40_000, 999_999_999, i64::from(i32::MAX), i64::MAX, i64::MIN] {
            let before = earlier(now, TimeDelta::try_days(days));
            let after = later(now, TimeDelta::try_days(days));
            for moved in [before, after] {
                assert!((EARLIEST..=latest()).contains(&moved), "{days}: {moved}");
            }
        }
        assert_eq!(earlier(now, TimeDelta::try_days(999_999_999)), EARLIEST);
        assert_eq!(later(now, TimeDelta::try_days(999_999_999)), latest());
        assert_eq!(later(now, TimeDelta::try_seconds(i64::MAX)), latest());
        assert_eq!(latest().to_rfc3339(), "9999-12-31T23:59:59+00:00");
    }

    #[test]
    fn a_negative_length_past_the_calendar_stops_at_the_end_it_moves_to() {
        let now = at("2026-12-17T10:00:00Z");
        for days in [999_999_999, i64::from(i32::MAX)] {
            assert_eq!(later(now, TimeDelta::try_days(-days)), EARLIEST, "{days}");
            assert_eq!(earlier(now, TimeDelta::try_days(-days)), latest(), "{days}");
        }
        assert_eq!(
            later(now, TimeDelta::try_milliseconds(i64::MIN + 1)),
            EARLIEST
        );
        assert_eq!(
            earlier(now, TimeDelta::try_milliseconds(i64::MIN + 1)),
            latest()
        );
    }
}
