//! Behaviour tests of `schedule_math`: rotations, restrictions, holidays,
//! overrides, the layer merge, the schedule-layers version and the minutes
//! on call by person. Where the Rust ports Node (Types/OnCallDutyPolicy), the
//! expected values are what the Node code gives for the same input.

use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, TimeZone, Utc};
use ou_domain_incidents::schedule_math::OnCallTimeTally;
use ou_domain_incidents::schedule_math::{
    align_to_rotation_grid, apply_restrictions, group_events_into_timeline_shifts, is_turn_pausing,
    is_turn_resuming, off_hours_until, parse_timezone, roster_turn_key, schedule_on_call_hours,
    step_rotation, subtract_holidays, DailyRestriction, DayOfWeek, HolidayDates, LayerConfig,
    LayerInput, LayerUtil, NextInRotation, OverrideContext, RestrictionTimes, RestrictionType,
    RotationCheckpoint, RotationInterval, RotationUnit, ScheduleEvent, ScheduleLayersSaveUtil,
    ScheduleLayersState, ScheduleLayersStateLayer, ScheduleLayersStateLayerUser,
    ScheduleResolution, SimulationCaps, TimeLogStint, UserOverrideRecord, WallClockTime,
    WeeklyRestriction, ON_CALL_HOURS_SETTLE_SECONDS,
};
use ou_domain_incidents::schedule_math::{roster_state, RosterShift};
use std::collections::{HashMap, HashSet};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyError = Box<dyn std::error::Error>;

/// A UTC instant from its fields, or an error when they name none.
fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Result<DateTime<Utc>, AnyError> {
    NaiveDate::from_ymd_opt(y, mo, d)
        .and_then(|date| date.and_hms_opt(h, mi, s))
        .map(|naive| naive.and_utc())
        .ok_or_else(|| format!("no such time {y}-{mo}-{d} {h}:{mi}:{s}").into())
}

/// An instant on 2026-06-01, the day the minutes tests run on.
fn jun1(h: u32, mi: u32, s: u32) -> Result<DateTime<Utc>, AnyError> {
    utc(2026, 6, 1, h, mi, s)
}

/// Each person's minutes on call from `from` to `until`.
fn minutes_by_user(
    stints: &[TimeLogStint],
    from: DateTime<Utc>,
    until: DateTime<Utc>,
    now: DateTime<Utc>,
) -> HashMap<String, i64> {
    let mut tally = OnCallTimeTally::new((from, until), now);
    for (place, stint) in stints.iter().enumerate() {
        tally.add(&place.to_string(), stint);
    }
    tally.minutes_by_person().into_iter().collect()
}

/// The minutes by person, as `(person, minutes)` sorted by person.
fn sorted(minutes: HashMap<String, i64>) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = minutes.into_iter().collect();
    out.sort();
    out
}

/// An instant written as Node's `toISOString` writes it.
fn t(text: &str) -> Result<DateTime<Utc>, AnyError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// An instant as Node's `toISOString` writes it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const D: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const POLICY: &str = "99999999-9999-4999-8999-999999999999";

/// Who is on call when, as `(person, start, end)`.
fn shifts(events: &[ScheduleEvent]) -> Vec<(String, String, String)> {
    events
        .iter()
        .map(|event| {
            (
                event.user_id.clone(),
                iso(event.starts_at),
                iso(event.ends_at),
            )
        })
        .collect()
}

fn rows(expected: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    expected
        .iter()
        .map(|(user, start, end)| {
            (
                (*user).to_string(),
                (*start).to_string(),
                (*end).to_string(),
            )
        })
        .collect()
}

/// A layer of `users` taking turns of `count` `unit`s from `start`, handing off
/// as it starts, around the clock on UTC's clock.
fn rotating(
    id: &str,
    priority: i32,
    users: &[&str],
    start: &str,
    unit: RotationUnit,
    count: u32,
) -> Result<LayerInput, AnyError> {
    Ok(LayerInput {
        layer_id: id.to_string(),
        priority,
        users: users.iter().map(|user| (*user).to_string()).collect(),
        config: LayerConfig {
            start_date_time_of_layer: t(start)?,
            hand_off_time: t(start)?,
            rotation: RotationInterval::new(unit, count),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        holidays: Vec::new(),
    })
}

/// On call each day from `from` to `to`, `(hour, minute, second)` on the layer's clock.
fn daily(from: (u32, u32, u32), to: (u32, u32, u32)) -> RestrictionTimes {
    RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: WallClockTime::new(from.0, from.1, from.2),
            end_time: WallClockTime::new(to.0, to.1, to.2),
        }),
        weekly_restriction_times: Vec::new(),
    }
}

/// Who is on call over `[from, to)`, as the schedule resolves it with no overrides.
fn resolve(
    layers: &[LayerInput],
    from: &str,
    to: &str,
) -> Result<Vec<(String, String, String)>, AnyError> {
    let resolved = ScheduleResolution::resolve(
        layers,
        &[],
        OverrideContext::default(),
        t(from)?,
        t(to)?,
        SimulationCaps::default(),
    );
    assert!(!resolved.truncated);
    Ok(shifts(&resolved.events))
}

fn pairs(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = expected
        .iter()
        .map(|(user, minutes)| ((*user).to_string(), *minutes))
        .collect();
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// The schedule-layers version (ScheduleLayersSave.ts getVersion)
// ---------------------------------------------------------------------------

const LAYER_A: &str = "0d750000-0000-4000-8000-00000000000a";
const LAYER_B: &str = "0d750000-0000-4000-8000-00000000000b";
const LAYER_C: &str = "0d750000-0000-4000-8000-00000000000c";
const ALICE: &str = "0d750000-0000-4000-8000-0000000000a1";
const BOB: &str = "0d750000-0000-4000-8000-0000000000b1";
const CAROL: &str = "0d750000-0000-4000-8000-0000000000c1";
const DANA: &str = "0d750000-0000-4000-8000-0000000000d1";
const ERIN: &str = "0d750000-0000-4000-8000-0000000000e1";

fn layer(id: &str, order: i32) -> ScheduleLayersStateLayer {
    ScheduleLayersStateLayer {
        id: id.to_string(),
        order,
    }
}

fn row(id: &str, layer_id: &str, user_id: &str, order: i32) -> ScheduleLayersStateLayerUser {
    ScheduleLayersStateLayerUser {
        id: id.to_string(),
        layer_id: layer_id.to_string(),
        user_id: user_id.to_string(),
        order,
    }
}

/// The row of a person in a layer, as the Node test names it (`rowId`).
fn row_id(layer_id: &str, turn: u32) -> String {
    let head = layer_id
        .get(..layer_id.len().saturating_sub(3))
        .unwrap_or_default();
    let tail = layer_id
        .get(layer_id.len().saturating_sub(1)..)
        .unwrap_or_default();
    format!("{head}{tail}{turn:02}")
}

/// Layer A: Alice, Bob, Carol. Layer B: Dana. Layer C: Erin, Alice - the
/// `savedState` of ScheduleLayersSave.test.ts.
fn saved_state() -> ScheduleLayersState {
    ScheduleLayersState {
        layers: vec![layer(LAYER_A, 1), layer(LAYER_B, 2), layer(LAYER_C, 3)],
        layer_users: vec![
            row(&row_id(LAYER_A, 1), LAYER_A, ALICE, 1),
            row(&row_id(LAYER_A, 2), LAYER_A, BOB, 2),
            row(&row_id(LAYER_A, 3), LAYER_A, CAROL, 3),
            row(&row_id(LAYER_B, 1), LAYER_B, DANA, 1),
            row(&row_id(LAYER_C, 1), LAYER_C, ERIN, 1),
            row(&row_id(LAYER_C, 2), LAYER_C, ALICE, 2),
        ],
    }
}

#[test]
fn version_is_the_one_node_gives_for_the_same_rows() -> TestResult {
    // The server compares the version a save is based on as a string: the
    // dashboard and Terraform send what Node's getVersion gave them.
    assert_eq!(row_id(LAYER_A, 2), "0d750000-0000-4000-8000-000000000a02");
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&ScheduleLayersState {
            layers: Vec::new(),
            layer_users: Vec::new(),
        }),
        "1-0-0-1kpm3s8qvjn-2f0m7b06f06"
    );
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&saved_state()),
        "1-3-6-1pif8y94udv-1ky1pwn50s0"
    );

    // However the rows are listed.
    let mut shuffled = saved_state();
    shuffled.layers.reverse();
    shuffled.layer_users.rotate_left(4);
    shuffled.layer_users.swap(1, 3);
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&shuffled),
        "1-3-6-1pif8y94udv-1ky1pwn50s0"
    );

    // Twins (two layers with one order) by id, orders padded to ten places
    // as text, so 10 sorts before 9, and a negative order padded before its sign.
    let twins = ScheduleLayersState {
        layers: vec![layer(LAYER_C, 1), layer(LAYER_B, 1), layer(LAYER_A, -2)],
        layer_users: vec![
            row(&row_id(LAYER_A, 1), LAYER_A, ALICE, 10),
            row(&row_id(LAYER_A, 2), LAYER_A, BOB, 9),
            row(&row_id(LAYER_A, 3), LAYER_A, CAROL, -5),
        ],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&twins),
        "1-3-3-2f84essp24x-1cajy3roavt"
    );

    // Ids are read trimmed and lower-cased, as JavaScript trims them (a
    // tab, a new line, a no-break space).
    let plain = ScheduleLayersState {
        layers: vec![layer(LAYER_A, 1)],
        layer_users: vec![row(&row_id(LAYER_A, 1), LAYER_A, ALICE, 1)],
    };
    let shouted = ScheduleLayersState {
        layers: vec![layer(&format!(" {}\t", LAYER_A.to_uppercase()), 1)],
        layer_users: vec![row(
            &row_id(LAYER_A, 1).to_uppercase(),
            &format!("\n{}", LAYER_A.to_uppercase()),
            &format!("{}\u{a0}", ALICE.to_uppercase()),
            1,
        )],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&plain),
        "1-1-1-1ceco6uw2ee-2zb5bt6rfm"
    );
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&shouted),
        "1-1-1-1ceco6uw2ee-2zb5bt6rfm"
    );

    // Text as JavaScript reads it: a byte-order mark is trimmed and a next
    // line (U+0085) is not, ids sort by UTF-16 code unit (an emoji before a
    // full-width letter), and the hash runs over UTF-16 code units.
    let unicode = ScheduleLayersState {
        layers: vec![
            layer("\u{feff}é-layer\u{85}", 1),
            layer("\u{1F600}", 1),
            layer("\u{FF21}", 1),
        ],
        layer_users: vec![
            row("r\u{1F600}", "x", "ÄÖ", 1),
            row("r\u{FF21}", "x", "ΣΑΣ", 1),
        ],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&unicode),
        "1-3-2-1fc52lz27t6-2e3xj8wkd53"
    );

    // Orders at the ends of their range: ten digits and a sign.
    let big = ScheduleLayersState {
        layers: vec![layer("l", i32::MAX), layer("m", i32::MIN)],
        layer_users: vec![row("r", "l", "u", i32::MIN), row("s", "l", "u", i32::MAX)],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&big),
        "1-2-2-1goenh8g8la-3z6pxm9ql5"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Minutes on call by person (OnCallTimeInRange.ts, OnCallTimeByUserQuery.ts)
// ---------------------------------------------------------------------------

#[test]
fn minutes_by_user_rounds_each_stretch_down_as_node_does() -> TestResult {
    let stints: Vec<TimeLogStint> = vec![
        // Two stretches of 90 seconds: a minute each.
        ("a".to_string(), jun1(9, 0, 0)?, Some(jun1(10, 1, 30)?)),
        ("a".to_string(), jun1(10, 30, 0)?, Some(jun1(10, 31, 30)?)),
        // Overlapping stints, through two policies at once: counted once.
        ("f".to_string(), jun1(10, 0, 0)?, Some(jun1(11, 0, 0)?)),
        ("f".to_string(), jun1(10, 30, 0)?, Some(jun1(11, 30, 0)?)),
        // Stints that touch are one stretch of a minute.
        ("g".to_string(), jun1(11, 0, 0)?, Some(jun1(11, 0, 30)?)),
        ("g".to_string(), jun1(11, 0, 30)?, Some(jun1(11, 1, 0)?)),
        // Read to the millisecond, as a JavaScript date holds them: these
        // touch, so they are one stretch of a minute too.
        (
            "j".to_string(),
            jun1(12, 0, 0)?,
            Some(jun1(12, 0, 30)? + Duration::microseconds(400)),
        ),
        (
            "j".to_string(),
            jun1(12, 0, 30)? + Duration::microseconds(900),
            Some(jun1(12, 1, 0)?),
        ),
    ];

    let minutes = minutes_by_user(&stints, jun1(10, 0, 0)?, jun1(14, 0, 0)?, jun1(15, 0, 0)?);
    assert_eq!(
        sorted(minutes),
        pairs(&[("a", 2), ("f", 90), ("g", 1), ("j", 1)])
    );
    Ok(())
}

#[test]
fn minutes_by_user_cuts_a_closed_stint_at_the_range_not_at_now() -> TestResult {
    let stints: Vec<TimeLogStint> = vec![
        // Still on call: counted up to now.
        ("b".to_string(), jun1(12, 0, 0)?, None),
        // Ended, after now: counted to its end.
        ("b".to_string(), jun1(13, 0, 0)?, Some(jun1(13, 10, 0)?)),
    ];
    let now = jun1(12, 30, 30)?;

    let minutes = minutes_by_user(&stints, jun1(10, 0, 0)?, jun1(14, 0, 0)?, now);
    assert_eq!(sorted(minutes), pairs(&[("b", 40)]));

    // A range that starts after now counts the stints that end in it.
    let later = minutes_by_user(&stints, jun1(13, 0, 0)?, jun1(14, 0, 0)?, now);
    assert_eq!(sorted(later), pairs(&[("b", 10)]));
    Ok(())
}

/// The stints of OnCallTimeInRange's cases: each is `(person, start, end)`.
fn minute_stints() -> Result<Vec<TimeLogStint>, AnyError> {
    Ok(vec![
        // Two stints of 90 seconds in the range: a minute each, rounded down.
        ("a".to_string(), jun1(9, 0, 0)?, Some(jun1(10, 1, 30)?)),
        ("a".to_string(), jun1(10, 30, 0)?, Some(jun1(10, 31, 30)?)),
        // Still on call, then a stint that ends after now: not cut at now.
        ("b".to_string(), jun1(12, 0, 0)?, None),
        ("b".to_string(), jun1(13, 0, 0)?, Some(jun1(13, 10, 0)?)),
        // Thirty seconds in the range: on the list, with no whole minute.
        ("c".to_string(), jun1(13, 59, 30)?, Some(jun1(15, 0, 0)?)),
        // Before the range: not read.
        ("d".to_string(), jun1(8, 0, 0)?, Some(jun1(9, 0, 0)?)),
        // Still on call from after now: read, with nothing to count yet.
        ("e".to_string(), jun1(13, 0, 0)?, None),
        // No person: counts for nothing.
        (String::new(), jun1(10, 0, 0)?, Some(jun1(11, 0, 0)?)),
        // On call through two policies at once: counted once.
        ("f".to_string(), jun1(10, 0, 0)?, Some(jun1(11, 0, 0)?)),
        ("f".to_string(), jun1(10, 30, 0)?, Some(jun1(11, 30, 0)?)),
        // Two stints that touch: one stretch of a minute.
        ("g".to_string(), jun1(11, 0, 0)?, Some(jun1(11, 0, 30)?)),
        ("g".to_string(), jun1(11, 0, 30)?, Some(jun1(11, 1, 0)?)),
        // Ends as the range starts, and starts as the range ends: not read.
        ("h".to_string(), jun1(9, 0, 0)?, Some(jun1(10, 0, 0)?)),
        ("i".to_string(), jun1(14, 0, 0)?, None),
    ])
}

#[test]
fn minutes_by_user_lists_everyone_with_a_stint_the_range_reads() -> TestResult {
    // The logs Node reads (OnCallTimeByUserQuery): started before the range
    // ends, and ended after it starts or still going on - each person with
    // one is listed, with no whole minute or none yet; a log with no person
    // counts for nothing.
    let stints = minute_stints()?;
    let now = jun1(12, 30, 30)?;

    let minutes = minutes_by_user(&stints, jun1(10, 0, 0)?, jun1(14, 0, 0)?, now);
    assert_eq!(
        sorted(minutes),
        pairs(&[("a", 2), ("b", 40), ("c", 0), ("e", 0), ("f", 90), ("g", 1)])
    );

    let later = minutes_by_user(&stints, jun1(13, 0, 0)?, jun1(14, 0, 0)?, now);
    assert_eq!(sorted(later), pairs(&[("b", 10), ("c", 0), ("e", 0)]));

    let after = minutes_by_user(&stints, jun1(15, 0, 0)?, jun1(16, 0, 0)?, now);
    assert_eq!(sorted(after), pairs(&[("b", 0), ("e", 0), ("i", 0)]));
    Ok(())
}

#[test]
fn minutes_by_user_reads_a_person_in_any_case_as_one() -> TestResult {
    // Postgres writes ids lower-cased, so Node never sees one person's id in
    // two cases; the Rust stores keep the case they were sent, and one
    // person's stints count together however their id was written.
    let stints: Vec<TimeLogStint> = vec![
        ("ABC".to_string(), jun1(10, 0, 0)?, Some(jun1(10, 10, 0)?)),
        ("abc".to_string(), jun1(10, 5, 0)?, Some(jun1(10, 20, 0)?)),
    ];
    let minutes = minutes_by_user(&stints, jun1(10, 0, 0)?, jun1(11, 0, 0)?, jun1(12, 0, 0)?);
    assert_eq!(sorted(minutes), pairs(&[("abc", 20)]));
    Ok(())
}

#[test]
fn minutes_by_user_list_whoever_was_first_on_call_first() -> TestResult {
    // In whatever order the logs are read: by the first stint of each person, the one before
    // the range too, and of two at one moment by the smaller id.
    let stints = [
        ("5", "late", jun1(11, 0, 0)?),
        ("4", "second", jun1(9, 30, 0)?),
        ("1", "late", jun1(12, 0, 0)?),
        ("2", "early", jun1(12, 0, 0)?),
        ("3", "first", jun1(9, 30, 0)?),
        ("6", "early", jun1(9, 0, 0)?),
    ];
    let mut read = stints.to_vec();
    for _ in 0..stints.len() {
        read.rotate_left(1);
        for read in [read.clone(), read.iter().rev().copied().collect()] {
            let mut tally =
                OnCallTimeTally::new((jun1(10, 0, 0)?, jun1(14, 0, 0)?), jun1(15, 0, 0)?);
            for (id, person, starts_at) in read {
                let stint = (person.to_string(), starts_at, Some(jun1(12, 30, 0)?));
                tally.add(id, &stint);
            }
            let listed: Vec<(String, i64)> = tally.minutes_by_person();
            let people: Vec<&str> = listed.iter().map(|(person, _)| person.as_str()).collect();
            assert_eq!(people, ["early", "first", "second", "late"]);
        }
    }
    Ok(())
}

#[test]
fn minutes_by_user_are_the_same_however_many_stints_there_are() -> TestResult {
    let from = utc(2026, 1, 1, 0, 0, 0)?;
    let until = utc(2026, 12, 31, 0, 0, 0)?;
    let mut stints: Vec<TimeLogStint> = Vec::new();
    let mut read_in_any_order = |person: &str, count: i64, every: i64, lasts: Duration| {
        for place in 0..count {
            // 7919 is a prime that divides neither count: each stint comes once.
            let starts_at = from + Duration::minutes((place * 7_919) % count * every);
            stints.push((person.to_string(), starts_at, Some(starts_at + lasts)));
        }
    };
    // Each overlaps the next: one stretch, however often they are merged.
    read_in_any_order("overlapping", 5_017, 5, Duration::minutes(10));
    // None touches the next: each is rounded down by itself.
    let almost_six_minutes = Duration::milliseconds(6 * 60_000 - 1);
    read_in_any_order("apart", 2_500, 10, almost_six_minutes);

    assert_eq!(
        sorted(minutes_by_user(&stints, from, until, until)),
        pairs(&[("overlapping", 5_016 * 5 + 10), ("apart", 2_500 * 5)])
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Restriction times of a layer (Layer.ts trimStartAndEndTimesBasedOnRestrictionTimes)
// ---------------------------------------------------------------------------

#[test]
fn a_daily_restriction_with_no_window_is_on_call_at_no_time() -> TestResult {
    // Layer.ts reads a Daily restriction stored with no window of the day as
    // no time on call: the layers below it take its time.
    let mut never = rotating(
        "L1",
        1,
        &[A, B],
        "2026-06-01T00:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    never.config.restriction_times = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: None,
        weekly_restriction_times: Vec::new(),
    };
    let below = rotating("L2", 2, &[C], "2026-06-01T00:00:00Z", RotationUnit::Week, 1)?;

    assert_eq!(
        resolve(
            std::slice::from_ref(&never),
            "2026-06-01T00:00:00Z",
            "2026-06-03T00:00:00Z"
        )?,
        rows(&[])
    );
    assert_eq!(
        resolve(
            &[never, below],
            "2026-06-01T00:00:00Z",
            "2026-06-03T00:00:00Z"
        )?,
        rows(&[(C, "2026-06-01T00:00:00.000Z", "2026-06-03T00:00:00.000Z")])
    );
    Ok(())
}

#[test]
fn an_overnight_daily_restriction_is_two_shifts_a_night_split_at_midnight() -> TestResult {
    // Layer.ts getEventsByDailyRestriction: each night from the window's
    // start to the end of the day (23:59:59.999), and from the start of the
    // next day to the window's end.
    let mut nights = rotating(
        "L1",
        1,
        &[A, B],
        "2026-06-01T00:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    nights.config.restriction_times = daily((23, 0, 0), (11, 0, 0));
    assert_eq!(
        resolve(
            std::slice::from_ref(&nights),
            "2026-06-01T00:00:00Z",
            "2026-06-03T00:00:00Z"
        )?,
        rows(&[
            (A, "2026-06-01T00:00:00.000Z", "2026-06-01T11:00:00.000Z"),
            (A, "2026-06-01T23:00:00.000Z", "2026-06-01T23:59:59.999Z"),
            (A, "2026-06-02T00:00:00.000Z", "2026-06-02T11:00:00.000Z"),
            (A, "2026-06-02T23:00:00.000Z", "2026-06-02T23:59:59.999Z"),
        ])
    );

    // On the layer's own clock: 22:00 to 06:00 in New York.
    nights.config.restriction_times = daily((22, 0, 0), (6, 0, 0));
    nights.config.timezone = Some("America/New_York".to_string());
    assert_eq!(
        resolve(&[nights], "2026-06-01T00:00:00Z", "2026-06-03T00:00:00Z")?,
        rows(&[
            (A, "2026-06-01T02:00:00.000Z", "2026-06-01T03:59:59.999Z"),
            (A, "2026-06-01T04:00:00.000Z", "2026-06-01T10:00:00.000Z"),
            (A, "2026-06-02T02:00:00.000Z", "2026-06-02T03:59:59.999Z"),
            (A, "2026-06-02T04:00:00.000Z", "2026-06-02T10:00:00.000Z"),
        ])
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// A layer's turns (Layer.ts getEvents)
// ---------------------------------------------------------------------------

/// Who is on call at each of `instants`, as a page to the schedule finds them.
fn on_call_at(layers: &[LayerInput], instants: &[&str]) -> Result<Vec<Option<String>>, AnyError> {
    instants
        .iter()
        .map(|at| {
            Ok(ScheduleResolution::current_on_call_user(
                layers,
                &[],
                OverrideContext::default(),
                t(at)?,
            ))
        })
        .collect()
}

#[test]
fn the_first_turn_runs_from_the_layers_start_to_its_hand_off() -> TestResult {
    // A hand-off days after the layer starts: Node's first turn runs from
    // the layer's start to the hand-off (moveHandsOffTimeAfterCurrentEventStartTime
    // never steps back), and the turns go on from there.
    let mut layer = rotating(
        "L1",
        1,
        &[A, B, C],
        "2026-06-01T00:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    layer.config.hand_off_time = t("2026-06-05T09:00:00Z")?;
    let instants = [
        "2026-06-02T12:00:00Z",
        "2026-06-03T12:00:00Z",
        "2026-06-04T12:00:00Z",
        "2026-06-05T08:59:59Z",
        "2026-06-05T09:00:00Z",
        "2026-06-05T12:00:00Z",
        "2026-06-06T12:00:00Z",
    ];
    let expected: Vec<Option<String>> = [A, A, A, A, B, B, C]
        .iter()
        .map(|user| Some((*user).to_string()))
        .collect();
    assert_eq!(
        on_call_at(std::slice::from_ref(&layer), &instants)?,
        expected
    );

    // The same with a restriction: its walk from the layer's start takes
    // the first turn whole.
    layer.config.restriction_times = daily((8, 0, 0), (18, 0, 0));
    assert_eq!(on_call_at(&[layer], &instants)?, expected);
    Ok(())
}

// ---------------------------------------------------------------------------
// User overrides (UserOverrideUtil.ts)
// ---------------------------------------------------------------------------

/// `user` away on June 1 from `from` to `until` o'clock (UTC), `to` taking their
/// turns (`None`: a skip), for `policy` (`None`: every policy).
fn away(
    user: &str,
    to: Option<&str>,
    from: u32,
    until: u32,
    policy: Option<&str>,
) -> Result<UserOverrideRecord, AnyError> {
    Ok(UserOverrideRecord {
        override_user_id: user.to_string(),
        route_alerts_to_user_id: to.map(str::to_string),
        on_call_duty_policy_id: policy.map(str::to_string),
        on_call_duty_policy_schedule_id: None,
        starts_at: jun1(from, 0, 0)?,
        ends_at: jun1(until, 0, 0)?,
        cover_is_no_member: false,
    })
}

/// A, B and C taking week-long turns from June 1: A is on call all of June 1.
fn week_of_a() -> Result<LayerInput, AnyError> {
    rotating(
        "L1",
        1,
        &[A, B, C],
        "2026-06-01T00:00:00Z",
        RotationUnit::Week,
        1,
    )
}

/// Who is on call on June 1 at each of `hours` (UTC), for `POLICY`.
fn on_call_hours(
    layers: &[LayerInput],
    overrides: &[UserOverrideRecord],
    hours: &[u32],
) -> Result<Vec<Option<String>>, AnyError> {
    hours
        .iter()
        .map(|hour| {
            Ok(ScheduleResolution::current_on_call_user(
                layers,
                overrides,
                OverrideContext::of_policy(Some(POLICY)),
                jun1(*hour, 30, 0)?,
            ))
        })
        .collect()
}

fn people(expected: &[&str]) -> Vec<Option<String>> {
    expected
        .iter()
        .map(|user| Some((*user).to_string()))
        .collect()
}

#[test]
fn covers_of_one_person_take_their_turn_in_the_order_node_applies_them() -> TestResult {
    // applyOverridesToEvents: a policy's own overrides first, then the
    // others in the order given; the first to claim a stretch keeps it.
    let layers = [week_of_a()?];
    let hours = [9, 10, 11, 12, 13, 14, 15, 16];

    // C from 12 to 16 given before B from 10 to 14: C has 12 to 14.
    let given_first = [
        away(A, Some(C), 12, 16, None)?,
        away(A, Some(B), 10, 14, None)?,
    ];
    assert_eq!(
        on_call_hours(&layers, &given_first, &hours)?,
        people(&[A, B, B, C, C, C, C, A])
    );

    // B from 10 to 14 given first: B keeps 12 to 14.
    let given_second = [
        away(A, Some(B), 10, 14, None)?,
        away(A, Some(C), 12, 16, None)?,
    ];
    assert_eq!(
        on_call_hours(&layers, &given_second, &hours)?,
        people(&[A, B, B, B, B, C, C, A])
    );

    // The policy's own cover goes first, wherever it is given.
    let policy_last = [
        away(A, Some(B), 10, 14, None)?,
        away(A, Some(C), 12, 16, Some(POLICY))?,
    ];
    assert_eq!(
        on_call_hours(&layers, &policy_last, &hours)?,
        people(&[A, B, B, C, C, C, C, A])
    );
    Ok(())
}

/// A person's letter, for reading a day's timeline.
fn letter(user: &str) -> &str {
    [(A, "A"), (B, "B"), (C, "C"), (D, "D")]
        .iter()
        .find(|(id, _)| *id == user)
        .map_or(user, |(_, name)| *name)
}

/// June 1 from 08:00 to 18:00 for `POLICY`, as `"B 10:00-14:00 skips A (5)"`: who,
/// from when to when (UTC), and in whose place - for a skip or a cover - with the
/// override's precedence.
fn day(layers: &[LayerInput], overrides: &[UserOverrideRecord]) -> Result<Vec<String>, AnyError> {
    day_in(OverrideContext::of_policy(Some(POLICY)), layers, overrides)
}

/// That day in the schedule, and for the policy, of `context`.
fn day_in(
    context: OverrideContext<'_>,
    layers: &[LayerInput],
    overrides: &[UserOverrideRecord],
) -> Result<Vec<String>, AnyError> {
    let resolved = ScheduleResolution::resolve(
        layers,
        overrides,
        context,
        jun1(8, 0, 0)?,
        jun1(18, 0, 0)?,
        SimulationCaps::default(),
    );
    Ok(resolved
        .events
        .iter()
        .map(|event| {
            let why = event.override_meta.as_ref().map_or(String::new(), |meta| {
                let how = if meta.is_skip { "skips" } else { "covers" };
                format!(
                    " {how} {} ({})",
                    letter(&meta.original_user_id),
                    meta.precedence
                )
            });
            format!(
                "{} {}-{}{why}",
                letter(&event.user_id),
                event.starts_at.format("%H:%M"),
                event.ends_at.format("%H:%M"),
            )
        })
        .collect())
}

#[test]
fn a_cover_cuts_only_its_persons_turn_where_it_starts_and_ends() -> TestResult {
    // splitEventByOverride: a cover cuts only the turns of the person it covers,
    // only where it starts and ends, and leaves a stretch an earlier cover took.
    let layers = [week_of_a()?];
    // B is not on call on June 1: A's turn is not cut where B's cover runs.
    assert_eq!(
        day(&layers, &[away(B, Some(C), 10, 14, None)?])?,
        vec!["A 08:00-18:00"]
    );
    // C's cover starts inside B's, which took 10 to 14 first: B's stretch is whole.
    assert_eq!(
        day(
            &layers,
            &[
                away(A, Some(B), 10, 14, None)?,
                away(A, Some(C), 12, 16, None)?,
            ]
        )?,
        vec![
            "A 08:00-10:00",
            "B 10:00-14:00 covers A (4)",
            "C 14:00-16:00 covers A (4)",
            "A 16:00-18:00"
        ]
    );
    Ok(())
}

#[test]
fn a_cover_meets_a_turn_to_the_second_as_node_compares_them() -> TestResult {
    // splitEventByOverride compares its bounds with the turn's by the second
    // (OneUptimeDate.isAfter, isBefore, isOnOrAfter and isOnOrBefore).
    let layers = [week_of_a()?];
    let ms = Duration::milliseconds;
    let cover = |from: DateTime<Utc>, until: DateTime<Utc>| UserOverrideRecord {
        override_user_id: A.to_string(),
        route_alerts_to_user_id: Some(B.to_string()),
        on_call_duty_policy_id: None,
        on_call_duty_policy_schedule_id: None,
        starts_at: from,
        ends_at: until,
        cover_is_no_member: false,
    };
    // Starting 400 ms into the second the turn starts in: it takes the turn from its start.
    let late = day(&layers, &[cover(jun1(8, 0, 0)? + ms(400), jun1(10, 0, 0)?)])?;
    assert_eq!(late, vec!["B 08:00-10:00 covers A (4)", "A 10:00-18:00"]);
    let resolved = ScheduleResolution::resolve(
        &layers,
        &[cover(jun1(8, 0, 0)? + ms(400), jun1(10, 0, 0)?)],
        OverrideContext::of_policy(Some(POLICY)),
        jun1(8, 0, 0)?,
        jun1(18, 0, 0)?,
        SimulationCaps::default(),
    );
    assert_eq!(
        resolved.events.first().map(|event| event.starts_at),
        Some(jun1(8, 0, 0)?)
    );
    // Ending 500 ms into that second: it does not reach the turn at all.
    assert_eq!(
        day(&layers, &[cover(jun1(7, 0, 0)?, jun1(8, 0, 0)? + ms(500))])?,
        vec!["A 08:00-18:00"]
    );
    Ok(())
}

#[test]
fn a_skip_splits_only_the_turn_it_hands_on_as_node_splits_it() -> TestResult {
    let layers = [week_of_a()?];

    // The turn handed on is one stretch, though others in the layer come and
    // go, and nobody outside the layer cuts it.
    let skip = away(A, None, 10, 14, None)?;
    let handed_on = [
        "A 08:00-10:00",
        "B 10:00-14:00 skips A (5)",
        "A 14:00-18:00",
    ];
    assert_eq!(
        day(&layers, &[skip.clone(), away(C, Some(D), 11, 12, None)?])?,
        handed_on
    );
    assert_eq!(
        day(&layers, &[skip.clone(), away(D, Some(B), 11, 12, None)?])?,
        handed_on
    );

    // The one who takes it is away for an hour: the next one has that hour.
    assert_eq!(
        day(&layers, &[skip, away(B, Some(D), 11, 12, None)?])?,
        [
            "A 08:00-10:00",
            "B 10:00-11:00 skips A (5)",
            "C 11:00-12:00 skips A (5)",
            "B 12:00-14:00 skips A (5)",
            "A 14:00-18:00",
        ]
    );

    // Two skips of the same person stay two stretches, each its own.
    assert_eq!(
        day(
            &layers,
            &[
                away(A, None, 12, 14, None)?,
                away(A, None, 10, 13, Some(POLICY))?
            ]
        )?,
        [
            "A 08:00-10:00",
            "B 10:00-13:00 skips A (3)",
            "B 13:00-14:00 skips A (5)",
            "A 14:00-18:00",
        ]
    );

    // A cover of higher precedence inside a skip keeps the person's own turn
    // for the cover to take.
    assert_eq!(
        day(
            &layers,
            &[
                away(A, None, 10, 16, None)?,
                away(A, Some(D), 12, 14, None)?
            ]
        )?,
        [
            "A 08:00-10:00",
            "B 10:00-12:00 skips A (5)",
            "D 12:00-14:00 covers A (4)",
            "B 14:00-16:00 skips A (5)",
            "A 16:00-18:00",
        ]
    );
    Ok(())
}

/// Two schedules one policy uses (#16273).
const PRIMARY: &str = "16273000-0000-4000-8000-0000000000e1";
const SECONDARY: &str = "16273000-0000-4000-8000-0000000000e2";

/// The same override, on `SECONDARY` alone.
fn on_secondary(record: UserOverrideRecord) -> UserOverrideRecord {
    UserOverrideRecord {
        on_call_duty_policy_schedule_id: Some(SECONDARY.to_string()),
        ..record
    }
}

#[test]
fn of_every_set_of_overrides_the_narrowest_decides_and_only_where_it_is_for() -> TestResult {
    // The six A can have at once, in the order they count: each of the schedule, the policy and
    // every policy, with a cover and as a skip, whose turn B takes.
    let six = [
        on_secondary(away(A, Some("of the schedule"), 10, 12, None)?),
        on_secondary(away(A, None, 10, 12, None)?),
        away(A, Some("of the policy"), 10, 12, Some(POLICY))?,
        away(A, None, 10, 12, Some(POLICY))?,
        away(A, Some("global"), 10, 12, None)?,
        away(A, None, 10, 12, None)?,
    ];
    for (rank, record) in six.iter().enumerate() {
        assert_eq!(usize::from(record.precedence()), rank);
    }
    let shouted = SECONDARY.to_uppercase();
    let in_schedule = OverrideContext::in_schedule;
    let places: [(OverrideContext<'_>, &[usize]); 7] = [
        (
            in_schedule(SECONDARY).for_policy(Some(POLICY)),
            &[0, 1, 2, 3, 4, 5],
        ),
        (
            in_schedule(&shouted).for_policy(Some(POLICY)),
            &[0, 1, 2, 3, 4, 5],
        ),
        (in_schedule(SECONDARY), &[0, 1, 4, 5]),
        // A policy attached to it later finds it as well, and none of another policy's.
        (
            in_schedule(SECONDARY).for_policy(Some("another")),
            &[0, 1, 4, 5],
        ),
        // Primary keeps to the policy's and the global ones, as before.
        (in_schedule(PRIMARY).for_policy(Some(POLICY)), &[2, 3, 4, 5]),
        (in_schedule(PRIMARY), &[4, 5]),
        (OverrideContext::of_policy(Some(POLICY)), &[2, 3, 4, 5]),
    ];
    let layers = [week_of_a()?];
    let noon = jun1(11, 0, 0)?;
    for picked in 0_u32..64 {
        let mut overrides: Vec<UserOverrideRecord> = Vec::new();
        for (rank, record) in six.iter().enumerate() {
            if picked & (1 << rank) != 0 {
                overrides.push(record.clone());
            }
        }
        for is_reversed in [false, true] {
            if is_reversed {
                overrides.reverse();
            }
            for (context, applicable) in places {
                let decides = applicable.iter().find(|rank| picked & (1 << **rank) != 0);
                let expected = match decides {
                    None => A,
                    Some(rank) if rank % 2 == 1 => B,
                    Some(rank) => six
                        .get(*rank)
                        .and_then(|record| record.route_alerts_to_user_id.as_deref())
                        .ok_or("no such override")?,
                };
                let found = ScheduleResolution::current_on_call(&layers, &overrides, context, noon)
                    .ok_or("nobody is on call")?;
                let case = format!("{picked:06b} {context:?}");
                assert_eq!(found.user_id, expected, "{case}");
                // What the calendar says of it: whose turn it was, and what it is for.
                let meta = found.override_meta;
                assert_eq!(
                    meta.as_ref().map(|meta| usize::from(meta.precedence)),
                    decides.copied(),
                    "{case}"
                );
                if let (Some(meta), Some(rank)) = (meta, decides) {
                    let of_schedule = (*rank < 2).then_some(SECONDARY);
                    let of_policy = (2..4).contains(rank).then_some(POLICY);
                    assert_eq!(meta.original_user_id, A, "{case}");
                    assert_eq!(meta.on_call_duty_policy_schedule_id.as_deref(), of_schedule);
                    assert_eq!(meta.on_call_duty_policy_id.as_deref(), of_policy);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_schedules_own_override_gives_way_to_the_wider_ones_as_it_ends() -> TestResult {
    let layers = [week_of_a()?];
    let overrides = [
        away(A, Some(B), 9, 17, None)?,
        away(A, Some(C), 10, 15, Some(POLICY))?,
        on_secondary(away(A, Some(D), 11, 13, None)?),
    ];
    let of_policy = |schedule| OverrideContext::in_schedule(schedule).for_policy(Some(POLICY));
    assert_eq!(
        day_in(of_policy(SECONDARY), &layers, &overrides)?,
        [
            "A 08:00-09:00",
            "B 09:00-10:00 covers A (4)",
            "C 10:00-11:00 covers A (2)",
            "D 11:00-13:00 covers A (0)",
            "C 13:00-15:00 covers A (2)",
            "B 15:00-17:00 covers A (4)",
            "A 17:00-18:00",
        ]
    );
    assert_eq!(
        day_in(of_policy(PRIMARY), &layers, &overrides)?,
        [
            "A 08:00-09:00",
            "B 09:00-10:00 covers A (4)",
            "C 10:00-15:00 covers A (2)",
            "B 15:00-17:00 covers A (4)",
            "A 17:00-18:00",
        ]
    );
    Ok(())
}

#[test]
fn a_skip_on_a_schedule_hands_the_turn_on_there_and_nowhere_else() -> TestResult {
    let layers = [week_of_a()?];
    // B is away from Secondary as well, for an hour: C has that hour there.
    let overrides = [
        on_secondary(away(A, None, 10, 14, None)?),
        on_secondary(away(B, None, 11, 12, None)?),
    ];
    let secondary = OverrideContext::in_schedule(SECONDARY);
    assert_eq!(
        day_in(secondary, &layers, &overrides)?,
        [
            "A 08:00-10:00",
            "B 10:00-11:00 skips A (1)",
            "C 11:00-12:00 skips A (1)",
            "B 12:00-14:00 skips A (1)",
            "A 14:00-18:00",
        ]
    );
    assert_eq!(
        day_in(OverrideContext::in_schedule(PRIMARY), &layers, &overrides)?,
        ["A 08:00-18:00"]
    );

    // Who is next leaves out whoever is away from the schedule it is asked in.
    let next = |context, overrides: &[UserOverrideRecord]| -> Result<_, AnyError> {
        let at = jun1(11, 30, 0)?;
        Ok(ScheduleResolution::next_in_rotation_user(
            &layers, overrides, context, at,
        ))
    };
    let b_is_away = [on_secondary(away(B, Some(D), 10, 14, None)?)];
    assert_eq!(next(secondary, &b_is_away)?, someone(C));
    assert_eq!(
        next(OverrideContext::in_schedule(PRIMARY), &b_is_away)?,
        someone(B)
    );
    Ok(())
}

/// Whom "next in rotation" pages on June 1 at 11:30 (UTC), with `users` taking
/// week-long turns from June 1 (the first of them on call), for `policy`.
fn next_up(
    users: &[&str],
    overrides: &[UserOverrideRecord],
    policy: Option<&str>,
) -> Result<Option<String>, AnyError> {
    let layer = rotating(
        "L1",
        1,
        users,
        "2026-06-01T00:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    Ok(ScheduleResolution::next_in_rotation_user(
        &[layer],
        overrides,
        OverrideContext::of_policy(policy),
        jun1(11, 30, 0)?,
    ))
}

fn someone(user: &str) -> Option<String> {
    Some(user.to_string())
}

#[test]
fn next_in_rotation_passes_over_whoever_is_away_or_on_call_already() -> TestResult {
    // ScheduleResolution.resolveNextInRotation: the first after the turn in
    // the layer's order who is not away and not on call already.
    let all = [A, B, C, D];
    assert_eq!(next_up(&all, &[], Some(POLICY))?, someone(B));

    // B is away with a cover: C.
    let b_covered = away(B, Some(D), 10, 12, None)?;
    assert_eq!(
        next_up(&all, std::slice::from_ref(&b_covered), Some(POLICY))?,
        someone(C)
    );
    // ... only in the policy the override is for.
    let b_covered_for_policy = away(B, Some(D), 10, 12, Some(POLICY))?;
    assert_eq!(next_up(&all, &[b_covered_for_policy], None)?, someone(B));
    // ... even when the time away ends within the second.
    let mut b_until_just_after = away(B, None, 10, 11, None)?;
    b_until_just_after.ends_at = jun1(11, 30, 0)? + Duration::milliseconds(500);
    assert_eq!(
        next_up(&[A, B, C], &[b_until_just_after], Some(POLICY))?,
        someone(C)
    );

    // A is skipped, so B is on call in A's place: the next after A's turn
    // who is neither of them is C.
    let a_skipped = away(A, None, 10, 12, None)?;
    assert_eq!(next_up(&all, &[a_skipped], Some(POLICY))?, someone(C));

    // A is covered: by D, the next is B; by B, it is C.
    assert_eq!(
        next_up(&[A, B, C], &[away(A, Some(D), 10, 12, None)?], Some(POLICY))?,
        someone(B)
    );
    assert_eq!(
        next_up(&[A, B, C], &[away(A, Some(B), 10, 12, None)?], Some(POLICY))?,
        someone(C)
    );

    // Nobody else in the layer, or everybody else away: nobody.
    assert_eq!(next_up(&[A], &[], Some(POLICY))?, None);
    assert_eq!(
        next_up(&[A, B], &[away(B, None, 10, 12, None)?], Some(POLICY))?,
        None
    );
    Ok(())
}

#[test]
fn an_overrides_ids_are_read_as_node_reads_them_untrimmed() -> TestResult {
    // UserOverrideUtil.isSkip is `!routeAlertsToUserId` and getPrecedence
    // `onCallDutyPolicyId ? 2 : 4`: only an empty id is no id.
    let blank = away(A, Some(" "), 10, 12, Some(" "))?;
    assert!(!blank.is_skip());
    assert_eq!(blank.precedence(), 2);
    let empty = away(A, Some(""), 10, 12, Some(""))?;
    assert!(empty.is_skip());
    assert_eq!(empty.precedence(), 5);
    let none = away(A, None, 10, 12, None)?;
    assert!(none.is_skip());
    assert_eq!(none.precedence(), 5);
    assert_eq!(away(A, None, 10, 12, Some(POLICY))?.precedence(), 3);
    assert_eq!(away(A, Some(B), 10, 12, None)?.precedence(), 4);

    // A cover to " " is a cover: " " is on call in A's place.
    let layers = [week_of_a()?];
    let to_blank = away(A, Some(" "), 10, 12, None)?;
    assert_eq!(on_call_hours(&layers, &[to_blank], &[11])?, people(&[" "]));
    Ok(())
}

#[test]
fn a_time_the_clocks_skip_is_read_an_hour_later_as_moment_reads_it() -> TestResult {
    // On March 8, 2026 New York's clocks go from 02:00 to 03:00. moment reads
    // 02:30 that night as 03:30 (with the offset before the gap): a window
    // from 02:30 starts at 03:30.
    let mut layer = rotating(
        "L1",
        1,
        &[A, B],
        "2026-03-07T05:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    layer.config.timezone = Some("America/New_York".to_string());
    layer.config.restriction_times = daily((2, 30, 0), (10, 0, 0));
    assert_eq!(
        resolve(
            std::slice::from_ref(&layer),
            "2026-03-08T00:00:00Z",
            "2026-03-09T00:00:00Z"
        )?,
        rows(&[(A, "2026-03-08T07:30:00.000Z", "2026-03-08T14:00:00.000Z")])
    );

    // A night shift that ends at 02:30 that night ends at 03:30.
    layer.config.restriction_times = daily((22, 0, 0), (2, 30, 0));
    assert_eq!(
        resolve(&[layer], "2026-03-07T12:00:00Z", "2026-03-09T00:00:00Z")?,
        rows(&[
            (A, "2026-03-08T03:00:00.000Z", "2026-03-08T04:59:59.999Z"),
            (A, "2026-03-08T05:00:00.000Z", "2026-03-08T07:30:00.000Z"),
        ])
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Turns of every length, and the clocks they keep
// ---------------------------------------------------------------------------

#[test]
fn days_of_the_week_count_from_monday() {
    let days = [
        DayOfWeek::Monday,
        DayOfWeek::Tuesday,
        DayOfWeek::Wednesday,
        DayOfWeek::Thursday,
        DayOfWeek::Friday,
        DayOfWeek::Saturday,
        DayOfWeek::Sunday,
    ];
    let offsets: Vec<i64> = days.iter().map(|day| day.days_from_monday()).collect();
    assert_eq!(offsets, [0, 1, 2, 3, 4, 5, 6]);
}

fn each(users: &[&str]) -> Vec<Option<String>> {
    people(users)
}

#[test]
fn turns_by_the_hour_month_and_year_hand_off_when_node_hands_them_off() -> TestResult {
    let hours = rotating(
        "L1",
        1,
        &[A, B, C],
        "2026-06-01T00:00:00Z",
        RotationUnit::Hour,
        8,
    )?;
    assert_eq!(
        on_call_at(
            &[hours],
            &[
                "2026-06-01T07:59:59Z",
                "2026-06-01T08:00:00Z",
                "2026-06-01T15:00:00Z",
                "2026-06-01T16:00:30Z",
                "2026-06-02T00:00:30Z",
            ]
        )?,
        each(&[A, B, B, C, A])
    );

    // From January 31: February 28, then March 28 - a month from the last
    // hand-off, as moment adds them.
    let months = rotating(
        "L1",
        1,
        &[A, B, C],
        "2026-01-31T00:00:00Z",
        RotationUnit::Month,
        1,
    )?;
    assert_eq!(
        on_call_at(
            &[months],
            &[
                "2026-02-27T12:00:00Z",
                "2026-02-28T12:00:00Z",
                "2026-03-27T12:00:00Z",
                "2026-03-28T12:00:00Z",
                "2026-04-28T12:00:00Z",
            ]
        )?,
        each(&[A, B, B, C, A])
    );

    // From February 29, 2024: February 28 in the years with no 29th.
    let years = rotating(
        "L1",
        1,
        &[A, B],
        "2024-02-29T00:00:00Z",
        RotationUnit::Year,
        1,
    )?;
    assert_eq!(
        on_call_at(
            &[years],
            &[
                "2025-02-27T12:00:00Z",
                "2025-02-28T12:00:00Z",
                "2026-02-27T12:00:00Z",
                "2026-02-28T12:00:00Z",
            ]
        )?,
        each(&[A, B, B, A])
    );
    Ok(())
}

#[test]
fn daily_turns_hand_off_at_the_same_local_hour_across_a_clock_change() -> TestResult {
    // Noon in New York each day: the day the clocks go back is 25 hours
    // long, the day they go forward 23.
    let mut autumn = rotating(
        "L1",
        1,
        &[A, B],
        "2026-10-31T16:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    autumn.config.timezone = Some("America/New_York".to_string());
    assert_eq!(
        on_call_at(&[autumn], &["2026-11-01T16:30:00Z", "2026-11-01T17:00:30Z"])?,
        each(&[A, B])
    );

    let mut spring = rotating(
        "L1",
        1,
        &[A, B],
        "2026-03-07T17:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    spring.config.timezone = Some("America/New_York".to_string());
    assert_eq!(
        on_call_at(&[spring], &["2026-03-08T15:59:59Z", "2026-03-08T16:00:30Z"])?,
        each(&[A, B])
    );
    Ok(())
}

/// #20729: the page tests of the Dashboard hold its timeline to the same schedule and shifts, in
/// browsers of three zones (`OnCallScheduleWithoutZoneCases.tsx`).
#[test]
fn a_schedule_without_a_time_zone_it_knows_is_paged_in_utc() -> TestResult {
    for zone in [None, Some(""), Some("Mars/Olympus"), Some("UTC")] {
        let mut office = rotating(
            "L1",
            1,
            &[A, B],
            "2026-01-05T09:00:00Z",
            RotationUnit::Day,
            1,
        )?;
        office.config.hand_off_time = t("2026-01-06T09:00:00Z")?;
        office.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
        let mut rest = rotating(
            "L2",
            2,
            &[C, D],
            "2026-01-31T20:00:00Z",
            RotationUnit::Month,
            1,
        )?;
        rest.config.hand_off_time = t("2026-02-28T20:00:00Z")?;
        for layer in [&mut office, &mut rest] {
            layer.config.timezone = zone.map(str::to_string);
        }

        assert_eq!(
            on_call_at(
                &[office, rest],
                &[
                    "2026-07-28T08:59:00Z",
                    "2026-07-28T09:00:30Z",
                    "2026-07-28T16:59:00Z",
                    "2026-07-28T17:00:30Z",
                    "2026-07-28T19:59:00Z",
                    "2026-07-28T20:00:30Z",
                    "2026-07-29T08:59:00Z",
                    "2026-07-29T09:00:30Z",
                    "2026-07-29T16:59:00Z",
                    "2026-07-29T17:00:30Z",
                    "2026-07-30T08:59:00Z",
                    "2026-07-30T09:00:30Z",
                ]
            )?,
            each(&[D, A, A, D, D, C, C, B, B, C, C, A]),
            "{zone:?}"
        );
    }
    Ok(())
}

#[test]
fn a_rotation_steps_months_as_moment_adds_them() -> TestResult {
    let utc_clock = parse_timezone(Some("UTC"));
    let month = RotationInterval::new(RotationUnit::Month, 1);
    let step = |from: &str, sign: i32| -> Result<String, AnyError> {
        Ok(iso(step_rotation(t(from)?, month, utc_clock, sign)))
    };
    assert_eq!(step("2028-01-31T00:00:00Z", 1)?, "2028-02-29T00:00:00.000Z");
    assert_eq!(step("2026-01-31T00:00:00Z", 1)?, "2026-02-28T00:00:00.000Z");
    assert_eq!(step("2026-03-31T00:00:00Z", 1)?, "2026-04-30T00:00:00.000Z");
    assert_eq!(step("2026-11-30T00:00:00Z", 1)?, "2026-12-30T00:00:00.000Z");
    assert_eq!(step("2026-12-31T00:00:00Z", 1)?, "2027-01-31T00:00:00.000Z");
    assert_eq!(
        step("2026-03-31T00:00:00Z", -1)?,
        "2026-02-28T00:00:00.000Z"
    );
    // No step at all leaves the time as it is.
    assert_eq!(step("2026-03-31T09:00:00Z", 0)?, "2026-03-31T09:00:00.000Z");

    let fortnight = RotationInterval::new(RotationUnit::Week, 2);
    assert_eq!(
        iso(step_rotation(
            t("2026-06-01T09:00:00Z")?,
            fortnight,
            utc_clock,
            1
        )),
        "2026-06-15T09:00:00.000Z"
    );
    Ok(())
}

#[test]
fn a_time_the_clocks_repeat_is_its_first_occurrence() -> TestResult {
    // New York's clocks go back from 02:00 to 01:00 on November 1, 2026:
    // 01:00 to 01:30 is the first time round, in daylight time.
    let mut layer = rotating(
        "L1",
        1,
        &[A, B],
        "2026-10-31T04:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    layer.config.timezone = Some("America/New_York".to_string());
    layer.config.restriction_times = daily((1, 0, 0), (1, 30, 0));
    assert_eq!(
        resolve(&[layer], "2026-11-01T00:00:00Z", "2026-11-02T00:00:00Z")?,
        rows(&[(A, "2026-11-01T05:00:00.000Z", "2026-11-01T05:30:00.000Z")])
    );
    Ok(())
}

/// British Columbia is on UTC-7 all year from 2026-11-01 (tzdata 2026b; #9999, #14528), as
/// `packages/Common/Tests/Types/TimezoneBritishColumbia.test.ts` pins it for the browser: a
/// turn handed off at 09:00 in Vancouver is handed off at 16:00 UTC that day and all winter.
/// With the 2025b data the server had, Vancouver fell back to UTC-8 and every hand-off
/// moved to 17:00 UTC. Los Angeles still falls back.
#[test]
fn a_turn_in_british_columbia_hands_off_at_09_00_utc_minus_7_from_2026_11_01() -> TestResult {
    for zone in ["America/Vancouver", "Canada/Pacific"] {
        // A from 09:00 on 2026-10-30, then B, then A, ... each day at 09:00.
        let mut layer = rotating(
            "L1",
            1,
            &[A, B],
            "2026-10-30T16:00:00Z",
            RotationUnit::Day,
            1,
        )?;
        layer.config.timezone = Some(zone.to_string());
        assert_eq!(
            on_call_at(
                &[layer],
                &[
                    "2026-11-01T15:59:59Z",
                    "2026-11-01T16:00:30Z",
                    "2026-11-02T15:59:59Z",
                    "2026-11-02T16:00:30Z",
                    "2026-12-15T15:59:59Z",
                    "2026-12-15T16:00:30Z",
                ]
            )?,
            each(&[B, A, A, B, B, A]),
            "{zone}"
        );
    }

    let mut los_angeles = rotating(
        "L1",
        1,
        &[A, B],
        "2026-10-30T16:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    los_angeles.config.timezone = Some("America/Los_Angeles".to_string());
    assert_eq!(
        on_call_at(
            &[los_angeles],
            &[
                "2026-11-01T16:59:59Z",
                "2026-11-01T17:00:30Z",
                "2026-12-15T16:59:59Z",
                "2026-12-15T17:00:30Z",
            ]
        )?,
        each(&[B, A, B, A])
    );
    Ok(())
}

/// Working hours of 09:00 to 17:00 in Vancouver are 16:00 to 00:00 UTC in December 2026, not
/// 17:00 to 01:00 as with the 2025b data the server had (#14528).
#[test]
fn working_hours_in_british_columbia_keep_utc_minus_7_in_winter() -> TestResult {
    let mut layer = rotating("L1", 1, &[A], "2026-11-30T08:00:00Z", RotationUnit::Week, 1)?;
    layer.config.timezone = Some("America/Vancouver".to_string());
    layer.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    assert_eq!(
        resolve(&[layer], "2026-12-01T00:00:00Z", "2026-12-03T00:00:00Z")?,
        rows(&[
            (A, "2026-12-01T16:00:00.000Z", "2026-12-02T00:00:00.000Z"),
            (A, "2026-12-02T16:00:00.000Z", "2026-12-03T00:00:00.000Z"),
        ])
    );
    Ok(())
}

/// A time of day, `(hour, minute, second)`.
type Clock = (u32, u32, u32);

/// On call each week from one day and time to another, on the layer's clock.
fn weekly(windows: &[(DayOfWeek, Clock, DayOfWeek, Clock)]) -> RestrictionTimes {
    RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: windows
            .iter()
            .map(|(start_day, from, end_day, to)| WeeklyRestriction {
                start_day: *start_day,
                start_time: WallClockTime::new(from.0, from.1, from.2),
                end_day: *end_day,
                end_time: WallClockTime::new(to.0, to.1, to.2),
            })
            .collect(),
    }
}

#[test]
fn a_weekly_restriction_keeps_the_layer_to_its_windows() -> TestResult {
    // Monday 09:00 to Friday 17:00 in New York.
    let mut working_week = rotating(
        "L1",
        1,
        &[A, B],
        "2026-06-01T04:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    working_week.config.timezone = Some("America/New_York".to_string());
    working_week.config.restriction_times =
        weekly(&[(DayOfWeek::Monday, (9, 0, 0), DayOfWeek::Friday, (17, 0, 0))]);
    assert_eq!(
        resolve(
            &[working_week],
            "2026-06-01T00:00:00Z",
            "2026-06-08T00:00:00Z"
        )?,
        rows(&[(A, "2026-06-01T13:00:00.000Z", "2026-06-05T21:00:00.000Z")])
    );

    // Wednesday's working day, and Saturday 10:00 to Sunday 10:00.
    let mut two = rotating(
        "L1",
        1,
        &[A, B],
        "2026-06-01T00:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    two.config.restriction_times = weekly(&[
        (
            DayOfWeek::Wednesday,
            (9, 0, 0),
            DayOfWeek::Wednesday,
            (17, 0, 0),
        ),
        (
            DayOfWeek::Saturday,
            (10, 0, 0),
            DayOfWeek::Sunday,
            (10, 0, 0),
        ),
    ]);
    assert_eq!(
        resolve(&[two], "2026-06-01T00:00:00Z", "2026-06-08T00:00:00Z")?,
        rows(&[
            (A, "2026-06-03T09:00:00.000Z", "2026-06-03T17:00:00.000Z"),
            (A, "2026-06-06T10:00:00.000Z", "2026-06-07T10:00:00.000Z"),
        ])
    );

    // From Wednesday 17:00 round the week to Wednesday 09:00.
    let mut all_but_wednesday = rotating(
        "L1",
        1,
        &[A, B],
        "2026-06-01T00:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    all_but_wednesday.config.restriction_times = weekly(&[(
        DayOfWeek::Wednesday,
        (17, 0, 0),
        DayOfWeek::Wednesday,
        (9, 0, 0),
    )]);
    assert_eq!(
        resolve(
            std::slice::from_ref(&all_but_wednesday),
            "2026-06-01T00:00:00Z",
            "2026-06-08T00:00:00Z"
        )?,
        rows(&[
            (A, "2026-06-01T00:00:00.000Z", "2026-06-03T09:00:00.000Z"),
            (A, "2026-06-03T17:00:00.000Z", "2026-06-08T00:00:00.000Z"),
        ])
    );

    // A window that ends as it starts holds no time, weekly or daily.
    all_but_wednesday.config.restriction_times = weekly(&[(
        DayOfWeek::Wednesday,
        (9, 0, 0),
        DayOfWeek::Wednesday,
        (9, 0, 0),
    )]);
    assert_eq!(
        resolve(
            std::slice::from_ref(&all_but_wednesday),
            "2026-06-01T00:00:00Z",
            "2026-06-08T00:00:00Z"
        )?,
        rows(&[])
    );
    all_but_wednesday.config.restriction_times = daily((9, 0, 0), (9, 0, 0));
    assert_eq!(
        resolve(
            &[all_but_wednesday],
            "2026-06-01T00:00:00Z",
            "2026-06-08T00:00:00Z"
        )?,
        rows(&[])
    );
    Ok(())
}

#[test]
fn working_hours_read_a_restriction_with_no_window_as_open() -> TestResult {
    let utc_clock = parse_timezone(Some("UTC"));
    let (from, to) = (jun1(8, 0, 0)?, jun1(18, 0, 0)?);
    let whole = vec![(from, to)];

    // Nothing to read in no time at all.
    assert_eq!(
        apply_restrictions(from, from, &daily((9, 0, 0), (17, 0, 0)), utc_clock),
        []
    );
    // No restriction, a Daily one with no window, a Weekly one with no
    // windows: open all along.
    assert_eq!(
        apply_restrictions(from, to, &RestrictionTimes::default(), utc_clock),
        whole
    );
    let daily_without_window = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: None,
        weekly_restriction_times: Vec::new(),
    };
    assert_eq!(
        apply_restrictions(from, to, &daily_without_window, utc_clock),
        whole
    );
    assert_eq!(apply_restrictions(from, to, &weekly(&[]), utc_clock), whole);
    Ok(())
}

#[test]
fn holidays_are_cut_out_of_the_time_on_call() -> TestResult {
    let utc_clock = parse_timezone(Some("UTC"));
    let la_clock = parse_timezone(Some("America/Los_Angeles"));
    let cph_clock = parse_timezone(Some("Europe/Copenhagen"));
    let dt = |d: u32, h: u32| -> Result<DateTime<Utc>, AnyError> {
        Utc.with_ymd_and_hms(2026, 6, d, h, 0, 0)
            .single()
            .ok_or_else(|| "dt".into())
    };
    let on_call = vec![(dt(1, 0)?, dt(4, 0)?)];
    let jun2 = HolidayDates::new(Some("Company Day".to_string()), "2026-06-02", "2026-06-02");
    let invalid = HolidayDates::new(None, "2026-06-05", "2026-06-03");

    // In UTC: 2026-06-02 cuts [Jun 2 00:00Z, Jun 3 00:00Z).
    assert_eq!(
        subtract_holidays(on_call.clone(), &[jun2.clone(), invalid.clone()], utc_clock),
        [(dt(1, 0)?, dt(2, 0)?), (dt(3, 0)?, dt(4, 0)?)]
    );
    // In America/Los_Angeles (PDT = UTC-7): 2026-06-02 cuts [Jun 2 07:00Z, Jun 3 07:00Z).
    assert_eq!(
        subtract_holidays(on_call.clone(), std::slice::from_ref(&jun2), la_clock),
        [(dt(1, 0)?, dt(2, 7)?), (dt(3, 7)?, dt(4, 0)?)]
    );
    // In Europe/Copenhagen (CEST = UTC+2): 2026-06-02 cuts [Jun 1 22:00Z, Jun 2 22:00Z).
    assert_eq!(
        subtract_holidays(on_call.clone(), &[jun2], cph_clock),
        [(dt(1, 0)?, dt(1, 22)?), (dt(2, 22)?, dt(4, 0)?)]
    );
    assert_eq!(subtract_holidays(Vec::new(), &[invalid], utc_clock), []);
    assert_eq!(subtract_holidays(on_call.clone(), &[], utc_clock), on_call);

    // Working hours skip whole-day holidays on the working-hours timezone clock.
    let mon_to_fri_8_to_16 = RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: [
            DayOfWeek::Monday,
            DayOfWeek::Tuesday,
            DayOfWeek::Wednesday,
            DayOfWeek::Thursday,
            DayOfWeek::Friday,
        ]
        .into_iter()
        .map(|day| WeeklyRestriction {
            start_day: day,
            start_time: WallClockTime::new(8, 0, 0),
            end_day: day,
            end_time: WallClockTime::new(16, 0, 0),
        })
        .collect(),
    };
    let christmas = HolidayDates::new(Some("Christmas".to_string()), "2026-12-25", "2026-12-25");
    // Thu 2026-12-24 17:00 CET (= 16:00Z), Fri Dec 25 is a holiday -> Mon Dec 28 08:00 CET (= 07:00Z).
    let thu_evening = Utc
        .with_ymd_and_hms(2026, 12, 24, 16, 0, 0)
        .single()
        .ok_or("dt")?;
    let mon_morning = Utc
        .with_ymd_and_hms(2026, 12, 28, 7, 0, 0)
        .single()
        .ok_or("dt")?;
    assert_eq!(
        ou_domain_incidents::schedule_math::working_hours_next_start(
            &mon_to_fri_8_to_16,
            Some("Europe/Copenhagen"),
            &[christmas],
            thu_evening,
        ),
        Some(mon_morning)
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The layer engine's limits (Layer.ts getLayerEventsWithMeta)
// ---------------------------------------------------------------------------

#[test]
fn a_layer_with_nobody_or_no_time_in_the_window_has_no_turns() -> TestResult {
    let caps = SimulationCaps::default();
    let mut nobody = week_of_a()?;
    nobody.users.clear();
    assert_eq!(
        LayerUtil::get_layer_events_with_meta(&nobody, jun1(8, 0, 0)?, jun1(18, 0, 0)?, caps),
        (Vec::new(), false, Vec::new())
    );

    let layer = week_of_a()?;
    assert_eq!(
        LayerUtil::get_layer_events_with_meta(&layer, jun1(18, 0, 0)?, jun1(8, 0, 0)?, caps),
        (Vec::new(), false, Vec::new())
    );
    // A window that ends before the layer starts.
    assert_eq!(
        LayerUtil::get_layer_events_with_meta(
            &layer,
            t("2026-05-01T00:00:00Z")?,
            t("2026-05-31T00:00:00Z")?,
            caps
        ),
        (Vec::new(), false, Vec::new())
    );
    Ok(())
}

#[test]
fn a_layer_stops_at_its_cap_of_turns_in_the_window_and_says_so() -> TestResult {
    let caps = SimulationCaps {
        pre_window_cap: 10,
        in_window_cap: 2,
    };
    let (from, to) = (t("2026-06-01T00:00:00Z")?, t("2026-06-06T00:00:00Z")?);

    let daily_turns = rotating(
        "L1",
        1,
        &[A, B, C],
        "2026-06-01T00:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    let (events, truncated, _) =
        LayerUtil::get_layer_events_with_meta(&daily_turns, from, to, caps);
    assert!(truncated);
    assert_eq!(
        shifts(&events),
        rows(&[
            (A, "2026-06-01T00:00:00.000Z", "2026-06-02T00:00:00.000Z"),
            (B, "2026-06-02T00:00:00.000Z", "2026-06-03T00:00:00.000Z"),
        ])
    );

    let mut office_hours = daily_turns;
    office_hours.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let (events, truncated, _) =
        LayerUtil::get_layer_events_with_meta(&office_hours, from, to, caps);
    assert!(truncated);
    assert_eq!(
        shifts(&events),
        rows(&[
            (A, "2026-06-01T09:00:00.000Z", "2026-06-01T17:00:00.000Z"),
            (B, "2026-06-02T09:00:00.000Z", "2026-06-02T17:00:00.000Z"),
        ])
    );
    Ok(())
}

#[test]
fn a_restricted_layer_checkpoints_its_turn_every_256_turns() -> TestResult {
    // Office hours with a daily turn from January 1: the 256th turn ends as
    // September 14 starts, with B next.
    let mut layer = rotating(
        "L1",
        1,
        &[A, B, C],
        "2026-01-01T00:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    layer.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let (events, truncated, checkpoints) = LayerUtil::get_layer_events_with_meta(
        &layer,
        t("2026-09-14T12:00:00Z")?,
        t("2026-09-14T13:00:00Z")?,
        SimulationCaps::default(),
    );
    assert!(!truncated);
    assert_eq!(
        shifts(&events),
        rows(&[(B, "2026-09-14T12:00:00.000Z", "2026-09-14T13:00:00.000Z")])
    );
    assert_eq!(
        checkpoints,
        [RotationCheckpoint {
            period_start: t("2026-09-14T00:00:00Z")?,
            user_index: 1,
        }]
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Layers merged by priority (Layer.ts removeOverlappingEvents)
// ---------------------------------------------------------------------------

#[test]
fn a_higher_layer_carves_the_lower_one_with_a_second_either_side() -> TestResult {
    // The higher layer starts a second into the lower one's turn: nothing of
    // the lower one is left before it.
    let mut high = rotating("L1", 1, &[A], "2026-06-01T00:00:00Z", RotationUnit::Week, 1)?;
    high.config.restriction_times = daily((9, 0, 1), (17, 0, 0));
    let low = rotating("L2", 2, &[C], "2026-06-01T00:00:00Z", RotationUnit::Week, 1)?;
    assert_eq!(
        resolve(
            &[high.clone(), low],
            "2026-06-01T09:00:00Z",
            "2026-06-01T18:00:00Z"
        )?,
        rows(&[
            (A, "2026-06-01T09:00:01.000Z", "2026-06-01T17:00:00.000Z"),
            (C, "2026-06-01T17:00:01.000Z", "2026-06-01T18:00:00.000Z"),
        ])
    );

    // A lower turn that starts inside the higher layer's time resumes a
    // second after it; one that ends inside it is cut a second before it.
    high.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let mut handing_off_at_noon = rotating(
        "L2",
        2,
        &[C, D],
        "2026-05-31T12:00:00Z",
        RotationUnit::Day,
        1,
    )?;
    handing_off_at_noon.config.hand_off_time = t("2026-05-31T12:00:00Z")?;
    assert_eq!(
        resolve(
            &[high, handing_off_at_noon],
            "2026-06-01T00:00:00Z",
            "2026-06-02T00:00:00Z"
        )?,
        rows(&[
            (C, "2026-06-01T00:00:00.000Z", "2026-06-01T08:59:59.000Z"),
            (A, "2026-06-01T09:00:00.000Z", "2026-06-01T17:00:00.000Z"),
            (D, "2026-06-01T17:00:01.000Z", "2026-06-02T00:00:00.000Z"),
        ])
    );

    // A lower layer wholly inside the higher one's time is not on call at all.
    let always = rotating("L1", 1, &[A], "2026-06-01T00:00:00Z", RotationUnit::Week, 1)?;
    let mut late_morning = rotating("L2", 2, &[C], "2026-06-01T00:00:00Z", RotationUnit::Week, 1)?;
    late_morning.config.restriction_times = daily((10, 0, 0), (12, 0, 0));
    assert_eq!(
        resolve(
            &[always, late_morning],
            "2026-06-01T08:00:00Z",
            "2026-06-01T18:00:00Z"
        )?,
        rows(&[(A, "2026-06-01T08:00:00.000Z", "2026-06-01T18:00:00.000Z")])
    );
    Ok(())
}

/// A schedule in which a higher layer takes over from the one below: what makes it take over,
/// its layers, who is away, and when.
type TakeOver = (
    &'static str,
    Vec<LayerInput>,
    Vec<UserOverrideRecord>,
    DateTime<Utc>,
);

/// A and C on the higher layer, B and D around the clock below.
fn take_overs() -> Result<Vec<TakeOver>, AnyError> {
    let start = "2026-05-30T00:00:00Z";
    let below = rotating("below", 9, &[B, D], start, RotationUnit::Week, 1)?;
    let above = rotating("above", 1, &[A, C], start, RotationUnit::Week, 1)?;
    let mut office = above.clone();
    office.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let mut evening = rotating("evening", 5, &[C, A], start, RotationUnit::Week, 1)?;
    evening.config.restriction_times = daily((17, 0, 0), (21, 0, 0));
    let mut on_holiday = above.clone();
    on_holiday.holidays = vec![HolidayDates::new(None, "2026-05-31", "2026-05-31")];
    let mut later = above.clone();
    later.config.start_date_time_of_layer = jun1(9, 0, 0)?;
    later.config.hand_off_time = jun1(9, 0, 0)?;
    let away = vec![away(A, None, 6, 9, None)?, away(C, None, 6, 9, None)?];
    let nine = jun1(9, 0, 0)?;
    let two = |above: &LayerInput| vec![above.clone(), below.clone()];
    let three = vec![office.clone(), evening, below.clone()];
    Ok(vec![
        ("office hours begin", two(&office), Vec::new(), nine),
        (
            "so do those of the first of three layers",
            three.clone(),
            Vec::new(),
            nine,
        ),
        ("the evening follows", three, Vec::new(), jun1(17, 0, 0)?),
        (
            "a holiday ends",
            two(&on_holiday),
            Vec::new(),
            jun1(0, 0, 0)?,
        ),
        ("everybody is back", two(&above), away, nine),
        ("the layer starts", two(&later), Vec::new(), nine),
    ])
}

/// A schedule whose layers cover the whole day has somebody on call at every moment, and
/// somebody who comes next: also in the last second before a higher layer takes over.
#[test]
fn somebody_is_on_call_in_the_second_before_a_layer_takes_over() -> TestResult {
    for (what, layers, overrides, at) in take_overs()? {
        for before in [2000, 1000, 999, 500, 1, 0, -1] {
            let moment = at - Duration::milliseconds(before);
            let on_call = ScheduleResolution::current_on_call_user(
                &layers,
                &overrides,
                OverrideContext::default(),
                moment,
            );
            let on_call = on_call.ok_or(format!("{what}: nobody {before} ms before"))?;
            if before <= 0 {
                assert!([A, C].contains(&on_call.as_str()), "{what}: {on_call}");
            }
            // Whoever is on call, the other person of the same layer comes next.
            let next = match on_call.as_str() {
                A => C,
                C => A,
                B => D,
                _ => B,
            };
            assert_eq!(
                ScheduleResolution::next_in_rotation(
                    &layers,
                    &overrides,
                    OverrideContext::default(),
                    moment
                ),
                NextInRotation::Person(next.to_string()),
                "{what}: {before} ms before, with {on_call} on call"
            );
        }
    }
    Ok(())
}

/// Whatever second of a minute people hand off at, the roster changes hands when the pages do, and
/// whom it names next is whom they go to.
#[test]
fn the_roster_changes_hands_when_the_pages_do() -> TestResult {
    for start in [
        "2026-06-01T16:01:00.000Z",
        "2026-06-01T16:01:00.234Z",
        "2026-06-01T16:01:01.000Z",
        "2026-06-01T16:01:01.234Z",
        "2026-06-01T16:01:30.500Z",
        "2026-06-01T16:01:59.000Z",
        "2026-06-01T16:01:59.234Z",
    ] {
        let turns = [rotating("L1", 1, &[A, B, C], start, RotationUnit::Day, 1)?];
        let day = Duration::days(1);
        let hand_off = t(start)? + day * 2;
        let now = hand_off - Duration::hours(3);
        let roster = ScheduleResolution::roster_snapshot(
            &turns,
            &[],
            OverrideContext::default(),
            false,
            now,
        );
        let person = |user: &str| Some(user.to_string());
        assert_eq!(
            (
                roster.current_user_id,
                roster.roster_start_at,
                roster.roster_handoff_at
            ),
            (person(B), Some(hand_off - day), Some(hand_off)),
            "{start}"
        );
        assert_eq!(
            (
                roster.next_user_id,
                roster.roster_next_start_at,
                roster.roster_next_handoff_at
            ),
            (person(C), Some(hand_off), Some(hand_off + day)),
            "{start}"
        );
        let paged = |at| {
            ScheduleResolution::current_on_call_user(&turns, &[], OverrideContext::default(), at)
        };
        assert_eq!(
            [paged(hand_off - Duration::milliseconds(1)), paged(hand_off)],
            [person(B), person(C)],
            "{start}"
        );
    }
    Ok(())
}

/// The roster at `now` says who is on call and who is next, and from when to when each is, as the
/// timeline of the years around does.
fn assert_as_in_the_timeline(
    layers: &[LayerInput],
    overrides: &[UserOverrideRecord],
    now: DateTime<Utc>,
) {
    let years = Duration::days(1_500);
    let caps = SimulationCaps::default();
    let (from, until) = (now - years, now + years);
    let resolved = ScheduleResolution::resolve(
        layers,
        overrides,
        OverrideContext::default(),
        from,
        until,
        caps,
    );
    let shifts = group_events_into_timeline_shifts(&resolved.events);
    let timeline = roster_state(&shifts, now, None);
    let roster = ScheduleResolution::roster_snapshot(
        layers,
        overrides,
        OverrideContext::default(),
        false,
        now,
    );
    let stated = |shift: Option<RosterShift>| {
        shift.map(|shift| (shift.user_id, shift.start, shift.end, shift.turn_ends_at))
    };
    let on_call = roster
        .current_user_id
        .zip(roster.roster_start_at.zip(roster.roster_handoff_at))
        .map(|(user, (start, end))| (user, start, end, roster.current_turn_ends_at));
    let next = roster
        .next_user_id
        .zip(
            roster
                .roster_next_start_at
                .zip(roster.roster_next_handoff_at),
        )
        .map(|(user, (start, end))| (user, start, end, roster.next_turn_ends_at));
    assert_eq!(on_call, stated(timeline.current), "on call at {now}");
    assert_eq!(next, stated(timeline.next), "next at {now}");
}

/// The roster names the beginning and the end of a turn however long that is, and of the one after
/// it. So it says the same whenever it is read during a turn, and is not written again.
#[test]
fn the_roster_names_the_whole_of_a_turn_however_long_it_is() -> TestResult {
    let start = "2026-01-05T09:00:00Z";
    for (unit, count) in [
        (RotationUnit::Week, 1),
        (RotationUnit::Day, 45),
        (RotationUnit::Month, 2),
        (RotationUnit::Month, 3),
        (RotationUnit::Month, 12),
        (RotationUnit::Year, 1),
    ] {
        let layers = [rotating("L1", 1, &[A, B, C], start, unit, count)?];
        for days in [0, 1, 29, 31, 58, 89, 150, 364, 366, 500] {
            let now = t(start)? + Duration::days(days) + Duration::hours(3);
            assert_as_in_the_timeline(&layers, &[], now);
        }
    }

    let quarterly = [rotating("L1", 1, &[A, B], start, RotationUnit::Month, 3)?];
    let read = |at: &str| -> Result<_, AnyError> {
        let now = t(at)?;
        Ok(ScheduleResolution::roster_snapshot(
            &quarterly,
            &[],
            OverrideContext::default(),
            false,
            now,
        ))
    };
    let roster = read("2026-02-20T10:11:12Z")?;
    assert_eq!(
        [
            roster.roster_start_at,
            roster.roster_handoff_at,
            roster.roster_next_start_at,
            roster.roster_next_handoff_at
        ],
        [
            Some(t(start)?),
            Some(t("2026-04-05T09:00:00Z")?),
            Some(t("2026-04-05T09:00:00Z")?),
            Some(t("2026-07-05T09:00:00Z")?)
        ]
    );
    assert_eq!(read("2026-03-28T01:02:03Z")?, roster);

    // The first turn of a weekly rotation that hands off for the first time after five months.
    let mut late = rotating("L1", 1, &[A, B], start, RotationUnit::Week, 1)?;
    late.config.hand_off_time = t("2026-06-05T09:00:00Z")?;
    let roster = ScheduleResolution::roster_snapshot(
        std::slice::from_ref(&late),
        &[],
        OverrideContext::default(),
        false,
        t("2026-02-20T10:11:12Z")?,
    );
    assert_eq!(roster.roster_start_at, Some(t(start)?));
    assert_eq!(roster.roster_handoff_at, Some(t("2026-06-05T09:00:00Z")?));
    assert_eq!(
        roster.roster_next_handoff_at,
        Some(t("2026-06-12T09:00:00Z")?)
    );

    // During the office hours of half a year: until when they go on is part of the message.
    let mut office = rotating(
        "L1",
        1,
        &[A, B],
        "2026-01-05T00:00:00Z",
        RotationUnit::Month,
        6,
    )?;
    office.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let office = [office];
    for at in [
        "2026-01-20T10:00:00Z",
        "2026-01-20T20:00:00Z",
        "2026-06-20T10:00:00Z",
    ] {
        assert_as_in_the_timeline(&office, &[], t(at)?);
    }
    let january = t("2026-01-20T10:00:00Z")?;
    let roster = ScheduleResolution::roster_snapshot(
        &office,
        &[],
        OverrideContext::default(),
        false,
        january,
    );
    assert_eq!(
        roster.current_turn_ends_at,
        Some(t("2026-07-04T17:00:00Z")?)
    );
    Ok(())
}

/// Somebody who stands in for a few days of a long turn is on call for these, and one who stands in
/// for half a year for all of it, over all the turns of the person who is away.
#[test]
fn the_roster_names_the_whole_of_a_cover() -> TestResult {
    let away = |from: &str, until: &str| -> Result<_, AnyError> {
        Ok([UserOverrideRecord {
            override_user_id: A.to_string(),
            route_alerts_to_user_id: Some(D.to_string()),
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: None,
            starts_at: t(from)?,
            ends_at: t(until)?,
            cover_is_no_member: false,
        }])
    };
    let start = "2026-01-05T09:00:00Z";
    let quarterly = [rotating("L1", 1, &[A, B], start, RotationUnit::Month, 3)?];
    let weekly = [rotating("L1", 1, &[A], start, RotationUnit::Week, 1)?];
    let a_week = away("2026-02-16T09:00:00Z", "2026-02-23T09:00:00Z")?;
    let half_a_year = away("2026-02-01T12:00:00Z", "2026-08-03T12:00:00Z")?;
    for (layers, overrides, now, on_call, next) in [
        (
            &quarterly,
            &a_week,
            "2026-02-12T12:00:00Z",
            (A, "2026-01-05T09:00", "2026-02-16T09:00"),
            (D, "2026-02-16T09:00", "2026-02-23T09:00"),
        ),
        (
            &quarterly,
            &a_week,
            "2026-02-18T12:00:00Z",
            (D, "2026-02-16T09:00", "2026-02-23T09:00"),
            (A, "2026-02-23T09:00", "2026-04-05T09:00"),
        ),
        (
            &quarterly,
            &a_week,
            "2026-03-30T12:00:00Z",
            (A, "2026-02-23T09:00", "2026-04-05T09:00"),
            (B, "2026-04-05T09:00", "2026-07-05T09:00"),
        ),
        (
            &weekly,
            &half_a_year,
            "2026-04-20T12:00:00Z",
            (D, "2026-02-01T12:00", "2026-08-03T12:00"),
            (A, "2026-08-03T12:00", "2026-08-10T09:00"),
        ),
    ] {
        let minute = |at: DateTime<Utc>| at.format("%Y-%m-%dT%H:%M").to_string();
        let some = |text: &str| Some(text.to_string());
        let roster = ScheduleResolution::roster_snapshot(
            layers,
            overrides,
            OverrideContext::default(),
            false,
            t(now)?,
        );
        assert_eq!(
            (
                roster.current_user_id,
                roster.roster_start_at.map(minute),
                roster.roster_handoff_at.map(minute)
            ),
            (some(on_call.0), some(on_call.1), some(on_call.2)),
            "on call at {now}"
        );
        assert_eq!(
            (
                roster.next_user_id,
                roster.roster_next_start_at.map(minute),
                roster.roster_next_handoff_at.map(minute)
            ),
            (some(next.0), some(next.1), some(next.2)),
            "next at {now}"
        );
    }
    Ok(())
}

/// In the time of a turn that lasts for decades, an hourly layer has more turns than are gone
/// through. The roster names who is on call all the same, whichever of the two comes first.
#[test]
fn a_turn_of_decades_beside_an_hourly_one_names_who_is_on_call() -> TestResult {
    let start = "1990-01-01T00:00:00Z";
    let now = t("2026-12-01T12:30:00Z")?;
    for (decades, hourly) in [(1, 2), (2, 1)] {
        let layers = [
            rotating("L1", decades, &[A, B], start, RotationUnit::Year, 60)?,
            rotating("L2", hourly, &[C, D], start, RotationUnit::Hour, 1)?,
        ];
        let roster = ScheduleResolution::roster_snapshot(
            &layers,
            &[],
            OverrideContext::default(),
            false,
            now,
        );
        let paged =
            ScheduleResolution::current_on_call_user(&layers, &[], OverrideContext::default(), now);
        assert!(paged.is_some());
        assert_eq!(roster.current_user_id, paged, "decades {decades}");
    }
    Ok(())
}

/// Nobody is on call in a schedule outside its hours, up to the second in which they begin.
#[test]
fn nobody_is_on_call_outside_the_hours_of_a_schedule() -> TestResult {
    let mut office = rotating(
        "L1",
        1,
        &[A, B],
        "2026-05-30T00:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    office.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let layers = [office];
    let nine = jun1(9, 0, 0)?;
    let five = jun1(17, 0, 0)?;
    for at in [
        nine - Duration::hours(1),
        nine - Duration::milliseconds(1001),
        five,
        five + Duration::hours(1),
    ] {
        assert_eq!(
            ScheduleResolution::current_on_call_user(&layers, &[], OverrideContext::default(), at),
            None,
            "{at}"
        );
        assert_eq!(
            ScheduleResolution::next_in_rotation(&layers, &[], OverrideContext::default(), at),
            NextInRotation::NobodyOnCall,
            "{at}"
        );
    }
    Ok(())
}

#[test]
fn the_merge_drops_a_turn_with_no_time_in_it() -> TestResult {
    let mut events = LayerUtil::get_layer_events_with_meta(
        &week_of_a()?,
        jun1(8, 0, 0)?,
        jun1(18, 0, 0)?,
        SimulationCaps::default(),
    )
    .0;
    let mut empty = events.clone();
    for event in &mut empty {
        event.ends_at = event.starts_at;
    }
    events.extend(empty);
    assert_eq!(
        shifts(&LayerUtil::merge_layer_events(vec![events])),
        rows(&[(A, "2026-06-01T08:00:00.000Z", "2026-06-01T18:00:00.000Z")])
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// What the escalation engine asks of a schedule
// ---------------------------------------------------------------------------

#[test]
fn a_cover_takes_its_stretch_of_the_turn() -> TestResult {
    assert_eq!(
        day(&[week_of_a()?], &[away(A, Some(D), 10, 12, None)?])?,
        [
            "A 08:00-10:00",
            "D 10:00-12:00 covers A (4)",
            "A 12:00-18:00"
        ]
    );
    Ok(())
}

/// The roster looks as far as a calendar feed does.
#[test]
fn a_calendar_feed_looks_at_two_hundred_thousand_turns_before_and_in_its_window() {
    assert_eq!(
        SimulationCaps::calendar_feed(),
        SimulationCaps {
            pre_window_cap: 200_000,
            in_window_cap: 200_000,
        }
    );
}

// ---------------------------------------------------------------------------
// Whether nobody on call is off hours or a gap (ScheduleOnCallHours.getOffHoursAt)
// ---------------------------------------------------------------------------

/// A and B on call Monday to Friday from 08:00 to 16:00 in Copenhagen, a week each from Monday.
fn office() -> Result<LayerInput, AnyError> {
    let mut layer = rotating(
        "office",
        1,
        &[A, B],
        "2026-01-05T07:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    layer.config.timezone = Some("Europe/Copenhagen".to_string());
    let day = |day| (day, (8, 0, 0), day, (16, 0, 0));
    layer.config.restriction_times = weekly(&[
        day(DayOfWeek::Monday),
        day(DayOfWeek::Tuesday),
        day(DayOfWeek::Wednesday),
        day(DayOfWeek::Thursday),
        day(DayOfWeek::Friday),
    ]);
    Ok(layer)
}

/// The same, off from `from` through `until`.
fn office_off(from: &str, until: &str) -> Result<LayerInput, AnyError> {
    let holidays = vec![HolidayDates::new(None, from, until)];
    Ok(LayerInput {
        holidays,
        ..office()?
    })
}

/// When the off hours of a schedule of `layers`, which covers only their active hours and has
/// nobody on call at `at`, end. `None` when that is a gap.
fn off_hours(layers: &[LayerInput], at: &str) -> Result<Option<String>, AnyError> {
    Ok(off_hours_until(true, layers, t(at)?).map(iso))
}

#[test]
fn a_schedule_is_in_its_off_hours_until_the_active_hours_it_covers_only_begin() -> TestResult {
    let monday = Some("2026-12-14T07:00:00.000Z");
    let with_nobody_in_it = LayerInput {
        users: Vec::new(),
        ..office()?
    };
    for layer in [office()?, with_nobody_in_it] {
        let layers = [layer];
        for (at, until) in [
            // Tuesday at 17:30, the weekend, Friday at 16:00, Monday at 07:59.
            ("2026-12-08T16:30:00Z", Some("2026-12-09T07:00:00.000Z")),
            ("2026-12-12T02:00:00Z", monday),
            ("2026-12-11T15:00:00Z", monday),
            ("2026-12-14T06:59:00Z", monday),
            // Within the hours, up to their last minute, nobody on call is a gap.
            ("2026-12-11T14:59:00Z", None),
            ("2026-12-14T11:00:00Z", None),
            // But for their first seconds, in which the first person of a turn comes on call.
            ("2026-12-14T07:00:00Z", Some("2026-12-14T07:00:05.000Z")),
            ("2026-12-14T07:00:04Z", Some("2026-12-14T07:00:05.000Z")),
            ("2026-12-14T07:00:05Z", None),
        ] {
            assert_eq!(off_hours(&layers, at)?.as_deref(), until, "{at}");
        }
        // A schedule that covers around the clock has no off hours.
        assert_eq!(
            off_hours_until(false, &layers, t("2026-12-12T02:00:00Z")?),
            None
        );
    }
    // Monday is the day the office changes hands.
    let settled = t("2026-12-14T07:00:00Z")? + Duration::seconds(ON_CALL_HOURS_SETTLE_SECONDS);
    assert!(ScheduleResolution::current_on_call_user(
        &[office()?],
        &[],
        OverrideContext::default(),
        settled
    )
    .is_some());
    Ok(())
}

#[test]
fn off_hours_end_past_holidays_and_on_the_clock_of_the_day_they_end_on() -> TestResult {
    let christmas = || office_off("2026-12-25", "2026-12-25");
    for (layer, at, until) in [
        // Christmas Eve at 17:00, and the middle of Christmas Day.
        (
            christmas()?,
            "2026-12-24T16:00:00Z",
            "2026-12-28T07:00:00.000Z",
        ),
        (
            christmas()?,
            "2026-12-25T09:00:00Z",
            "2026-12-28T07:00:00.000Z",
        ),
        (
            office()?,
            "2026-12-24T16:00:00Z",
            "2026-12-25T07:00:00.000Z",
        ),
        // A shutdown over Christmas and New Year.
        (
            office_off("2026-12-19", "2027-01-10")?,
            "2026-12-18T15:30:00Z",
            "2027-01-11T07:00:00.000Z",
        ),
        // The weekends on which the clocks go back and forward.
        (
            office()?,
            "2026-10-24T10:00:00Z",
            "2026-10-26T07:00:00.000Z",
        ),
        (
            office()?,
            "2026-03-28T11:00:00Z",
            "2026-03-30T06:00:00.000Z",
        ),
    ] {
        assert_eq!(off_hours(&[layer], at)?.as_deref(), Some(until), "{at}");
    }
    Ok(())
}

#[test]
fn off_hours_wait_for_nights_weekends_and_a_layer_s_start() -> TestResult {
    let mut nights = office()?;
    nights.config.timezone = Some("America/New_York".to_string());
    nights.config.restriction_times = daily((22, 0, 0), (6, 0, 0));
    // 02:00 and 06:00 in New York.
    let nights = [nights];
    assert_eq!(off_hours(&nights, "2026-12-09T07:00:00Z")?, None);
    assert_eq!(
        off_hours(&nights, "2026-12-09T11:00:00Z")?.as_deref(),
        Some("2026-12-10T03:00:00.000Z")
    );

    let mut weekends = office()?;
    weekends.config.timezone = Some("Europe/London".to_string());
    weekends.config.restriction_times =
        weekly(&[(DayOfWeek::Friday, (18, 0, 0), DayOfWeek::Monday, (8, 0, 0))]);
    let weekends = [weekends];
    assert_eq!(
        off_hours(&weekends, "2026-12-08T12:00:00Z")?.as_deref(),
        Some("2026-12-11T18:00:00.000Z")
    );
    assert_eq!(off_hours(&weekends, "2026-12-13T12:00:00Z")?, None);

    let next_week = [rotating(
        "L1",
        1,
        &[A],
        "2026-12-14T08:00:00Z",
        RotationUnit::Week,
        1,
    )?];
    assert_eq!(
        off_hours(&next_week, "2026-12-08T09:00:00Z")?.as_deref(),
        Some("2026-12-14T08:00:00.000Z")
    );
    Ok(())
}

/// Nobody is on call in it at any time, so nobody on call is a gap and no page waits.
#[test]
fn a_schedule_whose_hours_do_not_come_has_no_off_hours() -> TestResult {
    let at = "2026-12-12T02:00:00Z";
    assert_eq!(off_hours(&[], at)?, None);
    let closed = office_off("2026-12-01", "2027-03-31")?;
    assert_eq!(off_hours(&[closed], at)?, None);
    // Beside a layer that is on call around the clock, every moment is within its hours.
    let around_the_clock = rotating("L2", 2, &[], "2026-01-05T07:00:00Z", RotationUnit::Week, 1)?;
    assert_eq!(off_hours(&[office()?, around_the_clock], at)?, None);
    Ok(())
}

/// A is the only person in the office. While A is away and covered by nobody, the roster has a gap
/// within the hours of the office, and off hours outside them that end as the hours begin, whoever
/// is there then.
#[test]
fn nobody_on_call_within_the_hours_is_a_gap_in_the_roster() -> TestResult {
    let mut alone = office()?;
    alone.users = vec![A.to_string()];
    let layers = [alone];
    let away = |from: &str, until: &str| -> Result<_, AnyError> {
        Ok([UserOverrideRecord {
            override_user_id: A.to_string(),
            route_alerts_to_user_id: None,
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: None,
            starts_at: t(from)?,
            ends_at: t(until)?,
            cover_is_no_member: false,
        }])
    };
    // Whether A is on call, until when nobody is meant to be, and when A is on call next.
    let minute = |at: DateTime<Utc>| at.format("%Y-%m-%dT%H:%M").to_string();
    let roster = |away: &[UserOverrideRecord], at: &str| -> Result<_, AnyError> {
        let roster = ScheduleResolution::roster_snapshot(
            &layers,
            away,
            OverrideContext::default(),
            true,
            t(at)?,
        );
        assert_eq!(roster.next_user_id.as_deref(), Some(A), "{at}");
        Ok((
            roster.current_user_id.is_some(),
            roster.roster_off_hours_until.map(minute),
            roster.roster_next_start_at.map(minute),
        ))
    };
    let some = |at: &str| Some(at.to_string());

    // From Wednesday at 09:00 to Friday evening.
    let days = away("2026-12-16T08:00:00Z", "2026-12-18T20:00:00Z")?;
    let monday = some("2026-12-21T07:00");
    for (at, is_on_call, off_hours) in [
        ("2026-12-16T07:30:00Z", true, None),
        ("2026-12-16T09:00:00Z", false, None),
        ("2026-12-16T19:00:00Z", false, some("2026-12-17T07:00")),
        ("2026-12-17T09:00:00Z", false, None),
        ("2026-12-19T09:00:00Z", false, monday.clone()),
    ] {
        let expected = (is_on_call, off_hours, monday.clone());
        assert_eq!(roster(&days, at)?, expected, "{at}");
    }

    // The whole week after: the weekend before it ends as the hours begin, not a week later.
    let week = away("2026-12-19T00:00:00Z", "2026-12-26T00:00:00Z")?;
    assert_eq!(
        roster(&week, "2026-12-19T09:00:00Z")?,
        (false, monday, some("2026-12-28T07:00"))
    );
    Ok(())
}

#[test]
fn everyone_on_call_in_a_window_is_counted_once() -> TestResult {
    let layers = [rotating(
        "L1",
        1,
        &[A, B],
        "2026-06-01T00:00:00Z",
        RotationUnit::Day,
        1,
    )?];
    let users = ScheduleResolution::distinct_users_in_window(
        &layers,
        &[away(A, Some(D), 10, 12, None)?],
        OverrideContext::default(),
        t("2026-06-01T00:00:00Z")?,
        t("2026-06-04T00:00:00Z")?,
    );
    let expected: HashSet<String> = [A, B, D].iter().map(|user| (*user).to_string()).collect();
    assert_eq!(users, expected);
    Ok(())
}

/// The turn a moment falls in is found for a rotation of any length, on either side of the
/// hand-off, and holds that moment: a sum no date can hold ended the server (#16963).
#[test]
fn the_turn_a_moment_falls_in_is_found_however_long_the_rotation_is() -> TestResult {
    let hand_off = jun1(10, 0, 0)?;
    let year = Duration::days(365);
    for unit in [
        RotationUnit::Hour,
        RotationUnit::Day,
        RotationUnit::Week,
        RotationUnit::Month,
        RotationUnit::Year,
    ] {
        let rotation = RotationInterval::new(unit, u32::MAX);
        for zone in ["UTC", "America/New_York", "Pacific/Kiritimati"] {
            let tz = parse_timezone(Some(zone));
            for at in [
                DateTime::<Utc>::MIN_UTC,
                hand_off - year,
                hand_off,
                hand_off + year,
                DateTime::<Utc>::MAX_UTC,
            ] {
                let (start, end, _) = align_to_rotation_grid(hand_off, rotation, tz, at);
                assert!(
                    start <= at && at <= end,
                    "{unit:?} in {zone} at {at}: {start} to {end}"
                );
            }
        }
    }
    Ok(())
}

/// A turn that would end past the last moment chrono holds ends there: stepping a rotation of
/// hundreds of thousands of years, or one of `u32::MAX` hours, days or weeks, neither panics
/// nor stands still - the walk over a layer's turns always moves on, and ends.
#[test]
fn a_rotation_too_long_for_the_calendar_ends_at_the_end_of_time() -> TestResult {
    let start = jun1(10, 0, 0)?;
    let utc_clock = parse_timezone(Some("UTC"));
    let new_york = parse_timezone(Some("America/New_York"));
    for (unit, count) in [
        (RotationUnit::Year, 300_000),
        (RotationUnit::Month, u32::MAX),
        (RotationUnit::Week, u32::MAX),
        (RotationUnit::Day, u32::MAX),
        (RotationUnit::Hour, u32::MAX),
    ] {
        let rotation = RotationInterval::new(unit, count);
        for tz in [utc_clock, new_york] {
            assert_eq!(
                step_rotation(start, rotation, tz, 1),
                DateTime::<Utc>::MAX_UTC
            );
            assert_eq!(
                step_rotation(start, rotation, tz, -1),
                DateTime::<Utc>::MIN_UTC
            );
            assert_eq!(
                step_rotation(DateTime::<Utc>::MAX_UTC, rotation, tz, 1),
                DateTime::<Utc>::MAX_UTC
            );
        }
    }
    // Days before the end of time, a zone behind UTC reads a wall clock chrono still holds,
    // but not its next turn.
    let near_the_end = DateTime::<Utc>::MAX_UTC - Duration::days(1);
    let day = RotationInterval::new(RotationUnit::Day, 1);
    assert_eq!(
        step_rotation(near_the_end, day, new_york, 1),
        DateTime::<Utc>::MAX_UTC
    );
    let pacific = parse_timezone(Some("Pacific/Kiritimati"));
    assert_eq!(
        step_rotation(DateTime::<Utc>::MIN_UTC, day, pacific, 1),
        DateTime::<Utc>::MAX_UTC
    );

    // A layer of such a rotation is read: one turn, from its hand-off to the end of time.
    let layer = LayerInput {
        layer_id: "layer-1".to_string(),
        priority: 1,
        users: vec!["u1".to_string(), "u2".to_string()],
        config: LayerConfig {
            start_date_time_of_layer: start - Duration::days(10),
            hand_off_time: start - Duration::days(10),
            rotation: RotationInterval::new(RotationUnit::Year, 300_000),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        holidays: Vec::new(),
    };
    let resolved = ScheduleResolution::resolve(
        &[layer],
        &[],
        OverrideContext::default(),
        start,
        start + Duration::days(1),
        SimulationCaps::default(),
    );
    let shifts: Vec<(&str, DateTime<Utc>, DateTime<Utc>)> = resolved
        .events
        .iter()
        .map(|e| (e.user_id.as_str(), e.starts_at, e.ends_at))
        .collect();
    assert_eq!(shifts, [("u1", start, start + Duration::days(1))]);
    Ok(())
}

/// Timeline shift grouping and seam normalization collapse overnight splits, close 1-second
/// priority-merge seams on minute boundaries, and preserve override window metadata.
#[test]
fn timeline_shifts_normalize_seams_merge_overnight_and_carry_override_window() -> TestResult {
    let day1_start = utc(2026, 6, 1, 0, 0, 0)?;
    let day2_start = utc(2026, 6, 2, 0, 0, 0)?;
    let day3_start = utc(2026, 6, 3, 0, 0, 0)?;

    // Layer 1 (priority 1): Daily 09:00..17:00 UTC with Alice.
    // Layer 2 (priority 2): 24/7 fallback with Bob.
    let layer1 = LayerInput {
        layer_id: "layer-1".to_string(),
        priority: 1,
        users: vec!["alice".to_string()],
        config: LayerConfig {
            start_date_time_of_layer: day1_start,
            hand_off_time: day1_start,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes {
                restriction_type: RestrictionType::Daily,
                day_restriction_times: Some(DailyRestriction {
                    start_time: WallClockTime::new(9, 0, 0),
                    end_time: WallClockTime::new(17, 0, 0),
                }),
                weekly_restriction_times: Vec::new(),
            },
            timezone: Some("UTC".to_string()),
        },
        holidays: Vec::new(),
    };
    let layer2 = LayerInput {
        layer_id: "layer-2".to_string(),
        priority: 2,
        users: vec!["bob".to_string()],
        config: LayerConfig {
            start_date_time_of_layer: day1_start,
            hand_off_time: day1_start,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        holidays: Vec::new(),
    };

    // Global cover: Carol covers Alice from 11:00..14:00 on June 1.
    let cover = UserOverrideRecord {
        override_user_id: "alice".to_string(),
        route_alerts_to_user_id: Some("carol".to_string()),
        on_call_duty_policy_id: None,
        on_call_duty_policy_schedule_id: None,
        starts_at: utc(2026, 6, 1, 11, 0, 0)?,
        ends_at: utc(2026, 6, 1, 14, 0, 0)?,
        cover_is_no_member: false,
    };

    let resolved = ScheduleResolution::resolve(
        &[layer1, layer2],
        std::slice::from_ref(&cover),
        OverrideContext::default(),
        day1_start,
        day2_start,
        SimulationCaps::calendar_feed(),
    );
    let shifts = group_events_into_timeline_shifts(&resolved.events);
    type ShiftSummary<'a> = (&'a str, DateTime<Utc>, DateTime<Utc>, Option<&'a str>);
    let summary: Vec<ShiftSummary<'_>> = shifts
        .iter()
        .map(|s| (s.user_id.as_str(), s.start, s.end, s.layer_id.as_deref()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "bob",
                day1_start,
                utc(2026, 6, 1, 9, 0, 0)?,
                Some("layer-2")
            ),
            (
                "alice",
                utc(2026, 6, 1, 9, 0, 0)?,
                utc(2026, 6, 1, 11, 0, 0)?,
                Some("layer-1"),
            ),
            (
                "carol",
                utc(2026, 6, 1, 11, 0, 0)?,
                utc(2026, 6, 1, 14, 0, 0)?,
                Some("layer-1"),
            ),
            (
                "alice",
                utc(2026, 6, 1, 14, 0, 0)?,
                utc(2026, 6, 1, 17, 0, 0)?,
                Some("layer-1"),
            ),
            (
                "bob",
                utc(2026, 6, 1, 17, 0, 0)?,
                day2_start,
                Some("layer-2"),
            ),
        ]
    );
    let carol_meta = shifts[2].override_meta.as_ref().ok_or("missing override")?;
    assert_eq!(carol_meta.original_user_id, "alice");
    assert!(!carol_meta.is_skip);
    assert_eq!(carol_meta.override_starts_at, Some(cover.starts_at));
    assert_eq!(carol_meta.override_ends_at, Some(cover.ends_at));
    assert_eq!(carol_meta.on_call_duty_policy_id, None);

    // Overnight daily restriction (22:00..06:00):
    // 1. With June 2 as a holiday, June 2's active portions are cut out and the remaining
    //    June 1 22:00..23:59:59.999 segment snaps cleanly to June 2 00:00.
    // 2. Without holidays, the midnight split joins into one continuous 22:00..06:00 shift,
    //    and schedule_on_call_hours produces the same joined windows even with 0 users.
    let mut overnight_layer = LayerInput {
        layer_id: "layer-night".to_string(),
        priority: 1,
        users: vec!["alice".to_string()],
        config: LayerConfig {
            start_date_time_of_layer: day1_start,
            hand_off_time: day1_start,
            rotation: RotationInterval::new(RotationUnit::Day, 2),
            restriction_times: RestrictionTimes {
                restriction_type: RestrictionType::Daily,
                day_restriction_times: Some(DailyRestriction {
                    start_time: WallClockTime::new(22, 0, 0),
                    end_time: WallClockTime::new(6, 0, 0),
                }),
                weekly_restriction_times: Vec::new(),
            },
            timezone: Some("UTC".to_string()),
        },
        holidays: vec![HolidayDates::new(None, "2026-06-02", "2026-06-02")],
    };
    let night_resolved = ScheduleResolution::resolve(
        &[overnight_layer.clone()],
        &[],
        OverrideContext::default(),
        day1_start,
        day3_start,
        SimulationCaps::calendar_feed(),
    );
    let night_shifts = group_events_into_timeline_shifts(&night_resolved.events);
    let night_spans: Vec<(DateTime<Utc>, DateTime<Utc>)> =
        night_shifts.iter().map(|s| (s.start, s.end)).collect();
    assert_eq!(
        night_spans,
        vec![
            (day1_start, utc(2026, 6, 1, 6, 0, 0)?),
            (utc(2026, 6, 1, 22, 0, 0)?, day2_start),
        ]
    );

    overnight_layer.holidays.clear();
    let day2_noon = utc(2026, 6, 2, 12, 0, 0)?;
    let continuous_resolved = ScheduleResolution::resolve(
        &[overnight_layer.clone()],
        &[],
        OverrideContext::default(),
        day1_start,
        day2_noon,
        SimulationCaps::calendar_feed(),
    );
    let continuous_spans: Vec<(DateTime<Utc>, DateTime<Utc>)> =
        group_events_into_timeline_shifts(&continuous_resolved.events)
            .into_iter()
            .map(|s| (s.start, s.end))
            .collect();
    assert_eq!(
        continuous_spans,
        vec![
            (day1_start, utc(2026, 6, 1, 6, 0, 0)?),
            (utc(2026, 6, 1, 22, 0, 0)?, utc(2026, 6, 2, 6, 0, 0)?),
        ]
    );

    overnight_layer.users.clear();
    let hours = schedule_on_call_hours(&[overnight_layer], day1_start, day2_noon);
    assert_eq!(
        hours,
        vec![
            (day1_start, utc(2026, 6, 1, 6, 0, 0)?),
            (utc(2026, 6, 1, 22, 0, 0)?, utc(2026, 6, 2, 6, 0, 0)?),
        ]
    );
    Ok(())
}

/// A turn of active hours is one turn on the roster (Node's `ScheduleRoster`, #11270): each
/// of its windows is a shift of its own, but the roster says which turn each is part of and
/// when the turn's last window ends, and keeps the turn between its windows - so its person
/// is told when it starts and when it ends, not at every window of it.
#[test]
fn a_turn_of_active_hours_is_kept_between_its_windows_and_ends_with_its_last() -> TestResult {
    let mut layer = rotating(
        "L1",
        1,
        &["ana", "bob"],
        "2026-06-01T09:00:00Z",
        RotationUnit::Week,
        1,
    )?;
    layer.config.restriction_times = daily((9, 0, 0), (17, 0, 0));
    let layers = [layer];
    let at = |text: &str| -> Result<_, AnyError> {
        Ok(ScheduleResolution::roster_snapshot(
            &layers,
            &[],
            OverrideContext::default(),
            false,
            t(text)?,
        ))
    };

    // Monday's window: Ana's turn runs to Sunday's last window, and her next shift is
    // Tuesday's window of the same turn.
    let monday = at("2026-06-01T10:00:00Z")?;
    assert_eq!(monday.current_user_id.as_deref(), Some("ana"));
    assert_eq!(monday.roster_handoff_at, Some(t("2026-06-01T17:00:00Z")?));
    assert_eq!(
        monday.current_turn_ends_at,
        Some(t("2026-06-07T17:00:00Z")?)
    );
    assert_eq!(monday.next_user_id.as_deref(), Some("ana"));
    assert_eq!(
        monday.roster_next_start_at,
        Some(t("2026-06-02T09:00:00Z")?)
    );
    assert_eq!(monday.next_turn_key, monday.roster_turn_key);
    let ana_turn = monday.roster_turn_key.clone().ok_or("Ana's turn")?;

    // Monday evening, between two of her windows: nobody is on call, the turn is kept, and
    // Ana is only pausing - she is not told her shift ended.
    let evening = at("2026-06-01T18:00:00Z")?;
    assert_eq!(evening.current_user_id, None);
    assert_eq!(evening.next_turn_key.as_deref(), Some(ana_turn.as_str()));
    let kept = roster_turn_key(Some(&ana_turn), None, evening.next_turn_key.as_deref());
    assert_eq!(kept.as_deref(), Some(ana_turn.as_str()));
    assert!(is_turn_pausing(
        Some("ana"),
        Some(&ana_turn),
        None,
        evening.next_turn_key.as_deref()
    ));

    // Tuesday's window: she resumes her own turn - she is not told she is on call again.
    let tuesday = at("2026-06-02T10:00:00Z")?;
    assert_eq!(tuesday.roster_turn_key.as_deref(), Some(ana_turn.as_str()));
    assert!(is_turn_resuming(
        None,
        kept.as_deref(),
        tuesday.roster_turn_key.as_deref()
    ));

    // Sunday evening, after her turn's last window: Bob's turn comes next - Ana is told her
    // shift ended, and the turn is not kept.
    let sunday = at("2026-06-07T18:00:00Z")?;
    assert_eq!(sunday.current_user_id, None);
    assert_eq!(sunday.next_user_id.as_deref(), Some("bob"));
    assert!(!is_turn_pausing(
        Some("ana"),
        Some(&ana_turn),
        None,
        sunday.next_turn_key.as_deref()
    ));
    assert_eq!(
        roster_turn_key(Some(&ana_turn), None, sunday.next_turn_key.as_deref()),
        None
    );
    // Bob's first window starts his turn: he is told, even with nobody on call before him.
    let monday_after = at("2026-06-08T10:00:00Z")?;
    assert_eq!(monday_after.current_user_id.as_deref(), Some("bob"));
    assert!(!is_turn_resuming(
        None,
        None,
        monday_after.roster_turn_key.as_deref()
    ));
    Ok(())
}

/// The Node.js server began a turn one second after its hand-off: the turn it kept is the same one
/// for this server, so an upgrade between two windows of a turn tells nobody that they are on call
/// again, nor that their shift ended.
#[test]
fn a_turn_kept_by_the_nodejs_server_goes_on_after_the_upgrade() {
    let monday = 1_797_930_000_000_i64;
    let of = |person: &str, begun_ms: i64| format!("{person}||layer|{begun_ms}");
    let kept = of("ana", monday + 1_000);
    let ours = of("ana", monday);
    assert!(is_turn_resuming(None, Some(&kept), Some(&ours)));
    assert!(is_turn_pausing(Some("ana"), Some(&kept), None, Some(&ours)));
    // Between the windows it is kept on, by this server's own key from now on.
    assert_eq!(
        roster_turn_key(Some(&kept), None, Some(&ours)).as_deref(),
        Some(ours.as_str())
    );

    // Another turn of the same person, another person's, or a key that names none is another turn.
    let week = 7 * 24 * 3_600_000;
    for other in [
        of("ana", monday + week),
        of("bob", monday),
        "ana".to_owned(),
    ] {
        assert!(
            !is_turn_resuming(None, Some(&kept), Some(&other)),
            "{other}"
        );
        assert!(
            !is_turn_pausing(Some("ana"), Some(&kept), None, Some(&other)),
            "{other}"
        );
        assert_eq!(roster_turn_key(Some(&kept), None, Some(&other)), None);
    }
}

/// A hand-off set in the spring-forward skipped hour moves on that night only and returns to its
/// written wall clock on every day after, whether the layer has active hours or not (#21643).
#[test]
fn a_skipped_spring_handoff_returns_to_its_written_wall_clock_on_later_days() -> TestResult {
    // Exact lab reproduction from #21643: America/Denver, two people rotating daily, first
    // hand-off 2026-02-02 02:05 MST (09:05Z), daily active hours 00:30-23:30.
    let mut layer = rotating(
        "L1",
        1,
        &[A, B],
        "2026-02-02T09:05:00Z",
        RotationUnit::Day,
        1,
    )?;
    layer.config.timezone = Some("America/Denver".to_string());
    layer.config.restriction_times = daily((0, 30, 0), (23, 30, 0));

    // Across the 2026-03-08 spring-forward night (02:00 -> 03:00):
    // - Mar 7 hand-off is 02:05 MST (09:05Z)
    // - Mar 8 hand-off skips 02:05 -> 03:05 MDT (09:05Z)
    // - Mar 9 hand-off MUST return to 02:05 MDT (08:05Z), not stay at 03:05 MDT (09:05Z)
    let spring = resolve(
        std::slice::from_ref(&layer),
        "2026-03-07T07:30:00Z",
        "2026-03-10T10:00:00Z",
    )?;
    assert!(
        spring
            .iter()
            .any(|(_, s, _)| s == "2026-03-09T08:05:00.000Z"),
        "expected Mar 9 hand-off back at 02:05 MDT (08:05Z), got {spring:?}"
    );
    assert!(
        !spring
            .iter()
            .any(|(_, s, _)| s == "2026-03-09T09:05:00.000Z"),
        "Mar 9 hand-off drifted to 03:05 MDT (09:05Z): {spring:?}"
    );

    // Months later on 2026-12-28 in MST: hand-off is at 02:05 MST (09:05Z), not 03:05 MST (10:05Z).
    let dec = resolve(
        std::slice::from_ref(&layer),
        "2026-12-28T09:05:00Z",
        "2026-12-28T12:00:00Z",
    )?;
    assert_eq!(
        dec.len(),
        1,
        "expected a single turn starting at 09:05Z: {dec:?}"
    );
    assert_eq!(dec[0].1, "2026-12-28T09:05:00.000Z");
    assert_eq!(dec[0].2, "2026-12-28T12:00:00.000Z");

    // Unrestricted layer crossing spring-forward within one query window also returns to 02:05 MDT.
    let mut unrestricted = layer.clone();
    unrestricted.config.restriction_times = RestrictionTimes::default();
    let unrestricted_spring = resolve(
        &[unrestricted],
        "2026-03-07T08:00:00Z",
        "2026-03-10T10:00:00Z",
    )?;
    assert!(
        unrestricted_spring
            .iter()
            .any(|(_, s, _)| s == "2026-03-09T08:05:00.000Z"),
        "unrestricted Mar 9 hand-off drifted: {unrestricted_spring:?}"
    );

    // Monthly rotation crossing spring-forward keeps its anchor wall clock too.
    let mut monthly = rotating(
        "L-monthly",
        1,
        &[A, B],
        "2026-02-08T09:05:00Z",
        RotationUnit::Month,
        1,
    )?;
    monthly.config.timezone = Some("America/Denver".to_string());
    monthly.config.restriction_times = daily((0, 30, 0), (23, 30, 0));
    let april = resolve(&[monthly], "2026-04-08T07:30:00Z", "2026-04-08T10:00:00Z")?;
    assert!(
        april
            .iter()
            .any(|(_, s, _)| s == "2026-04-08T08:05:00.000Z"),
        "monthly April 8 hand-off drifted from 02:05 MDT (08:05Z): {april:?}"
    );
    Ok(())
}

/// On nights when a timezone falls back at midnight (Africa/Cairo, Asia/Beirut, America/Santiago),
/// an overnight daily restriction covers every minute of the repeated hour with no 1-hour gap
/// (#21643).
#[test]
fn an_overnight_daily_shift_has_no_gap_on_midnight_fallback_nights() -> TestResult {
    for (zone, window_start, window_end, repeated_hour_mid) in [
        // Africa/Cairo falls back at 2026-10-29 24:00 UTC+3 -> 23:00 UTC+2 (21:00Z..22:00Z).
        (
            "Africa/Cairo",
            "2026-10-29T18:00:00Z",
            "2026-10-30T05:00:00Z",
            "2026-10-29T21:30:00Z",
        ),
        // Asia/Beirut falls back at 2026-10-24 24:00 UTC+3 -> 23:00 UTC+2 (21:00Z..22:00Z).
        (
            "Asia/Beirut",
            "2026-10-24T18:00:00Z",
            "2026-10-25T05:00:00Z",
            "2026-10-24T21:30:00Z",
        ),
        // America/Santiago falls back at 2026-04-04 24:00 UTC-3 -> 23:00 UTC-4 (03:00Z..04:00Z).
        (
            "America/Santiago",
            "2026-04-05T00:00:00Z",
            "2026-04-05T11:00:00Z",
            "2026-04-05T03:30:00Z",
        ),
    ] {
        let mut layer = rotating("L1", 1, &[A], "2026-01-01T00:00:00Z", RotationUnit::Week, 1)?;
        layer.config.timezone = Some(zone.to_string());
        layer.config.restriction_times = daily((22, 0, 0), (6, 0, 0));

        let mid = t(repeated_hour_mid)?;
        let current = ScheduleResolution::current_on_call(
            std::slice::from_ref(&layer),
            &[],
            OverrideContext::default(),
            mid,
        );
        assert_eq!(
            current.as_ref().map(|ev| ev.user_id.as_str()),
            Some(A),
            "{zone}: nobody was on call during repeated midnight hour {repeated_hour_mid}"
        );

        let resolved = ScheduleResolution::resolve(
            &[layer],
            &[],
            OverrideContext::default(),
            t(window_start)?,
            t(window_end)?,
            SimulationCaps::default(),
        );
        let shifts = group_events_into_timeline_shifts(&resolved.events);
        assert_eq!(
            shifts.len(),
            1,
            "{zone}: overnight shift split by a gap on fallback night: {shifts:?}"
        );
        assert!(
            shifts[0].start <= mid && mid < shifts[0].end,
            "{zone}: shift {:?} did not cover {repeated_hour_mid}",
            shifts[0]
        );
    }
    Ok(())
}
