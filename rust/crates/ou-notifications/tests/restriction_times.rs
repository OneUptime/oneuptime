//! Restriction times as a write sends them and as they are read: their type under either
//! spelling (Node's `RestrictionTimes.fromWrittenJSON`), their windows, and whether a
//! moment falls inside them.

use chrono::{DateTime, Utc, Weekday};
use ou_notifications::rules::{
    DailyRestrictionWindow, DayOfWeek, RestrictionTimes, RestrictionType, RuleError,
    WeeklyRestrictionWindow,
};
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
fn restriction_times_must_be_an_object() {
    for written in [json!([]), json!("Daily"), json!(null)] {
        assert_eq!(
            refusal(&written).as_deref(),
            Some("restrictionTimes must be a JSON object")
        );
    }
}

#[test]
fn a_wrapped_restriction_needs_a_value_object() {
    assert_eq!(
        refusal(&json!({ "_type": "RestrictionTimes", "value": "Daily" })).as_deref(),
        Some("restrictionTimes.value must be an object")
    );
}

#[test]
fn a_restriction_must_name_its_type() {
    for written in [
        json!({ "_type": "RestrictionTimes", "value": { "dayRestrictionTimes": null } }),
        json!({ "restrictionType": null, "restictionType": null }),
    ] {
        assert_eq!(
            refusal(&written).as_deref(),
            Some("restrictionTimes.value.restrictionType is missing")
        );
    }
}

#[test]
fn of_two_spellings_the_one_still_naming_the_type_now_is_stale() -> TestResult {
    // A client read Daily under both spellings and changed only the older one.
    let written = json!({
        "restrictionType": "Daily",
        "restictionType": "None",
    });
    let read = RestrictionTimes::from_written_json(&written, Some(RestrictionType::Daily))?;
    assert_eq!(read.restriction_type, RestrictionType::None);
    // With nothing to tell the change from the stale one, it is refused.
    assert!(refusal(&written).is_some_and(|msg| msg.contains("conflicting types")));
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
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
            "startDay": "Monday",
            "endDay": "Friday",
            "startTime": "2026-01-05T09:00:00Z",
        }]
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
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "endDay": "Friday",
                "startTime": "2026-01-05T09:00:00Z",
                "endTime": "2026-01-09T17:00:00Z"
            }]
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
            "startTime": "2026-01-02T18:00:00+00:00",
            "endTime": "2026-01-05T08:00:00+00:00"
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
                    "startTime": "2026-01-05T22:00:00+00:00",
                    "endTime": "2026-01-06T06:00:00+00:00"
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
