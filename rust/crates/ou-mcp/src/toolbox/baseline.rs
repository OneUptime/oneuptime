//! Whether a metric is normal for this hour of the week (`BaselineAnomalyTool` of
//! `Common/Server/Utils/AI/Toolbox/MetricTools.ts`): its average over the last minutes against
//! the range learned from its earlier weeks, as the anomaly monitors judge it.

use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::metric_baseline::{
    coverage, hour_baseline, hour_of_week, HourBaseline, MetricOf, MIN_SAMPLES,
};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};

use super::args::{iso, parse_date, Args, TimeRange};
use super::citation::CitationTarget;
use super::error::ToolError;
use super::metrics::{aggregate, METRIC_NAME_REQUIRED};
use super::read::{between, number, rows_of, Reader};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::ToolOutput;

/// How many minutes before the moment asked about are judged, as one average.
const CURRENT_WINDOW_MINUTES: i64 = 15;

/// How many days a baseline may be learned from (`ANOMALY_WINDOW_DAYS_OPTIONS`), the most first.
const WINDOW_DAYS: [u32; 4] = [90, 60, 28, 14];

/// How the metric does against its baseline, and by how many spreads.
#[derive(Debug, PartialEq)]
struct Judged {
    verdict: String,
    z_score: Option<f64>,
}

/// Judges `current`, the average of the last minutes; none when no data point came in them.
fn judge(baseline: &HourBaseline, sigmas: f64, current: Option<f64>) -> Judged {
    let Some(current) = current else {
        return Judged {
            verdict: format!("no data points in the last {CURRENT_WINDOW_MINUTES} minutes \u{2014} the metric may have STOPPED reporting, which can itself be the anomaly"),
            z_score: None,
        };
    };
    let Some((low, high)) = baseline.band(sigmas) else {
        return Judged {
            verdict: format!(
                "cannot judge \u{2014} the baseline has zero variance (the metric has been constant at {}), so any band would flag every sample; compare the current value to the baseline mean directly instead",
                number_to_js_string(baseline.mean)
            ),
            z_score: None,
        };
    };
    let verdict = if current > high {
        "ANOMALOUS \u{2014} above the expected range for this hour of week"
    } else if current < low {
        "ANOMALOUS \u{2014} below the expected range for this hour of week"
    } else {
        "normal \u{2014} within the expected range for this hour of week"
    };
    Judged {
        verdict: verdict.to_owned(),
        // A baseline with no spread has none to count by: it held one value.
        z_score: (baseline.stddev > 0.0).then_some((current - baseline.mean) / baseline.stddev),
    }
}

/// The metric's average in the minutes before `at`, as the caller reads it; none without data.
async fn current_value(
    read: Reader<'_>,
    metric: &str,
    entity: Option<&str>,
    at: DateTime<Utc>,
) -> Result<Option<f64>, ToolError> {
    let window = TimeRange {
        start: at - Duration::minutes(CURRENT_WINDOW_MINUTES),
        end: at,
    };
    let mut query = Map::from_iter([
        ("name".to_owned(), json!(metric)),
        ("time".to_owned(), between(window.start, window.end)),
    ]);
    if let Some(entity) = entity {
        query.insert("primaryEntityId".to_owned(), json!(entity));
    }
    let answer = aggregate(read, "Avg", &query, window, Value::Null).await?;
    let values: Vec<f64> = rows_of(&answer, "data")
        .iter()
        .filter_map(|bucket| number(bucket, "value"))
        .collect();
    Ok((!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64))
}

/// `baseline_anomaly`: whether a metric is normal for this hour of the week.
pub(super) async fn baseline_anomaly(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let metric = args
        .string("metricName")
        .ok_or_else(|| ToolError::bad_data(METRIC_NAME_REQUIRED))?;
    let entity = args.string("entityId");
    let at = match args.string("atTime") {
        None => args.now(),
        Some(text) => parse_date(text).ok_or_else(|| {
            ToolError::bad_data(format!(
                "atTime \"{text}\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z)."
            ))
        })?,
    };
    let sensitivity = args.string("sensitivity").unwrap_or("Medium");
    let sigmas: f64 = match sensitivity {
        "Low" => 4.0,
        "Medium" => 3.0,
        "High" => 2.0,
        other => {
            return Err(ToolError::bad_data(format!(
                "Invalid sensitivity: {other}. Must be Low, Medium or High."
            )))
        }
    };
    // Held to the windows there are, the longest that is no longer than the one asked for.
    let asked = args.number("windowDays", 14, 14, 90);
    let window_days = WINDOW_DAYS
        .into_iter()
        .find(|days| i64::from(*days) <= asked)
        .unwrap_or(14);

    // A baseline is of the whole project, or of one service, host or monitor of it, whoever
    // asks: a caller who may not read every one of them has to name one they may.
    let analytics = read.analytics()?;
    let (project_id, scope) = analytics
        .read_scope_of(read.credential()?, "MetricItemV3")
        .await?;
    if !scope.is_project_wide() && !entity.is_some_and(|entity| scope.is_readable(entity)) {
        return Err(ToolError::bad_data("Your telemetry access is scoped to specific services, so a project-wide baseline is not available. Pass entityId set to the OneUptime ID of a service you can read (discover them via lookup_context)."));
    }

    let of = MetricOf {
        project_id: &project_id,
        metric,
        entity_id: entity,
    };
    let hour = hour_of_week(at);
    let target = CitationTarget::page("Metrics");
    let label = match entity {
        Some(entity) => format!("Expected range of {metric} \u{b7} {entity} at {}", iso(at)),
        None => format!("Expected range of {metric} at {}", iso(at)),
    };
    let baseline = hour_baseline(&analytics.client, of, at, window_days).await?;

    // No baseline, or too short a one: it cannot judge, which is not the same as normal.
    let Some(baseline) = baseline.as_ref().filter(|baseline| baseline.is_reliable) else {
        let (total, oldest) = coverage(&analytics.client, of).await?;
        let has = match &baseline {
            Some(baseline) => format!(
                "{} earlier sample(s)",
                number_to_js_string(baseline.sample_count)
            ),
            None => "no baseline data".to_owned(),
        };
        let oldest = oldest.map_or_else(String::new, |day| format!(", oldest day {day}"));
        let row: Row = vec![
            ("verdict", json!("insufficient baseline data")),
            ("detail", json!(format!(
                "The metric has {has} for this hour of week (needs two earlier weeks of it, and at least {MIN_SAMPLES} samples). Baseline coverage overall: {} total sample(s){oldest}. Do NOT treat this as \"not anomalous\" \u{2014} the baseline simply cannot judge yet.",
                number_to_js_string(total)
            ))),
            ("metricName", json!(metric)),
            ("entityId", json!(entity)),
            ("evaluatedAt", json!(iso(at))),
            ("hourOfWeek", json!(hour)),
            ("windowDays", json!(window_days)),
        ];
        return Ok(ToolOutput::of(
            serialize_rows(&[row], HIDE_ALL),
            label,
            target,
        ));
    };

    let current = current_value(read, metric, entity, at).await?;
    let Judged { verdict, z_score } = judge(baseline, sigmas, current);
    let written = number_to_js_string;
    let reach = sigmas * baseline.stddev;
    let row: Row = vec![
        ("verdict", json!(verdict)),
        ("metricName", json!(metric)),
        ("entityId", json!(entity)),
        ("evaluatedAt", json!(iso(at))),
        (
            "currentValue",
            json!(current.map(|current| format!(
                "{} (avg over the last {CURRENT_WINDOW_MINUTES} min)",
                written(current)
            ))),
        ),
        (
            "expectedRange",
            json!(format!(
                "{} to {} (mean {} \u{b1} {}\u{3c3}, \u{3c3}={})",
                written(baseline.mean - reach),
                written(baseline.mean + reach),
                written(baseline.mean),
                written(sigmas),
                written(baseline.stddev)
            )),
        ),
        ("zScore", json!(z_score)),
        ("baselineMedian", json!(baseline.median)),
        ("baselineP95", json!(baseline.p95)),
        ("baselineSampleCount", json!(baseline.sample_count)),
        ("baselineWindowDays", json!(window_days)),
        ("hourOfWeek", json!(hour)),
        ("sensitivity", json!(sensitivity)),
    ];
    Ok(ToolOutput::of(
        serialize_rows(&[row], HIDE_ALL),
        label,
        target,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline(mean: f64, stddev: f64) -> HourBaseline {
        HourBaseline {
            sample_count: 120.0,
            mean,
            stddev,
            median: mean,
            p95: mean,
            is_reliable: true,
            left_flat_history: false,
        }
    }

    #[test]
    fn a_value_is_judged_by_the_range_of_its_hour() {
        let busy = baseline(100.0, 5.0);
        for (current, wanted, z_score) in [
            (Some(114.0), "normal", Some(2.8)),
            (Some(116.0), "ANOMALOUS \u{2014} above", Some(3.2)),
            (Some(80.0), "ANOMALOUS \u{2014} below", Some(-4.0)),
            (None, "no data points in the last 15 minutes", None),
        ] {
            let judged = judge(&busy, 3.0, current);
            assert!(judged.verdict.starts_with(wanted), "{judged:?}");
            assert_eq!(judged.z_score, z_score, "{current:?}");
        }
    }

    #[test]
    fn a_metric_that_never_changed_is_not_judged() {
        let judged = judge(&baseline(1.0, 0.0), 3.0, Some(2.0));
        assert!(judged.verdict.starts_with("cannot judge"), "{judged:?}");
        assert!(judged.verdict.contains("constant at 1)"), "{judged:?}");
        assert_eq!(judged.z_score, None);
    }
}
