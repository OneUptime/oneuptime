use super::*;
use ou_model_hooks::service_hours::testing::{hours, OFFICE};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FINE: Uuid = Uuid::from_u128(1);
const DEGRADED: Uuid = Uuid::from_u128(2);
const OFFLINE: Uuid = Uuid::from_u128(3);
const UNKNOWN: Uuid = Uuid::from_u128(9);

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn span(starts_at: &str, ends_at: &str) -> Result<Span, chrono::ParseError> {
    Ok(Span {
        starts_at: at(starts_at)?,
        ends_at: at(ends_at)?,
    })
}

/// The days of `zone` from `start` to `end`: when each starts and how many hours it has.
fn days(
    start: &str,
    end: &str,
    zone: &str,
) -> Result<Vec<(String, f64)>, Box<dyn std::error::Error>> {
    let zone: Tz = zone.parse().map_err(|_| "no such zone")?;
    let days = span(start, end)?.days(zone);
    assert!(days
        .windows(2)
        .all(|days| days[0].ends_at == days[1].starts_at));
    assert_eq!(days.last().map(|day| day.ends_at), Some(at(end)?));
    Ok(days
        .into_iter()
        .map(|day| (iso(day.starts_at), seconds(day.micros()) / 3_600.0))
        .collect())
}

/// British Columbia is on UTC-7 all year from 2026-11-01 (tzdata 2026b; #9999, #14528): a day
/// read there starts at 07:00 UTC, its midnight, and 2026-11-01 is 24 hours long. With the 2025b
/// data the server had, that day was 25 hours and the days after it started at 08:00 UTC, as Los
/// Angeles's still do.
#[test]
fn a_day_in_british_columbia_starts_at_midnight_utc_minus_7_after_2026_11_01() -> TestResult {
    for zone in ["America/Vancouver", "Canada/Pacific"] {
        assert_eq!(
            days("2026-10-31T07:00:00Z", "2026-11-03T07:00:00Z", zone)?,
            [
                ("2026-10-31T07:00:00.000Z".to_string(), 24.0),
                ("2026-11-01T07:00:00.000Z".to_string(), 24.0),
                ("2026-11-02T07:00:00.000Z".to_string(), 24.0),
            ],
            "{zone}"
        );
        assert_eq!(
            days("2027-01-15T07:00:00Z", "2027-01-16T07:00:00Z", zone)?,
            [("2027-01-15T07:00:00.000Z".to_string(), 24.0)],
            "{zone}"
        );
    }
    let los_angeles = days(
        "2026-10-31T07:00:00Z",
        "2026-11-03T08:00:00Z",
        "America/Los_Angeles",
    )?;
    assert_eq!(
        los_angeles,
        [
            ("2026-10-31T07:00:00.000Z".to_string(), 24.0),
            ("2026-11-01T07:00:00.000Z".to_string(), 25.0),
            ("2026-11-02T08:00:00.000Z".to_string(), 24.0),
        ]
    );
    Ok(())
}

/// Chile's clocks go from midnight to 01:00 on 2026-09-06: that day starts at 01:00 and has 23
/// hours. A year is cut to its end too.
#[test]
fn a_day_whose_midnight_the_clocks_skip_starts_when_they_go_on() -> TestResult {
    assert_eq!(
        days(
            "2026-09-05T04:00:00Z",
            "2026-09-08T00:00:00Z",
            "America/Santiago"
        )?,
        [
            ("2026-09-05T04:00:00.000Z".to_string(), 24.0),
            ("2026-09-06T04:00:00.000Z".to_string(), 23.0),
            ("2026-09-07T03:00:00.000Z".to_string(), 21.0),
        ]
    );
    let year = days("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z", "UTC")?;
    assert_eq!(year.len(), 365);
    Ok(())
}

/// Two days of a group, at every moment in the worst status of its monitors: outages at the same
/// time count once, a status the project does not have counts for nothing, and time without a
/// checked monitor is off, paused as far as one was.
#[test]
fn a_group_is_as_well_as_its_worst_monitor() -> TestResult {
    let period = |status_id: Uuid, from: &str, until: &str| -> Result<_, chrono::ParseError> {
        Ok(StatusPeriod {
            monitor_id: Uuid::nil(),
            status_id,
            span: span(from, until)?,
            is_monitoring_off: false,
            paused_by: None,
        })
    };
    let off = |from: &str, until: &str, paused_by: Option<&str>| -> Result<_, chrono::ParseError> {
        Ok(StatusPeriod {
            is_monitoring_off: true,
            paused_by: paused_by.map(str::to_string),
            ..period(OFFLINE, from, until)?
        })
    };
    let mut periods = vec![
        period(FINE, "2026-05-01T00:00:00Z", "2026-05-02T06:00:00Z")?,
        period(OFFLINE, "2026-05-01T20:00:00Z", "2026-05-02T02:00:00Z")?,
        period(OFFLINE, "2026-05-01T22:00:00Z", "2026-05-02T01:00:00Z")?,
        period(DEGRADED, "2026-05-01T18:00:00Z", "2026-05-02T03:00:00Z")?,
        period(UNKNOWN, "2026-05-02T00:00:00Z", "2026-05-02T12:00:00Z")?,
        off(
            "2026-05-02T05:00:00Z",
            "2026-05-02T10:00:00Z",
            Some("Incident"),
        )?,
        off(
            "2026-05-02T09:00:00Z",
            "2026-05-02T11:00:00Z",
            Some("ScheduledMaintenance"),
        )?,
        off("2026-05-02T10:00:00Z", "2026-05-02T18:00:00Z", None)?,
    ];
    periods.sort_by_key(|period| period.span.starts_at);
    let two_days = span("2026-05-01T00:00:00Z", "2026-05-03T00:00:00Z")?.days(Tz::UTC);
    let uptime = uptime_of_group(
        &periods,
        &two_days,
        &[FINE, DEGRADED, OFFLINE],
        &CountedTime::AROUND_THE_CLOCK,
    );
    let hours = |hours: f64| hours * 3_600.0;
    let in_status = |id: Uuid, seconds: f64| json!({ "monitorStatusId": id, "seconds": seconds });
    assert_eq!(
        days_json(&uptime),
        json!([
            {
                "bucketStart": "2026-05-01T00:00:00.000Z",
                "bucketEnd": "2026-05-02T00:00:00.000Z",
                "daySeconds": hours(24.0),
                "coveredSeconds": hours(24.0),
                "statusDurations": [
                    in_status(FINE, hours(18.0)),
                    in_status(DEGRADED, hours(2.0)),
                    in_status(OFFLINE, hours(4.0)),
                ],
            },
            {
                "bucketStart": "2026-05-02T00:00:00.000Z",
                "bucketEnd": "2026-05-03T00:00:00.000Z",
                "daySeconds": hours(24.0),
                "coveredSeconds": hours(6.0),
                "statusDurations": [
                    in_status(FINE, hours(3.0)),
                    in_status(DEGRADED, hours(1.0)),
                    in_status(OFFLINE, hours(2.0)),
                ],
                "monitoringOffSeconds": hours(12.0),
                "pausedSeconds": hours(5.0),
                "pausedBy": "IncidentAndScheduledMaintenance",
            },
        ])
    );
    let downtime = HashSet::from([DEGRADED, OFFLINE]);
    assert_eq!(totals(&uptime, &downtime), (hours(30.0), hours(9.0)));
    Ok(())
}

/// One monitor from Friday to Monday, in the order things happened: down from Friday 16:00 to
/// Saturday noon, paused by an incident on Monday from 08:00 to 10:00, and turned off that evening.
fn a_long_weekend() -> Result<Vec<StatusPeriod>, chrono::ParseError> {
    [
        ("2026-05-01T00:00:00Z", "2026-05-01T16:00:00Z", FINE, None),
        (
            "2026-05-01T16:00:00Z",
            "2026-05-02T12:00:00Z",
            OFFLINE,
            None,
        ),
        ("2026-05-02T12:00:00Z", "2026-05-04T08:00:00Z", FINE, None),
        (
            "2026-05-04T08:00:00Z",
            "2026-05-04T10:00:00Z",
            FINE,
            Some(Some("Incident")),
        ),
        ("2026-05-04T10:00:00Z", "2026-05-04T20:00:00Z", FINE, None),
        (
            "2026-05-04T20:00:00Z",
            "2026-05-04T22:00:00Z",
            FINE,
            Some(None),
        ),
        ("2026-05-04T22:00:00Z", "2026-05-05T00:00:00Z", FINE, None),
    ]
    .into_iter()
    .map(|(from, until, status_id, off)| {
        Ok(StatusPeriod {
            monitor_id: Uuid::nil(),
            status_id,
            span: span(from, until)?,
            is_monitoring_off: off.is_some(),
            paused_by: off.flatten().map(str::to_string),
        })
    })
    .collect()
}

/// An office from 09:00 to 17:00 on Monday to Friday (#1599): of an outage from Friday 16:00 to
/// Saturday noon it is down for an hour, a day it is closed on has nothing of either, and only
/// what of a pause its hours hold is one.
#[test]
fn an_outage_while_the_office_is_closed_counts_for_nothing() -> TestResult {
    let periods = a_long_weekend()?;
    let all = span("2026-05-01T00:00:00Z", "2026-05-05T00:00:00Z")?;
    let office = hours("UTC", &OFFICE).map_err(|error| error.to_string())?;
    let counted = CountedTime::in_period(Some(&office), (all.starts_at, all.ends_at));

    let days = uptime_of_monitor(&periods, &all.days(Tz::UTC), &counted);
    let hours = |hours: f64| hours * 3_600.0;
    let in_status = |id: Uuid, seconds: f64| json!({ "monitorStatusId": id, "seconds": seconds });
    let closed = |starts: &str, ends: &str| {
        json!({
            "bucketStart": starts,
            "bucketEnd": ends,
            "daySeconds": hours(24.0),
            "coveredSeconds": 0.0,
            "statusDurations": [],
            "serviceSeconds": 0.0,
        })
    };
    assert_eq!(
        days_json(&days),
        json!([
            {
                "bucketStart": "2026-05-01T00:00:00.000Z",
                "bucketEnd": "2026-05-02T00:00:00.000Z",
                "daySeconds": hours(24.0),
                "coveredSeconds": hours(8.0),
                "statusDurations": [in_status(FINE, hours(7.0)), in_status(OFFLINE, hours(1.0))],
                "serviceSeconds": hours(8.0),
            },
            closed("2026-05-02T00:00:00.000Z", "2026-05-03T00:00:00.000Z"),
            closed("2026-05-03T00:00:00.000Z", "2026-05-04T00:00:00.000Z"),
            {
                "bucketStart": "2026-05-04T00:00:00.000Z",
                "bucketEnd": "2026-05-05T00:00:00.000Z",
                "daySeconds": hours(24.0),
                "coveredSeconds": hours(7.0),
                "statusDurations": [in_status(FINE, hours(7.0))],
                "monitoringOffSeconds": hours(1.0),
                "pausedSeconds": hours(1.0),
                "pausedBy": "Incident",
                "serviceSeconds": hours(8.0),
            },
        ])
    );
    assert_eq!(
        totals(&days, &HashSet::from([OFFLINE])),
        (hours(15.0), hours(1.0))
    );
    // A group of this one monitor says the same.
    let group = uptime_of_group(
        &periods,
        &all.days(Tz::UTC),
        &[FINE, DEGRADED, OFFLINE],
        &counted,
    );
    assert_eq!(days_json(&group), days_json(&days));
    Ok(())
}

/// What came before the first check is not known, on a weekend as on any day: only the days from
/// the first record on tell of the office's hours.
#[test]
fn a_day_before_the_first_record_is_not_a_closed_one() -> TestResult {
    let periods = a_long_weekend()?;
    // From Thursday two weeks before to the end of that weekend.
    let all = span("2026-04-16T00:00:00Z", "2026-05-04T00:00:00Z")?;
    let office = hours("UTC", &OFFICE).map_err(|error| error.to_string())?;
    let counted = CountedTime::in_period(Some(&office), (all.starts_at, all.ends_at));
    let days = all.days(Tz::UTC);
    let ranks = [FINE, DEGRADED, OFFLINE];
    let expected: Vec<Option<f64>> = std::iter::repeat_n(None, 15)
        .chain([Some(8.0 * 3_600.0), Some(0.0), Some(0.0)])
        .collect();

    for uptime in [
        uptime_of_monitor(&periods, &days, &counted),
        uptime_of_group(&periods, &days, &ranks, &counted),
    ] {
        let in_service: Vec<Option<f64>> = uptime
            .iter()
            .map(|day| day.day_json().get("serviceSeconds").and_then(Value::as_f64))
            .collect();
        assert_eq!(in_service, expected);
    }
    // Of a monitor nothing was ever recorded of, no day is closed.
    for day in uptime_of_monitor(&[], &days, &counted) {
        assert_eq!(day.day_json().get("serviceSeconds"), None);
    }
    Ok(())
}

/// Hours that never close count what is counted without any.
#[test]
fn service_hours_around_the_clock_change_no_figure() -> TestResult {
    let periods = a_long_weekend()?;
    let all = span("2026-05-01T00:00:00Z", "2026-05-05T00:00:00Z")?;
    let whole_week = [
        ("Monday", "00:00", "Sunday", "12:00"),
        ("Sunday", "12:00", "Monday", "00:00"),
    ];
    let whole_week = hours("Europe/London", &whole_week).map_err(|error| error.to_string())?;
    let days = all.days(Tz::UTC);
    let in_hours = CountedTime::in_period(Some(&whole_week), (all.starts_at, all.ends_at));
    let ranks = [FINE, DEGRADED, OFFLINE];

    for (with, without) in [
        (
            uptime_of_monitor(&periods, &days, &in_hours),
            uptime_of_monitor(&periods, &days, &CountedTime::AROUND_THE_CLOCK),
        ),
        (
            uptime_of_group(&periods, &days, &ranks, &in_hours),
            uptime_of_group(&periods, &days, &ranks, &CountedTime::AROUND_THE_CLOCK),
        ),
    ] {
        for (with, without) in with.iter().zip(&without) {
            let mut said = without.day_json();
            assert_eq!(said.get("serviceSeconds"), None);
            said["serviceSeconds"] = said["daySeconds"].clone();
            assert_eq!(with.day_json(), said);
        }
    }
    Ok(())
}
