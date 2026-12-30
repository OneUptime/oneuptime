use super::*;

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
    let uptime = uptime_of_group(&periods, &two_days, &[FINE, DEGRADED, OFFLINE]);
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
