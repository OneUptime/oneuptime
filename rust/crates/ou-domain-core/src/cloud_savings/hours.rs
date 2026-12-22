//! When an off-hours schedule's resources run (Node's `Types/Cloud/CloudOffHours.ts`).
//!
//! A schedule (`CloudOffHoursSchedule`) says the days its resources run and the hours on
//! them, "Monday to Friday, 08:00 to 19:00", in a time zone. Inside those hours its
//! resources run; outside them they are stopped. The hours are read on the zone's own
//! clock, never by adding minutes, so 08:00 is 08:00 on the morning after the clocks change
//! too. Hours that end before they start run overnight: a night shift's 20:00 to 06:00
//! belongs to the day it starts on.

use chrono::{DateTime, Datelike, Days, LocalResult, NaiveDate, TimeZone, Timelike, Utc};
use ou_tz::{Tz, TZ_VARIANTS};
use serde_json::Value;

/// The zone a schedule's hours are read in when it names none.
pub const DEFAULT_TIMEZONE: &str = "UTC";

/// The days resources run on when a schedule names none: Monday to Friday (`0` is Sunday).
pub const DEFAULT_WORKING_DAYS: [u32; 5] = [1, 2, 3, 4, 5];

/// A schedule's hours, as its row holds them.
#[derive(Debug, Clone, Copy)]
pub struct OffHours<'a> {
    /// The IANA zone the hours are read in.
    pub timezone: &'a str,
    /// The days resources run (`["Monday", ...]`), or nothing for the default.
    pub working_days: Option<&'a Value>,
    /// When resources start, `HH:MM` on a 24-hour clock.
    pub start_time: &'a str,
    /// When resources stop, `HH:MM` on a 24-hour clock.
    pub stop_time: &'a str,
}

/// `"08:00"` as minutes after midnight, or `None` when it is not one (Node's
/// `readCloudOffHoursClock`: `^([01]\d|2[0-3]):([0-5]\d)$` after trimming).
pub fn read_clock(value: &str) -> Option<u32> {
    let bytes = value.trim().as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    let digit = |b: u8| -> Option<u32> { b.is_ascii_digit().then(|| u32::from(b - b'0')) };
    let hours = digit(bytes[0])? * 10 + digit(bytes[1])?;
    let minutes = digit(bytes[3])? * 10 + digit(bytes[4])?;
    (hours <= 23 && minutes <= 59).then_some(hours * 60 + minutes)
}

/// A day's number as Node's `DayOfWeekUtil` gives it: `0` for Sunday to `6` for Saturday.
pub fn day_number(name: &str) -> Option<u32> {
    match name {
        "Sunday" => Some(0),
        "Monday" => Some(1),
        "Tuesday" => Some(2),
        "Wednesday" => Some(3),
        "Thursday" => Some(4),
        "Friday" => Some(5),
        "Saturday" => Some(6),
        _ => None,
    }
}

/// The days a schedule's resources run on: the ones it names, else Monday to Friday.
pub fn read_days(value: Option<&Value>) -> Vec<u32> {
    let days: Vec<u32> = value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter_map(day_number)
                .collect()
        })
        .unwrap_or_default();
    if days.is_empty() {
        DEFAULT_WORKING_DAYS.to_vec()
    } else {
        days
    }
}

/// The zone a schedule names, as moment-timezone knows it (case aside), or `None`.
pub fn read_timezone(value: &str) -> Option<Tz> {
    let name = value.trim();
    if name.is_empty() {
        return None;
    }
    name.parse::<Tz>().ok().or_else(|| {
        TZ_VARIANTS
            .iter()
            .copied()
            .find(|tz| tz.name().eq_ignore_ascii_case(name))
    })
}

/// The hours as the clock reads them: start, stop and zone, or `None` for hours that do
/// not read (they run all the time: a schedule never stops on a typo).
fn read_hours(hours: &OffHours<'_>) -> Option<(u32, u32, Tz)> {
    let start = read_clock(hours.start_time)?;
    let stop = read_clock(hours.stop_time)?;
    if start == stop {
        return None;
    }
    Some((start, stop, read_timezone(hours.timezone)?))
}

/// Whether resources run at `now`: inside the hours of a working day, on the zone's clock.
/// A window that runs overnight belongs to the day it starts, so 02:00 on a Saturday is
/// inside Friday's 20:00 to 06:00.
pub fn is_within_working_hours(hours: &OffHours<'_>, now: DateTime<Utc>) -> bool {
    let Some((start, stop, tz)) = read_hours(hours) else {
        return true;
    };
    let clock = now.with_timezone(&tz);
    let minute = clock.hour() * 60 + clock.minute();
    let days = read_days(hours.working_days);
    let today = clock.weekday().num_days_from_sunday();
    let yesterday = (today + 6) % 7;

    if start < stop {
        return days.contains(&today) && minute >= start && minute < stop;
    }
    (days.contains(&today) && minute >= start) || (days.contains(&yesterday) && minute < stop)
}

/// `date` at `minute_of_day` on the zone's clock, as moment-timezone builds it: the earlier
/// of two moments when the clocks go back, and the moment after the gap when they go
/// forward.
fn local_moment(tz: Tz, date: NaiveDate, minute_of_day: u32) -> Option<DateTime<Utc>> {
    let (hour, minute) = (minute_of_day / 60, minute_of_day % 60);
    match tz.with_ymd_and_hms(date.year(), date.month(), date.day(), hour, minute, 0) {
        LocalResult::Single(at) => Some(at.with_timezone(&Utc)),
        LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc)),
        LocalResult::None => {
            // In the gap the clocks skip: an hour later is the first moment that exists.
            let later = minute_of_day + 60;
            if later >= 24 * 60 {
                return None;
            }
            tz.with_ymd_and_hms(
                date.year(),
                date.month(),
                date.day(),
                later / 60,
                later % 60,
                0,
            )
            .earliest()
            .map(|at| at.with_timezone(&Utc))
        }
    }
}

/// When the resources next change from `now`, and whether they run after it: the next stop
/// while they run, the next start while they are stopped. A change can only come at a start
/// or a stop time, so those of the next eight days are tried in order, each on the zone's
/// clock. `None` for hours that never change.
pub fn next_change(hours: &OffHours<'_>, now: DateTime<Utc>) -> Option<(DateTime<Utc>, bool)> {
    let (start, stop, tz) = read_hours(hours)?;
    let running = is_within_working_hours(hours, now);
    let today = now.with_timezone(&tz).date_naive();
    let mut candidates: Vec<DateTime<Utc>> = Vec::new();
    for day in 0..=8u64 {
        let Some(date) = today.checked_add_days(Days::new(day)) else {
            continue;
        };
        for minute_of_day in [start, stop] {
            if let Some(at) = local_moment(tz, date, minute_of_day) {
                if at > now {
                    candidates.push(at);
                }
            }
        }
    }
    candidates.sort();
    candidates
        .into_iter()
        .find(|at| is_within_working_hours(hours, *at) != running)
        .map(|at| (at, !running))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn clock_reads_only_24_hour_times() {
        assert_eq!(read_clock("08:00"), Some(480));
        assert_eq!(read_clock(" 23:59 "), Some(1439));
        assert_eq!(read_clock("24:00"), None);
        assert_eq!(read_clock("8:00"), None);
        assert_eq!(read_clock("08:60"), None);
        assert_eq!(read_clock(""), None);
    }

    #[test]
    fn days_default_to_the_working_week() {
        assert_eq!(read_days(None), vec![1, 2, 3, 4, 5]);
        assert_eq!(read_days(Some(&json!(["Saturday", "nope"]))), vec![6]);
        assert_eq!(read_days(Some(&json!([]))), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn hours_are_read_on_the_zone_clock() {
        let days = json!(["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"]);
        let hours = OffHours {
            timezone: "Europe/Berlin",
            working_days: Some(&days),
            start_time: "08:00",
            stop_time: "19:00",
        };
        // Wednesday 2026-12-16 07:30 UTC is 08:30 in Berlin.
        assert!(is_within_working_hours(&hours, utc("2026-12-16T07:30:00Z")));
        // 18:30 UTC is 19:30 in Berlin: stopped.
        assert!(!is_within_working_hours(
            &hours,
            utc("2026-12-16T18:30:00Z")
        ));
        // Saturday: stopped all day.
        assert!(!is_within_working_hours(
            &hours,
            utc("2026-12-19T10:00:00Z")
        ));
    }

    #[test]
    fn overnight_hours_belong_to_the_day_they_start() {
        let days = json!(["Friday"]);
        let hours = OffHours {
            timezone: "UTC",
            working_days: Some(&days),
            start_time: "20:00",
            stop_time: "06:00",
        };
        // Saturday 02:00 is inside Friday's night.
        assert!(is_within_working_hours(&hours, utc("2026-12-19T02:00:00Z")));
        assert!(!is_within_working_hours(
            &hours,
            utc("2026-12-19T07:00:00Z")
        ));
        assert!(!is_within_working_hours(
            &hours,
            utc("2026-12-18T19:00:00Z")
        ));
    }

    #[test]
    fn hours_that_do_not_read_run_all_the_time() {
        let hours = OffHours {
            timezone: "Not/AZone",
            working_days: None,
            start_time: "08:00",
            stop_time: "19:00",
        };
        assert!(is_within_working_hours(&hours, utc("2026-12-19T23:00:00Z")));
        assert!(next_change(&hours, utc("2026-12-19T23:00:00Z")).is_none());
        let same = OffHours {
            timezone: "UTC",
            working_days: None,
            start_time: "08:00",
            stop_time: "08:00",
        };
        assert!(is_within_working_hours(&same, utc("2026-12-19T23:00:00Z")));
    }

    #[test]
    fn timezone_is_matched_without_case() {
        assert_eq!(
            read_timezone("europe/berlin").map(Tz::name),
            Some("Europe/Berlin")
        );
        assert_eq!(read_timezone(" UTC "), Some(ou_tz::UTC));
        assert_eq!(read_timezone("Mars/Base"), None);
    }

    #[test]
    fn next_change_is_the_next_stop_or_start() {
        let hours = OffHours {
            timezone: "UTC",
            working_days: None,
            start_time: "08:00",
            stop_time: "19:00",
        };
        // Wednesday 10:00: running, next stop at 19:00.
        assert_eq!(
            next_change(&hours, utc("2026-12-16T10:00:00Z")),
            Some((utc("2026-12-16T19:00:00Z"), false))
        );
        // Friday 20:00: stopped, next start Monday 08:00.
        assert_eq!(
            next_change(&hours, utc("2026-12-18T20:00:00Z")),
            Some((utc("2026-12-21T08:00:00Z"), true))
        );
    }

    #[test]
    fn next_change_keeps_local_time_across_a_clock_change() {
        let days = json!([
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday"
        ]);
        let hours = OffHours {
            timezone: "Europe/Berlin",
            working_days: Some(&days),
            start_time: "08:00",
            stop_time: "19:00",
        };
        // Saturday 2026-10-24 20:00 Berlin (18:00 UTC, summer time); clocks go back that
        // night, so Sunday 08:00 Berlin is 07:00 UTC.
        assert_eq!(
            next_change(&hours, utc("2026-10-24T18:00:00Z")),
            Some((utc("2026-10-25T07:00:00Z"), true))
        );
    }

    #[test]
    fn local_moment_handles_dst_spring_forward_gap_and_fall_back_ambiguity(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ny = read_timezone("America/New_York").ok_or("ny tz")?;
        // 2026-03-08 02:30 does not exist in America/New_York -> advances an hour to 03:30 EDT (07:30Z)
        let spring_date = NaiveDate::from_ymd_opt(2026, 3, 8).ok_or("spring date")?;
        assert_eq!(
            local_moment(ny, spring_date, 2 * 60 + 30),
            Some(utc("2026-03-08T07:30:00Z"))
        );
        // 2026-11-01 01:30 happens twice in America/New_York -> picks earlier (05:30Z EDT)
        let fall_date = NaiveDate::from_ymd_opt(2026, 11, 1).ok_or("fall date")?;
        assert_eq!(
            local_moment(ny, fall_date, 60 + 30),
            Some(utc("2026-11-01T05:30:00Z"))
        );
        // next_change across spring-forward gap with start_time 02:30
        let days = json!([
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday"
        ]);
        let gap_hours = OffHours {
            timezone: "America/New_York",
            working_days: Some(&days),
            start_time: "02:30",
            stop_time: "18:00",
        };
        assert_eq!(
            next_change(&gap_hours, utc("2026-03-08T05:00:00Z")),
            Some((utc("2026-03-08T07:30:00Z"), true))
        );
        Ok(())
    }
}
