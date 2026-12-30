use super::*;
use crate::anomaly::node_answers::{cases, is_close, numbers};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn settings_of(options: &Value) -> AnomalySettings {
    let filter = json!({ "metricMonitorOptions": { "anomalyDetection": options } });
    AnomalySettings::of(filter.as_object().unwrap_or(&serde_json::Map::new()))
}

fn assert_same_stats(name: &str, ours: Option<&CountStats>, theirs: &Value) {
    let Some(ours) = ours else {
        assert!(theirs.is_null(), "{name}: Node has {theirs}");
        return;
    };
    let is_same = is_close(ours.windows, &theirs["windows"])
        && is_close(ours.mean, &theirs["mean"])
        && is_close(ours.stddev, &theirs["stddev"])
        && is_close(ours.median, &theirs["median"])
        && is_close(ours.median_spread, &theirs["medianSpread"]);
    assert!(is_same, "{name}: {ours:?} where Node has {theirs}");
}

fn assert_same_breach(name: &str, ours: Option<CountBreach>, theirs: &Value) {
    let Some(ours) = ours else {
        assert!(theirs.is_null(), "{name}: Node has {theirs}");
        return;
    };
    let Distance {
        sigmas,
        center,
        spread,
        ..
    } = ours.distance;
    let is_same = is_close(sigmas, &theirs[0])
        && is_close(center, &theirs[1])
        && is_close(spread, &theirs[2])
        && is_close(ours.windows, &theirs[3]);
    assert!(is_same, "{name}: {ours:?} where Node has {theirs}");
}

#[test]
fn a_window_is_as_normal_as_node_says() -> TestResult {
    let cases = cases("windows")?;
    assert!(cases.len() > 10, "{} cases", cases.len());
    for (name, case) in cases {
        let settings = settings_of(&case["options"]);
        let window_seconds = case["windowSeconds"].as_i64().unwrap_or_default();
        let window_end = case["windowEnd"].as_str().unwrap_or_default().parse()?;
        let window_days = case["windowDays"].as_u64().unwrap_or_default() as u32;
        let plan = WindowPlan::new(window_end, window_seconds, window_days);
        let theirs = &case["plan"];
        assert_eq!(theirs["windowMinutes"], plan.window_minutes, "{name}");
        let weeks: Vec<Vec<i64>> = plan
            .weeks
            .iter()
            .map(|week| vec![week.first, week.windows])
            .collect();
        assert_eq!(theirs["weeks"], json!(weeks), "{name}");
        // Node reads the hours of the newest week for them all.
        let hours = plan.hours_of_week();
        let read: Vec<i64> = numbers(&theirs["hours"]);
        assert!(
            read.iter().all(|hour| hours.contains(&(*hour as u32))),
            "{name}: {hours:?}"
        );
        if let Some((from, to)) = plan.reach() {
            assert_eq!(theirs["firstDay"], from.date_naive().to_string(), "{name}");
            let last = to - Duration::milliseconds(1);
            assert_eq!(theirs["lastDay"], last.date_naive().to_string(), "{name}");
        }
        let rows = case["rows"].as_array().into_iter().flatten();
        let counts: BTreeMap<i64, f64> = rows
            .filter_map(|row| Some((row[0].as_i64()?, row[1].as_f64()?)))
            .collect();
        assert_eq!(
            case["reachesHistory"],
            plan.reaches_history(&counts),
            "{name}"
        );
        let heard_since = case["heardSince"].as_str().map(str::parse).transpose()?;
        let baseline = plan.summarize(&counts, heard_since, case["minSamples"].as_f64());
        let theirs = &case["summary"];
        assert_eq!(baseline.is_none(), theirs.is_null(), "{name}");
        let Some(baseline) = baseline else {
            continue;
        };
        assert_eq!(theirs["isReliable"], baseline.is_reliable, "{name}");
        assert_eq!(case["windowDays"], baseline.window_days, "{name}");
        assert_same_stats(&name, Some(&baseline.all), &theirs["all"]);
        assert_same_stats(&name, baseline.held_something.as_ref(), &theirs["nonEmpty"]);
        for judged in case["judged"].as_array().into_iter().flatten() {
            let count = judged[0].as_f64().unwrap_or_default();
            let asked = ["Anomalously High", "Anomalously Low", "Anomalous"];
            for (index, filter_type) in asked.into_iter().enumerate() {
                let ours = baseline.find_breach(count, &settings, filter_type);
                let name = format!("{name}: {count} {filter_type}");
                assert_same_breach(&name, ours, &judged[index + 1]);
            }
        }
    }
    Ok(())
}

/// A monitor that filters by more than the rollup knows is counted in the rows, which are kept
/// for as long as the project says: a week whose rows are gone was not a silent one.
#[test]
fn a_week_without_its_rows_is_no_silent_week() -> TestResult {
    let window_end = "2026-12-23T09:30:00Z".parse()?;
    let plan = WindowPlan::new(window_end, 60, 21);
    let windows_of = |weeks: &[usize], count: f64| -> BTreeMap<i64, f64> {
        let weeks = weeks.iter().filter_map(|week| plan.weeks.get(*week));
        weeks
            .flat_map(|week| (week.first..week.first + week.windows).map(|window| (window, count)))
            .collect()
    };
    let in_rollup = windows_of(&[0, 1, 2], 90.0);
    // All three weeks are there: 60 a minute is what the monitor counts.
    let whole = windows_of(&[0, 1, 2], 60.0);
    let kept = plan.clone().with_rows_kept(&in_rollup, &whole);
    assert_eq!(kept, plan);
    let summary = kept.summarize(&whole, None, None).ok_or("no summary")?;
    assert_eq!((summary.is_reliable, summary.all.mean), (true, 60.0));
    // The rows of the oldest are dropped: two weeks say 60 a minute too, and not 40.
    let two = windows_of(&[0, 1], 60.0);
    let kept = plan.clone().with_rows_kept(&in_rollup, &two);
    let summary = kept.summarize(&two, None, None).ok_or("no summary")?;
    assert_eq!((summary.is_reliable, summary.all.mean), (true, 60.0));
    // One week is not enough to judge, however many weeks the rollup knows.
    let one = windows_of(&[0], 60.0);
    let kept = plan.clone().with_rows_kept(&in_rollup, &one);
    let summary = kept.summarize(&one, None, None).ok_or("no summary")?;
    assert!(!summary.is_reliable);
    // A week in which the services sent nothing at all was silent in both.
    let kept = plan.clone().with_rows_kept(&two, &two);
    assert_eq!(kept, plan);
    Ok(())
}
