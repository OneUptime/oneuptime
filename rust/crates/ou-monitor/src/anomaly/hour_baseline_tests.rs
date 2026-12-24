use super::*;
use crate::anomaly::node_answers::{cases, is_close};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(time: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    time.parse()
}

/// `[day, hour of the week, samples, mean, variance, lowest, highest, kept until]`.
fn row_of(row: &Value) -> Option<DayRow> {
    let number = |index: usize| row.get(index)?.as_f64();
    let kept_until = row
        .get(7)?
        .as_str()
        .map(|time| time.replace(' ', "T") + "Z");
    Some(DayRow {
        hour: JudgedHour {
            day: row.get(0)?.as_str()?.parse().ok()?,
            hour_of_week: number(1)? as u32,
        },
        samples: number(2)?,
        mean: number(3)?,
        variance: number(4)?,
        lowest: number(5)?,
        highest: number(6)?,
        kept_until: kept_until.and_then(|time| time.parse().ok()),
    })
}

fn assert_same(name: &str, ours: Option<HourBaseline>, theirs: &Value) {
    let Some(ours) = ours else {
        assert!(theirs.is_null(), "{name}: Node has {theirs}");
        return;
    };
    let is_same = is_close(ours.sample_count, &theirs["samples"])
        && is_close(ours.mean, &theirs["mean"])
        && is_close(ours.stddev, &theirs["stddev"])
        && theirs["isReliable"] == ours.is_reliable
        && theirs["leftFlatHistory"] == ours.left_flat_history;
    assert!(is_same, "{name}: {ours:?} where Node has {theirs}");
    let band = &theirs["band"];
    match ours.band(3.0) {
        None => assert!(band.is_null(), "{name}: Node has the band {band}"),
        Some((low, high)) => assert!(
            is_close(low, &band["expectedLow"]) && is_close(high, &band["expectedHigh"]),
            "{name}: {low} to {high} where Node has {band}"
        ),
    }
}

#[test]
fn an_hour_is_as_normal_as_node_says() -> TestResult {
    let judged = JudgedHour::of(at("2026-12-23T09:00:00Z")?);
    let cases = cases("hours")?;
    assert!(cases.len() > 20, "{} cases", cases.len());
    for (name, case) in cases {
        let written = case["rows"].as_array().cloned().unwrap_or_default();
        let days: Vec<DayRow> = written.iter().filter_map(row_of).collect();
        assert_eq!(days.len(), written.len(), "{name}");
        let window = BaselineWindow {
            days: case["windowDays"].as_u64().unwrap_or_default() as u32,
            min_samples: case["minSamples"].as_f64().unwrap_or_default(),
        };
        let minutes = case["minutes"].as_f64().unwrap_or_default();
        let of_data_points = HourBaseline::of_data_points(&days, judged, window, minutes);
        assert_same(&name, of_data_points, &case["dataPoints"]);
        let of_samples = fold(&days, judged)
            .map(|earlier| HourBaseline::of_samples(earlier, &days, judged, window));
        assert_same(&name, of_samples, &case["samples"]);
        assert_eq!(
            case["keepsWeeks"],
            keeps_weeks_needed(&days, window),
            "{name}"
        );
    }
    Ok(())
}

/// The rollups number the hours of a week from a day later on, and wrap what is below 0.
#[test]
fn an_hour_has_its_number_in_the_rollup() -> TestResult {
    let monday = JudgedHour::of(at("2026-12-21T05:59:59Z")?);
    let sunday = JudgedHour::of(at("2026-12-27T23:00:00Z")?);
    assert_eq!((monday.hour_of_week, monday.in_rollup()), (5, 237));
    assert_eq!((sunday.hour_of_week, sunday.in_rollup()), (167, 143));
    for hour in 0..168 {
        assert_eq!(from_stored_hour(stored_hour(hour)), hour);
    }
    let every_day = [237, 5, 29, 53, 77, 101, 125];
    assert_eq!(monday.of_every_day_in_rollup(), every_day);
    let starts = monday.earlier_starts(2);
    assert_eq!(
        starts,
        [at("2026-12-19T05:00:00Z")?, at("2026-12-20T05:00:00Z")?]
    );
    Ok(())
}
