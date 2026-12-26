//! The dates that custom fields hold (Node's `CustomFieldValueFormat.ts`). Whoever checks, compares
//! or shows a value of a Date or a Date and time field reads it here, so that all of them read the
//! same moment.
//!
//! A Date - a day with no time - is stored as the midnight of the day that was picked, on the
//! clock of whoever picked it, as a UTC moment: 27 Sep picked in Berlin is
//! "2026-09-26T22:00:00.000Z". Whose clock that was is not stored, so it is read as the nearest
//! midnight it can have been: the day picked anywhere from UTC-10:59 to UTC+13, and the same day
//! whoever reads it.

use crate::js;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_sandbox::js::date;
use serde_json::Value;

/// What a Date's moment is moved by before its UTC day is read.
const PICKED_DAY_SHIFT_HOURS: i64 = 13;

/// The moment that a value names, in every way of writing a date that JavaScript reads; none for a
/// value that is no date. A time without a time zone is the server's, in UTC.
pub fn moment(value: &Value) -> Option<DateTime<Utc>> {
    let time = date::parse(js::trim(value.as_str()?));
    (!time.is_nan())
        .then(|| DateTime::from_timestamp_millis(time as i64))
        .flatten()
}

/// The day that the value of a Date field names, "2026-09-27"; none for a value that is no date.
pub fn calendar_day(value: &Value) -> Option<String> {
    let day = match day_without_time_zone(js::trim(value.as_str()?)) {
        Some(named) => named,
        None => moment(value)?
            .checked_add_signed(Duration::hours(PICKED_DAY_SHIFT_HOURS))?
            .naive_utc(),
    };
    Some(day.format("%Y-%m-%d").to_string())
}

/// A day, or a time on it, that names no time zone, "2026-09-27" or "2026-09-27T23:30": its day is
/// the one it names, wherever it is read.
fn day_without_time_zone(text: &str) -> Option<NaiveDateTime> {
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(day.and_time(NaiveTime::MIN));
    }
    let text = text.replacen(' ', "T", 1);
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(&text, format).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_moment_is_read_however_it_is_written() {
        for (written, moment_named) in [
            ("2026-10-01T14:30:00.000Z", "2026-10-01T14:30:00+00:00"),
            ("2026-10-01T14:30:00.5Z", "2026-10-01T14:30:00.500+00:00"),
            ("2026-10-01T14:30:00+02:00", "2026-10-01T12:30:00+00:00"),
            // Without seconds, as Python's isoformat(timespec="minutes") writes one.
            ("2026-10-01T14:30Z", "2026-10-01T14:30:00+00:00"),
            ("2026-10-01T14:30+02:00", "2026-10-01T12:30:00+00:00"),
            // An offset without its colon, as Jira's API writes one.
            ("2026-10-01T14:30:00.000+0200", "2026-10-01T12:30:00+00:00"),
            // Without a time zone.
            ("2026-10-01T14:30:00", "2026-10-01T14:30:00+00:00"),
            ("2026-10-01T14:30", "2026-10-01T14:30:00+00:00"),
            ("2026-10-01 14:30:00", "2026-10-01T14:30:00+00:00"),
            ("2026-10-01 14:30", "2026-10-01T14:30:00+00:00"),
            // Of a day, or a month.
            (" 2026-10-01 ", "2026-10-01T00:00:00+00:00"),
            ("2026-10", "2026-10-01T00:00:00+00:00"),
            // Not as ISO 8601 text.
            ("10/01/2026", "2026-10-01T00:00:00+00:00"),
            ("Oct 1, 2026", "2026-10-01T00:00:00+00:00"),
            (
                "Thu, 01 Oct 2026 14:30:00 +0200",
                "2026-10-01T12:30:00+00:00",
            ),
        ] {
            assert_eq!(
                moment(&json!(written)).map(|at| at.to_rfc3339()).as_deref(),
                Some(moment_named),
                "{written:?}"
            );
        }
        for no_date in [
            json!(""),
            json!("  "),
            json!("soon"),
            json!("2026-13-01"),
            json!("2026-10-01T25:00"),
            json!(1_790_865_000_000_i64),
            json!(true),
            json!(["2026-10-01"]),
            json!({ "at": "2026-10-01" }),
            json!(null),
        ] {
            assert_eq!(moment(&no_date), None, "{no_date}");
            assert_eq!(calendar_day(&no_date), None, "{no_date}");
        }
    }

    #[test]
    fn a_date_is_the_day_that_was_picked() {
        for (stored, day) in [
            // Stored as the day, or as its midnight in UTC, by an API client.
            ("2026-09-27", "2026-09-27"),
            (" 2026-09-27 ", "2026-09-27"),
            ("2026-09-27T00:00:00.000Z", "2026-09-27"),
            ("2026-09-27T00:00Z", "2026-09-27"),
            ("09/27/2026", "2026-09-27"),
            ("Sep 27, 2026", "2026-09-27"),
            // A time without a time zone names its day wherever it is read.
            ("2026-09-27T00:00:00", "2026-09-27"),
            ("2026-09-27T23:30", "2026-09-27"),
            ("2026-09-27 23:30", "2026-09-27"),
            ("2026-09-27T00:00:00+02:00", "2026-09-27"),
            ("2026-09-27T00:00:00.000+0200", "2026-09-27"),
            ("2026-09-27T00:00:00-04:00", "2026-09-27"),
            // As the form stores the day picked in Berlin, New York, Kolkata, Auckland in summer
            // and Honolulu.
            ("2026-09-26T22:00:00.000Z", "2026-09-27"),
            ("2026-09-27T04:00:00.000Z", "2026-09-27"),
            ("2026-09-26T18:30:00.000Z", "2026-09-27"),
            ("2026-09-26T11:00:00.000Z", "2026-09-27"),
            ("2026-09-27T10:00:00.000Z", "2026-09-27"),
        ] {
            assert_eq!(
                calendar_day(&json!(stored)).as_deref(),
                Some(day),
                "{stored:?}"
            );
        }
    }
}
