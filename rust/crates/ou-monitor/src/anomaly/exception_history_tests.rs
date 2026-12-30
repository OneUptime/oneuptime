use super::*;
use crate::anomaly::node_answers::{cases, numbers};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_count_of_exceptions_is_as_normal_as_node_says() -> TestResult {
    let cases = cases("exceptions")?;
    assert!(cases.len() > 5, "{} cases", cases.len());
    for (name, case) in cases {
        let filter = json!({ "metricMonitorOptions": { "anomalyDetection": case["options"] } });
        let settings = AnomalySettings::of(filter.as_object().ok_or("no filter")?);
        let window_days = days_of_exceptions(&settings);
        assert_eq!(case["windowDays"], window_days, "{name}");
        let window_seconds = case["windowSeconds"].as_i64().unwrap_or_default();
        let weeks = earlier_weeks(
            case["windowEnd"].as_str().unwrap_or_default().parse()?,
            window_seconds,
            window_days,
            case["historyStart"].as_str().unwrap_or_default().parse()?,
        );
        let ours: Vec<Vec<i64>> = weeks
            .iter()
            .map(|week| vec![week.start_ms, week.windows])
            .collect();
        assert_eq!(case["weeks"], json!(ours), "{name}");
        let counts = case["counts"].as_array().into_iter().flatten();
        let counts: Vec<Vec<f64>> = counts
            .map(|week| {
                numbers(week)
                    .into_iter()
                    .map(|count| count as f64)
                    .collect()
            })
            .collect();
        let baseline = ExceptionBaseline::of(&counts, window_days, window_seconds);
        for judged in case["judged"].as_array().into_iter().flatten() {
            let count = judged[0].as_f64().unwrap_or_default();
            let asked = ["Anomalously High", "Anomalously Low", "Anomalous"];
            for (index, filter_type) in asked.into_iter().enumerate() {
                let ours = baseline
                    .find_breach(count, &settings, filter_type)
                    .map(|distance| baseline.describe_breach(count, &distance, &settings));
                let theirs = judged[index + 1].as_str().map(str::to_string);
                assert_eq!(ours, theirs, "{name}: {count} {filter_type}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_length_is_told_in_its_largest_whole_unit() {
    let lengths = [
        (30, "30 seconds"),
        (60, "1 minute"),
        (90, "90 seconds"),
        (900, "15 minutes"),
        (3_600, "1 hour"),
        (5_400, "90 minutes"),
        (172_800, "2 days"),
    ];
    for (seconds, told) in lengths {
        assert_eq!(describe_length(seconds), told);
    }
}
