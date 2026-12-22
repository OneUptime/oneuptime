//! Restriction times as a write sends them and as they are read: their type under either
//! spelling (Node's `RestrictionTimes.fromWrittenJSON`), their windows, and whether a
//! moment falls inside them.

use chrono::{DateTime, Utc, Weekday};
use ou_notifications::rules::{
    DailyRestrictionWindow, DayOfWeek, RestrictionTimes, RestrictionType, RuleError,
    WeeklyRestrictionWindow,
};
use ou_notifications::tzif::{is_known_iana_timezone, utc_offset_seconds};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(moment: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    moment.parse()
}

fn refusal(written: &Value) -> Option<String> {
    match RestrictionTimes::from_written_json(written, None) {
        Err(RuleError::Validation(msg)) => Some(msg),
        _ => None,
    }
}

/// A Daily restriction whose window opens at `start` and closes at `end`.
fn daily(start: Value, end: Value) -> Value {
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Daily",
            "dayRestrictionTimes": { "startTime": start, "endTime": end }
        }
    })
}

#[test]
fn restriction_times_must_be_wrapped_object() {
    for written in [
        json!([]),
        json!("Daily"),
        json!(null),
        json!({ "restrictionType": "None" }),
        json!({ "_type": "Other", "value": { "restrictionType": "None" } }),
    ] {
        let msg = refusal(&written);
        assert!(
            msg.as_deref().is_some_and(
                |m| m.contains(r#"restrictionTimes must be {"_type": "RestrictionTimes""#)
            ),
            "written={written} msg={msg:?}"
        );
    }
}

#[test]
fn a_wrapped_restriction_needs_a_value_object() {
    let msg = refusal(&json!({ "_type": "RestrictionTimes", "value": "Daily" }));
    assert!(
        msg.as_deref()
            .is_some_and(|m| m.starts_with("restrictionTimes.value must be an object")),
        "msg={msg:?}"
    );
}

#[test]
fn a_restriction_must_name_its_type_and_diagnoses_unread_typo_keys() {
    for written in [
        json!({ "_type": "RestrictionTimes", "value": { "dayRestrictionTimes": null } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": null, "restictionType": null } }),
    ] {
        let msg = refusal(&written);
        assert!(
            msg.as_deref().is_some_and(
                |m| m.starts_with("restrictionTimes.value.restrictionType is missing.")
            ),
            "written={written} msg={msg:?}"
        );
    }

    // Typo key produces Node's unread-key diagnostic naming the unread key.
    let typo = json!({
        "_type": "RestrictionTimes",
        "value": { "restriction_type": "Daily" }
    });
    let msg = refusal(&typo);
    assert!(
        msg.as_deref().is_some_and(|m| {
            m.contains(r#""restriction_type" is not a key OneUptime reads"#)
                && m.contains("restrictionType, dayRestrictionTimes and weeklyRestrictionTimes")
        }),
        "typo msg={msg:?}"
    );

    // Unsupported type value names the refused value.
    let bogus = json!({
        "_type": "RestrictionTimes",
        "value": { "restrictionType": "daily" }
    });
    let bogus_msg = refusal(&bogus);
    assert!(
        bogus_msg.as_deref().is_some_and(|m| {
            m.contains(r#"restrictionTimes.value.restrictionType is "daily""#)
                && m.contains("which is not a restriction type")
        }),
        "bogus msg={bogus_msg:?}"
    );
}

#[test]
fn of_two_spellings_the_one_still_naming_the_type_now_is_stale() -> TestResult {
    // A client read Daily under both spellings and changed only the older one.
    let written = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Daily",
            "restictionType": "None",
        }
    });
    let read = RestrictionTimes::from_written_json(&written, Some(RestrictionType::Daily))?;
    assert_eq!(read.restriction_type, RestrictionType::None);
    // With nothing to tell the change from the stale one, it is refused.
    assert!(refusal(&written).is_some_and(|msg| msg.contains("names two restriction types")));
    Ok(())
}

#[test]
fn a_window_opens_and_closes_at_a_date_and_time() {
    let end = json!("2026-01-05T17:00:00Z");
    for start in [
        // A time of day alone names no day to read it on.
        json!("09:00"),
        json!(900),
        json!({ "value": "2026-01-05T09:00:00Z" }),
        json!({ "_type": "DateTime", "value": 900 }),
        Value::Null,
    ] {
        assert!(
            refusal(&daily(start.clone(), end.clone()))
                .is_some_and(|msg| msg.starts_with("dayRestrictionTimes.startTime must be")),
            "{start}"
        );
    }
}

#[test]
fn a_window_closes_at_a_date_and_time() {
    assert_eq!(
        refusal(&daily(json!("2026-01-05T09:00:00Z"), json!("17:00"))).as_deref(),
        Some("dayRestrictionTimes.endTime must be an ISO-8601 DateTime")
    );
    let weekly = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "endDay": "Friday",
                "startTime": "2026-01-05T09:00:00Z",
            }]
        }
    });
    assert_eq!(
        refusal(&weekly).as_deref(),
        Some("weeklyRestrictionTimes[0].endTime must be an ISO-8601 DateTime or DateTime wrapper")
    );
}

#[test]
fn a_restriction_of_none_is_on_call_around_the_clock() -> TestResult {
    let none = RestrictionTimes::from_written_json(
        &json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "None" } }),
        None,
    )?;
    assert_eq!(none, RestrictionTimes::default());
    assert!(none.is_within(at("2026-01-05T03:00:00Z")?));
    assert!(none.is_within(at("2026-01-10T23:59:59Z")?));
    Ok(())
}

#[test]
fn a_daily_restriction_without_its_window_is_never_within() -> TestResult {
    let windowless = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        ..RestrictionTimes::default()
    };
    assert!(!windowless.is_within(at("2026-01-05T12:00:00Z")?));
    Ok(())
}

#[test]
fn a_daily_window_holds_its_start_and_not_its_end() -> TestResult {
    let hours = RestrictionTimes::from_written_json(
        &daily(
            json!({ "_type": "DateTime", "value": "2026-01-01T09:00:00Z" }),
            json!("2026-01-01T17:00:00Z"),
        ),
        None,
    )?;
    // Only the time of day counts, whatever the day.
    assert!(hours.is_within(at("2026-03-10T09:00:00Z")?));
    assert!(hours.is_within(at("2026-03-10T16:59:59Z")?));
    assert!(!hours.is_within(at("2026-03-10T17:00:00Z")?));
    assert!(!hours.is_within(at("2026-03-10T08:59:59Z")?));
    Ok(())
}

#[test]
fn a_weekly_window_within_one_week() -> TestResult {
    let weekdays = RestrictionTimes::from_written_json(
        &json!({
            "_type": "RestrictionTimes",
            "value": {
                "restrictionType": "Weekly",
                "weeklyRestrictionTimes": [{
                    "startDay": "Monday",
                    "endDay": "Friday",
                    "startTime": "2026-01-05T09:00:00Z",
                    "endTime": "2026-01-09T17:00:00Z"
                }]
            }
        }),
        None,
    )?;
    // 2026-01-07 is a Wednesday, 2026-01-10 a Saturday, 2026-01-04 a Sunday.
    assert!(weekdays.is_within(at("2026-01-07T03:00:00Z")?));
    assert!(weekdays.is_within(at("2026-01-05T09:00:00Z")?));
    assert!(!weekdays.is_within(at("2026-01-09T17:00:00Z")?));
    assert!(!weekdays.is_within(at("2026-01-10T12:00:00Z")?));
    assert!(!weekdays.is_within(at("2026-01-04T12:00:00Z")?));
    Ok(())
}

#[test]
fn days_of_the_week_are_read_as_written_and_counted_from_sunday() {
    let week = [
        ("Sunday", DayOfWeek::Sunday, Weekday::Sun),
        ("Monday", DayOfWeek::Monday, Weekday::Mon),
        ("Tuesday", DayOfWeek::Tuesday, Weekday::Tue),
        ("Wednesday", DayOfWeek::Wednesday, Weekday::Wed),
        ("Thursday", DayOfWeek::Thursday, Weekday::Thu),
        ("Friday", DayOfWeek::Friday, Weekday::Fri),
        ("Saturday", DayOfWeek::Saturday, Weekday::Sat),
    ];
    for (index, (name, day, weekday)) in (0u32..).zip(week) {
        assert_eq!(DayOfWeek::parse_str(name), Some(day));
        assert_eq!(day.index_from_sunday(), index);
        assert_eq!(DayOfWeek::from_chrono(weekday), day);
    }
    assert_eq!(DayOfWeek::parse_str("monday"), None);
    assert_eq!(DayOfWeek::parse_str("Funday"), None);
}

#[test]
fn restriction_types_are_read_as_written() {
    for kind in [
        RestrictionType::None,
        RestrictionType::Daily,
        RestrictionType::Weekly,
    ] {
        assert_eq!(RestrictionType::parse_str(kind.as_str()), Some(kind));
    }
    assert_eq!(RestrictionType::parse_str("daily"), None);
    assert_eq!(RestrictionType::parse_str("Always"), None);
}

#[test]
fn answers_carry_both_spellings_and_storage_the_name_alone() -> TestResult {
    let weekend = RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: vec![WeeklyRestrictionWindow {
            start_day: DayOfWeek::Friday,
            end_day: DayOfWeek::Monday,
            start_time: at("2026-01-02T18:00:00Z")?,
            end_time: at("2026-01-05T08:00:00Z")?,
        }],
    };
    let windows = json!({
        "dayRestrictionTimes": null,
        "weeklyRestrictionTimes": [{
            "startDay": "Friday",
            "endDay": "Monday",
            "startTime": { "_type": "DateTime", "value": "2026-01-02T18:00:00.000Z" },
            "endTime": { "_type": "DateTime", "value": "2026-01-05T08:00:00.000Z" }
        }]
    });

    let mut answer = windows.clone();
    answer["restrictionType"] = json!("Weekly");
    answer["restictionType"] = json!("Weekly");
    assert_eq!(
        weekend.to_api_json(),
        json!({ "_type": "RestrictionTimes", "value": answer })
    );

    let mut stored = windows;
    stored["restrictionType"] = json!("Weekly");
    assert_eq!(
        weekend.to_database_json(),
        json!({ "_type": "RestrictionTimes", "value": stored })
    );
    assert_eq!(
        RestrictionTimes::from_written_json(&weekend.to_database_json(), None)?,
        weekend
    );
    Ok(())
}

#[test]
fn a_daily_restriction_is_stored_with_its_window() -> TestResult {
    let hours = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestrictionWindow {
            start_time: at("2026-01-05T22:00:00Z")?,
            end_time: at("2026-01-06T06:00:00Z")?,
        }),
        weekly_restriction_times: Vec::new(),
    };
    assert_eq!(
        hours.to_database_json(),
        json!({
            "_type": "RestrictionTimes",
            "value": {
                "restrictionType": "Daily",
                "dayRestrictionTimes": {
                    "startTime": { "_type": "DateTime", "value": "2026-01-05T22:00:00.000Z" },
                    "endTime": { "_type": "DateTime", "value": "2026-01-06T06:00:00.000Z" }
                },
                "weeklyRestrictionTimes": []
            }
        })
    );
    assert_eq!(
        RestrictionTimes::from_written_json(&hours.to_database_json(), None)?,
        hours
    );
    Ok(())
}

#[test]
fn start_and_end_time_wrapper_and_legacy_stored_type_inference_match_node() -> TestResult {
    // Written payload with StartAndEndTime + DateTime wrappers.
    let wrapped = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Daily",
            "dayRestrictionTimes": {
                "_type": "StartAndEndTime",
                "value": {
                    "startTime": { "_type": "DateTime", "value": "2026-01-05T09:00:00Z" },
                    "endTime": { "_type": "DateTime", "value": "2026-01-05T17:00:00Z" }
                }
            },
            "weeklyRestrictionTimes": []
        }
    });
    let parsed = RestrictionTimes::from_written_json(&wrapped, None)?;
    assert_eq!(parsed.restriction_type, RestrictionType::Daily);
    assert!(parsed.is_within(at("2026-01-05T12:00:00Z")?));
    assert!(!parsed.is_within(at("2026-01-05T18:00:00Z")?));

    // Stored legacy record missing restrictionType/restictionType -> inferred from windows!
    let legacy_daily = json!({
        "_type": "RestrictionTimes",
        "value": {
            "dayRestrictionTimes": {
                "_type": "StartAndEndTime",
                "value": {
                    "startTime": "2026-01-05T09:00:00Z",
                    "endTime": "2026-01-05T17:00:00Z"
                }
            }
        }
    });
    let inferred_daily = RestrictionTimes::from_stored_json(&legacy_daily)?;
    assert_eq!(inferred_daily.restriction_type, RestrictionType::Daily);
    assert!(inferred_daily.is_within(at("2026-01-05T10:00:00Z")?));

    let legacy_weekly = json!({
        "_type": "RestrictionTimes",
        "value": {
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "endDay": "Friday",
                "startTime": "2026-01-05T09:00:00Z",
                "endTime": "2026-01-09T17:00:00Z"
            }]
        }
    });
    let inferred_weekly = RestrictionTimes::from_stored_json(&legacy_weekly)?;
    assert_eq!(inferred_weekly.restriction_type, RestrictionType::Weekly);

    let legacy_empty = json!({ "_type": "RestrictionTimes", "value": {} });
    let inferred_none = RestrictionTimes::from_stored_json(&legacy_empty)?;
    assert_eq!(inferred_none.restriction_type, RestrictionType::None);
    Ok(())
}

#[test]
fn iana_timezone_and_dst_evaluation_matches_working_hours_on_zone_clock() -> TestResult {
    // 09:00-17:00 America/New_York configured in winter EST (UTC-5): 14:00Z..22:00Z.
    let ny_hours = RestrictionTimes::from_written_json(
        &daily(
            json!({ "_type": "DateTime", "value": "2026-01-05T14:00:00.000Z" }),
            json!({ "_type": "DateTime", "value": "2026-01-05T22:00:00.000Z" }),
        ),
        None,
    )?;

    // Winter EST (UTC-5): 13:59Z = 08:59 EST (out), 14:00Z = 09:00 EST (in), 22:00Z = 17:00 EST (out).
    assert!(!ny_hours.is_within_in_timezone(at("2026-01-15T13:59:59Z")?, Some("America/New_York"))?);
    assert!(ny_hours.is_within_in_timezone(at("2026-01-15T14:00:00Z")?, Some("America/New_York"))?);
    assert!(ny_hours.is_within_in_timezone(at("2026-01-15T21:59:59Z")?, Some("America/New_York"))?);
    assert!(!ny_hours.is_within_in_timezone(at("2026-01-15T22:00:00Z")?, Some("America/New_York"))?);

    // Summer EDT (UTC-4, after spring-forward 2026-03-08): 09:00 EDT is 13:00Z, 17:00 EDT is 21:00Z!
    // Naive UTC evaluation would wrongly reject 13:30Z and wrongly accept 21:30Z.
    assert!(!ny_hours.is_within_in_timezone(at("2026-07-15T12:59:59Z")?, Some("America/New_York"))?);
    assert!(ny_hours.is_within_in_timezone(at("2026-07-15T13:00:00Z")?, Some("America/New_York"))?);
    assert!(ny_hours.is_within_in_timezone(at("2026-07-15T20:59:59Z")?, Some("America/New_York"))?);
    assert!(!ny_hours.is_within_in_timezone(at("2026-07-15T21:00:00Z")?, Some("America/New_York"))?);
    assert!(!ny_hours.is_within_in_timezone(at("2026-07-15T21:30:00Z")?, Some("America/New_York"))?);

    // Spring-forward day (2026-03-08 in America/New_York): 09:00 EDT is 13:00Z.
    assert!(ny_hours.is_within_in_timezone(at("2026-03-08T13:00:00Z")?, Some("America/New_York"))?);
    // Fall-back day (2026-11-01 in America/New_York): back on EST (UTC-5), 09:00 EST is 14:00Z.
    assert!(!ny_hours.is_within_in_timezone(at("2026-11-01T13:30:00Z")?, Some("America/New_York"))?);
    assert!(ny_hours.is_within_in_timezone(at("2026-11-01T14:00:00Z")?, Some("America/New_York"))?);

    // Far-future year (2045) exercises the POSIX TZ footer rule (`EST5EDT,M3.2.0,M11.1.0`).
    assert_eq!(
        utc_offset_seconds("America/New_York", at("2045-07-15T12:00:00Z")?),
        Some(-4 * 3600)
    );
    assert_eq!(
        utc_offset_seconds("America/New_York", at("2045-01-15T12:00:00Z")?),
        Some(-5 * 3600)
    );
    assert!(ny_hours.is_within_in_timezone(at("2045-07-15T13:00:00Z")?, Some("America/New_York"))?);
    assert!(!ny_hours.is_within_in_timezone(at("2045-07-15T21:00:00Z")?, Some("America/New_York"))?);

    // Europe/London (GMT vs BST) and half-hour offset Asia/Kolkata (+05:30) and Southern Hemisphere Australia/Sydney.
    assert_eq!(
        utc_offset_seconds("Europe/London", at("2026-01-15T12:00:00Z")?),
        Some(0)
    );
    assert_eq!(
        utc_offset_seconds("Europe/London", at("2026-07-15T12:00:00Z")?),
        Some(3600)
    );
    assert_eq!(
        utc_offset_seconds("Asia/Kolkata", at("2026-07-15T12:00:00Z")?),
        Some(5 * 3600 + 30 * 60)
    );
    assert_eq!(
        utc_offset_seconds("Australia/Sydney", at("2026-01-15T12:00:00Z")?),
        Some(11 * 3600)
    );
    assert_eq!(
        utc_offset_seconds("Australia/Sydney", at("2026-07-15T12:00:00Z")?),
        Some(10 * 3600)
    );

    // Weekly window in America/New_York across UTC midnight boundary:
    // Friday 18:00 EST (23:00Z) -> Monday 08:00 EST (13:00Z).
    let ny_weekend = RestrictionTimes::from_written_json(
        &json!({
            "_type": "RestrictionTimes",
            "value": {
                "restrictionType": "Weekly",
                "weeklyRestrictionTimes": [{
                    "startDay": "Friday",
                    "endDay": "Monday",
                    "startTime": { "_type": "DateTime", "value": "2026-01-02T23:00:00.000Z" },
                    "endTime": { "_type": "DateTime", "value": "2026-01-05T13:00:00.000Z" }
                }]
            }
        }),
        None,
    )?;
    // Friday 2026-07-03 18:00 EDT = 22:00Z (in summer EDT): inside!
    assert!(
        ny_weekend.is_within_in_timezone(at("2026-07-03T22:00:00Z")?, Some("America/New_York"))?
    );
    // Monday 2026-07-06 08:00 EDT = 12:00Z: outside!
    assert!(
        !ny_weekend.is_within_in_timezone(at("2026-07-06T12:00:00Z")?, Some("America/New_York"))?
    );

    // Unknown or path-traversal timezones are rejected cleanly.
    for bad_tz in ["", "Mars/Olympus", "../../etc/passwd", "/UTC"] {
        assert!(!is_known_iana_timezone(bad_tz), "bad_tz={bad_tz}");
        assert!(ny_hours
            .is_within_in_timezone(at("2026-01-15T15:00:00Z")?, Some(bad_tz))
            .is_err());
    }
    Ok(())
}

/// British Columbia is on UTC-7 all year from 2026-11-01 (tzdata 2026b; #9999, #14528): 09:00 to
/// 17:00 in Vancouver, set in summer, is 16:00 to 00:00 UTC in December too, from the server's
/// own tz database whatever zoneinfo the host has (#14739). Los Angeles is back on UTC-8.
#[test]
fn working_hours_in_british_columbia_keep_utc_minus_7_in_winter() -> TestResult {
    // 09:00 to 17:00 PDT, as set on 2026-07-06.
    let hours = RestrictionTimes::from_written_json(
        &daily(
            json!({ "_type": "DateTime", "value": "2026-07-06T16:00:00.000Z" }),
            json!({ "_type": "DateTime", "value": "2026-07-07T00:00:00.000Z" }),
        ),
        None,
    )?;
    for zone in ["America/Vancouver", "Canada/Pacific"] {
        let within = |instant: &str| -> Result<bool, Box<dyn std::error::Error>> {
            Ok(hours.is_within_in_timezone(at(instant)?, Some(zone))?)
        };
        assert!(!within("2026-12-01T15:59:59Z")?, "{zone}");
        assert!(within("2026-12-01T16:00:00Z")?, "{zone}");
        assert!(within("2026-12-01T23:59:59Z")?, "{zone}");
        assert!(!within("2026-12-02T00:00:00Z")?, "{zone}");
        assert_eq!(
            utc_offset_seconds(zone, at("2026-12-01T12:00:00Z")?),
            Some(-7 * 3600),
            "{zone}"
        );
    }
    let los_angeles = Some("America/Los_Angeles");
    assert!(!hours.is_within_in_timezone(at("2026-12-01T16:30:00Z")?, los_angeles)?);
    assert!(hours.is_within_in_timezone(at("2026-12-01T17:00:00Z")?, los_angeles)?);
    assert!(hours.is_within_in_timezone(at("2026-12-02T00:30:00Z")?, los_angeles)?);
    Ok(())
}

/// Every zone of the server's tz database is one here, as the host has it or not, and a name
/// is read as written ("Z" for UTC aside).
#[test]
fn every_zone_of_the_servers_tz_database_is_known_whatever_the_host_has() {
    for zone in ou_tz::TZ_VARIANTS.iter() {
        assert!(is_known_iana_timezone(zone.name()), "{zone}");
    }
    for known in ["Z", " UTC ", "America/Coyhaique", "Canada/Pacific"] {
        assert!(is_known_iana_timezone(known), "{known:?}");
    }
    for unknown in [
        "Factory",
        "america/new_york",
        "posix/UTC",
        "right/UTC",
        "localtime",
    ] {
        assert!(!is_known_iana_timezone(unknown), "{unknown:?}");
    }
}
