//! What is expected here is what Node's own `RestrictionTimes` and `WeeklyWindowDays` answered,
//! run with these values.

use super::*;

const NEW_YORK: &str = "America/New_York";

fn at(text: &str) -> Value {
    json!({"_type": "DateTime", "value": text})
}

fn window(start_day: &str, start: &str, end_day: &str, end: &str) -> Value {
    json!({"startDay": start_day, "startTime": at(start), "endDay": end_day, "endTime": at(end)})
}

fn restriction(value: Value) -> Value {
    json!({"_type": "RestrictionTimes", "value": value})
}

fn weekly(windows: &[Value]) -> Value {
    restriction(json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": windows}))
}

/// The restriction as a layer's write of it is stored, or the sentence it is refused with.
fn written(
    json: &Value,
    timezone: Option<&str>,
    held_before: &[Value],
) -> Result<Vec<Value>, String> {
    RestrictionTimes::read_written(json, None)
        .and_then(|read| {
            hold_windows_to_their_days(
                &read,
                &WrittenWindowsCheck::of_a_layer(timezone, held_before),
            )
        })
        .map(|held| held.weekly)
        .map_err(refusal)
}

fn refusal(err: DbError) -> String {
    match err {
        DbError::BadData(sentence) => sentence,
        other => format!("{other:?}"),
    }
}

fn read_written(value: Value, current: Option<RestrictionType>) -> Result<Value, String> {
    RestrictionTimes::read_written(&value, current)
        .map(|read| read.to_json()["value"].clone())
        .map_err(refusal)
}

/// Friday 20:00 to Monday 08:00, over the end of the week, and a Sunday 23:30 that is a Monday
/// in UTC: each is on the day its time is at in the schedule's zone.
#[test]
fn a_window_is_on_the_days_its_times_are_at_in_the_schedules_zone() {
    let over_the_weekend = window(
        "Friday",
        "2026-01-10T01:00:00Z",
        "Monday",
        "2026-01-12T13:00:00Z",
    );
    assert_eq!(
        written(
            &weekly(std::slice::from_ref(&over_the_weekend)),
            Some(NEW_YORK),
            &[]
        ),
        Ok(vec![over_the_weekend])
    );
    let from_sunday = window(
        "Sunday",
        "2026-01-05T04:30:00Z",
        "Monday",
        "2026-01-05T13:00:00Z",
    );
    assert_eq!(
        written(
            &weekly(std::slice::from_ref(&from_sunday)),
            Some(NEW_YORK),
            &[]
        ),
        Ok(vec![from_sunday])
    );
    let from_monday = window(
        "Monday",
        "2026-01-05T04:30:00Z",
        "Monday",
        "2026-01-05T13:00:00Z",
    );
    assert_eq!(
        written(&weekly(&[from_monday]), Some(NEW_YORK), &[]),
        Err("restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-05T04:30:00.000Z, a Sunday in America/New_York, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-06T04:30:00.000Z, or set its startDay to Sunday.".to_string())
    );
    let to_tuesday = window(
        "Sunday",
        "2026-01-05T04:30:00Z",
        "Tuesday",
        "2026-01-05T13:00:00Z",
    );
    assert_eq!(
        written(&weekly(&[to_tuesday]), Some(NEW_YORK), &[]),
        Err("restrictionTimes.value.weeklyRestrictionTimes[0].endTime is 2026-01-05T13:00:00.000Z, a Monday in America/New_York, the schedule's time zone, but its endDay is Tuesday. A window is on call on the days it names: date its endTime on a Tuesday, such as 2026-01-06T13:00:00.000Z, or set its endDay to Monday.".to_string())
    );
}

/// The date a refusal offers is in the week of the time sent, Sunday first, and never one
/// whose clock skips the time: 02:30 on the Sunday New York's clocks go forward does not exist.
#[test]
fn a_refusal_offers_a_date_that_keeps_the_time_of_day() {
    for (sent, day, zone, instead) in [
        (
            "2026-01-04T09:00:00Z",
            "Saturday",
            "UTC",
            "2026-01-10T09:00:00.000Z",
        ),
        (
            "2026-01-10T09:00:00Z",
            "Sunday",
            "UTC",
            "2026-01-04T09:00:00.000Z",
        ),
        (
            "2026-03-10T06:30:00Z",
            "Sunday",
            NEW_YORK,
            "2026-03-15T06:30:00.000Z",
        ),
    ] {
        let sentence = written(
            &weekly(&[window(day, sent, "Monday", "2026-01-05T13:00:00Z")]),
            Some(zone),
            &[],
        )
        .err()
        .unwrap_or_default();
        assert!(
            sentence.contains(&format!("on a {day}, such as {instead}, or set")),
            "{sentence}"
        );
    }
}

/// A schedule without a zone reads its times in the server's, while the Dashboard dates them in
/// the zone of whoever edits them: only a day that is right in no zone is refused.
#[test]
fn without_a_zone_a_time_is_on_its_day_when_some_zone_puts_it_there() {
    // Tuesday 00:30 in Warsaw, a Monday in UTC.
    let in_warsaw = window(
        "Tuesday",
        "2026-01-05T23:30:00Z",
        "Tuesday",
        "2026-01-06T17:00:00Z",
    );
    assert_eq!(
        written(&weekly(std::slice::from_ref(&in_warsaw)), None, &[]),
        Ok(vec![in_warsaw])
    );
    let on_a_wednesday = weekly(&[window(
        "Monday",
        "2026-01-07T09:00:00Z",
        "Monday",
        "2026-01-07T17:00:00Z",
    )]);
    assert_eq!(
        written(&on_a_wednesday, Some("  "), &[]),
        Err("restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T09:00:00.000Z, a Wednesday on the server's clock (the schedule has no time zone), and a Monday in no time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-05T09:00:00.000Z, or set its startDay to Wednesday.".to_string())
    );
    // A name that is no zone is a zone all the same, read in UTC.
    assert_eq!(
        written(&on_a_wednesday, Some("Foo/Bar"), &[]),
        Err("restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T09:00:00.000Z, a Wednesday in Foo/Bar, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-05T09:00:00.000Z, or set its startDay to Wednesday.".to_string())
    );
    for (time, day, is_somewhere) in [
        ("2026-01-05T09:59:00Z", Weekday::Tue, false),
        ("2026-01-05T10:00:00Z", Weekday::Tue, true),
        ("2026-01-05T11:59:00Z", Weekday::Sun, true),
        ("2026-01-05T12:00:00Z", Weekday::Sun, false),
        ("2026-01-05T12:00:00Z", Weekday::Wed, false),
    ] {
        let time_at = read_date_time(time).unwrap_or_default();
        assert_eq!(
            can_be_on_day_in_some_zone(time_at, day),
            is_somewhere,
            "{time} on a {day}"
        );
    }
}

#[test]
fn a_day_left_out_is_the_day_of_its_time_and_any_other_text_is_refused() {
    let without_days = json!({
        "startTime": at("2026-01-05T23:30:00Z"),
        "endDay": null,
        "endTime": at("2026-01-06T17:00:00Z"),
    });
    assert_eq!(
        written(&weekly(&[without_days]), Some("Europe/Warsaw"), &[]),
        Ok(vec![window(
            "Tuesday",
            "2026-01-05T23:30:00Z",
            "Tuesday",
            "2026-01-06T17:00:00Z"
        )])
    );
    for (day, named) in [(json!("monday"), "monday"), (json!({"a": 1}), "{\"a\":1}")] {
        let mut sent = window(
            "Monday",
            "2026-01-05T09:00:00Z",
            "Monday",
            "2026-01-05T17:00:00Z",
        );
        sent["startDay"] = day;
        assert_eq!(
            written(&weekly(&[sent]), Some("UTC"), &[]),
            Err(format!("restrictionTimes.value.weeklyRestrictionTimes[0].startDay is \"{named}\", which is not a day of the week. Write Monday, Tuesday, Wednesday, Thursday, Friday, Saturday or Sunday."))
        );
    }
}

/// The Dashboard's Save Layer sends every window, changed or not: one the layer holds already is
/// kept, though its days and its times read apart, however its times are written.
#[test]
fn a_window_held_already_is_not_judged_again() {
    let held = window(
        "Monday",
        "2026-01-07T09:00:00Z",
        "Monday",
        "2026-01-07T17:00:00Z",
    );
    let sent_back = json!({
        "startDay": "Monday",
        "startTime": "2026-01-07T10:00:00+01:00",
        "endDay": "Monday",
        "endTime": at("2026-01-07T17:00:00.000Z"),
    });
    assert_eq!(
        written(
            &weekly(std::slice::from_ref(&sent_back)),
            Some(NEW_YORK),
            std::slice::from_ref(&held)
        ),
        Ok(vec![sent_back])
    );
    // The same times without a day it names is another window.
    let mut changed = held.clone();
    changed["endDay"] = Value::Null;
    let refused = written(&weekly(&[changed]), Some(NEW_YORK), &[held])
        .err()
        .unwrap_or_default();
    assert!(
        refused.contains("a Wednesday in America/New_York"),
        "{refused}"
    );
}

#[test]
fn the_windows_held_before_are_moved_to_the_zone_the_write_gives() {
    let stored = weekly(&[window(
        "Monday",
        "2026-01-07T09:00:00Z",
        "Monday",
        "2026-01-07T17:00:00Z",
    )]);
    let as_stored = RestrictionTimes::read(Some(&stored)).map(|read| read.weekly);
    let held = |from, to| Some(windows_held_before(Some(&stored), from, to));
    assert_eq!(
        held(Some("Europe/London"), Some(NEW_YORK)),
        Some(vec![window(
            "Monday",
            "2026-01-07T14:00:00.000Z",
            "Monday",
            "2026-01-07T22:00:00.000Z"
        )])
    );
    assert_eq!(
        held(Some(" Europe/London"), Some("Europe/London ")),
        as_stored
    );
    assert_eq!(held(None, None), as_stored);
    assert_eq!(held(None, Some("Europe/London")), Some(Vec::new()));
    assert_eq!(
        held(Some("Mars/Base"), Some("Europe/London")),
        Some(Vec::new())
    );
}

/// A window keeps its day and its time of day when its zone changes; where the new clock skips
/// that time, a week next to it is taken.
#[test]
fn a_time_keeps_its_day_and_its_hour_on_another_zones_clock() {
    for (time, from, to, moved) in [
        (
            "2026-03-08T02:30:00Z",
            "UTC",
            NEW_YORK,
            "2026-03-15T06:30:00.000Z",
        ),
        (
            "2026-01-05T09:00:00Z",
            "Europe/London",
            NEW_YORK,
            "2026-01-05T14:00:00.000Z",
        ),
        (
            "2026-07-06T08:00:00Z",
            "Europe/London",
            NEW_YORK,
            "2026-07-06T13:00:00.000Z",
        ),
        (
            "2026-01-04T23:30:00Z",
            "Europe/Warsaw",
            "Asia/Kolkata",
            "2026-01-04T19:00:00.000Z",
        ),
        (
            "2026-10-03T21:00:00Z",
            "Asia/Kolkata",
            "Australia/Lord_Howe",
            "2026-10-03T15:30:00.000Z",
        ),
    ] {
        let zone = |name| known_zone(Some(name)).unwrap_or_default();
        let time_at = read_date_time(time).unwrap_or_default();
        assert_eq!(
            iso(move_to_zone(time_at, zone(from), zone(to))),
            moved,
            "{time} from {from} to {to}"
        );
    }
}

#[test]
fn a_date_and_time_is_read_in_any_iso_form_and_stored_in_one_what_pages_reads() {
    for (text, read) in [
        ("2026-01-05T09:00Z", Some("2026-01-05T09:00:00.000Z")),
        ("2026-01-05 09:00", Some("2026-01-05T09:00:00.000Z")),
        ("2026-01-05T09", Some("2026-01-05T09:00:00.000Z")),
        ("2026-01-05", Some("2026-01-05T00:00:00.000Z")),
        ("2026-01-05T09:00:00+0100", Some("2026-01-05T08:00:00.000Z")),
        ("2026-01-05T09:00+01", Some("2026-01-05T08:00:00.000Z")),
        ("2026-01-05T09:00-01:30", Some("2026-01-05T10:30:00.000Z")),
        ("2026-01-05 09:00:00.5Z", Some("2026-01-05T09:00:00.500Z")),
        (" 2026-01-05T09:00:00Z ", Some("2026-01-05T09:00:00.000Z")),
        ("2026-01-05T09:00 Z", Some("2026-01-05T09:00:00.000Z")),
        ("2026-01-05T24:00:00Z", Some("2026-01-06T00:00:00.000Z")),
        ("2026-01-05T25:00:00Z", None),
        ("2026-02-30T09:00:00Z", None),
        ("2026-01-05x", None),
        ("2026-01-05T09:00Zulu", None),
        ("26-01-05T09:00:00Z", None),
        ("09:00", None),
        ("", None),
    ] {
        assert_eq!(read_date_time(text).map(iso).as_deref(), read, "{text:?}");
    }
    let sent = json!({
        "startDay": "Monday",
        "startTime": at("2026-01-05T09:00Z"),
        "endDay": "Monday",
        "endTime": "2026-01-05 17:00",
    });
    assert_eq!(
        written(&weekly(&[sent]), Some("UTC"), &[]),
        Ok(vec![json!({
            "startDay": "Monday",
            "startTime": at("2026-01-05T09:00:00.000Z"),
            "endDay": "Monday",
            "endTime": "2026-01-05T17:00:00.000Z",
        })])
    );
}

#[test]
fn a_write_says_which_restriction_it_means() {
    let must_be = "restrictionTimes must be {\"_type\": \"RestrictionTimes\", \"value\": {\"restrictionType\": \"None\"}}, with restrictionType None (on call around the clock), Daily or Weekly.";
    for sent in [json!("None"), json!([]), json!({"value": {}})] {
        assert_eq!(read_written(sent, None), Err(must_be.to_string()));
    }
    for (value, sentence) in [
        (
            json!([]),
            "restrictionTimes.value must be an object with restrictionType: None (on call around the clock), Daily or Weekly.",
        ),
        (
            json!({}),
            "restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly.",
        ),
        (
            json!({"type": "Daily"}),
            "restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly. \"type\" is not a key OneUptime reads: a restriction's keys are restrictionType, dayRestrictionTimes and weeklyRestrictionTimes.",
        ),
        (
            json!({"kind": "x", "type": "Daily", "weeklyRestrictionTimes": []}),
            "restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly. \"kind\", \"type\" are not keys OneUptime reads: a restriction's keys are restrictionType, dayRestrictionTimes and weeklyRestrictionTimes.",
        ),
        (
            json!({"restrictionType": "daily"}),
            "restrictionTimes.value.restrictionType is \"daily\", which is not a restriction type. Set it to None (on call around the clock), Daily or Weekly.",
        ),
        (
            json!({"restictionType": 5}),
            "restrictionTimes.value.restictionType is \"5\", which is not a restriction type. Set it to None (on call around the clock), Daily or Weekly.",
        ),
        (
            json!({"restrictionType": "None", "restictionType": "Daily"}),
            "restrictionTimes.value names two restriction types: restrictionType is \"None\" and restictionType is \"Daily\". Send restrictionType alone: restictionType is its older spelling.",
        ),
        (
            json!({"restrictionType": "Daily"}),
            "A Daily restriction needs restrictionTimes.value.dayRestrictionTimes: {\"startTime\": ..., \"endTime\": ...}, the window the layer is on call each day. For on call around the clock, set restrictionType to None.",
        ),
        (
            json!({"restrictionType": "Daily", "dayRestrictionTimes": {"startTime": at("2026-01-05T09:00:00Z"), "endTime": at("2026-01-06T09:00:00Z")}}),
            "Daily restriction 'From' and 'To' times cannot be the same. Choose a window with a positive duration, or set restrictions to None for 24/7 coverage.",
        ),
        (
            json!({"restrictionType": "Daily", "dayRestrictionTimes": {"startTime": at("2026-01-05T09:00:00Z")}}),
            "restrictionTimes.value.dayRestrictionTimes.endTime is missing. Write it as {\"_type\": \"DateTime\", \"value\": \"2026-01-05T09:00:00Z\"}: only its time of day counts for a Daily window (its weekday as well for a Weekly one), read in the schedule's time zone.",
        ),
        (
            json!({"restrictionType": "Daily", "dayRestrictionTimes": {"startTime": "09:00", "endTime": "17:00"}}),
            "restrictionTimes.value.dayRestrictionTimes.startTime is \"09:00\", which is not a date and time. Write it as {\"_type\": \"DateTime\", \"value\": \"2026-01-05T09:00:00Z\"}: only its time of day counts for a Daily window (its weekday as well for a Weekly one), read in the schedule's time zone.",
        ),
        (
            json!({"restrictionType": "Weekly"}),
            "A Weekly restriction needs restrictionTimes.value.weeklyRestrictionTimes: a list of windows, each {\"startDay\", \"startTime\", \"endDay\", \"endTime\"}. For on call around the clock, set restrictionType to None.",
        ),
        (
            json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": ["x"]}),
            "restrictionTimes.value.weeklyRestrictionTimes[0] must be a window: {\"startDay\", \"startTime\", \"endDay\", \"endTime\"}.",
        ),
        (
            json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": [window("Monday", "2026-01-05T09:00:00Z", "Monday", "2026-01-12T09:00:00Z")]}),
            "restrictionTimes.value.weeklyRestrictionTimes[0] opens and closes at the same moment of the week, so it is never open. Give it an end after its start, or set restrictionType to None for on call around the clock.",
        ),
        (
            json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": [{"startTime": null}]}),
            "restrictionTimes.value.weeklyRestrictionTimes[0].startTime is \"null\", which is not a date and time. Write it as {\"_type\": \"DateTime\", \"value\": \"2026-01-05T09:00:00Z\"}: only its time of day counts for a Daily window (its weekday as well for a Weekly one), read in the schedule's time zone.",
        ),
    ] {
        assert_eq!(
            read_written(restriction(value), None),
            Err(sentence.to_string())
        );
    }
}

/// A client that read a layer has both spellings of its type, alike, and changes the one it
/// knows: the one that differs from the layer's type now is the change.
#[test]
fn of_two_spellings_the_one_that_changed_is_read() {
    let none = json!({"restrictionType": "None", "dayRestrictionTimes": null, "weeklyRestrictionTimes": []});
    let disagreeing = |named: &str, before: &str| {
        restriction(json!({"restrictionType": named, "restictionType": before}))
    };
    let daily = Some(RestrictionType::Daily);
    assert_eq!(
        read_written(disagreeing("None", "Daily"), daily),
        Ok(none.clone())
    );
    assert_eq!(
        read_written(disagreeing("Daily", "None"), daily),
        Ok(none.clone())
    );
    assert_eq!(
        read_written(restriction(json!({"restictionType": "None"})), None),
        Ok(none)
    );
}

#[test]
fn a_restriction_stored_without_a_type_is_read_for_its_hours() {
    let read = |value: Value| {
        RestrictionTimes::read(Some(&restriction(value))).map(|read| read.restriction_type)
    };
    let monday = window(
        "Monday",
        "2026-01-05T09:00:00Z",
        "Monday",
        "2026-01-05T17:00:00Z",
    );
    assert_eq!(
        read(json!({"weeklyRestrictionTimes": [monday]})),
        Some(RestrictionType::Weekly)
    );
    assert_eq!(
        read(
            json!({"dayRestrictionTimes": {"startTime": at("2026-01-05T09:00:00Z"), "endTime": at("2026-01-06T10:00:00Z")}})
        ),
        Some(RestrictionType::Daily)
    );
    assert_eq!(
        read(json!({"dayRestrictionTimes": {"startTime": "09:00", "endTime": "17:00"}})),
        Some(RestrictionType::None)
    );
    assert_eq!(
        read(json!({"restrictionType": "daily", "restictionType": "Weekly"})),
        Some(RestrictionType::Weekly)
    );
    assert_eq!(
        RestrictionTimes::read(Some(&json!({"value": {"a": 1}}))),
        None
    );
    assert_eq!(
        RestrictionTimes::read(Some(&json!({"_type": "RestrictionTimes", "value": null}))),
        None
    );
}

/// Hours a rule stores as they are written: only a day left out is filled in.
#[test]
fn a_value_of_hours_keeps_its_form() {
    let check = WrittenWindowsCheck {
        timezone: Some("Europe/London"),
        held_before: &[],
        field: "workingHours",
        timezone_owner: "the rule's",
        days_rule: "A window of working hours is on the days it names",
    };
    let hold = |value: Value| hold_value_to_its_days(&value, &check).map_err(refusal);
    let monday = window(
        "Monday",
        "2026-01-05T09:00:00Z",
        "Monday",
        "2026-01-05T17:00:00Z",
    );
    let on_a_monday = window(
        "Tuesday",
        "2026-01-05T09:00:00Z",
        "Tuesday",
        "2026-01-06T17:00:00Z",
    );
    assert_eq!(
        hold(weekly(&[monday, on_a_monday])),
        Err("workingHours.value.weeklyRestrictionTimes[1].startTime is 2026-01-05T09:00:00.000Z, a Monday in Europe/London, the rule's time zone, but its startDay is Tuesday. A window of working hours is on the days it names: date its startTime on a Tuesday, such as 2026-01-06T09:00:00.000Z, or set its startDay to Monday.".to_string())
    );
    let with = |days: Value| {
        let mut sent =
            json!({"startTime": at("2026-01-05T09:00:00Z"), "endTime": at("2026-01-06T17:00:00Z")});
        for (key, day) in days.as_object().into_iter().flatten() {
            sent[key.as_str()] = day.clone();
        }
        restriction(
            json!({"restictionType": "Weekly", "extra": 1, "weeklyRestrictionTimes": [sent]}),
        )
    };
    assert_eq!(
        hold(with(json!({"startDay": null}))),
        Ok(with(json!({"startDay": "Monday", "endDay": "Tuesday"})))
    );
    for kept in [
        restriction(
            json!({"restrictionType": "Daily", "dayRestrictionTimes": 5, "weeklyRestrictionTimes": [{"startDay": "x", "startTime": at("2026-01-05T09:00:00Z")}]}),
        ),
        json!({"a": 1}),
        json!("x"),
    ] {
        assert_eq!(hold(kept.clone()), Ok(kept));
    }
}

#[test]
fn a_minute_of_the_week_is_read_from_the_time_not_from_the_day_named() {
    let new_york = known_zone(Some(NEW_YORK)).unwrap_or_default();
    // Sunday 23:30 in New York.
    let time = at("2026-01-05T04:30:00Z");
    assert_eq!(minute_of_week(Some(&time), new_york), Some(6 * 1440 + 1410));
    assert_eq!(minute_of_day(Some(&time), new_york), Some(1410));
    assert_eq!(minute_of_week(Some(&time), Tz::UTC), Some(4 * 60 + 30));
    assert_eq!(minute_of_week(Some(&json!("09:00")), Tz::UTC), None);
}
