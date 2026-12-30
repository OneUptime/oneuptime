use super::testing::{hours as weekly, stored_time, zone, Problem, Window, OFFICE};
use super::*;
use chrono::{NaiveDateTime, Timelike};
use serde_json::json;

type TestResult = Result<(), Problem>;

/// The moment the clock of `zone` reads `text`, "2026-03-28 22:00".
fn on_the_clock(zone: Tz, text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(zone.moment_of(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M")?))
}

/// Hours of every day.
fn daily(name: &str, opens: &str, closes: &str) -> Result<ServiceHours, Problem> {
    let tz = zone(name)?;
    let hours = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": stored_time(tz, "Monday", opens)?,
                "endTime": stored_time(tz, "Monday", closes)?,
            },
        },
    });
    ServiceHours::read(Some(&hours), Some(name)).ok_or_else(|| "The hours never open.".into())
}

impl ServiceHours {
    fn closed_on(mut self, holidays: &[(&str, &str)]) -> Result<Self, chrono::ParseError> {
        for (first, last) in holidays {
            self.holidays.push((first.parse()?, last.parse()?));
        }
        Ok(self)
    }
}

/// The hours counted between two times on the clock of `hours`' zone.
fn hours_counted(hours: &ServiceHours, from: &str, to: &str) -> Result<f64, chrono::ParseError> {
    let period = (
        on_the_clock(hours.zone, from)?,
        on_the_clock(hours.zone, to)?,
    );
    let counted = CountedTime::in_period(Some(hours), period).of(period);
    Ok(counted.num_seconds() as f64 / 3600.0)
}

#[test]
fn without_service_hours_all_time_counts() -> TestResult {
    let from: DateTime<Utc> = "2026-03-01T00:00:00.123456789Z".parse()?;
    let to: DateTime<Utc> = "2026-03-09T03:04:05.987654321Z".parse()?;
    let counted = CountedTime::in_period(None, (from, to));

    assert_eq!(counted, CountedTime::AROUND_THE_CLOCK);
    assert!(counted.is_around_the_clock());
    // To the nanosecond, and outside the period it was made for as well.
    let before = from - TimeDelta::days(400);
    for stretch in [
        (from, to),
        (before, to),
        (to, to + TimeDelta::nanoseconds(1)),
    ] {
        assert_eq!(
            counted.parts_of(stretch).collect::<Vec<Period>>(),
            [stretch]
        );
        assert_eq!(counted.of(stretch), stretch.1 - stretch.0);
    }
    assert_eq!(counted.of((from, from)), TimeDelta::zero());
    assert!(counted.holds(before));
    assert_eq!(counted.counted_until(to), Some(to));
    let hour = TimeDelta::hours(1);
    assert_eq!(counted.back_from(to, hour), Some(to - hour));
    Ok(())
}

#[test]
fn hours_that_are_not_set_or_never_open_are_around_the_clock() {
    let never_open = json!({
        "_type": "RestrictionTimes",
        "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [] },
    });
    let none = json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "None" } });
    for hours in [None, Some(&Value::Null), Some(&none), Some(&never_open)] {
        assert_eq!(
            ServiceHours::read(hours, Some("Europe/London")),
            None,
            "{hours:?}"
        );
    }
}

/// Who shows a number says which hours it is measured over, and never whose holidays.
#[test]
fn what_is_told_of_the_hours_is_what_they_are() -> TestResult {
    let hours = weekly("Europe/London", &OFFICE)?;
    let stored = super::testing::stored("Europe/London", &OFFICE)?;
    let told = json!({ "serviceHours": stored, "serviceHoursTimezone": "Europe/London" });
    assert_eq!(Value::Object(hours.told()), told);
    let hours = hours.closed_on(&[("2026-12-25", "2026-12-26")])?;
    let mut except_holidays = told.clone();
    except_holidays["serviceHoursExceptHolidays"] = json!(true);
    assert_eq!(Value::Object(hours.told()), except_holidays);

    let timezone_of = |record: Value| record.as_object().and_then(ServiceHours::timezone_of);
    assert_eq!(timezone_of(told), Some("Europe/London"));
    for around_the_clock in [
        json!({}),
        json!({ "serviceHours": null, "serviceHoursTimezone": "Europe/London" }),
        json!({ "serviceHours": stored, "serviceHoursTimezone": null }),
        json!({ "serviceHours": stored, "serviceHoursTimezone": "Mars/Base" }),
    ] {
        assert_eq!(
            timezone_of(around_the_clock.clone()),
            None,
            "{around_the_clock}"
        );
    }
    Ok(())
}

/// The hours of the shops of #1599: Monday to Saturday 08:00 to 20:00, Sunday 09:00 to 19:00.
#[test]
fn a_week_of_a_shop_counts_its_opening_hours() -> TestResult {
    let six_days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let mut windows: Vec<Window<'_>> = six_days
        .iter()
        .map(|day| (*day, "08:00", *day, "20:00"))
        .collect();
    windows.push(("Sunday", "09:00", "Sunday", "19:00"));
    let shop = weekly("America/Detroit", &windows)?;

    for (from, to, hours) in [
        ("2026-06-01 00:00", "2026-06-08 00:00", 82.0),
        // Monday, before it opens, while it is open, and after it closed.
        ("2026-06-01 00:00", "2026-06-01 08:00", 0.0),
        ("2026-06-01 07:30", "2026-06-01 08:15", 0.25),
        ("2026-06-01 10:00", "2026-06-01 11:30", 1.5),
        ("2026-06-01 19:00", "2026-06-02 09:00", 2.0),
        ("2026-06-01 20:00", "2026-06-02 08:00", 0.0),
        // Sunday.
        ("2026-06-07 00:00", "2026-06-08 00:00", 10.0),
        // June: 26 days of Monday to Saturday and four Sundays.
        ("2026-06-01 00:00", "2026-07-01 00:00", 26.0 * 12.0 + 40.0),
    ] {
        assert_eq!(hours_counted(&shop, from, to)?, hours, "{from} to {to}");
    }

    // An outage from Monday evening to Tuesday morning costs what of it customers met.
    let at = |text: &str| on_the_clock(shop.zone, text);
    let week = (at("2026-06-01 00:00")?, at("2026-06-08 00:00")?);
    let counted = CountedTime::in_period(Some(&shop), week);
    let outage = (at("2026-06-01 19:30")?, at("2026-06-02 08:20")?);
    assert_eq!(
        counted.parts_of(outage).collect::<Vec<Period>>(),
        [
            (outage.0, at("2026-06-01 20:00")?),
            (at("2026-06-02 08:00")?, outage.1),
        ]
    );
    assert_eq!(counted.of(outage), TimeDelta::minutes(50));
    Ok(())
}

#[test]
fn a_holiday_is_closed_from_midnight_to_midnight() -> TestResult {
    let office = weekly("Europe/London", &OFFICE)?
        .closed_on(&[("2026-12-24", "2026-12-28"), ("2026-12-25", "2026-12-25")])?;
    // Thursday 24 to Monday 28 December are closed: Monday to Wednesday are left of the week.
    assert_eq!(
        hours_counted(&office, "2026-12-21 00:00", "2026-12-28 00:00")?,
        24.0
    );
    assert_eq!(
        hours_counted(&office, "2026-12-24 00:00", "2026-12-29 00:00")?,
        0.0
    );
    assert_eq!(
        hours_counted(&office, "2026-12-29 00:00", "2026-12-30 00:00")?,
        8.0
    );

    // A night shift stops at the midnight its holiday begins, and goes on at the one it ends.
    let nights =
        daily("Europe/London", "22:00", "06:00")?.closed_on(&[("2026-05-02", "2026-05-02")])?;
    assert_eq!(
        hours_counted(&nights, "2026-05-01 12:00", "2026-05-02 12:00")?,
        2.0
    );
    assert_eq!(
        hours_counted(&nights, "2026-05-02 00:00", "2026-05-03 00:00")?,
        0.0
    );
    assert_eq!(
        hours_counted(&nights, "2026-05-02 12:00", "2026-05-03 12:00")?,
        6.0
    );
    Ok(())
}

#[test]
fn a_night_the_clocks_change_in_is_an_hour_shorter_or_longer() -> TestResult {
    let nights = daily("Europe/Berlin", "22:00", "06:00")?;
    for (from, to, hours) in [
        ("2026-03-28 12:00", "2026-03-29 12:00", 7.0),
        ("2026-03-29 12:00", "2026-03-30 12:00", 8.0),
        ("2026-10-24 12:00", "2026-10-25 12:00", 9.0),
    ] {
        assert_eq!(hours_counted(&nights, from, to)?, hours, "{from}");
    }
    // Opening hours by day keep their time on the clock.
    let shop = daily("Europe/Berlin", "08:00", "20:00")?;
    for (day, opens) in [
        ("2026-03-28", "2026-03-28T07:00:00Z"),
        ("2026-03-29", "2026-03-29T06:00:00Z"),
        ("2026-10-24", "2026-10-24T06:00:00Z"),
        ("2026-10-25", "2026-10-25T07:00:00Z"),
    ] {
        let midnight = on_the_clock(shop.zone, &format!("{day} 00:00"))?;
        let counted =
            CountedTime::in_period(Some(&shop), (midnight, midnight + TimeDelta::hours(23)));
        let opens: DateTime<Utc> = opens.parse()?;
        let stretch = (opens, opens + TimeDelta::hours(12));
        assert_eq!(counted.stretches(), [stretch], "{day}");
    }
    Ok(())
}

/// A time that the clock skips is moved on by what it skips, and of one it reads twice the first
/// is meant, as for the working hours of an on-call rule.
#[test]
fn a_window_in_the_hour_the_clocks_change() -> TestResult {
    for (opens, closes, spring, autumn) in [
        ("02:00", "03:00", 0.0, 2.0),
        ("01:00", "02:00", 1.0, 1.0),
        ("03:00", "04:00", 1.0, 1.0),
        ("01:30", "02:30", 1.0, 1.0),
    ] {
        let hours = daily("Europe/Berlin", opens, closes)?;
        for (day, counted) in [("2026-03-29", spring), ("2026-10-25", autumn)] {
            let (from, to) = (format!("{day} 00:00"), format!("{day} 12:00"));
            assert_eq!(
                hours_counted(&hours, &from, &to)?,
                counted,
                "{opens} on {day}"
            );
        }
    }
    Ok(())
}

#[test]
fn windows_that_touch_overlap_or_wrap_the_week_count_once() -> TestResult {
    // Around the clock from Monday to Friday, written as five whole days, is one stretch.
    let whole_days = weekly(
        "Asia/Kathmandu",
        &[
            ("Monday", "00:00", "Tuesday", "00:00"),
            ("Tuesday", "00:00", "Wednesday", "00:00"),
            ("Wednesday", "00:00", "Thursday", "00:00"),
            ("Thursday", "00:00", "Friday", "00:00"),
            ("Friday", "00:00", "Saturday", "00:00"),
        ],
    )?;
    let week = (
        on_the_clock(whole_days.zone, "2026-06-01 00:00")?,
        on_the_clock(whole_days.zone, "2026-06-08 00:00")?,
    );
    let counted = CountedTime::in_period(Some(&whole_days), week);
    let saturday = on_the_clock(whole_days.zone, "2026-06-06 00:00")?;
    assert_eq!(counted.stretches(), [(week.0, saturday)]);

    let overlapping = weekly(
        "UTC",
        &[
            ("Monday", "08:00", "Monday", "14:00"),
            ("Monday", "12:00", "Monday", "18:00"),
            ("Monday", "13:00", "Monday", "13:30"),
        ],
    )?;
    assert_eq!(
        hours_counted(&overlapping, "2026-06-01 00:00", "2026-06-08 00:00")?,
        10.0
    );

    // From Sunday night into Monday, and nearly a whole week.
    let wraps = weekly("UTC", &[("Sunday", "22:00", "Monday", "06:00")])?;
    assert_eq!(
        hours_counted(&wraps, "2026-06-01 03:00", "2026-06-01 12:00")?,
        3.0
    );
    assert_eq!(
        hours_counted(&wraps, "2026-06-01 00:00", "2026-06-15 00:00")?,
        16.0
    );
    let nearly_all = weekly("UTC", &[("Tuesday", "00:00", "Monday", "23:00")])?;
    assert_eq!(
        hours_counted(&nearly_all, "2026-06-01 00:00", "2026-06-08 00:00")?,
        167.0
    );
    Ok(())
}

#[test]
fn a_period_without_service_hours_counts_for_nothing() -> TestResult {
    let office = weekly("Europe/London", &OFFICE)?;
    let weekend = (
        on_the_clock(office.zone, "2026-06-06 00:00")?,
        on_the_clock(office.zone, "2026-06-08 00:00")?,
    );
    let counted = CountedTime::in_period(Some(&office), weekend);

    assert!(!counted.is_around_the_clock());
    assert_eq!(counted.stretches(), []);
    assert_eq!(counted.of(weekend), TimeDelta::zero());
    assert!(!counted.holds(weekend.0 + TimeDelta::hours(12)));
    assert_eq!(counted.counted_until(weekend.1), None);
    assert_eq!(counted.back_from(weekend.1, TimeDelta::minutes(5)), None);
    // Nothing lies outside the period it was made for.
    assert_eq!(
        counted.of((weekend.0 - TimeDelta::days(7), weekend.1)),
        TimeDelta::zero()
    );
    // And an empty or inverted period is none.
    let empty = CountedTime::in_period(Some(&office), (weekend.1, weekend.0));
    assert_eq!(empty.stretches(), []);
    Ok(())
}

/// While the service is closed its clock stands still: at the end of its last hours.
#[test]
fn time_goes_back_over_the_hours_the_service_was_closed() -> TestResult {
    let office = weekly("Europe/London", &OFFICE)?;
    let at = |text: &str| on_the_clock(office.zone, text);
    let counted = CountedTime::in_period(
        Some(&office),
        (at("2026-06-01 00:00")?, at("2026-06-15 00:00")?),
    );

    for (now, until) in [
        ("2026-06-05 16:59", "2026-06-05 16:59"),
        ("2026-06-05 17:00", "2026-06-05 17:00"),
        ("2026-06-05 23:00", "2026-06-05 17:00"),
        ("2026-06-07 12:00", "2026-06-05 17:00"),
        // Nothing counted yet at the moment it opens.
        ("2026-06-08 09:00", "2026-06-05 17:00"),
        ("2026-06-08 09:01", "2026-06-08 09:01"),
    ] {
        assert_eq!(counted.counted_until(at(now)?), Some(at(until)?), "{now}");
    }
    assert_eq!(counted.counted_until(at("2026-06-01 08:59")?), None);

    for (end, minutes, start) in [
        ("2026-06-08 09:05", 5, "2026-06-08 09:00"),
        ("2026-06-08 09:05", 6, "2026-06-05 16:59"),
        ("2026-06-08 09:05", 60, "2026-06-05 16:05"),
        ("2026-06-07 12:00", 60, "2026-06-05 16:00"),
        ("2026-06-08 17:00", 2 * 8 * 60, "2026-06-05 09:00"),
        ("2026-06-08 17:00", 2 * 8 * 60 + 1, "2026-06-04 16:59"),
        ("2026-06-05 17:00", 5 * 8 * 60, "2026-06-01 09:00"),
    ] {
        let (length, until) = (TimeDelta::minutes(minutes), at(end)?);
        let from = counted.back_from(until, length);
        assert_eq!(from, Some(at(start)?), "{minutes} minutes before {end}");
        assert_eq!(from.map(|from| counted.of((from, until))), Some(length));
    }
    // There are no more of them in the period.
    let more = TimeDelta::minutes(5 * 8 * 60 + 1);
    assert_eq!(counted.back_from(at("2026-06-05 17:00")?, more), None);

    assert!(counted.holds(at("2026-06-05 09:00")?));
    assert!(counted.holds(at("2026-06-05 16:59")?));
    assert!(!counted.holds(at("2026-06-05 17:00")?));
    assert!(!counted.holds(at("2026-06-06 12:00")?));
    Ok(())
}

/// Every minute of the weeks around each change of the clocks counts when the clock of the zone
/// reads a time in a window on a day that is no holiday, and only then.
#[test]
fn a_minute_counts_when_the_clock_says_so() -> TestResult {
    let split_day = weekly(
        "Europe/London",
        &[
            ("Monday", "08:00", "Monday", "12:00"),
            ("Monday", "13:30", "Monday", "19:45"),
            ("Friday", "20:00", "Saturday", "00:00"),
            ("Saturday", "18:00", "Monday", "05:00"),
        ],
    )?;
    for name in [
        "UTC",
        "Europe/London",
        "America/New_York",
        // Half an hour, midnight, and a month of the winter's time.
        "Australia/Lord_Howe",
        "Africa/Cairo",
        "Africa/Casablanca",
        "Asia/Kathmandu",
    ] {
        let tz = zone(name)?;
        let mut on_this_clock = split_day.clone();
        on_this_clock.zone = tz;
        let schedules = [
            weekly(name, &OFFICE)?,
            daily(name, "22:00", "06:00")?,
            on_this_clock,
        ];
        let start_of_year: DateTime<Utc> = "2026-01-01T00:00:00Z".parse()?;
        let first = tz.change_after(start_of_year).unwrap_or(start_of_year);
        let second = tz
            .change_after(first)
            .unwrap_or(first + TimeDelta::days(180));
        for change in [first, second] {
            let period = (change - TimeDelta::days(8), change + TimeDelta::days(8));
            let day = change.with_timezone(&tz).date_naive();
            for hours in &schedules {
                let mut hours = hours.clone();
                hours.holidays = vec![
                    (day, day),
                    (day + TimeDelta::days(3), day + TimeDelta::days(4)),
                ];
                let counted = CountedTime::in_period(Some(&hours), period);
                let mut minute = period.0;
                let mut minutes = 0;
                while minute < period.1 {
                    let is_open = clock_reads_open(&hours, minute);
                    assert_eq!(counted.holds(minute), is_open, "{name} at {minute}");
                    minutes += i64::from(is_open);
                    minute += TimeDelta::minutes(1);
                    if minute.minute() == 0 {
                        let so_far = counted.of((period.0, minute));
                        assert_eq!(so_far.num_minutes(), minutes, "{name} until {minute}");
                    }
                }
                assert!(minutes > 0, "{name} is never open");
            }
        }
    }
    Ok(())
}

/// Whether the clock reads a time in one of the windows, on a day that is no holiday.
fn clock_reads_open(hours: &ServiceHours, at: DateTime<Utc>) -> bool {
    let local = at.with_timezone(&hours.zone);
    let today = local.date_naive();
    let minute = i64::from(local.weekday().num_days_from_monday()) * MINUTES_IN_A_DAY
        + i64::from(local.num_seconds_from_midnight() / 60);
    let is_holiday = |(first, last): &(NaiveDate, NaiveDate)| (*first..=*last).contains(&today);
    !hours.holidays.iter().any(is_holiday)
        && hours.windows.iter().any(|window| {
            let since_it_opened =
                (minute - window.opens.num_minutes()).rem_euclid(MINUTES_IN_A_WEEK);
            since_it_opened < window.lasts.num_minutes()
        })
}
