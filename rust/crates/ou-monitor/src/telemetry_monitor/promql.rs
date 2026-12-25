//! One check of a Metrics monitor written in PromQL (Node's `PromQLMetricMonitor.ts`).
//!
//! The engine of the Prometheus API evaluates its expression, so a monitor judges what the same
//! expression shows on the PromQL page and in Grafana: at each minute of the monitor's window,
//! last at the time of the check. Every series of the answer is a series of the check, named by
//! its labels, and is judged on its own.

use super::TelemetryMonitorEvaluator;
use crate::criteria::NotJudged;
use crate::evaluator::EvaluationError;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{non_empty_str, string_list};
use chrono::{DateTime, Utc};
use ou_analytics_api::promql_loki::{
    EvalSeries, LabelMap, LabelOrigins, PromEvalError, PromqlExpression, PromqlProblem,
    PromqlTimes, SamplePoint,
};
use ou_analytics_api::AnalyticsApiError;
use ou_config::js::number_to_string;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;
use uuid::Uuid;

/// One evaluation a minute: as often as a telemetry monitor is checked.
const STEP_MS: i64 = 60_000;
/// The most evaluations of one check. Those of a longer window are further apart.
const MAX_EVALUATIONS: i64 = 60;
/// The most series one check judges.
const MAX_SERIES: usize = 100;
/// How long an answer may take: as long as the Prometheus API waits for one.
const TIMEOUT: Duration = Duration::from_secs(30);
const TOOK_TOO_LONG: &str = "The query took longer than 30 seconds. Shorten the time range, add \
                             label matchers, or aggregate fewer series.";
/// What the one query of the step is called. Its criteria name none.
const ALIAS: &str = "promql";
/// The label that holds the name of a series' metric.
const METRIC_NAME: &str = "__name__";

impl TelemetryMonitorEvaluator {
    /// Evaluates the expression of a step over the window from `start` to `end`, the time of the
    /// check.
    pub(super) async fn evaluate_promql(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        step: &Map<String, Value>,
        (start, end): (DateTime<Utc>, DateTime<Utc>),
    ) -> Result<Value, EvaluationError> {
        let written = non_empty_str(step.get("promQLQuery")).unwrap_or_default();
        let expression = expression_of(written)?;
        let services = string_list(step.get("telemetryServiceIds"));
        let times = evaluation_times(start.timestamp_millis(), end.timestamp_millis());
        let answer = self
            .promql
            .evaluate(project_id, &services, &expression, times);
        let answer = in_time(answer).await?;

        let mut series = named(&answer.series);
        if series.len() > MAX_SERIES {
            tracing::warn!(
                monitor = %monitor_id,
                series = series.len(),
                judged = MAX_SERIES,
                "a PromQL monitor has more series than a check judges: those with an open incident \
                 or alert are judged first, and then the rest by their labels"
            );
            let records = self.evaluator.records();
            let open = records.series_with_open_records(project_id, monitor_id);
            let open = open.await?;
            // Those left out keep no record open, and the same are judged check after check.
            series.sort_by_key(|series| !open.contains(&series.fingerprint));
            series.truncate(MAX_SERIES);
        }

        let points: Vec<&Value> = series.iter().flat_map(|series| &series.points).collect();
        let breakdown = series
            .iter()
            .map(|series| series.as_result(&answer.origins));
        let mut check = json!({
            "metricViewConfig": {
                "queryConfigs": [{
                    "id": ALIAS,
                    "metricAliasData": { "metricVariable": ALIAS, "title": written },
                    "metricQueryData": { "filterData": {} },
                }],
                "formulaConfigs": [],
            },
            "startAndEndDate": {
                "startValue": start.to_rfc3339(),
                "endValue": end.to_rfc3339(),
            },
            "metricResult": [{ "data": points }],
            "seriesBreakdown": breakdown.collect::<Vec<_>>(),
            "nativeUnitsByMetricName": {},
            "evaluatedAt": end.to_rfc3339(),
        });
        if let Some(check) = check.as_object_mut().filter(|_| !services.is_empty()) {
            check.insert("queryServiceIds".to_string(), json!(services));
        }
        Ok(check)
    }
}

/// The expression of a step, unless a monitor cannot be judged by it.
fn expression_of(written: &str) -> Result<PromqlExpression, NotJudged> {
    if written.is_empty() {
        let why = "Write the PromQL expression this monitor evaluates, such as \
                   sum(rate(http_requests_total[5m])).";
        return Err(NotJudged(why.to_string()));
    }
    written.parse().map_err(|problem| {
        NotJudged(match problem {
            PromqlProblem::DoesNotParse(why) => {
                format!("The PromQL expression does not parse: {why}")
            }
            PromqlProblem::RangeVector => {
                "The PromQL expression is a range vector, which a monitor cannot compare. Wrap it \
                 in a function such as rate(...[5m]) or avg_over_time(...[5m])."
                    .to_string()
            }
            PromqlProblem::Text => {
                "The PromQL expression is a string, which a monitor cannot compare. Write an \
                 expression that returns numbers."
                    .to_string()
            }
        })
    })
}

/// An answer, unless it takes longer than a check may wait.
async fn in_time<T>(
    answer: impl Future<Output = Result<T, PromEvalError>>,
) -> Result<T, EvaluationError> {
    tokio::time::timeout(TIMEOUT, answer)
        .await
        .map_err(|_| NotJudged(TOOK_TOO_LONG.to_string()))?
        .map_err(not_answered)
}

/// What becomes of a check whose expression was not answered: the monitor's log says why, unless
/// the next attempt may be answered.
fn not_answered(error: PromEvalError) -> EvaluationError {
    match error {
        PromEvalError::BadData(why)
        | PromEvalError::Execution(why)
        | PromEvalError::Storage(AnalyticsApiError::TooLarge(why)) => NotJudged(format!(
            "The PromQL expression could not be evaluated: {why}"
        ))
        .into(),
        PromEvalError::Timeout(_) => NotJudged(TOOK_TOO_LONG.to_string()).into(),
        PromEvalError::Storage(refusal) => EvaluationError::Telemetry(refusal.to_string()),
        PromEvalError::Internal(why) => EvaluationError::Telemetry(why),
    }
}

/// When a check evaluates its expression: every step back from the window's end, and never at
/// its start or before. A window of a minute is evaluated once, at its end, as Prometheus
/// evaluates the rule of an alert.
fn evaluation_times(start_ms: i64, end_ms: i64) -> PromqlTimes {
    let window_ms = end_ms.saturating_sub(start_ms).max(0);
    let is_long = window_ms > STEP_MS * MAX_EVALUATIONS;
    let step_ms = if is_long {
        // Whole minutes, rounded up.
        (window_ms - 1) / (STEP_MS * MAX_EVALUATIONS) * STEP_MS + STEP_MS
    } else {
        STEP_MS
    };
    let evaluations = (window_ms / step_ms).max(1);
    PromqlTimes {
        start_ms: end_ms - (evaluations - 1) * step_ms,
        end_ms,
        step_ms,
    }
}

/// A series of a check, as its incidents and alerts name it.
#[derive(Debug)]
struct NamedSeries {
    labels: LabelMap,
    fingerprint: String,
    points: Vec<Value>,
}

impl NamedSeries {
    fn as_result(&self, origins: &LabelOrigins) -> Value {
        let made_of = origins.attributes_of(&self.labels);
        json!({
            "fingerprint": self.fingerprint,
            "labels": self.labels,
            "aggregatedResults": [{ "data": self.points }],
            "labelAttributes": {
                "attributes": made_of.attributes,
                "notCarried": made_of.not_carried,
            },
        })
    }
}

/// The series of an answer, each named by its labels without the name of its metric, as
/// Prometheus names an alert. Those that only the names tell apart keep them.
fn named(series: &[EvalSeries]) -> Vec<NamedSeries> {
    let nameless: Vec<LabelMap> = series
        .iter()
        .map(|series| {
            let mut labels = series.labels.clone();
            labels.remove(METRIC_NAME);
            labels
        })
        .collect();
    let mut alike: HashMap<&LabelMap, usize> = HashMap::new();
    for labels in &nameless {
        *alike.entry(labels).or_default() += 1;
    }
    let is_alone = |labels: &LabelMap| alike.get(labels) == Some(&1);
    series
        .iter()
        .zip(&nameless)
        .map(|(series, nameless)| {
            let labels = if is_alone(nameless) {
                nameless
            } else {
                &series.labels
            };
            let as_json = labels
                .iter()
                .map(|(name, value)| (name.clone(), Value::String(value.clone())))
                .collect();
            NamedSeries {
                fingerprint: compute_series_fingerprint(&as_json),
                labels: labels.clone(),
                points: series.samples.iter().filter_map(point_of).collect(),
            }
        })
        .collect()
}

/// A value to judge, and when it was so. "Not a number", which is met by no comparison, is none.
/// An infinite one is, as of a ratio over nothing, but JSON has no number for it: it is written
/// as text.
fn point_of(sample: &SamplePoint) -> Option<Value> {
    if sample.value.is_nan() {
        return None;
    }
    let time = DateTime::from_timestamp_millis(sample.ts_ms)?;
    let value = if sample.value.is_finite() {
        json!(sample.value)
    } else {
        json!(number_to_string(sample.value))
    };
    Some(json!({ "timestamp": time.to_rfc3339(), "value": value }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    #[test]
    fn a_window_is_evaluated_at_each_minute_back_from_its_end() {
        let end = 1_790_000_000_000;
        for (minutes, evaluations, step) in [
            (1, 1, 1),
            (5, 5, 1),
            (60, 60, 1),
            // Whole minutes further apart, so that no check evaluates more than sixty times.
            (61, 30, 2),
            (120, 60, 2),
            (125, 41, 3),
            (24 * 60, 60, 24),
        ] {
            let times = evaluation_times(end - minutes * MINUTE, end);
            let expected = PromqlTimes {
                start_ms: end - (evaluations - 1) * step * MINUTE,
                end_ms: end,
                step_ms: step * MINUTE,
            };
            assert_eq!(times, expected, "{minutes} minutes");
        }
        // A window of no length, or one that ends before it starts, is evaluated at its end.
        for start in [end, end + MINUTE] {
            let times = evaluation_times(start, end);
            assert_eq!((times.start_ms, times.end_ms), (end, end));
        }
    }

    fn series(labels: &[(&str, &str)], values: &[f64]) -> EvalSeries {
        let labels = labels
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let samples = values
            .iter()
            .zip(0..)
            .map(|(value, minute)| SamplePoint {
                ts_ms: minute * MINUTE,
                value: *value,
            })
            .collect();
        EvalSeries { labels, samples }
    }

    #[test]
    fn a_series_is_named_by_its_labels_and_by_its_metric_where_only_that_tells_two_apart() {
        let answer = [
            series(&[("__name__", "up"), ("job", "api")], &[0.0]),
            series(&[("__name__", "up"), ("job", "web")], &[0.0]),
            series(&[("__name__", "ready"), ("job", "web")], &[0.0]),
            series(&[], &[1.0]),
        ];
        let names: Vec<String> = named(&answer)
            .iter()
            .map(|series| json!(series.labels).to_string())
            .collect();
        assert_eq!(
            names,
            [
                r#"{"job":"api"}"#,
                r#"{"__name__":"up","job":"web"}"#,
                r#"{"__name__":"ready","job":"web"}"#,
                "{}",
            ]
        );
        let whole = &named(&answer)[3];
        assert_eq!(whole.fingerprint, "__all__");
    }

    #[test]
    fn a_value_that_is_no_number_is_left_out_and_an_infinite_one_is_judged() {
        let answer = [series(
            &[],
            &[1.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY],
        )];
        assert_eq!(
            json!(named(&answer)[0].points),
            json!([
                { "timestamp": "1970-01-01T00:00:00+00:00", "value": 1.5 },
                { "timestamp": "1970-01-01T00:02:00+00:00", "value": "Infinity" },
                { "timestamp": "1970-01-01T00:03:00+00:00", "value": "-Infinity" },
            ])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_is_not_waited_for_longer_than_half_a_minute() {
        for (seconds, is_answered) in [(29, true), (31, false)] {
            let answer = async {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                Ok(())
            };
            let problem = match in_time(answer).await {
                Ok(()) => None,
                Err(EvaluationError::NotJudged(NotJudged(why))) => Some(why),
                Err(error) => Some(format!("not told in words: {error}")),
            };
            let expected = (!is_answered).then(|| TOOK_TOO_LONG.to_string());
            assert_eq!(problem, expected, "{seconds} seconds");
        }
    }

    #[test]
    fn a_monitor_whose_expression_cannot_be_judged_says_why() {
        for (written, why) in [
            (
                "",
                "Write the PromQL expression this monitor evaluates, such as sum(rate(http_requests_total[5m])).",
            ),
            (
                "requests[5m]",
                "The PromQL expression is a range vector, which a monitor cannot compare. Wrap it in a function such as rate(...[5m]) or avg_over_time(...[5m]).",
            ),
            (
                "\"up\"",
                "The PromQL expression is a string, which a monitor cannot compare. Write an expression that returns numbers.",
            ),
        ] {
            let said = expression_of(written).err().map(|why| why.0);
            assert_eq!(said.as_deref(), Some(why), "{written}");
        }
        let said = expression_of("sum(rate(requests[5m])").err();
        let said = said.map(|why| why.0).unwrap_or_default();
        assert!(
            said.starts_with("The PromQL expression does not parse: "),
            "{said}"
        );
    }
}
