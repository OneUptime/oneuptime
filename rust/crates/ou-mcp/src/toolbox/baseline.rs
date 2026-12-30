//! Whether a metric is normal for this hour of the week (`BaselineAnomalyTool` of
//! `Common/Server/Utils/AI/Toolbox/MetricTools.ts`): its average over the last minutes against
//! the range learned from its earlier weeks, as the anomaly monitors judge it.

use chrono::{DateTime, Duration, Utc};
use ou_ai::read_widgets::{ReadWidget, Series};
use ou_ai::setup_actions::words::{number as plain_number, text as said, Sentence};
use ou_analytics_api::metric_baseline::{
    coverage, hour_baseline, hour_of_week, numbers_of, HourBaseline, MetricNumbers, MetricOf,
    MIN_SAMPLES,
};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};

use super::args::{iso, parse_date, Args, TimeRange};
use super::citation::CitationTarget;
use super::error::ToolError;
use super::metrics::{aggregate, points_of, METRIC_NAME_REQUIRED};
use super::read::{between, number, rows_of, Reader};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{figure, moment, window};
use super::ToolOutput;

/// How many minutes before the moment asked about are judged, as one average.
const CURRENT_WINDOW_MINUTES: i64 = 15;

/// How many hours before the moment asked about the chart shows, and how many minutes one of its
/// points is of.
const CHART_HOURS: i64 = 6;
const CHART_MINUTES: i64 = 15;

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

/// The data points of `metric`, of one entity's when named, from `start` to `end`.
fn metric_query(
    metric: &str,
    entity: Option<&str>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Map<String, Value> {
    let mut query = Map::from_iter([
        ("name".to_owned(), json!(metric)),
        ("time".to_owned(), between(start, end)),
    ]);
    if let Some(entity) = entity {
        query.insert("primaryEntityId".to_owned(), json!(entity));
    }
    query
}

/// The minutes before `at` whose average is judged.
fn judged_minutes(at: DateTime<Utc>) -> TimeRange {
    TimeRange {
        start: at - Duration::minutes(CURRENT_WINDOW_MINUTES),
        end: at,
    }
}

/// The metric's average in the minutes before `at`, as the caller reads it; none without data.
async fn current_value(
    read: Reader<'_>,
    metric: &str,
    entity: Option<&str>,
    at: DateTime<Utc>,
) -> Result<Option<f64>, ToolError> {
    let window = judged_minutes(at);
    let query = metric_query(metric, entity, window.start, window.end);
    let answer = aggregate(read, "Avg", &query, window, Value::Null).await?;
    let values: Vec<f64> = rows_of(&answer, "data")
        .iter()
        .filter_map(|bucket| number(bucket, "value"))
        .collect();
    Ok((!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64))
}

/// The chart under the verdict: the range expected in the hours before `at`, and what the metric
/// was. None where no hour of them has a baseline.
async fn expected_and_actual(
    read: Reader<'_>,
    of: MetricOf<'_>,
    numbers: MetricNumbers,
    at: DateTime<Utc>,
    sigmas: f64,
    window_days: u32,
) -> Result<Option<ReadWidget>, ToolError> {
    let start = at - Duration::hours(CHART_HOURS);
    let analytics = read.analytics()?;
    let hours = (0..=CHART_HOURS).map(|hours| start + Duration::hours(hours));
    let baselines = futures::future::try_join_all(
        hours.map(|hour| hour_baseline(&analytics.client, of, numbers, hour, window_days)),
    )
    .await?;
    let bands: Vec<(DateTime<Utc>, (f64, f64))> = (0..=CHART_HOURS * 60 / CHART_MINUTES)
        .map(|step| start + Duration::minutes(step * CHART_MINUTES))
        .filter_map(|point| {
            // The hour of the clock the point is in, counted from the chart's first.
            let hours = point.timestamp().div_euclid(3600) - start.timestamp().div_euclid(3600);
            let baseline = baselines.get(usize::try_from(hours).ok()?)?.as_ref()?;
            let band = baseline.band(sigmas).filter(|_| baseline.is_reliable)?;
            Some((point, band))
        })
        .collect();
    if bands.is_empty() {
        return Ok(None);
    }
    let edge = |name: &str, pick: fn(&(f64, f64)) -> f64| Series {
        name: name.to_owned(),
        points: bands
            .iter()
            .map(|(point, band)| (iso(*point), Some(pick(band))))
            .collect(),
    };
    let mut lines = vec![
        edge("expected high", |band| band.1),
        edge("expected low", |band| band.0),
    ];
    let query = metric_query(of.metric, of.entity_id, start, at);
    let shown = TimeRange { start, end: at };
    let points = points_of(&aggregate(read, "Avg", &query, shown, Value::Null).await?);
    if !points.is_empty() {
        lines.push(Series {
            name: "actual".to_owned(),
            points,
        });
    }
    let mut values = window(start, at);
    values.push(("sigma", plain_number(sigmas)));
    values.push(("days", figure(window_days)));
    Ok(Some(
        ReadWidget::lines_over_time(
            &Sentence::of(
                "{{metric}} vs expected range",
                vec![("metric", said(of.metric))],
            ),
            &lines,
        )
        .saying(&Sentence::of(
            "Hour-of-week baseline (±{{sigma}}σ, {{days}}-day window), {{start}} – {{end}}",
            values,
        ))
        .with("valueLabel", json!(of.metric)),
    ))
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
    let (project_id, scope) = read.telemetry_scope("MetricItemV3").await?;
    if !scope.is_project_wide() && !entity.is_some_and(|entity| scope.is_readable(entity)) {
        return Err(ToolError::bad_data("Your telemetry access is scoped to specific services, so a project-wide baseline is not available. Pass entityId set to the OneUptime ID of a service you can read (discover them via lookup_context)."));
    }

    let of = MetricOf {
        project_id: &project_id,
        metric,
        entity_id: entity,
    };
    let analytics = read.analytics()?;
    let hour = hour_of_week(at);
    let target = CitationTarget::page("Metrics");
    let mut values = vec![("metric", said(metric)), ("at", moment(at))];
    let label = match entity {
        Some(entity) => {
            values.push(("entity", said(entity)));
            Sentence::of(
                "Expected range of {{metric}} · {{entity}} at {{at}}",
                values,
            )
        }
        None => Sentence::of("Expected range of {{metric}} at {{at}}", values),
    };
    let judged = (judged_minutes(at).start, at);
    let numbers = numbers_of(&analytics.client, of, judged, window_days).await?;
    if numbers == MetricNumbers::RunningTotal {
        let row: Row = vec![
            ("verdict", json!("cannot judge \u{2014} the metric is a counter that only grows, so its total is always above what it was a week ago")),
            ("detail", json!("Do NOT treat this as anomalous or as normal. Compare how much it grew instead: call query_metrics for this hour and for the same hour a week before.")),
            ("metricName", json!(metric)),
            ("entityId", json!(entity)),
            ("evaluatedAt", json!(iso(at))),
            ("hourOfWeek", json!(hour)),
        ];
        return Ok(ToolOutput::of(
            serialize_rows(&[row], HIDE_ALL),
            label,
            target,
        ));
    }
    let baseline = hour_baseline(&analytics.client, of, numbers, at, window_days).await?;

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
        let kept = match numbers {
            MetricNumbers::Measurements => " A histogram is judged by its own data points, which are kept only as long as the project keeps metrics.",
            _ => "",
        };
        let row: Row = vec![
            ("verdict", json!("insufficient baseline data")),
            ("detail", json!(format!(
                "The metric has {has} for this hour of week (needs two earlier weeks of it, and at least {MIN_SAMPLES} samples). Baseline coverage overall: {} total sample(s){oldest}. Do NOT treat this as \"not anomalous\" \u{2014} the baseline simply cannot judge yet.{kept}",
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
    // The chart only shows what the verdict says: without it the verdict still stands.
    let chart = expected_and_actual(read, of, numbers, at, sigmas, window_days)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(error = %error.message, "the chart of a metric's expected range was not read");
            None
        });
    Ok(ToolOutput::of(serialize_rows(&[row], HIDE_ALL), label, target).showing(chart))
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
