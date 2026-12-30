//! Dates as Node's `OneUptimeDate` writes them in what the server sends: in English, a moment
//! in a person's time zone, or in six when they chose none
//! (`getDateAsFormattedArrayInMultipleTimezones`), and a moment on the server's own clock
//! (`getDateAsLocalFormattedString`); and in a person's own language, a moment in their time
//! zone and on their clock (`getDateAsFormattedStringInTimezone`).

use chrono::{DateTime, Utc};
use ou_tz::Tz;

use crate::dates::{write_date, write_digits, Clock, DateShape};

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

/// `at` in each of `timezones`, or in [`DEFAULT_TIMEZONES`] when there are none, each with
/// its zone's name ("Nov 5, 2025, 5:14 AM EST"), as Node's
/// `getDateAsFormattedArrayInMultipleTimezones` writes it. A zone the time zone database does
/// not know is written as UTC.
pub fn dates_in_timezones(at: DateTime<Utc>, timezones: &[&str], twelve_hour: bool) -> Vec<String> {
    dates_in_timezones_in_language(at, timezones, twelve_hour, "en")
}

/// [`dates_in_timezones`], in a reader's `language`.
pub fn dates_in_timezones_in_language(
    at: DateTime<Utc>,
    timezones: &[&str],
    twelve_hour: bool,
    language: &str,
) -> Vec<String> {
    let zones: &[&str] = if timezones.is_empty() {
        &DEFAULT_TIMEZONES
    } else {
        timezones
    };
    let shape = DateShape::day_and_time(Clock::twelve_hour(twelve_hour));
    zones
        .iter()
        .map(|zone| date_in_timezone(at, zone, shape, language))
        .collect()
}

/// `at` on the wall clock of `timezone` ("Europe/Berlin"), in the reader's `language`, with the
/// zone's name when it says the time: "4. Dez. 2026, 11:15 CET", as Node's
/// `getDateAsFormattedStringInTimezone` writes it. A zone the time zone database does not know
/// is written as UTC.
pub fn date_in_timezone(
    at: DateTime<Utc>,
    timezone: &str,
    shape: DateShape,
    language: &str,
) -> String {
    let zone: Tz = timezone.trim().parse().unwrap_or(ou_tz::UTC);
    let date = write_date(at.with_timezone(&zone).naive_local(), shape, language);
    if shape.time.is_none() {
        return date;
    }
    let zone = write_digits(&zone_abbreviation(zone, at), language);
    format!("{date} {zone}")
}

/// `at` as whoever a message goes to reads a time: in the `timezone` they chose, or UTC, on the
/// clock they chose, or the 12-hour one, and in `language` ("Dec 23, 2026, 2:14 PM UTC").
pub fn date_for_reader(
    at: DateTime<Utc>,
    timezone: Option<&str>,
    clock_format: Option<&str>,
    language: &str,
) -> String {
    let zone = timezone
        .map(str::trim)
        .filter(|zone| !zone.is_empty())
        .unwrap_or("UTC");
    let clock = Clock::twelve_hour(prefers_twelve_hour(clock_format));
    date_in_timezone(at, zone, DateShape::day_and_time(clock), language)
}

/// `at` on the server's clock, as Node's `getDateAsLocalFormattedString` writes it in a job:
/// in UTC, on a 24-hour clock, with the zone's name ("Nov 5, 2025, 05:14 UTC").
pub fn server_date(at: DateTime<Utc>) -> String {
    let shape = DateShape::day_and_time(Clock::TwentyFourHour);
    date_in_timezone(at, "UTC", shape, "en")
}

/// `at` on the server's clock, as Node's `getDateAsUserFriendlyFormattedString` writes it in a
/// job, in a reader's `language`: in UTC, on a 12-hour clock ("Nov 5, 2025, 5:14 AM UTC").
pub fn friendly_server_date(at: DateTime<Utc>, language: &str) -> String {
    let shape = DateShape::day_and_time(Clock::TwelveHour);
    date_in_timezone(at, "UTC", shape, language)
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
    fn a_moment_is_written_in_its_reader_s_language_zone_and_clock() {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 4, 10, 15, 0)
            .single()
            .unwrap_or_default();
        let twelve = DateShape::day_and_time(Clock::twelve_hour(true));
        let day = DateShape::day_and_time(Clock::twelve_hour(false));
        for (timezone, shape, language, text) in [
            ("UTC", twelve, "en", "Dec 4, 2026, 10:15 AM UTC"),
            ("America/New_York", twelve, "en", "Dec 4, 2026, 5:15 AM EST"),
            ("Asia/Kolkata", day, "en", "Dec 4, 2026, 15:45 IST"),
            ("Nowhere/Else", day, "en", "Dec 4, 2026, 10:15 UTC"),
            ("Europe/Berlin", day, "de", "4. Dez. 2026, 11:15 CET"),
            ("Europe/Paris", day, "fr", "4 déc. 2026, 11:15 CET"),
            ("Asia/Tokyo", twelve, "ja", "2026年12月4日 午後7:15 JST"),
            // A zone with no letters of its own is named by its offset, in the language's digits.
            ("Asia/Singapore", day, "nl", "4 dec 2026, 18:15 GMT+08"),
            ("Asia/Tehran", day, "fa", "۴ دسامبر ۲۰۲۶، ۱۳:۴۵ GMT+۰۳۳۰"),
            ("Europe/Berlin", DateShape::DAY, "de", "4. Dez. 2026"),
        ] {
            assert_eq!(date_in_timezone(at, timezone, shape, language), text);
        }
    }

    #[test]
    fn a_reader_who_chose_nothing_reads_utc_on_a_twelve_hour_clock() {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 23, 14, 14, 0)
            .single()
            .unwrap_or_default();
        for (timezone, clock_format, language, text) in [
            (None, None, "en", "Dec 23, 2026, 2:14 PM UTC"),
            (Some(" "), Some(""), "en", "Dec 23, 2026, 2:14 PM UTC"),
            (None, Some("24-hour"), "en", "Dec 23, 2026, 14:14 UTC"),
            (
                Some("America/New_York"),
                None,
                "en",
                "Dec 23, 2026, 9:14 AM EST",
            ),
            (
                Some("Europe/Berlin"),
                Some("24-hour"),
                "de",
                "23. Dez. 2026, 15:14 CET",
            ),
        ] {
            assert_eq!(date_for_reader(at, timezone, clock_format, language), text);
        }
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
        assert_eq!(
            friendly_server_date(winter, "en"),
            "Nov 5, 2025, 1:04 PM UTC"
        );
        assert_eq!(
            dates_in_timezones_in_language(winter, &["Asia/Tokyo", "UTC"], true, "de"),
            vec!["5. Nov. 2025, 10:04 PM JST", "5. Nov. 2025, 1:04 PM UTC"]
        );
    }
}
