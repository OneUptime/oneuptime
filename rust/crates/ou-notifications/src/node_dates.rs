//! Dates as Node's `OneUptimeDate` writes them in what the server sends, in English: a moment
//! in a person's time zone, or in six when they chose none
//! (`getDateAsFormattedArrayInMultipleTimezones`), and a moment on the server's own clock
//! (`getDateAsLocalFormattedString`).

use chrono::{DateTime, Utc};
use chrono_tz::Tz;

/// The zones Node writes a moment in for somebody who chose none.
pub const DEFAULT_TIMEZONES: [&str; 6] = [
    "UTC",
    "Europe/London",
    "America/New_York",
    "America/Los_Angeles",
    "Asia/Kolkata",
    "Australia/Sydney",
];

/// Whether the clock `value` names is the 12-hour one: `Some(true)` for "12-hour" and the
/// ways people write it ("12", "12h", " 12-HOUR "), `Some(false)` for the 24-hour one, and
/// `None` for anything else, as Node's `toClockFormat` reads it.
pub fn clock_is_twelve_hour(value: &str) -> Option<bool> {
    let text = value.trim();
    let (twelve, rest) = match text.strip_prefix("12") {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix("24")?),
    };
    if rest.is_empty() {
        return Some(twelve);
    }
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('-').unwrap_or(rest).trim_start();
    matches!(
        rest.to_ascii_lowercase().as_str(),
        "h" | "hr" | "hrs" | "hour" | "hours"
    )
    .then_some(twelve)
}

/// Whether what the server sends somebody reads on a 12-hour clock: the clock they chose, or
/// else the 12-hour one, as Node's server writes it (`getPrefers12HourFormatFor`).
pub fn prefers_twelve_hour(clock_format: Option<&str>) -> bool {
    clock_format.and_then(clock_is_twelve_hour).unwrap_or(true)
}

/// A zone's name at `at`, as Node's `getZoneAbbreviation` writes it: its abbreviation ("EST"
/// in winter, "EDT" in summer), or its offset after "GMT" where it has none ("GMT+08").
pub fn zone_abbreviation(zone: Tz, at: DateTime<Utc>) -> String {
    let abbreviation = at.with_timezone(&zone).format("%Z").to_string();
    if abbreviation.starts_with('+') || abbreviation.starts_with('-') {
        format!("GMT{abbreviation}")
    } else {
        abbreviation
    }
}

/// `at` on the wall clock of `zone`: "Nov 5, 2025, 5:14 AM", or "Nov 5, 2025, 05:14" on a
/// 24-hour clock (Node's `getEnglishLongDateFormat`).
fn long_date(at: DateTime<Utc>, zone: Tz, twelve_hour: bool) -> String {
    let local = at.with_timezone(&zone);
    if twelve_hour {
        local.format("%b %-d, %Y, %-I:%M %p").to_string()
    } else {
        local.format("%b %-d, %Y, %H:%M").to_string()
    }
}

/// `at` in each of `timezones`, or in [`DEFAULT_TIMEZONES`] when there are none, each with
/// its zone's name ("Nov 5, 2025, 5:14 AM EST"), as Node's
/// `getDateAsFormattedArrayInMultipleTimezones` writes it. A zone the time zone database does
/// not know is written as UTC.
pub fn dates_in_timezones(at: DateTime<Utc>, timezones: &[&str], twelve_hour: bool) -> Vec<String> {
    let zones: &[&str] = if timezones.is_empty() {
        &DEFAULT_TIMEZONES
    } else {
        timezones
    };
    zones
        .iter()
        .map(|name| {
            let zone: Tz = name.trim().parse().unwrap_or(chrono_tz::UTC);
            format!(
                "{} {}",
                long_date(at, zone, twelve_hour),
                zone_abbreviation(zone, at)
            )
        })
        .collect()
}

/// `at` on the server's clock, as Node's `getDateAsLocalFormattedString` writes it in a job:
/// in UTC, on a 24-hour clock, with the zone's name ("Nov 5, 2025, 05:14 UTC").
pub fn server_date(at: DateTime<Utc>) -> String {
    format!("{} UTC", long_date(at, chrono_tz::UTC, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn a_clock_is_read_as_node_reads_it() {
        for twelve in ["12", "12h", " 12-HOUR ", "12 hours", "12 - hr", "12hrs"] {
            assert_eq!(clock_is_twelve_hour(twelve), Some(true), "{twelve:?}");
        }
        for twenty_four in ["24", "24h", "24 Hour", "24-hour"] {
            assert_eq!(
                clock_is_twelve_hour(twenty_four),
                Some(false),
                "{twenty_four:?}"
            );
        }
        for neither in ["", "12-", "123", "12 minutes", "twelve", "h12"] {
            assert_eq!(clock_is_twelve_hour(neither), None, "{neither:?}");
        }
        assert!(prefers_twelve_hour(None));
        assert!(prefers_twelve_hour(Some("Automatic")));
        assert!(!prefers_twelve_hour(Some("24-hour")));
    }

    #[test]
    fn a_moment_is_written_in_each_zone_as_node_writes_it() {
        let winter = Utc.with_ymd_and_hms(2025, 11, 5, 13, 4, 0).single();
        let summer = Utc.with_ymd_and_hms(2026, 7, 1, 9, 30, 0).single();
        let (Some(winter), Some(summer)) = (winter, summer) else {
            return;
        };
        assert_eq!(
            dates_in_timezones(winter, &[], true),
            vec![
                "Nov 5, 2025, 1:04 PM UTC",
                "Nov 5, 2025, 1:04 PM GMT",
                "Nov 5, 2025, 8:04 AM EST",
                "Nov 5, 2025, 5:04 AM PST",
                "Nov 5, 2025, 6:34 PM IST",
                "Nov 6, 2025, 12:04 AM AEDT",
            ]
        );
        assert_eq!(
            dates_in_timezones(summer, &["America/New_York"], false),
            vec!["Jul 1, 2026, 05:30 EDT"]
        );
        assert_eq!(
            dates_in_timezones(summer, &["Asia/Singapore", "Nowhere/Else"], false),
            vec!["Jul 1, 2026, 17:30 GMT+08", "Jul 1, 2026, 09:30 UTC"]
        );
        assert_eq!(server_date(winter), "Nov 5, 2025, 13:04 UTC");
    }
}
